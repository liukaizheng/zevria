//! Exercise the actual Git Bash -> RTK -> native process chain in isolation.
#![cfg(windows)]

use std::time::Duration;
use zevria_session_api::{CommandJobLimits, CommandJobs};
use zevria_tool_runtime::{Tool, ToolContext};
use zevria_tools::{CommandArgs, CommandStatusArgs, CommandStatusTool, CommandTool};

#[tokio::test]
async fn desktop_commands_keep_nested_consoles_invisible() {
    zevria_foundation::windows_process::enable_desktop_capture();
    zevria_foundation::shell::prepare_native().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("probe.py"),
        r#"
import ctypes, sys
window = ctypes.windll.kernel32.GetConsoleWindow
window.restype = ctypes.c_void_p
hwnd = window()
if hwnd and ctypes.windll.user32.IsWindowVisible(ctypes.c_void_p(hwnd)):
    sys.exit('visible console')
sys.stdout.write('nested-out')
sys.stderr.write('nested-err')
sys.exit(7)
"#,
    )
    .unwrap();

    let jobs = CommandJobs::new(
        CommandJobLimits {
            max_running_background: 1,
            retained_finished: 1,
            capture_bytes: 8192,
            foreground_timeout: Duration::from_secs(15),
            background_timeout: Some(Duration::from_secs(15)),
        },
        None,
    );
    let tool = CommandTool::with_jobs(dir.path().into(), jobs.clone());
    for background in [false, true] {
        let mut context = ToolContext::default();
        let args = CommandArgs {
            command: "rtk proxy python -I probe.py".into(),
            background: Some(background),
        };
        let mut output = tool.call(&mut context, args).await.unwrap();
        if background {
            let detail = context.effects.detail.unwrap();
            let args = CommandStatusArgs {
                id: Some(detail.command_job().unwrap().id.to_string()),
                wait_seconds: Some(20),
            };
            output = CommandStatusTool::new(jobs.clone())
                .call(&mut ToolContext::default(), args)
                .await
                .unwrap();
            assert!(output.contains("status: exited 7"), "{output}");
        } else {
            assert!(output.starts_with("exit_code: 7"), "{output}");
        }
        assert!(
            output.contains("<stdout>\nnested-out\n</stdout>"),
            "{output}"
        );
        assert!(
            output.contains("<stderr>\nnested-err\n</stderr>"),
            "{output}"
        );
    }
}
