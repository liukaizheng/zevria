//! Invocation-scoped Windows process ownership. Workloads start suspended and
//! are assigned before their primary thread can create any descendants. The job
//! handle is never inherited. Waiting still observes the shell leader, not the job.
use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    sync::OnceLock,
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
    UI::WindowsAndMessaging::SW_HIDE,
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

static DESKTOP_CAPTURE: OnceLock<()> = OnceLock::new();

/// Opt this process into Desktop's non-interactive capture policy before
/// starting any workers. This does not affect explicitly opened applications.
pub fn enable_desktop_capture() {
    DESKTOP_CAPTURE.get_or_init(|| ());
}

fn configure_capture(command: &mut std::process::Command, mut flags: u32) {
    use std::os::windows::process::CommandExt as _;

    let desktop = DESKTOP_CAPTURE.get().is_some();
    // Only the CLI should reuse an attached console. Desktop may itself have
    // been launched from a terminal, but its background work is never interactive.
    if desktop || !has_console() {
        flags |= CREATE_NO_WINDOW;
    }
    if desktop {
        // GUI wrappers ignore CREATE_NO_WINDOW. Request an initially hidden
        // window too; neither setting constrains a descendant's own launches.
        command.show_window(SW_HIDE as u16);
    }
    if flags != 0 {
        command.creation_flags(flags);
    }
}

/// Configure a synchronous, non-interactive capture. When applied, the
/// console policy replaces any existing creation flags.
pub fn configure_captured_std_command(
    command: &mut std::process::Command,
) -> &mut std::process::Command {
    configure_capture(command, 0);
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
        configure_capture(command.as_std_mut(), CREATE_SUSPENDED);
        let mut child = command.kill_on_drop(true).spawn()?;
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
    use std::{
        env,
        os::windows::process::CommandExt as _,
        process::{Command, Output},
        time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::HWND,
        System::{
            Console::GetConsoleWindow,
            Threading::{
                CREATE_NEW_CONSOLE, DETACHED_PROCESS, GetStartupInfoW, STARTF_USESHOWWINDOW,
                STARTUPINFOW,
            },
        },
        UI::WindowsAndMessaging::IsWindowVisible,
    };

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

    const MODE: &str = "ZEVRIA_TEST_CAPTURED_CONSOLE_MODE";
    const TEST: &str = "windows_process::tests::captured_console_probe";
    const VERIFIED: &str = "console probe verified";

    fn reexec(mode: &str) -> Command {
        let mut command = Command::new(env::current_exe().unwrap());
        command
            .args(["--exact", TEST, "--nocapture"])
            .env(MODE, mode);
        command
    }

    fn verify(stage: &str, output: Output) {
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains(VERIFIED),
            "{stage} failed: {output:?}",
        );
    }

    fn invisible_console() -> HWND {
        assert!(has_console(), "expected an attached console");
        // SAFETY: GetConsoleWindow returns a borrowed HWND, possibly null.
        let window = unsafe { GetConsoleWindow() };
        assert!(window.is_null() || unsafe { IsWindowVisible(window) } == 0);
        window
    }

    async fn check_captures(mode: &str) {
        let output = configure_captured_std_command(&mut reexec(mode))
            .output()
            .unwrap();
        verify("sync", output);
        // Exercise Job::spawn via the same path used for RTK and credentials.
        let output =
            crate::process::bounded_output(&mut reexec(mode).into(), Duration::from_secs(10), 8192)
                .await
                .unwrap();
        verify("job", output);
    }

    #[tokio::test]
    async fn captured_console_probe() {
        match env::var(MODE).as_deref() {
            Err(env::VarError::NotPresent) => {
                let mut detached = reexec("detached");
                detached.creation_flags(DETACHED_PROCESS);
                verify("detached parent", detached.output().unwrap());
                // Give this parent a real but hidden console, independent of the test runner.
                let mut attached = reexec("attached");
                attached
                    .creation_flags(CREATE_NEW_CONSOLE)
                    .show_window(SW_HIDE as u16);
                verify("attached parent", attached.output().unwrap());
            }
            Ok(parent @ ("detached" | "attached")) => {
                if parent == "attached" {
                    assert!(!invisible_console().is_null());
                    check_captures("inherited").await;
                } else {
                    assert!(!has_console());
                    check_captures("headless").await;
                }
                // Only opt in inside the isolated parent, after checking the CLI default.
                enable_desktop_capture();
                check_captures("desktop").await;
            }
            Ok(mode @ ("headless" | "inherited" | "desktop")) => {
                assert_eq!(invisible_console().is_null(), mode != "inherited");
                let mut startup = STARTUPINFOW::default();
                // SAFETY: startup is writable for the entire call.
                unsafe { GetStartupInfoW(&mut startup) };
                let show = startup.dwFlags & STARTF_USESHOWWINDOW != 0;
                assert_eq!(show, mode == "desktop");
                if show {
                    assert_eq!(startup.wShowWindow, SW_HIDE as u16);
                }
                // Ordinary descendants inherit a console, not necessarily STARTUPINFO.
                verify("grandchild", reexec("grandchild").output().unwrap());
            }
            Ok("grandchild") => {
                invisible_console();
            }
            mode => panic!("unexpected {MODE}: {mode:?}"),
        }
        println!("{VERIFIED}");
    }
}
