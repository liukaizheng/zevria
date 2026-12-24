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
    main: PathBuf,
}

impl IsolatedCli {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("test.toml");
        Self {
            main: config,
            config: home.path().join("mcp.toml"),
            home,
            workspace: tempfile::tempdir().unwrap(),
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(self.workspace.path(), args)
    }

    fn run_in(&self, workspace: &std::path::Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_zevria"))
            .arg("mcp")
            .args(args)
            .env("HOME", self.home.path())
            .env("USERPROFILE", self.home.path())
            .env("ZEVRIA_CONFIG", &self.main)
            .env("NO_PROXY", "127.0.0.1")
            .current_dir(workspace)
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
    let partial_main = "[modes]\nplan = { model = 'incomplete' }\n";
    std::fs::write(&cli.main, partial_main).unwrap();
    let before = r#"# Keep this comment.

[example]
command = "not-a-real-mcp-program"
enabled = true # Keep this too.
env = { TOKEN = "test-private-token" }

[web]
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
    assert_eq!(std::fs::read_to_string(&cli.main).unwrap(), partial_main);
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
    let main_before = "[mcp]\nstartup_timeout_seconds = 5\n";
    let before = r#"[stdio]
command = "/bin/sh"
args = ["-c", "touch stdio-started; printf 'fixture handshake failed\\n' >&2; exit 2"]
cwd = "fixture"

[http]
url = "http://127.0.0.1:1/mcp"
bearer_token = { command = "/bin/sh", args = ["-c", "touch helper-started; printf dummy-token"] }
"#;
    let assert_not_launched = || {
        assert!(!cwd.join("stdio-started").exists());
        assert!(!cli.home.path().join("helper-started").exists());
    };
    std::fs::write(&cli.main, main_before).unwrap();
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
    std::fs::write(&cli.config, before).unwrap();
    let disabled = main_before.replace("[mcp]\n", "[mcp]\nenabled = false\n");
    std::fs::write(&cli.main, disabled).unwrap();
    for name in ["stdio", "http"] {
        let view = read_view(&cli.run(&["inspect", name, "--json"]), 0);
        assert_eq!(view["enabled"], false);
        let summary = &view["selected"]["summary"];
        assert_eq!(summary["name"], name);
        assert_eq!(summary["enabled"], true);
        assert_eq!(summary["status"]["status"], "disabled");
    }
    assert_not_launched();

    std::fs::write(&cli.main, main_before).unwrap();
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
    std::fs::write(&cli.main, "[mcp]\nstartup_timeout_seconds = 10\n").unwrap();
    std::fs::write(
        &cli.config,
        format!(
            r#"
[catalog]
url = "{url}"
plan_mode = "read_only"
disabled_tools = ["slow"]
plan_tools = ["slow"] # cannot bypass disabled_tools

[unrelated]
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

impl IsolatedCli {
    fn project(&self, contents: &str) -> PathBuf {
        let path = self.workspace.path().join(".zevria/mcp.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn list(&self) -> Value {
        read_view(&self.run(&["list", "--json"]), 0)
    }
}

#[test]
fn only_dedicated_files_are_read_and_versions_include_both_layers_not_main() {
    let cli = IsolatedCli::new();
    let empty = cli.list();
    assert!(empty["servers"].as_array().unwrap().is_empty());
    assert!(!cli.main.exists() && !cli.config.exists());
    assert!(!cli.home.path().join("models.jsonc").exists());
    std::fs::write(&cli.main, "[mcp.servers.legacy]\ncommand='never-start'").unwrap();
    let legacy = cli.run(&["list", "--json"]);
    assert!(!legacy.status.success() && legacy.stdout.is_empty());
    let legacy_stderr = String::from_utf8_lossy(&legacy.stderr);
    assert!(
        legacy_stderr.contains("mcp.toml") && !legacy_stderr.contains("never-start"),
        "{legacy_stderr}"
    );
    std::fs::write(&cli.main, "[theme]\nname = 'ocean'\n").unwrap();
    assert_eq!(cli.list(), empty);
    let global = "[docs]\ncommand='global'\nplan_mode='all'\n";
    std::fs::write(&cli.config, global).unwrap();
    let local = "# shared\n[docs]\nurl='https://example.invalid/hidden-path?q=hidden-query'\nenabled = true # keep\n";
    let project = cli.project(local);
    let first = cli.list();
    assert_eq!(row(&first, "docs")["origin"], "project");
    assert_eq!(row(&first, "docs")["replaces_global"], true);
    std::fs::write(&cli.main, "[theme]\nname = 'ember'\n").unwrap();
    assert_eq!(cli.list()["revision"], first["revision"]);
    std::fs::write(&cli.main, "[mcp]\nstartup_timeout_seconds = 15\n").unwrap();
    assert_ne!(cli.list()["revision"], first["revision"]);
    std::fs::remove_file(&cli.main).unwrap();
    assert_eq!(cli.list()["revision"], first["revision"]);
    std::fs::write(&cli.config, format!("{global}# changed")).unwrap();
    assert_ne!(cli.list()["revision"], first["revision"]);
    std::fs::write(&cli.config, global).unwrap();
    let active = cli.list();
    assert_eq!(row(&active, "docs")["origin"], "project");
    assert_eq!(row(&active, "docs")["plan_mode"], "read_only");
    assert_eq!(
        row(&active, "docs")["transport"]["redacted_url"],
        "https://example.invalid"
    );
    let colleague = IsolatedCli::new();
    let colleague_view = || {
        read_view(
            &colleague.run_in(cli.workspace.path(), &["list", "--json"]),
            0,
        )
    };
    assert_eq!(row(&colleague_view(), "docs")["origin"], "project");
    assert!(cli.run(&["disable", "docs"]).status.success());
    let edited = cli.list();
    assert_eq!(row(&edited, "docs")["enabled"], false);
    assert_eq!(row(&edited, "docs")["origin"], "project");
    assert_eq!(std::fs::read_to_string(&cli.config).unwrap(), global);
    assert_eq!(
        std::fs::read_to_string(&project).unwrap(),
        local.replace("= true", "= false")
    );
    assert_eq!(row(&colleague_view(), "docs")["enabled"], false);
    assert!(cli.run(&["disable", "docs"]).status.success());
    assert_eq!(cli.list(), edited);
    std::fs::write(&project, format!("{local}# external edit")).unwrap();
    assert_eq!(row(&cli.list(), "docs")["origin"], "project");
    assert_eq!(row(&cli.list(), "docs")["enabled"], true);
    std::fs::remove_file(project).unwrap();
    assert_eq!(row(&cli.list(), "docs")["origin"], "config");
    assert!(cli.list()["project"].is_null());
}

#[cfg(unix)]
#[test]
fn project_servers_are_workspace_scoped_lazy_and_never_follow_links() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let cli = IsolatedCli::new();
    let local = r#"[cmd]
command = "/bin/sh"
args = ["-c", "touch launched; exit 1", "secret-argument"]
env = {SECRET="secret-env"}
required = true
[web]
url = "http://127.0.0.1:1/secret-path?secret-query"
bearer_token = {command="/bin/sh",args=["-c","touch helper; printf secret-token"]}
[ctrl]
command = "hello\u001b[31m\n"
enabled = false
"#;
    let project = cli.project(local);
    let marker = cli.workspace.path().join("launched");
    let helper = project.with_file_name("helper");
    let initial = cli.list();
    assert_eq!(row(&initial, "web")["credential_helper"], true);
    assert_eq!(row(&initial, "cmd")["required"], true);
    for output in [cli.run(&["list"]), cli.run(&["list", "--json"])] {
        for bytes in [&output.stdout, &output.stderr] {
            assert!(!bytes.contains(&0x1b));
            assert!(!String::from_utf8_lossy(bytes).contains("secret-"));
        }
    }
    std::fs::write(&project, format!("{local}# changed")).unwrap();
    let updated = cli.list();
    assert_ne!(updated["revision"], initial["revision"]);
    assert_eq!(updated["servers"], initial["servers"]);
    assert!(!marker.exists() && !helper.exists());
    let subdir = cli.workspace.path().join("subdir");
    std::fs::create_dir(&subdir).unwrap();
    let subview = || read_view(&cli.run_in(&subdir, &["list", "--json"]), 0);
    assert!(subview()["project"].is_null());
    std::fs::create_dir(subdir.join(".zevria")).unwrap();
    std::fs::copy(&project, subdir.join(".zevria/mcp.toml")).unwrap();
    assert_eq!(row(&subview(), "cmd")["origin"], "project");
    std::fs::write(&cli.main, "[mcp]\nenabled=false").unwrap();
    let disabled = read_view(&cli.run(&["inspect", "cmd", "--json"]), 0);
    assert_eq!(row(&disabled, "cmd")["status"]["status"], "disabled");
    assert!(!marker.exists() && !helper.exists());
    std::fs::remove_file(&cli.main).unwrap();
    assert!(!cli.run(&["inspect", "cmd"]).status.success());
    assert!(marker.exists() && !helper.exists());
    assert!(!cli.run(&["inspect", "web"]).status.success());
    assert!(helper.exists() && !cli.home.path().join("helper").exists());
    std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o400)).unwrap();
    assert!(!cli.run(&["disable", "cmd"]).status.success());
    let outside = cli.home.path().join("outside");
    std::fs::rename(&project, &outside).unwrap();
    symlink(&outside, &project).unwrap();
    assert!(cli.list()["project"]["error"].is_string());
    assert!(!cli.run(&["disable", "cmd"]).status.success());
}

#[test]
fn invalid_global_is_fatal_and_invalid_project_is_isolated_and_redacted() {
    let cli = IsolatedCli::new();
    std::fs::write(&cli.config, "[ok]\ncommand='ok'").unwrap();
    for bad in [
        "enabled=false\n[good]\ncommand='good'",
        "[good]\ncommand='good'\n[mcp]\nenabled=false",
        "[good]\ncommand='good'\n[mcp.servers.bad]\ncommand='private-value'",
        "[good]\ncommand='good'\n[log]",
        "[good]\ncommand='good'\n[bad]\ncommand=42",
        "[good]\ncommand='good'\n[bad]\nurl='private-value'",
        "[good]\ncommand='good'\n[bad]\ncommand= 'private-value",
    ] {
        cli.project(bad);
        let view = cli.list();
        assert_eq!(view["servers"].as_array().unwrap().len(), 1);
        assert!(view["project"]["error"].is_string());
        assert!(!view.to_string().contains("private-value"));
    }
    for bad_global in [
        "[mcp]\nenabled='private-value'",
        "[bad]\nurl='private-value'",
    ] {
        std::fs::write(&cli.config, bad_global).unwrap();
        let rejected = cli.run(&["list"]);
        assert!(!rejected.status.success() && rejected.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&rejected.stderr).contains("private-value"));
    }
    std::fs::write(&cli.config, "[ok]\ncommand='ok'").unwrap();
    std::fs::write(&cli.main, "[mcp]\nenabled='private-value'").unwrap();
    let rejected = cli.run(&["list"]);
    assert!(!rejected.status.success() && rejected.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&rejected.stderr).contains("private-value"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_http_discovery_uses_edits_without_an_approval_step() {
    let cli = IsolatedCli::new();
    let fixture = http_fixture::Fixture::default();
    let (url, task) = http_fixture::server(fixture.clone(), false, true).await;
    let local = format!("[catalog]\nurl='{url}'\n");
    let path = cli.project(&local);
    assert_eq!(row(&cli.list(), "catalog")["origin"], "project");
    std::fs::write(&path, format!("{local}# edited")).unwrap();
    assert_eq!(fixture.requests.load(Ordering::Relaxed), 0);
    assert!(cli.run(&["test", "catalog"]).status.success());
    assert!(fixture.requests.load(Ordering::Relaxed) > 0);
    task.abort();
}

#[test]
fn home_workspace_reads_default_once_and_disallows_other_aliases() {
    let mut cli = IsolatedCli::new();
    let default = cli.home.path().join(".zevria");
    std::fs::create_dir(&default).unwrap();
    std::fs::write(default.join("mcp.toml"), "[home]\ncommand='fixture'").unwrap();
    cli.main = default.join("config.toml");
    let view = read_view(&cli.run_in(cli.home.path(), &["list", "--json"]), 0);
    assert_eq!(row(&view, "home")["origin"], "config");
    assert!(view["project"].is_null());
    let project = cli.project("[local]\ncommand='fixture'");
    cli.main = project.with_file_name("config.toml");
    assert!(!cli.run(&["list"]).status.success());
    cli.main = cli.config.clone();
    assert!(!cli.run(&["list"]).status.success());
    cli.main = default.join("custom.toml");
    std::fs::remove_file(&project).unwrap();
    std::fs::hard_link(default.join("mcp.toml"), &project).unwrap();
    assert!(!cli.run(&["disable", "home"]).status.success());
}

#[test]
fn legacy_approvals_are_ignored_and_never_written() {
    let cli = IsolatedCli::new();
    cli.project("[local]\ncommand='fixture'\n");
    let before = cli.list();
    let old = cli.home.path().join(".zevria/mcp-trust");
    assert!(!old.exists());
    assert!(before["project"].get("trusted").is_none());
    assert!(before["project"].get("approved_digest").is_none());
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, "not a directory").unwrap();
    assert_eq!(cli.list(), before);
    assert!(cli.run(&["disable", "local"]).status.success());
    assert_eq!(row(&cli.list(), "local")["enabled"], false);
    assert!(!cli.run(&["trust", "revision"]).status.success());
    assert!(!cli.run(&["untrust"]).status.success());
    assert_eq!(std::fs::read_to_string(old).unwrap(), "not a directory");
}
