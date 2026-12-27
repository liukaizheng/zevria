use super::*;
use crate::transcript::test_support::{ToolCall, ToolFunction, mode_item};
use serde_json::json;
use zevria_foundation::message::ToolResultContent;
use zevria_foundation::{
    FileChange, FileChangeOutput, QuestionTerminalDisposition, SubtaskId, SubtaskKind,
    SubtaskLaunchMetadata, ToolCallOutcome, ToolResultDetail,
};

fn mixed_results() -> TranscriptItem {
    let cases = [
        ("ordinary", "command", ToolCallOutcome::Success, None),
        (
            "files",
            "edit",
            ToolCallOutcome::Partial,
            Some(ToolResultDetail::FileChanges(vec![FileChangeOutput {
                path: "PRIVATE_PATH".into(),
                change: FileChange::Add {
                    content: "PRIVATE_CONTENT".into(),
                },
            }])),
        ),
        (
            "launch",
            "launch_subtasks",
            ToolCallOutcome::Cancelled,
            Some(ToolResultDetail::Subtasks(vec![
                zevria_foundation::SubtaskEntryMetadata {
                    index: 0,
                    status: zevria_foundation::SubtaskStatus::Completed,
                    launch: Some(SubtaskLaunchMetadata {
                        id: SubtaskId::new("PRIVATE_CHILD_ID"),
                        title: "PRIVATE_TITLE".into(),
                        kind: SubtaskKind::Build,
                        workspace: Some("PRIVATE_WORKSPACE".into()),
                    }),
                },
            ])),
        ),
        (
            "question",
            "question",
            ToolCallOutcome::Error,
            Some(ToolResultDetail::QuestionDisposition(
                QuestionTerminalDisposition::InvalidFrontendResponse,
            )),
        ),
    ];
    TranscriptItem::ToolResults {
        message: Message::User {
            content: cases
                .iter()
                .map(|(id, name, outcome, _)| {
                    UserContent::ToolResult(zevria_foundation::message::ToolResult {
                        call: zevria_foundation::message::CallId::from_wire(format!(
                            "provider-{id}"
                        )),
                        name: zevria_foundation::message::ToolName::new(*name).unwrap(),
                        content: vec![ToolResultContent::text("plain result")],
                        is_error: !outcome.is_success(),
                    })
                })
                .collect(),
        },
        metadata: cases
            .into_iter()
            .map(|(id, name, outcome, detail)| ToolResultMetadata {
                diagnostic: Some(format!("PRIVATE_DIAGNOSTIC_{id}")),
                id: format!("provider-{id}"),
                call_id: Some(format!("provider-{id}")),
                tool_name: name.into(),
                outcome,
                detail,
            })
            .collect(),
        skill_applications: Vec::new(),
    }
}

#[test]
fn mixed_details_round_trip_with_correlated_results_without_entering_model_input() {
    let original = mixed_results();
    let wire = serde_json::to_string(&original).unwrap();
    assert_eq!(wire.lines().count(), 1);
    let json: serde_json::Value = serde_json::from_str(&wire).unwrap();
    let metadata = json["results"].as_array().unwrap();
    assert_eq!(metadata.len(), 4);
    assert_eq!(metadata[1]["diagnostic"], "PRIVATE_DIAGNOSTIC_files");
    assert!(metadata[0].get("detail").is_none());
    assert_eq!(metadata[1]["detail"]["type"], "file_changes");
    assert_eq!(metadata[2]["detail"]["type"], "subtasks");
    assert_eq!(metadata[3]["detail"]["type"], "question_disposition");
    assert!(json.get("zevria_subtask_results").is_none());

    let restored: TranscriptItem = serde_json::from_str(&wire).unwrap();
    assert_eq!(restored, original);
    let TranscriptItem::ToolResults {
        message: Message::User { content },
        metadata,
        ..
    } = &restored
    else {
        panic!("correlated tool results")
    };
    assert_eq!(content.len(), metadata.len());
    for (result, metadata) in content.iter().zip(metadata) {
        let UserContent::ToolResult(result) = result else {
            panic!("tool result")
        };
        assert_eq!(metadata.id, result.call.wire().as_ref());
        assert_eq!(
            metadata.call_id.as_deref(),
            result.call.provider().map(|provider| provider.as_str())
        );
        assert_eq!(metadata.tool_name, result.name);
    }
    let plain = original.message().unwrap();
    assert_eq!(restored.message(), Some(plain));
    assert_eq!(
        restored.model_request_item(),
        Some(ModelRequestItem::message(plain))
    );
    assert!(json.get("message").is_none() && json.get("metadata").is_none());
    assert_eq!(json["results"][0]["content"][0]["text"], "plain result");
    let items = vec![restored];
    assert_eq!(model_history(&items), vec![plain.clone()]);
    assert_eq!(model_input(&items), vec![ModelRequestItem::message(plain)]);
    let model_wire = serde_json::to_string(&model_history(&items)).unwrap();
    for hidden in ["PRIVATE_", "invalid_frontend_response", "metadata"] {
        assert!(!model_wire.contains(hidden), "leaked {hidden}");
    }
}

#[test]
fn outcome_alone_drives_result_status_on_reopen() {
    for outcome in [
        ToolCallOutcome::Success,
        ToolCallOutcome::Skipped,
        ToolCallOutcome::Denied,
        ToolCallOutcome::Error,
        ToolCallOutcome::Partial,
        ToolCallOutcome::Cancelled,
    ] {
        let mut wire = serde_json::to_value(mixed_results()).unwrap();
        let entry = &mut wire["results"][0];
        assert!(entry.get("is_error").is_none());
        entry["outcome"] = json!(outcome);
        let mut restored: TranscriptItem = serde_json::from_value(wire.clone()).unwrap();
        let TranscriptItem::ToolResults {
            message: Message::User { content },
            metadata,
            ..
        } = &mut restored
        else {
            unreachable!()
        };
        let UserContent::ToolResult(result) = &mut content[0] else {
            unreachable!()
        };
        assert_eq!(metadata[0].outcome, outcome);
        assert_eq!(result.is_error, !outcome.is_success());
        result.is_error = !result.is_error;
        assert!(serde_json::to_vec(&restored).is_err());
        wire["results"][0]["is_error"] = json!(outcome.is_success());
        assert!(serde_json::from_value::<TranscriptItem>(wire).is_err());
    }
}

#[test]
fn reject_mismatched_metadata_and_out_of_order_disk_results() {
    let mut item = mixed_results();
    let mut wire = serde_json::to_value(&item).unwrap();
    let TranscriptItem::ToolResults { metadata, .. } = &mut item else {
        unreachable!()
    };
    metadata.swap(0, 1);
    assert!(serde_json::to_vec(&item).is_err());
    let calls: Vec<_> = wire["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let name =
                zevria_foundation::message::ToolName::new(entry["name"].as_str().unwrap()).unwrap();
            AssistantContent::ToolCall(ToolCall::from_wire(
                entry["id"].as_str().unwrap(),
                ToolFunction::new(name, json!({})),
            ))
        })
        .collect();
    wire["results"].as_array_mut().unwrap().swap(0, 1);
    let dir = tempfile::tempdir().unwrap();
    let mut writer = TranscriptWriter::create(dir.path()).unwrap();
    writer.append(&mode_item()).unwrap();
    writer
        .append(&TranscriptItem::Message(Message::from(calls)))
        .unwrap();
    let path = writer.path().to_path_buf();
    drop(writer);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend(serde_json::to_vec(&wire).unwrap());
    std::fs::write(&path, &bytes).unwrap();
    assert!(TranscriptWriter::append_to(path.clone()).is_err());
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[test]
fn file_change_replay_preserves_absolute_external_move_endpoints() {
    let mut item = mixed_results();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let source = root.join("sibling").join("PRIVATE_PATH");
    let destination = root.join("workspace").join("PRIVATE_DESTINATION");
    let change = FileChangeOutput {
        path: source,
        change: FileChange::Update {
            unified_diff: String::new(),
            move_path: Some(destination),
        },
    };
    let TranscriptItem::ToolResults { metadata, .. } = &mut item else {
        unreachable!()
    };
    metadata[1].detail = Some(ToolResultDetail::FileChanges(vec![change.clone()]));
    let restored: TranscriptItem =
        serde_json::from_slice(&serde_json::to_vec(&item).unwrap()).unwrap();
    let TranscriptItem::ToolResults { metadata, .. } = &restored else {
        unreachable!()
    };
    assert_eq!(metadata[1].file_changes(), &[change]);
    assert_eq!(restored.model_request_item(), item.model_request_item());
}

#[test]
fn invalid_details_and_retired_fields_reject_the_sidecar_instead_of_falling_back_to_messages() {
    let base = serde_json::to_value(mixed_results()).unwrap();
    for (key, value) in [
        ("detail", json!({"type": "future_variant", "data": {}})),
        ("fileChanges", base["results"][1]["detail"]["data"].clone()),
        ("subtask", base["results"][2]["detail"]["data"].clone()),
        ("questionDisposition", json!("dismissed")),
    ] {
        // Cover both obsolete-only records and obsolete fields mixed with a
        // new payload. Neither may silently lose restore metadata.
        for keep_detail in [false, true] {
            let mut wire = base.clone();
            let entry = wire["results"][1].as_object_mut().unwrap();
            if !keep_detail {
                entry.remove("detail");
            }
            entry.insert(key.into(), value.clone());
            assert!(serde_json::from_value::<TranscriptItem>(wire.clone()).is_err());
            assert_eq!(wire["results"][1]["content"][0]["text"], "plain result");
        }
    }
}
