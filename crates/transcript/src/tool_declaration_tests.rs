use crate::*;
use zevria_foundation::message::{
    AssistantContent, AssistantMessage, CallId, Message, ToolCall, ToolFunction, ToolName,
};

fn record(placement: ToolDeclarationPlacement, name: &str) -> TranscriptItem {
    TranscriptItem::ToolDeclarations(Box::new(
        ToolDeclarationRecord::new(
            placement,
            ToolDeclarations::new(vec![ToolDeclaration {
                name: name.into(),
                description: "description".into(),
                strict: None,
                parameters: serde_json::json!({"type":"object", "properties":{"z":{},"a":{}}}),
            }])
            .unwrap(),
        )
        .unwrap(),
    ))
}
fn checkpoint() -> TranscriptItem {
    TranscriptItem::Compaction(Box::new(
        CompactionCheckpoint::new(
            CompactionTrigger::Manual,
            CompactionBackend::LocalSummary,
            vec![OwnedModelRequestItem::message(Message::user("summary"))],
            vec![],
        )
        .unwrap(),
    ))
}

#[test]
fn ordered_declarations_roundtrip_and_window_projection() {
    let initial = record(ToolDeclarationPlacement::Initial, "a");
    let additional = record(ToolDeclarationPlacement::Additional, "b");
    let value = crate::fixture_event::to_value(&initial).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"type":"tools.declarations","declarations":{"version":1,"placement":"initial","tools":[{"name":"a","description":"description","parameters":{"type":"object","properties":{"z":{},"a":{}}}}]}})
    );
    let directory = tempfile::tempdir().unwrap();
    let mut conversation = Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
    conversation
        .commit_anchored(None, vec![initial.clone()], None)
        .unwrap();
    conversation
        .commit_anchored(
            None,
            vec![TranscriptItem::Message(Message::user("prompt"))],
            None,
        )
        .unwrap();
    conversation
        .commit_anchored(None, vec![additional.clone()], None)
        .unwrap();
    assert_eq!(load(conversation.path()).unwrap(), conversation.items());
    let bytes = std::fs::read(conversation.path()).unwrap();
    conversation
        .replace_from_items(0, conversation.items().to_vec())
        .unwrap();
    let encoded = |bytes: &[u8]| {
        std::str::from_utf8(bytes)
            .unwrap()
            .lines()
            .skip(1)
            .flat_map(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        encoded(&std::fs::read(conversation.path()).unwrap()),
        encoded(&bytes),
        "rewrites preserve schema key order byte-for-byte"
    );
    assert_eq!(load(conversation.path()).unwrap(), conversation.items());
    assert_eq!(conversation.model_input().len(), 2);
    assert!(matches!(
        conversation.model_input()[1],
        ModelRequestItem::AdditionalTools(_)
    ));
    assert!(initial.message().is_none());
    assert!(additional.provider_replay().is_none());
    let window = tool_window(conversation.items());
    assert_eq!(window.initial.unwrap()[0].name, "a");
    assert_eq!(window.latest.len(), 2);
    conversation
        .commit_anchored(None, vec![checkpoint()], None)
        .unwrap();
    assert!(tool_window(conversation.items()).initial.is_none());
    assert_eq!(conversation.model_input().len(), 1);
    conversation
        .commit_anchored(None, vec![initial], None)
        .unwrap();
    assert!(InstructionReplayState::replay(conversation.items()).is_ok());
}

#[test]
fn malformed_envelopes_are_rejected_but_a_torn_current_declaration_is_recoverable() {
    let value =
        crate::fixture_event::to_value(record(ToolDeclarationPlacement::Initial, "a")).unwrap();
    let envelope = &value["declarations"];
    for json in [
        format!(
            "{{\"type\":\"tools.declarations\",\"declarations\":{envelope},\"role\":\"user\",\"content\":\"mixed\"}}"
        ),
        format!(
            "{{\"type\":\"tools.declarations\",\"declarations\":{envelope},\"declarations\":{envelope}}}"
        ),
        value.to_string().replace("\"version\":1", "\"version\":2"),
        value
            .to_string()
            .replace("\"version\":1", "\"version\":1,\"version\":1"),
        value
            .to_string()
            .replace("\"version\":1", "\"version\":1,\"unknown\":true"),
    ] {
        assert!(crate::fixture_event::from_str(&json).is_err(), "{json}");
    }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("torn.jsonl");
    std::fs::write(&path,format!("{}\n{}",crate::fixture_header("torn"),r#"{"type":"commit","events":[{"type":"tools.declarations","declarations":{"version":1,"placement":"#)).unwrap();
    let outcome = crate::transcript::load_report(&path).unwrap();
    assert!(outcome.items().is_empty());
    assert_eq!(outcome.recoverable_lines, 1);
}

#[test]
fn invalid_mutated_checkpoint_cannot_serialize_or_partially_append() {
    let TranscriptItem::Compaction(mut checkpoint) = checkpoint() else {
        unreachable!()
    };
    checkpoint.replacement_history.push(
        record(ToolDeclarationPlacement::Additional, "b")
            .model_request_item()
            .unwrap()
            .to_owned_item()
            .unwrap(),
    );
    assert!(serde_json::to_value(&checkpoint).is_err());
    let invalid = TranscriptItem::Compaction(checkpoint);
    assert!(crate::fixture_event::to_value(&invalid).is_err());
    let directory = tempfile::tempdir().unwrap();
    let mut writer = TranscriptWriter::create(directory.path()).unwrap();
    writer
        .append(&TranscriptItem::Message(Message::user("unchanged")))
        .unwrap();
    let before = std::fs::read(writer.path()).unwrap();
    assert!(writer.append(&invalid).is_err());
    assert_eq!(std::fs::read(writer.path()).unwrap(), before);
    assert_eq!(
        load(writer.path()).unwrap(),
        vec![TranscriptItem::Message(Message::user("unchanged"))]
    );
}

#[test]
fn validates_window_sequences_pending_batches_and_checkpoint_contents() {
    assert!(
        ToolDeclarationRecord::new(
            ToolDeclarationPlacement::Initial,
            ToolDeclarations::default()
        )
        .is_ok()
    );
    assert!(
        ToolDeclarationRecord::new(
            ToolDeclarationPlacement::Additional,
            ToolDeclarations::default()
        )
        .is_err()
    );
    let initial = record(ToolDeclarationPlacement::Initial, "a");
    let additional = record(ToolDeclarationPlacement::Additional, "b");
    assert!(InstructionReplayState::replay(&[initial.clone(), initial.clone()]).is_err());
    assert!(InstructionReplayState::replay(std::slice::from_ref(&additional)).is_err());
    assert!(
        InstructionReplayState::replay(&[initial.clone(), checkpoint(), additional.clone()])
            .is_err()
    );
    let call = TranscriptItem::Message(Message::Assistant(AssistantMessage::new(vec![
        AssistantContent::ToolCall(ToolCall::new(
            CallId::from_wire("call"),
            ToolFunction::new(ToolName::new("a").unwrap(), serde_json::json!({})),
        )),
    ])));
    assert!(InstructionReplayState::replay(&[initial.clone(), call, additional.clone()]).is_err());
    assert!(
        CompactionCheckpoint::new(
            CompactionTrigger::Manual,
            CompactionBackend::LocalSummary,
            vec![
                additional
                    .model_request_item()
                    .unwrap()
                    .to_owned_item()
                    .unwrap()
            ],
            vec![]
        )
        .is_err()
    );
    let request = RequestMetadata::new(RequestBehavior::Orchestrate);
    let boundary = zevria_instructions::RequestDirective::boundary(request.clone());
    let correction = zevria_instructions::RequestDirective::correction(request.clone());
    let sequence = vec![
        TranscriptItem::RequestPrompt {
            message: Message::user("prompt"),
            request,
            references: None,
        },
        initial,
        TranscriptItem::RequestDirective(Box::new(boundary)),
        TranscriptItem::Message(Message::assistant("done")),
        additional,
        TranscriptItem::RequestDirective(Box::new(correction)),
    ];
    InstructionReplayState::replay(&sequence).unwrap();
}
