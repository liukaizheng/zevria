//! Real-process strict restoration, replay distinction, leases and removed CLI.
//! The shared harness insists every stdout line is JSON-RPC.
use super::acp_skills::Rpc;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};
use zevria_foundation::ModelProfileRef;
use zevria_foundation::SessionMode;
use zevria_model::models::{ModelSelection, SessionModels};
use zevria_transcript::transcript;
use zevria_transcript::transcript::TranscriptItem;
use zevria_transcript::transcript::TranscriptWriter;

fn removed_recovery(home: &Path, workspace: &Path, id: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zevria"))
        .args([
            "sessions",
            "recover-models",
            id,
            "--build",
            "test",
            "test-model",
            "--plan",
            "test",
            "test-model",
        ])
        .env("HOME", home)
        .env_remove("ZEVRIA_CONFIG")
        .current_dir(workspace)
        .output()
        .unwrap()
}

#[test]
fn real_acp_pending_mode_only_selection_stays_unsaved_and_historical_modes_resume() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    // No provider is reachable: mode selection and restoration must not generate.
    super::write_test_config(home.path());
    let config_path = home.path().join(".zevria/config.toml");
    let config_before = std::fs::read(&config_path).unwrap();
    let mut rpc = Rpc::start(home.path(), workspace.path());
    let initialized = rpc.request(
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    );
    assert!(initialized.get("error").is_none(), "{initialized}");
    for (mode_id, selected_mode) in [("build", SessionMode::Build), ("plan", SessionMode::Plan)] {
        let created = rpc.request(
            "session/new",
            json!({"cwd":workspace.path(),"mcpServers":[]}),
        );
        assert!(created.get("error").is_none(), "{created}");
        assert_eq!(created["result"]["modes"]["currentModeId"], "build");
        assert_eq!(
            created["result"]["modes"]["availableModes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(
            !created["result"]["modes"]["availableModes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|mode| mode["id"] == "orchestrate")
        );
        let id = created["result"]["sessionId"].as_str().unwrap().to_string();
        let path = transcript::sessions_dir(workspace.path()).join(format!("{id}.jsonl"));
        let selected = rpc.request("session/set_mode", json!({"sessionId":id,"modeId":mode_id}));
        assert!(selected.get("error").is_none(), "{selected}");
        assert!(
            !path.exists(),
            "live mode-only sessions must not create a transcript"
        );
        assert!(
            transcript::list_sessions(path.parent().unwrap())
                .unwrap()
                .iter()
                .all(|summary| summary.id != id)
        );
        let closed = rpc.request("session/close", json!({"sessionId":id}));
        assert!(closed.get("error").is_none(), "{closed}");
        assert!(!path.exists());
        for method in ["session/load", "session/resume"] {
            let missing = rpc.request(
                method,
                json!({"sessionId":id,"cwd":workspace.path(),"mcpServers":[]}),
            );
            assert!(
                missing.get("error").is_some(),
                "unused IDs are not reopenable: {missing}"
            );
        }
        // Historical mode-only files remain discoverable and byte-preserved.
        let selection = zevria_model::models::ModelSelection::new(
            ModelProfileRef::new("test", "test-model"),
            zevria_foundation::ReasoningLevel::Medium,
        );
        let items = vec![
            TranscriptItem::SessionModels(Box::new(
                SessionModels::new(selection.clone(), selection).unwrap(),
            )),
            TranscriptItem::SessionMode(selected_mode),
        ];
        let mut writer = TranscriptWriter::create_with_id(path.parent().unwrap(), &id).unwrap();
        writer.rewrite(&items).unwrap();
        drop(writer);
        let persisted = std::fs::read(&path).unwrap();
        assert!(!transcript::is_abandoned_root(&path));
        assert!(
            transcript::list_sessions(&transcript::sessions_dir(workspace.path()))
                .unwrap()
                .iter()
                .any(|summary| summary.id == id)
        );
        for method in ["session/load", "session/resume"] {
            let restored = rpc.request(
                method,
                json!({"sessionId":id,"cwd":workspace.path(),"mcpServers":[]}),
            );
            assert!(restored.get("error").is_none(), "{restored}");
            assert_eq!(restored["result"]["modes"]["currentModeId"], mode_id);
            let closed = rpc.request("session/close", json!({"sessionId":id}));
            assert!(closed.get("error").is_none(), "{closed}");
            assert_eq!(std::fs::read(&path).unwrap(), persisted);
        }
    }
    assert_eq!(std::fs::read(config_path).unwrap(), config_before);
}

fn session_directory(workspace: &Path, worker: bool) -> PathBuf {
    workspace.join(if worker {
        ".zevria/ensemble-sessions"
    } else {
        ".zevria/sessions"
    })
}

fn start_initialized(home: &Path, workspace: &Path, worker: bool) -> Rpc {
    let mut rpc = if worker {
        Rpc::start_worker(home, workspace, &home.join(".zevria/config.toml"))
    } else {
        Rpc::start(home, workspace)
    };
    let initialized = rpc.request(
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    );
    assert!(initialized.get("error").is_none(), "{initialized}");
    rpc
}

fn list_session_ids(rpc: &mut Rpc, workspace: &Path) -> Vec<String> {
    let listed = rpc.request("session/list", json!({"cwd":workspace}));
    assert!(listed.get("error").is_none(), "{listed}");
    listed["result"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["sessionId"].as_str().unwrap().to_owned())
        .collect()
}

fn write_saved_session(directory: &Path, id: &str, prompt: &str) -> PathBuf {
    let selection = ModelSelection::new(
        ModelProfileRef::new("test", "test-model"),
        zevria_foundation::ReasoningLevel::Medium,
    );
    let mut writer = TranscriptWriter::create_with_id(directory, id).unwrap();
    writer
        .rewrite(&[
            TranscriptItem::SessionModels(Box::new(
                SessionModels::new(selection.clone(), selection).unwrap(),
            )),
            TranscriptItem::Message(zevria_foundation::message::Message::user(prompt)),
            TranscriptItem::Message(zevria_foundation::message::Message::assistant(
                "durable reply",
            )),
        ])
        .unwrap();
    writer.path().to_path_buf()
}

#[test]
fn real_acp_unused_root_and_worker_sessions_stay_unsaved_through_eof() {
    for worker in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        super::write_test_config(home.path());
        let directory = session_directory(workspace.path(), worker);
        let mut rpc = start_initialized(home.path(), workspace.path(), worker);
        let mut paths = Vec::new();
        for _ in 0..3 {
            let created = rpc.request(
                "session/new",
                json!({"cwd":workspace.path(),"mcpServers":[]}),
            );
            assert!(created.get("error").is_none(), "{created}");
            let id = created["result"]["sessionId"].as_str().unwrap();
            let path = directory.join(format!("{id}.jsonl"));
            assert!(!path.exists());
            assert!(path.with_extension("jsonl.lock").is_file());
            assert!(list_session_ids(&mut rpc, workspace.path()).is_empty());
            paths.push(path);
        }
        rpc.eof_and_reap();
        for path in paths {
            assert!(!path.exists());
            assert!(!path.with_extension("jsonl.lock").exists());
        }
        assert!(directory.join(".leases.lock").is_file());
        assert!(!workspace.path().join(".zevria/windows").exists());
    }
}

#[test]
fn real_acp_crash_sidecars_are_reclaimed_on_next_startup_and_history_resumes() {
    for worker in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        super::write_test_config(home.path());
        let directory = session_directory(workspace.path(), worker);
        let path = write_saved_session(&directory, "crashed", "saved before crash");
        let original = std::fs::read(&path).unwrap();
        let sidecar = path.with_extension("jsonl.lock");
        let start = || start_initialized(home.path(), workspace.path(), worker);
        let params = || json!({"sessionId":"crashed", "cwd":workspace.path(), "mcpServers":[]});
        let mut owner = start();
        let loaded = owner.request("session/load", params());
        assert!(loaded.get("error").is_none(), "{loaded}");
        assert!(sidecar.exists());
        let mut successor = start();
        let held = successor.request("session/load", params());
        assert!(
            held.get("error").is_some() && held.to_string().contains("held by another"),
            "{held}"
        );
        assert!(
            sidecar.exists(),
            "a failed contender cannot remove the owner"
        );
        // JSON-RPC responses above are IPC barriers proving ownership. Reaping
        // below proves process exit; no sleep is used to guess lock release.
        owner.kill_and_reap();
        assert!(
            sidecar.exists(),
            "crashes leave the on-disk identity behind"
        );
        let fresh = successor.request(
            "session/new",
            json!({"cwd":workspace.path(), "mcpServers":[]}),
        );
        assert!(fresh.get("error").is_none(), "{fresh}");
        assert!(
            !sidecar.exists(),
            "another session's startup sweeps the crashed owner"
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(
            list_session_ids(&mut successor, workspace.path()),
            ["crashed"]
        );
        let resumed = successor.request("session/resume", params());
        assert!(resumed.get("error").is_none(), "{resumed}");
        assert!(sidecar.exists());
        for id in [json!("crashed"), fresh["result"]["sessionId"].clone()] {
            let closed = successor.request("session/close", json!({"sessionId":id}));
            assert!(closed.get("error").is_none(), "{closed}");
            assert!(
                !directory
                    .join(format!("{}.jsonl.lock", id.as_str().unwrap()))
                    .exists()
            );
        }
        assert!(
            !directory
                .join(format!(
                    "{}.jsonl",
                    fresh["result"]["sessionId"].as_str().unwrap()
                ))
                .exists(),
            "new unused roots and workers never materialize a transcript"
        );
        for method in ["session/resume", "session/load"] {
            let missing = successor.request(method, json!({"sessionId":fresh["result"]["sessionId"],"cwd":workspace.path(),"mcpServers":[]}));
            assert!(
                missing.get("error").is_some(),
                "an allocated but never-prompted ID must stay missing: {missing}"
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(directory.join(".leases.lock").is_file());
        successor.eof_and_reap();
        assert!(!workspace.path().join(".zevria/windows").exists());
    }
}

#[test]
fn real_acp_never_falls_back_to_legacy_windows_history() {
    for worker in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        super::write_test_config(home.path());
        let directory = session_directory(workspace.path(), worker);
        let legacy = workspace
            .path()
            .join(".zevria/windows")
            .join(directory.file_name().unwrap());
        let path = write_saved_session(&legacy, "windows-only", "saved under the old layout");
        let original = std::fs::read(&path).unwrap();
        let sidecar = path.with_extension("jsonl.lock");
        std::fs::write(&sidecar, b"").unwrap();

        let mut rpc = start_initialized(home.path(), workspace.path(), worker);
        // There is no unified history to mask a fallback to the old location.
        assert!(list_session_ids(&mut rpc, workspace.path()).is_empty());
        for method in ["session/load", "session/resume"] {
            let missing = rpc.request(
                method,
                json!({"sessionId":"windows-only","cwd":workspace.path(),"mcpServers":[]}),
            );
            assert!(
                missing["error"]
                    .to_string()
                    .contains("no persisted session matches ID"),
                "{missing}"
            );
        }
        assert!(!directory.exists());

        let created = rpc.request(
            "session/new",
            json!({"cwd":workspace.path(),"mcpServers":[]}),
        );
        assert!(created.get("error").is_none(), "{created}");
        rpc.eof_and_reap();
        assert!(directory.join(".leases.lock").is_file());
        assert_eq!(std::fs::read(path).unwrap(), original);
        assert_eq!(std::fs::read(sidecar).unwrap(), b"");
        assert!(!legacy.join(".leases.lock").exists());
    }
}

#[test]
fn real_acp_load_replays_resume_does_not_and_unsupported_roots_fail() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    super::write_test_config(home.path());
    let config_path = home.path().join(".zevria/config.toml");
    let config_before = std::fs::read(&config_path).unwrap();
    let mut writer =
        TranscriptWriter::create_with_id(&transcript::sessions_dir(workspace.path()), "saved")
            .unwrap();
    let selections = SessionModels::new(
        zevria_model::models::ModelSelection::new(
            ModelProfileRef::new("test", "test-model"),
            zevria_foundation::ReasoningLevel::Medium,
        ),
        zevria_model::models::ModelSelection::new(
            ModelProfileRef::new("test", "test-model"),
            zevria_foundation::ReasoningLevel::Medium,
        ),
    )
    .unwrap();
    writer
        .rewrite(&[
            TranscriptItem::SessionModels(Box::new(selections)),
            TranscriptItem::Message(zevria_foundation::message::Message::user("durable user")),
            TranscriptItem::Message(zevria_foundation::message::Message::assistant(
                "durable assistant",
            )),
        ])
        .unwrap();
    let path = writer.path().to_path_buf();
    drop(writer);
    let original = std::fs::read(&path).unwrap();
    let mut rpc = Rpc::start(home.path(), workspace.path());
    assert!(
        rpc.request(
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}})
        )
        .get("error")
        .is_none()
    );
    let params = || json!({"sessionId":"saved", "cwd":workspace.path(), "mcpServers":[]});
    let loaded = rpc.request("session/load", params());
    assert!(loaded.get("error").is_none(), "{loaded}");
    let replay = serde_json::to_string(&rpc.notifications).unwrap();
    assert!(replay.contains("durable user") && replay.contains("durable assistant"));
    assert!(
        !replay.contains("zevria_session_models")
            && !replay.contains("zevria_instruction_prefix")
            && !replay.contains("test-model")
    );
    let rejected = removed_recovery(home.path(), workspace.path(), "saved");
    assert!(!rejected.status.success());
    assert!(rejected.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("unknown"));
    let mut competing = Rpc::start(home.path(), workspace.path());
    competing.request(
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    );
    let held = competing.request("session/load", params());
    assert!(held.get("error").is_some(), "{held}");
    assert!(held.to_string().contains("held by another"));
    assert!(path.with_extension("jsonl.lock").exists());
    assert!(
        rpc.request("session/close", json!({"sessionId":"saved"}))
            .get("error")
            .is_none()
    );
    assert!(!path.with_extension("jsonl.lock").exists());
    rpc.notifications.clear();
    let resumed = rpc.request("session/resume", params());
    assert!(resumed.get("error").is_none(), "{resumed}");
    let replay = serde_json::to_string(&rpc.notifications).unwrap();
    assert!(!replay.contains("durable user") && !replay.contains("durable assistant"));
    assert!(
        rpc.request("session/close", json!({"sessionId":"saved"}))
            .get("error")
            .is_none()
    );
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(!path.with_extension("jsonl.lock").exists());

    let legacy =
        TranscriptWriter::create_with_id(&transcript::sessions_dir(workspace.path()), "legacy")
            .unwrap();
    let path = legacy.path().to_path_buf();
    drop(legacy);
    let original = b"{ \"error\" : \"legacy formatting, no final newline\" }";
    std::fs::write(&path, original).unwrap();
    for method in ["session/load", "session/resume"] {
        let failed = rpc.request(
            method,
            json!({"sessionId":"legacy", "cwd":workspace.path(), "mcpServers":[]}),
        );
        assert!(failed.get("error").is_some(), "{failed}");
        assert!(
            failed
                .to_string()
                .contains("resolve the reported history issue"),
            "{failed}"
        );
        assert!(!failed.to_string().contains("fresh session"), "{failed}");
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!path.with_extension("jsonl.lock").exists());
    }
    let rejected = removed_recovery(home.path(), workspace.path(), "legacy");
    assert!(!rejected.status.success());
    assert!(!path.with_extension("jsonl.pre-session-models-v1").exists());
    assert!(!path.with_extension("jsonl.pre-v3").exists());
    assert_eq!(std::fs::read(&config_path).unwrap(), config_before);
    assert_eq!(std::fs::read(&path).unwrap(), original);
}
