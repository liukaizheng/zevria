//! Invocation-scoped Windows process ownership. Workloads start suspended and
//! are assigned before their primary thread can create any descendants. The job
//! handle is never inherited. Waiting still observes the shell leader, not the job.
use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Console::GetConsoleCP,
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject,
        },
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
        },
    },
};

pub fn system_executable(name: &str) -> io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buffer = [0u16; 32768];
    let len = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            buffer.as_mut_ptr(),
            buffer.len() as u32,
        )
    } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len])).join(name))
}

fn has_console() -> bool {
    // SAFETY: GetConsoleCP takes no arguments and returns zero without an
    // attached console. This also works when stdio has been redirected.
    unsafe { GetConsoleCP() != 0 }
}

fn captured_creation_flags(has_console: bool) -> u32 {
    // Reuse the parent's console when possible; CREATE_NO_WINDOW can set up a
    // separate headless console for every subprocess. GUI parents still need
    // it to prevent Windows from opening a visible console on launch.
    if has_console { 0 } else { CREATE_NO_WINDOW }
}

fn creation_flags(has_console: bool) -> u32 {
    CREATE_SUSPENDED | captured_creation_flags(has_console)
}

/// Configure a synchronous captured command so it does not open a visible
/// console window when launched from a console-less parent such as Desktop.
/// When applied, this policy replaces any existing creation flags.
pub fn configure_captured_std_command(
    command: &mut std::process::Command,
) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt as _;
    let flags = captured_creation_flags(has_console());
    if flags != 0 {
        command.creation_flags(flags);
    }
    command
}

#[derive(Debug)]
pub struct Job(OwnedHandle);
impl Job {
    pub fn new() -> io::Result<Self> {
        // SAFETY: null security attributes make a non-inheritable owned handle.
        let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                job.handle(),
                JobObjectExtendedLimitInformation,
                &limits as *const _ as _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
    fn handle(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
    pub fn kill(&self) {
        unsafe {
            TerminateJobObject(self.handle(), 1);
        }
    }

    /// Only accepts a just-created suspended child from `spawn`. A failed
    /// assignment/resume is fatal; the caller terminates the suspended child.
    fn assign_and_resume(&self, process: HANDLE, pid: u32) -> io::Result<()> {
        if unsafe { AssignProcessToJobObject(self.handle(), process) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // std/tokio own the process handle but not its primary thread handle.
        // A CREATE_SUSPENDED process has exactly one thread and has run no code.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32OwnerProcessID == pid {
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if thread.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                return Ok(());
            }
            found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        Err(io::Error::other(
            "could not locate suspended child primary thread",
        ))
    }
    pub fn spawn(
        command: &mut tokio::process::Command,
    ) -> io::Result<(tokio::process::Child, Self)> {
        let job = Self::new()?;
        command
            .creation_flags(creation_flags(has_console()))
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let result = job.assign_and_resume(
            child.raw_handle().expect("live child"),
            child.id().expect("live child"),
        );
        if let Err(error) = result {
            job.kill();
            let _ = child.start_kill();
            return Err(error);
        }
        Ok((child, job))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, os::windows::process::CommandExt as _, process::Command};
    use windows_sys::Win32::System::{Console::GetConsoleWindow, Threading::DETACHED_PROCESS};

    #[test]
    fn captured_processes_reuse_an_attached_console_and_hide_a_new_one() {
        assert_eq!(captured_creation_flags(true), 0);
        assert_eq!(captured_creation_flags(false), CREATE_NO_WINDOW);
        assert_eq!(creation_flags(true), CREATE_SUSPENDED);
        assert_eq!(creation_flags(false), CREATE_SUSPENDED | CREATE_NO_WINDOW);
    }

    #[test]
    fn configured_std_command_captures_output_and_status() {
        let mut command = Command::new(system_executable("cmd.exe").unwrap());
        let output = configure_captured_std_command(&mut command)
            .args(["/d", "/c", "echo zevria-console-probe"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"zevria-console-probe\r\n");
    }

    #[test]
    fn captured_std_command_hides_console_from_detached_parent() {
        const MODE: &str = "ZEVRIA_TEST_CAPTURED_CONSOLE_MODE";
        const TEST: &str =
            "windows_process::tests::captured_std_command_hides_console_from_detached_parent";
        const VERIFIED: &str = "captured console has no window";

        let reexec = |mode| {
            let mut command = Command::new(env::current_exe().unwrap());
            command
                .args(["--exact", TEST, "--nocapture"])
                .env(MODE, mode);
            command
        };
        match env::var(MODE).as_deref() {
            Ok("captured") => {
                assert!(has_console(), "captured child should have a console");
                // SAFETY: GetConsoleWindow takes no arguments and returns a borrowed HWND.
                assert!(unsafe { GetConsoleWindow() }.is_null());
                println!("{VERIFIED}");
            }
            Ok("detached") => {
                assert!(!has_console(), "parent should be detached from any console");
                let output = configure_captured_std_command(&mut reexec("captured"))
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{output:?}");
                assert!(String::from_utf8_lossy(&output.stdout).contains(VERIFIED));
                println!("{VERIFIED}");
            }
            Err(env::VarError::NotPresent) => {
                let output = reexec("detached")
                    .creation_flags(DETACHED_PROCESS)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success()
                        && String::from_utf8_lossy(&output.stdout).contains(VERIFIED),
                    "detached console probe failed ({}):\n{}\n{}",
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
            mode => panic!("unexpected {MODE}: {mode:?}"),
        }
    }
}
