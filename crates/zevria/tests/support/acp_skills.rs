//! Real-process coverage: binary composition, captured roots, shared offline
//! writer, engine installation, and exact ACP wire method dispatch.
use serde_json::{Value, json};
use std::{
    io::{BufRead as _, Write as _},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

pub(super) const MCP_SETUP: &str = "mcp-setup";
pub(super) const MCP_SETUP_HEADING: &str = "# Configure a Zevria MCP server";

pub(super) struct Rpc {
    child: Child,
    input: Option<ChildStdin>,
    output: mpsc::Receiver<Value>,
    next_id: u64,
    pub(super) changes: Vec<Value>,
    pub(super) notifications: Vec<Value>,
    pub(super) questions: Vec<Value>,
}
impl Rpc {
    pub(super) fn start(home: &Path, workspace: &Path) -> Self {
        Self::start_profile(home, workspace, false, None)
    }
    pub(super) fn start_worker(home: &Path, workspace: &Path, config: &Path) -> Self {
        Self::start_profile(home, workspace, true, Some(config))
    }
    fn start_profile(home: &Path, workspace: &Path, worker: bool, config: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zevria"));
        command
            .arg("--acp")
            .env("HOME", home)
            .env_remove("ZEVRIA_CONFIG");
        if worker {
            command.arg("--ensemble-worker");
        }
        if let Some(path) = config {
            command.env("ZEVRIA_CONFIG", path);
        }
        let mut child = command
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, output) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else {
                    break;
                };
                assert!(line.len() < 128 * 1024, "unbounded ACP response");
                let value = serde_json::from_str(&line).expect("JSON-RPC only on stdout");
                if sender.send(value).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input: Some(input),
            output,
            next_id: 0,
            changes: Vec::new(),
            notifications: Vec::new(),
            questions: Vec::new(),
        }
    }
    /// Crash fixtures must reap the owner before asserting that OS locks were
    /// released. Only callers' temporary workspaces are ever used by Rpc.
    pub(super) fn kill_and_reap(&mut self) {
        self.child.kill().expect("kill ACP owner");
        self.child.wait().expect("reap ACP owner");
    }
    /// Graceful EOF coverage must wait for normal runtime/lease shutdown, not
    /// rely on Drop's crash-style kill or a sleep to infer process completion.
    pub(super) fn eof_and_reap(mut self) {
        drop(self.input.take());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "ACP EOF shutdown failed: {status}");
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "ACP EOF shutdown timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    pub(super) fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        writeln!(
            self.input.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0", "id":self.next_id, "method":method, "params":params})
        )
        .unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
        loop {
            let value = self
                .output
                .recv_timeout(Duration::from_secs(10))
                .expect("ACP response timeout");
            if value["method"] == "elicitation/create" {
                assert!(
                    value["params"]["requestedSchema"]["properties"]
                        .get("decision")
                        .is_none(),
                    "worker requested implementation approval: {value}"
                );
                self.questions.push(value.clone());
                writeln!(self.input.as_mut().unwrap(), "{}", json!({"jsonrpc":"2.0", "id":value["id"], "result":{"action":"accept", "content":{"question_0":"option_0"}}})).unwrap();
                self.input.as_mut().unwrap().flush().unwrap();
                continue;
            }
            if value["method"] == "_zevria/skills/changed" {
                self.changes.push(value.clone());
            }
            if value["method"] == "session/update" {
                self.notifications.push(value.clone());
            }
            if value["id"] == self.next_id {
                return value;
            }
        }
    }
    pub(super) fn list(&mut self, session: &Value) -> Value {
        let result = self.request(
            "_zevria/skills/list",
            json!({"version":1,"sessionId":session}),
        );
        assert!(result.get("error").is_none(), "{result}");
        assert_eq!(result["result"]["version"], 1);
        assert_eq!(result["result"]["result"]["kind"], "view");
        result["result"]["result"]["view"].clone()
    }
}
impl Drop for Rpc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn candidate<'a>(view: &'a Value, name: &str, scope: &str) -> &'a Value {
    view["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == name && e["scope"] == scope)
        .unwrap_or_else(|| panic!("missing {scope} {name} in {view}"))
}

#[test]
fn actual_acp_skills_reload_is_explicit_atomic_and_isolated_from_offline_writes() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    super::write_test_config(home.path());
    let mut rpc = Rpc::start(home.path(), workspace.path());
    assert!(
        rpc.request(
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}})
        )
        .get("error")
        .is_none()
    );
    let created = rpc.request(
        "session/new",
        json!({"cwd":workspace.path(),"mcpServers":[]}),
    );
    assert!(created.get("error").is_none(), "{created}");
    let first_id = created["result"]["sessionId"].clone();
    let empty_roots = rpc.list(&first_id);
    assert_eq!(
        empty_roots["counts"],
        json!({"candidates":2,"enabled_names":2,"active":0,"diagnostics":0})
    );
    assert_eq!(empty_roots["entries"].as_array().unwrap().len(), 2);
    for name in [MCP_SETUP, "skill-creator"] {
        let builtin = candidate(&empty_roots, name, "builtin");
        assert_eq!(builtin["status"], "selected");
        assert_eq!(builtin["manifest"], Value::Null);
        assert_eq!(builtin["enabled"], true);
        assert_eq!(builtin["resources"], "body_only");
        assert_eq!(builtin["metadata"]["invocation_policy"], "model_allowed");
    }
    let creator_meta = &empty_roots["completions"][1];
    assert_eq!(creator_meta["name"], "skill-creator");
    assert_eq!(empty_roots["completions"][0]["name"], MCP_SETUP);
    let root = workspace.path().join(".zevria/skills");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("mcp-setup.md"),
        "---\ndescription: Local MCP setup conventions\n---\nPRIVATE SKILL BODY\n",
    )
    .unwrap();
    assert_eq!(
        rpc.list(&first_id)["revision"],
        empty_roots["revision"],
        "filesystem edits are not implicit reloads"
    );
    let reload = rpc.request(
        "_zevria/skills/reload",
        json!({"version":1,"sessionId":first_id,"expectedRevision":empty_roots["revision"]}),
    );
    assert_eq!(reload["result"]["version"], 1);
    assert_eq!(reload["result"]["result"]["kind"], "changed", "{reload}");
    let first = rpc.list(&first_id);
    assert_eq!(
        first["counts"],
        json!({"candidates":3,"enabled_names":2,"active":0,"diagnostics":0})
    );
    assert_eq!(first["entries"].as_array().unwrap().len(), 3);
    let winner = candidate(&first, MCP_SETUP, "project");
    assert_eq!(winner["manifest"], "mcp-setup.md");
    assert_eq!(winner["status"], "selected");
    let shadowed = candidate(&first, MCP_SETUP, "builtin");
    assert_eq!(shadowed["status"], "shadowed");
    let stale = rpc.request(
        "_zevria/skills/reload",
        json!({"version":1,"sessionId":first_id,"expectedRevision":empty_roots["revision"]}),
    );
    assert_eq!(stale["result"]["result"]["code"], "stale_revision");
    let inspected = rpc.request(
        "_zevria/skills/inspect",
        json!({"version":1,"sessionId":first_id,"name":MCP_SETUP}),
    );
    assert_eq!(inspected["result"]["version"], 1);
    let inspected = &inspected["result"]["result"]["view"];
    assert_eq!(inspected["entries"], json!([shadowed, winner]));
    assert_eq!(inspected["counts"], first["counts"]);
    assert_eq!(inspected["completions"], first["completions"]);
    for private in [
        "PRIVATE SKILL BODY",
        MCP_SETUP_HEADING,
        "# Author a Zevria skill",
    ] {
        assert!(!first.to_string().contains(private));
        assert!(!inspected.to_string().contains(private));
    }
    assert_eq!(
        first["completions"],
        json!([{"name":MCP_SETUP,"description":"Local MCP setup conventions"},creator_meta])
    );
    assert!(
        first["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e.get("binding").is_none())
    );
    let second_id = rpc.request(
        "session/new",
        json!({"cwd":workspace.path(),"mcpServers":[]}),
    )["result"]["sessionId"]
        .clone();
    assert_eq!(rpc.list(&second_id)["revision"], first["revision"]);
    let offline = Command::new(env!("CARGO_BIN_EXE_zevria"))
        .args(["skills", "disable", MCP_SETUP])
        .env("HOME", home.path())
        .env_remove("ZEVRIA_CONFIG")
        .current_dir(workspace.path())
        .output()
        .unwrap();
    assert!(
        offline.status.success(),
        "{}",
        String::from_utf8_lossy(&offline.stderr)
    );
    assert_eq!(rpc.list(&first_id)["revision"], first["revision"]);
    assert_eq!(rpc.list(&second_id)["revision"], first["revision"]);
    let reload = rpc.request(
        "_zevria/skills/reload",
        json!({"version":1,"sessionId":first_id,"expectedRevision":first["revision"]}),
    );
    assert_eq!(reload["result"]["result"]["kind"], "changed");
    let disabled = rpc.list(&first_id);
    assert_eq!(
        disabled["counts"],
        json!({"candidates":3,"enabled_names":1,"active":0,"diagnostics":0})
    );
    assert_eq!(disabled["entries"].as_array().unwrap().len(), 3);
    let disabled_winner = candidate(&disabled, MCP_SETUP, "project");
    let disabled_builtin = candidate(&disabled, MCP_SETUP, "builtin");
    assert_eq!(disabled_winner["status"], "selected");
    assert_eq!(disabled_builtin["status"], "shadowed");
    for row in [disabled_winner, disabled_builtin] {
        assert_eq!(row["enabled"], false);
        assert_eq!(row["resources"], "disabled");
    }
    assert_eq!(disabled["completions"], json!([creator_meta]));
    assert_eq!(rpc.list(&second_id), first);
    // Name-only invocations resolve against the installed context before provider I/O.
    let rejected = rpc.request(
        "_zevria/skills/invoke",
        json!({"version":1,"sessionId":first_id,"name":MCP_SETUP,"args":[]}),
    );
    assert!(rejected.get("error").is_some(), "{rejected}");
    assert!(rejected.to_string().contains("disabled"));
    let old_version = rpc.request(
        "_zevria/skills/list",
        json!({"version":3,"sessionId":first_id}),
    );
    assert_eq!(old_version["error"]["code"], -32602);
    assert!(old_version.to_string().contains("expected 1"));
    let config = home.path().join(".zevria/config.toml");
    let before = std::fs::read(&config).unwrap();
    // A fatal discovery failure cannot commit a config edit or replace the
    // installed catalog. The root path is fixed, not replaced by the request.
    let saved = workspace.path().join("saved-skills");
    std::fs::rename(&root, &saved).unwrap();
    std::fs::write(&root, "not a directory").unwrap();
    let invalidations = rpc.changes.len();
    for method in ["_zevria/skills/reload", "_zevria/skills/config/write"] {
        let mut params =
            json!({"version":1,"sessionId":first_id,"expectedRevision":disabled["revision"]});
        if method.ends_with("/write") {
            params["name"] = json!(MCP_SETUP);
            params["enabled"] = json!(true);
        }
        let failed = rpc.request(method, params);
        assert_eq!(failed["result"]["version"], 1);
        assert_eq!(failed["result"]["result"]["kind"], "error", "{failed}");
        assert_eq!(failed["result"]["result"]["code"], "update_failed");
        assert!(
            failed.to_string().contains("discovery is incomplete"),
            "{failed}"
        );
        assert_eq!(std::fs::read(&config).unwrap(), before);
        assert_eq!(
            rpc.list(&first_id),
            disabled,
            "failed preparation keeps revision, winner and enablement"
        );
        assert_eq!(rpc.changes.len(), invalidations);
    }
    // Initial discovery is deliberately non-strict, unlike both updates above.
    let fallback = rpc.request(
        "session/new",
        json!({"cwd":workspace.path(),"mcpServers":[]}),
    );
    assert!(fallback.get("error").is_none(), "{fallback}");
    let fallback_id = &fallback["result"]["sessionId"];
    let fallback_view = rpc.list(fallback_id);
    assert_eq!(fallback_view["entries"].as_array().unwrap().len(), 2);
    assert_eq!(fallback_view["counts"]["enabled_names"], 1);
    assert_eq!(fallback_view["counts"]["candidates"], 2);
    let fallback_builtin = candidate(&fallback_view, MCP_SETUP, "builtin");
    assert_eq!(fallback_builtin["status"], "selected");
    assert_eq!(fallback_builtin["enabled"], false);
    assert_eq!(fallback_view["completions"], json!([creator_meta]));
    assert!(!fallback_view["diagnostics"].as_array().unwrap().is_empty());
    assert_ne!(fallback_view["revision"], disabled["revision"]);
    rpc.request("session/close", json!({"sessionId":fallback_id}));
    std::fs::remove_file(&root).unwrap();
    std::fs::rename(saved, &root).unwrap();
    let unchanged = rpc.request(
        "_zevria/skills/reload",
        json!({"version":1,"sessionId":first_id,"expectedRevision":disabled["revision"]}),
    );
    assert_eq!(unchanged["result"]["result"]["unchanged"], true);
    let override_error = rpc.request("_zevria/skills/reload", json!({"version":1,"sessionId":first_id,"expectedRevision":disabled["revision"],"workspace":"/tmp"}));
    assert_eq!(override_error["error"]["code"], -32602);
    assert_eq!(
        rpc.changes.len(),
        2,
        "no invalidation for failed or unchanged updates"
    );
    assert!(rpc.changes.iter().all(
        |notice| notice["params"]["sessionId"] == first_id && notice["params"]["version"] == 1
    ));
    rpc.request("session/close", json!({"sessionId":first_id}));
    rpc.request("session/close", json!({"sessionId":second_id}));
}
