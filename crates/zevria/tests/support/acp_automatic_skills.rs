//! The real CLI/ACP composition uses the same core disclosure as ordinary TUI
//! turns. All provider I/O is scripted on loopback; no Git actions are executed.
use super::{
    acp_skills::{Rpc, candidate},
    acp_worker::{CREATOR_MODEL, CREATOR_REPLY, ResponsesFixture, message, result_text},
};
use serde_json::{Value, json};
use std::path::Path;
use zevria_instructions::{
    DirectivePayload,
    skill::{BUILTIN_SKILL_DOCUMENTS, SkillApplication},
};
use zevria_transcript::transcript::{self, TranscriptItem};

const CREATOR: &str = "skill-creator";
const CREATOR_HEADING: &str = "# Author a Zevria skill";
const OVERRIDE_BODY: &str = "LOCAL_CREATOR_OVERRIDE_BODY";
const OVERRIDE_DESCRIPTION: &str = "Apply the project-specific skill authoring conventions";
const OVERRIDE_MANIFEST: &str = "skill-creator/SKILL.md";

fn creator_body() -> &'static str {
    let (_, source) = BUILTIN_SKILL_DOCUMENTS
        .iter()
        .find(|(name, _)| *name == CREATOR)
        .unwrap();
    source.split_once("\n---\n").unwrap().1.trim()
}

fn success(response: Value) -> Value {
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}
fn prompt(rpc: &mut Rpc, session: &Value, text: &str) {
    success(rpc.request(
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":text}]}),
    ));
}
fn configure(home: &Path, fixture: &ResponsesFixture, model: &str) {
    super::write_test_config(home);
    let config = home.join(".zevria/config.toml");
    let models_path = zevria_foundation::config::models_path_for(&config);
    std::fs::write(
        &config,
        std::fs::read_to_string(&config)
            .unwrap()
            .replace("test-model", model),
    )
    .unwrap();
    let source = std::fs::read_to_string(&models_path)
        .unwrap()
        .replace("http://127.0.0.1:1/v1/responses", &fixture.url)
        .replace("test-model", model);
    let mut models: Value = serde_json::from_str(&source).unwrap();
    models["providers"]["test"]["input_token_count"] = json!({"enabled": false});
    std::fs::write(&models_path, serde_json::to_string_pretty(&models).unwrap()).unwrap();
}
fn effective_catalog(request: &Value) -> Value {
    let instructions = request["instructions"].as_str().unwrap();
    assert!(instructions.contains("## Eligible skills"));
    serde_json::from_str(instructions.lines().last().unwrap()).unwrap()
}

fn initialize(rpc: &mut Rpc) {
    success(rpc.request(
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    ));
}
fn open_session(rpc: &mut Rpc, workspace: &Path) -> Value {
    success(rpc.request("session/new", json!({"cwd":workspace,"mcpServers":[]})))["sessionId"]
        .clone()
}
fn close_session(rpc: &mut Rpc, id: &Value) {
    success(rpc.request("session/close", json!({"sessionId":id})));
}
fn creator_view(rpc: &mut Rpc, id: &Value) -> Value {
    let view = rpc.list(id);
    assert_no_bodies(&view.to_string());
    view
}
fn assert_no_bodies(serialized: &str) {
    assert!(!serialized.contains(CREATOR_HEADING));
    assert!(!serialized.contains(OVERRIDE_BODY));
}
fn update(rpc: &mut Rpc, method: &str, params: Value) {
    let result = success(rpc.request(method, params));
    assert_eq!(result["result"]["kind"], "changed", "{result}");
    assert_eq!(result["result"]["unchanged"], false);
    assert_no_bodies(&result.to_string());
}
fn reload(rpc: &mut Rpc, id: &Value, view: &Value) {
    update(
        rpc,
        "_zevria/skills/reload",
        json!({"version":1,"sessionId":id,"expectedRevision":view["revision"]}),
    );
}
fn set_creator(rpc: &mut Rpc, id: &Value, view: &Value, enabled: bool) {
    update(
        rpc,
        "_zevria/skills/config/write",
        json!({"version":1,"sessionId":id,"expectedRevision":view["revision"],"name":CREATOR,"enabled":enabled}),
    );
}
fn invoke(rpc: &mut Rpc, id: &Value) -> Value {
    rpc.request("_zevria/skills/invoke", json!({"version":1,"sessionId":id,"name":CREATOR,"args":[{"type":"text","text":"Author a durable workflow"}]}))
}
fn history(workspace: &Path, id: &Value) -> Vec<TranscriptItem> {
    transcript::load(
        &transcript::sessions_dir(workspace).join(format!("{}.jsonl", id.as_str().unwrap())),
    )
    .unwrap()
}
fn assert_installed_override(view: &Value) {
    assert_eq!(view["entries"].as_array().unwrap().len(), 2);
    assert_eq!(view["counts"]["candidates"], 2);
    let selected = candidate(view, CREATOR, "project");
    assert_eq!(selected["status"], "selected");
    assert_eq!(selected["manifest"], OVERRIDE_MANIFEST);
    assert_eq!(selected["metadata"]["description"], OVERRIDE_DESCRIPTION);
    let shadowed = candidate(view, CREATOR, "builtin");
    assert_eq!(shadowed["status"], "shadowed");
    assert_eq!(shadowed["manifest"], Value::Null);
}

#[test]
fn actual_builtin_lifecycle_preserves_prefix_and_pins_across_override_disable_and_resume() {
    let fixture = ResponsesFixture::start();
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let cwd = workspace.path();
    configure(home.path(), &fixture, CREATOR_MODEL);
    let skill_root = cwd.join(".zevria/skills");
    let start = || {
        let mut rpc = Rpc::start(home.path(), cwd);
        initialize(&mut rpc);
        rpc
    };
    let mut rpc = start();
    let original = open_session(&mut rpc, cwd);
    assert!(!skill_root.exists() && !home.path().join(".zevria/skills").exists());
    let initial = creator_view(&mut rpc, &original);
    assert_eq!(
        initial["counts"],
        json!({"candidates":1,"enabled_names":1,"active":0,"diagnostics":0})
    );
    assert_eq!(initial["entries"].as_array().unwrap().len(), 1);
    let builtin = candidate(&initial, CREATOR, "builtin");
    assert_eq!(builtin["status"], "selected");
    assert_eq!(builtin["manifest"], Value::Null);
    assert_eq!(builtin["resources"], "body_only");
    assert_eq!(builtin["enabled"], true);
    assert_eq!(builtin["pinned"], false);
    let builtin_catalog =
        json!([{"name":CREATOR,"description":builtin["metadata"]["description"]}]);

    prompt(
        &mut rpc,
        &original,
        "Make a reusable review workflow for future Zevria sessions",
    ); // 0, 1: activate
    let activated = creator_view(&mut rpc, &original);
    let pinned = candidate(&activated, CREATOR, "builtin");
    assert_eq!(activated["revision"], initial["revision"]);
    assert_eq!(activated["counts"]["active"], 1);
    assert_eq!(pinned["pinned"], true);
    assert_eq!(pinned["digest"], builtin["digest"]);
    prompt(&mut rpc, &original, "Refine the reusable workflow"); // 2, 3: reapply
    close_session(&mut rpc, &original);
    assert_no_bodies(&json!([rpc.notifications, rpc.changes]).to_string());
    rpc.eof_and_reap();
    let committed = history(cwd, &original);
    let pins = transcript::replay_active_skills(&committed).unwrap();
    assert_eq!(pins.len(), 1);
    let pin = pins.snapshots().next().unwrap();
    assert_eq!(pin.name().as_str(), CREATOR);
    assert_eq!(pin.body(), creator_body());
    assert!(pin.provenance().is_none());
    assert_eq!(builtin["digest"], pin.digest().to_string());
    let enables = committed.iter().filter_map(|item| match item {
        TranscriptItem::Directive(d) if matches!(&d.payload, DirectivePayload::SkillBody { name, .. } if name.as_str() == CREATOR) => Some(d.as_ref()),
        _ => None,
    }).collect::<Vec<_>>();
    assert_eq!(
        enables,
        [&zevria_instructions::DirectiveContent::skill(pin)]
    );
    let applications = committed
        .iter()
        .flat_map(|item| match item {
            TranscriptItem::ToolResults {
                skill_applications, ..
            } => skill_applications.as_slice(),
            _ => &[],
        })
        .map(|call| &call.application)
        .collect::<Vec<_>>();
    assert_eq!(
        applications,
        [
            &SkillApplication::Activate(pin.clone()),
            &SkillApplication::Reapply(pin.name().clone())
        ]
    );
    assert_eq!(fixture.requests.lock().unwrap().len(), 4);

    let mut rpc = start();
    success(rpc.request(
        "session/resume",
        json!({"sessionId":original,"cwd":cwd,"mcpServers":[]}),
    ));
    assert_eq!(
        fixture.requests.lock().unwrap().len(),
        4,
        "restoration does not call the provider"
    );
    assert_eq!(creator_view(&mut rpc, &original), activated);
    prompt(&mut rpc, &original, "Continue our discussion"); // 4: unchanged resume

    let package = skill_root.join("skill-creator");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("SKILL.md"),
        format!(
            "---\nname: {CREATOR}\ndescription: {OVERRIDE_DESCRIPTION}\n---\n{OVERRIDE_BODY}\n"
        ),
    )
    .unwrap();
    assert_eq!(creator_view(&mut rpc, &original), activated);
    reload(&mut rpc, &original, &activated);
    let reloaded = creator_view(&mut rpc, &original);
    assert_installed_override(&reloaded);
    assert_ne!(reloaded["revision"], initial["revision"]);
    let shadowed = candidate(&reloaded, CREATOR, "builtin");
    assert_eq!(shadowed["pinned"], true);
    assert_eq!(shadowed["digest"], builtin["digest"]);
    assert_eq!(shadowed["resources"], "body_only");
    assert_eq!(
        reloaded["completions"], initial["completions"],
        "explicit completion still describes the pin"
    );
    prompt(
        &mut rpc,
        &original,
        "Update our reusable skill workflow again",
    ); // 5, 6: changed catalog + reapply original

    let project = open_session(&mut rpc, cwd);
    let fresh = creator_view(&mut rpc, &project);
    assert_installed_override(&fresh);
    assert_eq!(fresh["counts"]["active"], 0);
    assert_eq!(
        fresh["completions"],
        json!([{"name":CREATOR,"description":OVERRIDE_DESCRIPTION}])
    );
    assert_eq!(success(invoke(&mut rpc, &project))["version"], 1); // 7: explicit override
    let project_pin = creator_view(&mut rpc, &project);
    let project_row = candidate(&project_pin, CREATOR, "project");
    assert_eq!(project_row["pinned"], true);
    assert_ne!(project_row["digest"], builtin["digest"]);
    assert_eq!(candidate(&project_pin, CREATOR, "builtin")["pinned"], false);

    set_creator(&mut rpc, &original, &reloaded, false);
    reload(&mut rpc, &project, &project_pin);
    let unpinned = open_session(&mut rpc, cwd);
    for (session, active) in [(&original, 1), (&project, 1), (&unpinned, 0)] {
        let disabled = creator_view(&mut rpc, session);
        assert_installed_override(&disabled);
        assert_eq!(disabled["counts"]["active"], active);
        assert_eq!(disabled["counts"]["enabled_names"], 0);
        assert_eq!(disabled["completions"], json!([]));
        assert!(
            disabled["entries"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["enabled"] == false && e["resources"] == "disabled")
        );
        let denied = invoke(&mut rpc, session);
        assert!(
            denied["error"].is_object() && denied.to_string().contains("disabled by name"),
            "{denied}"
        );
    }
    assert_eq!(
        fixture.requests.lock().unwrap().len(),
        8,
        "disabled explicit admission never calls the provider"
    );
    prompt(
        &mut rpc,
        &original,
        "Can you refine the reusable workflow now?",
    ); // 8, 9: pinned model denial
    prompt(&mut rpc, &unpinned, "Can you make a reusable workflow?"); // 10, 11: fresh model denial
    close_session(&mut rpc, &unpinned);

    let disabled_original = creator_view(&mut rpc, &original);
    let disabled_project = creator_view(&mut rpc, &project);
    set_creator(&mut rpc, &original, &disabled_original, true);
    reload(&mut rpc, &project, &disabled_project);
    for (session, pinned_scope, expected) in [
        (&original, "builtin", pinned),
        (&project, "project", project_row),
    ] {
        let restored = creator_view(&mut rpc, session);
        let restored_pin = candidate(&restored, CREATOR, pinned_scope);
        assert_eq!(restored_pin["enabled"], true);
        assert_eq!(restored_pin["pinned"], true);
        assert_eq!(restored_pin["digest"], expected["digest"]);
        assert_eq!(success(invoke(&mut rpc, session))["version"], 1); // 12, 13: explicit restoration
        close_session(&mut rpc, session);
        let records = history(cwd, session);
        let restored_pins = transcript::replay_active_skills(&records).unwrap();
        assert_eq!(restored_pins.len(), 1);
        let restored = restored_pins.get(pin.name()).unwrap();
        assert_eq!(restored.digest().to_string(), expected["digest"]);
        if session == &original {
            assert_eq!(restored, pin);
        } else {
            assert_eq!(restored.body(), OVERRIDE_BODY);
        }
        let transitions = records
            .iter()
            .filter_map(|item| {
                let TranscriptItem::Directive(directive) = item else {
                    return None;
                };
                match &directive.payload {
                    DirectivePayload::SkillBody { name, .. }
                    | DirectivePayload::SkillRevocation { name, .. }
                        if name == pin.name() =>
                    {
                        Some(directive.as_ref())
                    }
                    _ => None,
                }
            })
            .collect::<Vec<_>>();
        let restored_body = zevria_instructions::DirectiveContent::skill(restored);
        assert_eq!(
            transitions.len(),
            3,
            "activate, revoke, restore without a new pin"
        );
        assert_eq!(transitions[0], &restored_body);
        assert!(matches!(
            transitions[1].payload,
            DirectivePayload::SkillRevocation { .. }
        ));
        assert_eq!(transitions[2], &restored_body);
    }
    assert_no_bodies(&json!([rpc.notifications, rpc.changes]).to_string());

    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 14);
    assert_eq!(effective_catalog(&requests[0]), builtin_catalog);
    assert_no_bodies(&requests[0].to_string());
    for request in &requests[1..=4] {
        assert_eq!(request["instructions"], requests[0]["instructions"]);
        assert_eq!(
            request["input"]
                .to_string()
                .matches(CREATOR_HEADING)
                .count(),
            1
        );
    }
    // The fixture uses HTTP full requests. Unchanged resume preserves the
    // exact prior wire prefix (including native output) and request properties.
    let input = |request: &Value| request["input"].as_array().unwrap().clone();
    let mut pre_shutdown = input(&requests[3]);
    pre_shutdown.push(message(CREATOR_REPLY));
    assert!(input(&requests[4]).starts_with(&pre_shutdown));
    let properties = |request: &Value| {
        let mut properties = request.as_object().unwrap().clone();
        properties.remove("input");
        properties
    };
    assert_eq!(properties(&requests[4]), properties(&requests[3]));
    assert!(requests[4]["prompt_cache_key"].is_string());

    let mut history_before_reload = input(&requests[4]);
    history_before_reload.push(message(CREATOR_REPLY));
    assert!(
        input(&requests[5]).starts_with(&history_before_reload),
        "full replay retains ordered history"
    );
    assert_ne!(
        properties(&requests[5]),
        properties(&requests[4]),
        "a new description cannot reuse the old instructions prefix"
    );
    let override_catalog = json!([{"name":CREATOR,"description":OVERRIDE_DESCRIPTION}]);
    for index in [5, 6, 7, 12, 13] {
        assert_eq!(effective_catalog(&requests[index]), override_catalog);
    }
    for index in [8, 9, 10, 11] {
        assert_eq!(effective_catalog(&requests[index]), json!([]));
    }
    for (step, output_request) in [(8, 9), (10, 11)] {
        assert!(
            result_text(&requests[output_request], &format!("creator-{step}"))
                .contains("disabled by name")
        );
    }
    for index in [5, 6, 12] {
        assert!(
            requests[index]["input"]
                .to_string()
                .contains(CREATOR_HEADING)
        );
        assert!(!requests[index].to_string().contains(OVERRIDE_BODY));
    }
    for index in [7, 13] {
        assert!(requests[index]["input"].to_string().contains(OVERRIDE_BODY));
        assert!(!requests[index].to_string().contains(CREATOR_HEADING));
    }
    assert!(requests.iter().all(|request| {
        !request["instructions"]
            .to_string()
            .contains(CREATOR_HEADING)
            && !request["instructions"].to_string().contains(OVERRIDE_BODY)
    }));
}

#[test]
fn actual_plain_acp_requests_disclose_activate_reapply_and_respect_disable_and_explicit_only() {
    let fixture = ResponsesFixture::start();
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    configure(home.path(), &fixture, "automatic-skill-fixture");
    let skill_dir = workspace.path().join(".zevria/skills");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let skill = include_str!("../../../tools/tests/fixtures/commit.md");
    std::fs::write(skill_dir.join("commit.md"), skill).unwrap();
    let mut rpc = Rpc::start(home.path(), workspace.path());
    success(rpc.request(
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    ));
    let id = success(rpc.request(
        "session/new",
        json!({"cwd":workspace.path(),"mcpServers":[]}),
    ))["sessionId"]
        .clone();
    prompt(&mut rpc, &id, "commit the changes");
    prompt(&mut rpc, &id, "an unrelated task");
    prompt(&mut rpc, &id, "Please record this patch as a commit");
    let installed = rpc.list(&id);
    assert_eq!(installed["counts"]["active"], 1);
    success(rpc.request("_zevria/skills/config/write", json!({"version":1,"sessionId":id,"expectedRevision":installed["revision"],"name":"commit","enabled":false})));
    prompt(&mut rpc, &id, "commit the changes");
    let disabled = rpc.list(&id);
    success(rpc.request("_zevria/skills/config/write", json!({"version":1,"sessionId":id,"expectedRevision":disabled["revision"],"name":"commit","enabled":true})));
    success(rpc.request("session/close", json!({"sessionId":id})));
    std::fs::write(
        skill_dir.join("commit.md"),
        skill.replace(
            "name: commit\n",
            "name: commit\npolicy:\n  allow_implicit_invocation: false\n",
        ),
    )
    .unwrap();
    let explicit = success(rpc.request(
        "session/new",
        json!({"cwd":workspace.path(),"mcpServers":[]}),
    ))["sessionId"]
        .clone();
    prompt(&mut rpc, &explicit, "commit the changes");
    let before = rpc.list(&explicit);
    assert_eq!(before["counts"]["active"], 0);
    let image = zevria_content::PromptImage::from_rgba(1, 1, &[8, 16, 32, 255]).unwrap();
    let ordered_args = zevria_content::UserPrompt::new(vec![
        zevria_content::PromptBlock::Text("commit the changes".into()),
        zevria_content::PromptBlock::Image(image.clone()),
        zevria_content::PromptBlock::Text("Keep this after the image".into()),
    ])
    .unwrap();
    let invoked = success(rpc.request(
        "_zevria/skills/invoke",
        json!({"version":1,"sessionId":explicit,"name":"commit","args":[
            {"type":"text","text":"commit the changes"},
            {"type":"image","mimeType":image.mime_type(),"data":image.base64()},
            {"type":"text","text":"Keep this after the image"}
        ]}),
    ));
    assert_eq!(invoked["version"], 1);
    prompt(&mut rpc, &explicit, "commit the changes");
    success(rpc.request("session/close", json!({"sessionId":explicit})));
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 10);
    let first = effective_catalog(&requests[0]);
    let by_name = |entries: &Value| {
        entries
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(by_name(&first), ["commit", CREATOR]);
    let commit = first
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "commit")
        .unwrap();
    assert!(commit.get("active").is_none());
    assert!(
        commit["description"]
            .as_str()
            .unwrap()
            .contains("detailed Git commit")
    );
    assert!(!requests[0].to_string().contains("Fixture commit procedure"));
    assert!(requests[1].to_string().contains("Fixture commit procedure"));
    assert_eq!(requests[0]["instructions"], requests[1]["instructions"]);
    assert_eq!(by_name(&effective_catalog(&requests[5])), [CREATOR]);
    assert_eq!(by_name(&effective_catalog(&requests[6])), [CREATOR]);
    assert!(!requests[6].to_string().contains("Fixture commit procedure"));
    assert_eq!(requests[6]["instructions"], requests[7]["instructions"]);
    assert_eq!(by_name(&effective_catalog(&requests[7])), [CREATOR]);
    for session in [&id, &explicit] {
        let items = transcript::load(
            &workspace
                .path()
                .join(".zevria/sessions")
                .join(format!("{}.jsonl", session.as_str().unwrap())),
        )
        .unwrap();
        assert_eq!(transcript::replay_active_skills(&items).unwrap().len(), 1);
        if session == &explicit {
            let invocation = items
                .iter()
                .find_map(|item| match item {
                    TranscriptItem::SkillInvocation(invocation) => Some(invocation),
                    _ => None,
                })
                .expect("structured name-based invocation was persisted");
            assert_eq!(invocation.name().as_str(), "commit");
            assert_eq!(invocation.arguments(), &ordered_args);
        }
        assert!(
            items
                .iter()
                .any(|item| matches!(item, TranscriptItem::Directive(_)))
        );
        let pins = transcript::replay_active_skills(&items).unwrap();
        assert!(
            pins.snapshots()
                .next()
                .unwrap()
                .body()
                .contains("Fixture commit procedure")
        );
    }
    assert!(
        !serde_json::to_string(&rpc.notifications)
            .unwrap()
            .contains("Fixture commit procedure")
    );
    assert!(
        !serde_json::to_string(&rpc.notifications)
            .unwrap()
            .contains("## Eligible skills")
    );
}
