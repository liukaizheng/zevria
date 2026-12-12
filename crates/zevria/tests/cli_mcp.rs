#[path = "../../mcp/tests/support/http_fixture.rs"]
mod http_fixture;

use serde_json::{Value, json};
use std::{
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::Ordering,
};

struct IsolatedCli {
    home: tempfile::TempDir,
    workspace: tempfile::TempDir,
    config: PathBuf,
}

impl IsolatedCli {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("test.toml");
        Self {
            home,
            workspace: tempfile::tempdir().unwrap(),
            config,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_zevria"))
            .arg("mcp")
            .args(args)
            .env("HOME", self.home.path())
            .env("USERPROFILE", self.home.path())
            .env("ZEVRIA_CONFIG", &self.config)
            .env("NO_PROXY", "127.0.0.1")
            .current_dir(self.workspace.path())
            .output()
            .unwrap()
    }
}

fn read_view(output: &Output, code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn row<'a>(view: &'a Value, name: &str) -> &'a Value {
    view["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap()
}

#[test]
fn mcp_cli_needs_no_provider_configuration_and_preserves_comments() {
    let cli = IsolatedCli::new();
    let path = &cli.config;
    let before = r#"# Keep this comment and the unrelated settings.
[log]

[mcp.servers.example]
command = "not-a-real-mcp-program"
enabled = true # Keep this too.
env = { TOKEN = "test-private-token" }

[mcp.servers.web]
url = "https://example.invalid/mcp?token=private-query"
headers = { X-Private = "test-private-header" }
enabled = false
"#;
    std::fs::write(path, before).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let output = cli.run(&["list", "--json"]);
    let view = read_view(&output, 0);
    assert_eq!(view["servers"].as_array().unwrap().len(), 2);
    assert_eq!(view["enabled"], true);
    let example = row(&view, "example");
    assert_eq!(example["enabled"], true);
    assert_eq!(example["status"]["status"], "disconnected");
    assert_eq!(example["transport"]["transport"], "stdio");
    assert_eq!(example["plan_mode"], "read_only");
    let web = row(&view, "web");
    assert_eq!(web["enabled"], false);
    assert_eq!(web["status"]["status"], "disabled");
    assert_eq!(web["transport"]["transport"], "http");
    for secret in ["test-private-token", "private-query", "test-private-header"] {
        assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
    }
    assert!(cli.run(&["disable", "example"]).status.success());
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        before.replace("enabled = true #", "enabled = false #")
    );
    let view = read_view(&cli.run(&["inspect", "example", "--json"]), 0);
    assert_eq!(view["selected"]["summary"]["status"]["status"], "disabled");
    assert!(cli.run(&["enable", "example"]).status.success());
    assert_eq!(std::fs::read_to_string(path).unwrap(), before);
    for subcommand in ["inspect", "test"] {
        let view = read_view(&cli.run(&[subcommand, "example", "--json"]), 1);
        assert_eq!(view["servers"].as_array().unwrap().len(), 1);
        let status = &row(&view, "example")["status"];
        assert_eq!(status["status"], "failed");
        assert!(!status["error"].as_str().unwrap().is_empty());
        if subcommand == "inspect" {
            assert_eq!(view["selected"]["summary"]["name"], "example");
            assert_eq!(view["selected"]["summary"]["status"], *status);
        }
    }
    assert!(!cli.home.path().join("models.jsonc").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[cfg(unix)]
#[test]
fn offline_and_disabled_inspection_do_not_launch_a_server_or_helper() {
    let cli = IsolatedCli::new();
    let cwd = cli.workspace.path().join("fixture");
    std::fs::create_dir(&cwd).unwrap();
    let before = r#"[mcp]
startup_timeout_seconds = 5

[mcp.servers.stdio]
command = "/bin/sh"
args = ["-c", "touch stdio-started; printf 'fixture handshake failed\\n' >&2; exit 2"]
cwd = "fixture"

[mcp.servers.http]
url = "http://127.0.0.1:1/mcp"
bearer_token = { command = "/bin/sh", args = ["-c", "touch helper-started; printf dummy-token"] }
"#;
    let assert_not_launched = || {
        assert!(!cwd.join("stdio-started").exists());
        assert!(!cli.home.path().join("helper-started").exists());
    };
    std::fs::write(&cli.config, before).unwrap();
    let offline = read_view(&cli.run(&["list", "--json"]), 0);
    assert_eq!(offline["enabled"], true);
    assert_eq!(offline["selected"], Value::Null);
    for name in ["stdio", "http"] {
        assert_eq!(row(&offline, name)["status"]["status"], "disconnected");
    }
    assert_not_launched();

    for name in ["stdio", "http"] {
        assert!(cli.run(&["disable", name]).status.success());
        let view = read_view(&cli.run(&["inspect", name, "--json"]), 0);
        assert_eq!(view["enabled"], true);
        assert_eq!(view["selected"]["summary"]["name"], name);
        assert_eq!(view["selected"]["summary"]["status"]["status"], "disabled");
    }
    assert_not_launched();
    let disabled = before.replace("[mcp]\n", "[mcp]\nenabled = false\n");
    std::fs::write(&cli.config, disabled).unwrap();
    for name in ["stdio", "http"] {
        let view = read_view(&cli.run(&["inspect", name, "--json"]), 0);
        assert_eq!(view["enabled"], false);
        let summary = &view["selected"]["summary"];
        assert_eq!(summary["name"], name);
        assert_eq!(summary["enabled"], true);
        assert_eq!(summary["status"]["status"], "disabled");
    }
    assert_not_launched();

    std::fs::write(&cli.config, format!("{before}plan_mode = 'invalid'\n")).unwrap();
    let invalid = cli.run(&["list", "--json"]);
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    assert_not_launched();

    std::fs::write(&cli.config, before).unwrap();
    let failure = read_view(&cli.run(&["inspect", "stdio", "--json"]), 1);
    let status = &row(&failure, "stdio")["status"];
    assert_eq!(status["status"], "failed");
    assert_eq!(failure["selected"]["summary"]["status"], *status);
    assert!(!status["error"].as_str().unwrap().is_empty());
    assert!(
        status["stderr_tail"]
            .as_str()
            .unwrap()
            .contains("fixture handshake failed")
    );
    assert!(cwd.join("stdio-started").exists());
    assert!(!cli.home.path().join("helper-started").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn named_cli_discovery_only_contacts_the_target_and_reports_tool_policy() {
    use http_fixture::{Fixture, server};
    let cli = IsolatedCli::new();
    let fixture = Fixture::default();
    let unrelated = Fixture::default();
    let (url, task) = server(fixture.clone(), false, true).await;
    let (other_url, other_task) = server(unrelated.clone(), false, true).await;
    std::fs::write(
        &cli.config,
        format!(
            r#"
[mcp]
startup_timeout_seconds = 10

[mcp.servers.catalog]
url = "{url}"
plan_mode = "read_only"
disabled_tools = ["slow"]
plan_tools = ["slow"] # cannot bypass disabled_tools

[mcp.servers.unrelated]
url = "{other_url}"
"#
        ),
    )
    .unwrap();
    let offline = read_view(&cli.run(&["list", "--json"]), 0);
    assert_eq!(offline["servers"].as_array().unwrap().len(), 2);
    assert_eq!(fixture.requests.load(Ordering::Relaxed), 0);
    assert_eq!(unrelated.requests.load(Ordering::Relaxed), 0);
    let inspected = read_view(&cli.run(&["inspect", "catalog", "--json"]), 0);
    assert_eq!(inspected["servers"].as_array().unwrap().len(), 1);
    let detail = &inspected["selected"];
    let summary = &detail["summary"];
    assert_eq!(summary["name"], "catalog");
    assert_eq!(summary["status"]["status"], "connected");
    assert_eq!(summary["transport"]["transport"], "http");
    assert_eq!(summary["plan_mode"], "read_only");
    let tools = detail["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    let allowed = |field: &str| {
        tools
            .iter()
            .filter(|tool| tool[field] == true)
            .map(|tool| &tool["name"])
            .collect::<Vec<_>>()
    };
    assert_eq!(json!(allowed("enabled")), json!(["fail", "read"]));
    assert_eq!(json!(allowed("plan_allowed")), json!(["read"]));
    for capability in ["resources", "templates", "prompts"] {
        assert_eq!(detail[capability].as_array().unwrap().len(), 1);
    }
    assert!(fixture.requests.load(Ordering::Relaxed) > 0);
    assert_eq!(unrelated.requests.load(Ordering::Relaxed), 0);
    let tested = read_view(&cli.run(&["test", "catalog", "--json"]), 0);
    assert_eq!(tested["selected"], Value::Null);
    assert_eq!(tested["servers"].as_array().unwrap().len(), 1);
    assert_eq!(row(&tested, "catalog")["status"]["status"], "connected");
    assert_eq!(unrelated.requests.load(Ordering::Relaxed), 0);
    task.abort();
    other_task.abort();
}
