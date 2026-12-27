use crate::*;
use serde_json::json;
use zevria_foundation::message::Message;

fn attempt() -> ResponseAttempt {
    let mut attempt = ResponseAttempt::new(ModelProfileRef::new("p", "m"));
    attempt.id = "abandoned".into();
    attempt.presentation.push(AssistantPresentationPart {
        source: AssistantSourceAddress {
            output_index: 0,
            part: AssistantPartIdentity::Summary(0),
            item_id: Some("r".into()),
        },
        content: AssistantPresentationContent::Reasoning {
            text: "unfinished thought".into(),
        },
    });
    attempt.hosted_activity.push(HostedActivity {
        kind: HostedActivityKind::WebSearch,
        output_index: 1,
        item_id: Some("s".into()),
        status: HostedActivityStatus::Searching,
        action: Some(json!({"type":"search","query":"query"})),
    });
    attempt.close(ResponseAttemptOutcome::Interrupted);
    attempt
}
fn record() -> IncompleteResponse {
    IncompleteResponse::from_attempt(&attempt())
        .unwrap()
        .unwrap()
}
fn item() -> TranscriptItem {
    TranscriptItem::IncompleteResponse(Box::new(record()))
}
fn replay() -> TranscriptItem {
    TranscriptItem::provider_message(ProviderReplay::openai_responses(ModelProfileRef::new("p", "m"), vec![
        json!({"type":"reasoning","id":"r","summary":[{"type":"summary_text","text":"committed thought"}]}),
        json!({"type":"web_search_call","id":"s","status":"completed","action":{"type":"search","query":"query"}}),
        json!({"type":"message","id":"m","role":"assistant","status":"completed","content":[{"type":"output_text","text":"answer","annotations":[]}]}),
    ])).unwrap()
}

#[test]
fn empty_pre_execution_rejection_is_durable_diagnostic_only_and_never_model_input() {
    let attempt = ResponseAttempt::new(ModelProfileRef::new("provider", "model"));
    let record = IncompleteResponse::token_window_rejection(&attempt).unwrap();
    assert!(record.input_rejection.is_some());
    assert!(record.presentation.is_empty());
    let item = TranscriptItem::IncompleteResponse(Box::new(record));
    let loaded: TranscriptItem =
        crate::fixture_event::from_slice(&crate::fixture_event::to_vec(&item).unwrap()).unwrap();
    assert_eq!(loaded, item);
    assert!(loaded.model_request_item().is_none());
    assert!(model_input(std::slice::from_ref(&loaded)).is_empty());
    let restored = restored_attempt(&loaded, 0).unwrap();
    assert!(restored.has_display());
    assert_eq!(restored.outcome, ResponseAttemptOutcome::Failed);
    assert!(format!("{restored:?}").contains("Zevria diagnostic"));
    assert!(
        IncompleteResponse::token_window_rejection(&restored).is_err(),
        "display evidence may not masquerade as a fresh pre-execution proof"
    );
    SessionReplayError::validate(&[loaded]).unwrap();
}

#[test]
fn immutable_recovery_round_trip_is_model_inert_and_restore_is_pure() {
    let item = item();
    let bytes = crate::fixture_event::to_vec(&item).unwrap();
    let loaded: TranscriptItem = crate::fixture_event::from_slice(&bytes).unwrap();
    assert_eq!(loaded, item);
    assert!(!String::from_utf8(bytes).unwrap().contains("response_id"));
    assert!(loaded.message().is_none());
    assert!(loaded.provider_replay().is_none());
    assert!(loaded.model_request_item().is_none());
    assert!(!is_prompt_item(&loaded));
    let restored = restored_attempt(&loaded, 10).unwrap();
    assert_eq!(restored, record().to_attempt());
    assert_eq!(restored.revision, 1);
    assert_eq!(
        restored.action_display_status(&restored.hosted_activity[0]),
        "completion unconfirmed"
    );
    let history = vec![
        TranscriptItem::Message(Message::user("prompt")),
        loaded,
        replay(),
    ];
    let without = vec![history[0].clone(), history[2].clone()];
    let input = |items: &[TranscriptItem]| {
        model_input(items)
            .iter()
            .map(|item| item.to_owned_item().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(input(&history), input(&without));
    SessionReplayError::validate(&history).unwrap();
}

#[test]
fn incomplete_answer_sources_round_trip_without_entering_model_input() {
    let mut attempt = attempt();
    attempt.presentation.push(AssistantPresentationPart {
        source: AssistantSourceAddress {
            output_index: 2,
            part: AssistantPartIdentity::Content(0),
            item_id: None,
        },
        content: AssistantPresentationContent::Answer {
            text: "Partial answer".into(),
            sources: vec![zevria_content::CitedSource {
                url: "https://example.org/partial?claim=1".into(),
                title: Some("Evidence".into()),
            }],
        },
    });
    let record = IncompleteResponse::from_attempt(&attempt).unwrap().unwrap();
    record.validate().unwrap();
    let item = TranscriptItem::IncompleteResponse(Box::new(record));
    let bytes = crate::fixture_event::to_vec(&item).unwrap();
    let loaded: TranscriptItem = crate::fixture_event::from_slice(&bytes).unwrap();
    assert_eq!(loaded, item);
    assert_eq!(
        restored_attempt(&loaded, 0).unwrap().presentation,
        attempt.presentation
    );
    assert!(model_input(&[loaded]).is_empty());
    let mut invalid: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    invalid["attempt"]["presentation"][1]["content"]["sources"][0]["url"] =
        json!("file:///tmp/not-a-source");
    assert!(crate::fixture_event::from_value(invalid).is_err());
}

#[test]
fn recovery_conversion_requires_abandonment_and_drops_tool_bindings() {
    let mut attempt = ResponseAttempt::new(ModelProfileRef::new("p", "m"));
    assert!(IncompleteResponse::from_attempt(&attempt).is_err());
    attempt.close(ResponseAttemptOutcome::Completed);
    assert!(IncompleteResponse::from_attempt(&attempt).is_err());
    attempt.close_uncommitted(ResponseAttemptOutcome::Failed);
    assert_eq!(IncompleteResponse::from_attempt(&attempt).unwrap(), None);
    attempt.presentation.push(AssistantPresentationPart {
        source: AssistantSourceAddress {
            output_index: 0,
            part: AssistantPartIdentity::Tool,
            item_id: None,
        },
        content: AssistantPresentationContent::NativeTool {
            call_id: "call".into(),
        },
    });
    assert_eq!(IncompleteResponse::from_attempt(&attempt).unwrap(), None);
    attempt.presentation[0].content =
        AssistantPresentationContent::NativeTool { call_id: "".into() };
    attempt.hosted_activity = record().hosted_activity;
    assert!(
        IncompleteResponse::from_attempt(&attempt)
            .unwrap()
            .unwrap()
            .presentation
            .is_empty()
    );
}

#[test]
fn incomplete_records_reject_wrong_shape_version_outcome_and_native_bindings() {
    let value = crate::fixture_event::to_value(item()).unwrap();
    let mut invalid = Vec::new();
    for (key, field) in [
        ("version", json!(2)),
        ("outcome", json!("completed")),
        ("outcome", json!("in_progress")),
        ("unknown", json!(true)),
    ] {
        let mut changed = value.clone();
        changed["attempt"][key] = field;
        invalid.push(changed);
    }
    let mut changed = value.clone();
    changed["role"] = json!("assistant");
    invalid.push(changed);
    let mut changed = value.clone();
    changed["attempt"]["presentation"] = json!([]);
    changed["attempt"]["hosted_activity"] = json!([]);
    invalid.push(changed);
    let mut changed = value;
    changed["attempt"]["presentation"] = json!([{"source":{"output_index":0,"part":"tool","item_id":null},"content":{"type":"native_tool","call_id":"call"}}]);
    invalid.push(changed);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.jsonl");
    for value in invalid {
        let raw = value.to_string();
        assert!(crate::fixture_event::from_str(&raw).is_err());
        for tail in [format!("{raw}\n"), raw[..raw.len() - 1].to_owned()] {
            std::fs::write(&path, &tail).unwrap();
            assert!(load(&path).is_err(), "{tail}");
            assert!(TranscriptWriter::append_to(path.clone()).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), tail);
        }
    }
}

#[test]
fn current_torn_tail_is_recoverable_but_duplicate_ids_and_retired_keys_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let prefix = format!(
        "{}\n{}\n",
        crate::fixture_header("session"),
        crate::fixture_commit(&[item()])
    );
    for tail in [
        r#"{"type":"commit","events":[{"type":"attempt.incomplete","attempt":{"version":1,"attempt_id":"next","presentation":["#,
        r#"{"type":"commit","events":[{"type":"attempt.incomplete","attempt":"#,
    ] {
        std::fs::write(&path, format!("{prefix}{tail}")).unwrap();
        let report = load_report(&path).unwrap();
        assert_eq!(report.items().len(), 1);
        assert_eq!(report.recoverable_lines, 1);
        drop(TranscriptWriter::append_to(path.clone()).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), prefix);
    }
    let original = format!("{prefix}{}\n", crate::fixture_commit(&[item()]));
    std::fs::write(&path, &original).unwrap();
    assert!(load_report(&path).is_err());
    assert!(TranscriptWriter::append_to(path.clone()).is_err());
    for key in ["zevria_web_search_attempt", "zevria_display_attempt"] {
        for tail in [format!(r#"{{"{key}":{{}}}}"#), format!(r#"{{"{key}":"#)] {
            let original = format!("{prefix}{tail}");
            std::fs::write(&path, &original).unwrap();
            assert!(load_report(&path).is_err());
            assert!(TranscriptWriter::append_to(path.clone()).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
    }
}

#[test]
fn request_replay_is_inert_but_recovery_cannot_split_prompt_and_boundary() {
    use crate::request_replay::RequestReplayState;
    use zevria_instructions::RequestDirective;
    let request =
        zevria_foundation::RequestMetadata::new(zevria_foundation::RequestBehavior::Orchestrate);
    let prompt = TranscriptItem::RequestPrompt {
        message: Message::user("prompt"),
        request: request.clone(),
        references: None,
    };
    let boundary =
        TranscriptItem::RequestDirective(Box::new(RequestDirective::boundary(request.clone())));
    let mut state = RequestReplayState::default();
    state.apply(&prompt, true, false).unwrap();
    assert!(state.apply(&item(), true, false).is_err());
    state.apply(&boundary, true, false).unwrap();
    state
        .apply(
            &TranscriptItem::Message(Message::assistant("premature final")),
            true,
            false,
        )
        .unwrap();
    let before = state.clone();
    state.apply(&item(), true, false).unwrap();
    assert_eq!(state, before);
    state
        .apply(
            &TranscriptItem::RequestDirective(Box::new(RequestDirective::correction(request))),
            true,
            false,
        )
        .unwrap();
}

#[test]
fn committed_restore_matches_shared_derivation_and_ordinary_messages_stay_ordinary() {
    let item = replay();
    let raw = crate::fixture_event::to_vec(&item).unwrap();
    let restored = restored_attempt(&item, 42).unwrap();
    assert_eq!(restored.id, "transcript-42");
    assert_eq!(restored.outcome, ResponseAttemptOutcome::Completed);
    let display =
        zevria_content::response::responses_native_display(&item.provider_replay().unwrap().items);
    assert_eq!((restored.presentation, restored.hosted_activity), display);
    assert_eq!(crate::fixture_event::to_vec(&item).unwrap(), raw);
    assert!(
        restored_attempt(&TranscriptItem::Message(Message::assistant("ordinary")), 0).is_none()
    );
}
