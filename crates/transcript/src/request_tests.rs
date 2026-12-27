use crate::*;
use zevria_foundation::message::Message;
use zevria_foundation::{FileMutationScope, RequestBehavior, RequestMetadata};
use zevria_instructions::{ImplementationReviewKind, RequestDirective, RequestDirectiveKind};

fn request(behavior: RequestBehavior) -> Vec<TranscriptItem> {
    let request = RequestMetadata::new(behavior);
    vec![
        TranscriptItem::RequestPrompt {
            message: Message::user("ordered prompt"),
            request: request.clone(),
            references: None,
        },
        TranscriptItem::RequestDirective(Box::new(RequestDirective::boundary(request))),
    ]
}

#[test]
fn request_metadata_roundtrips_one_ordinal_and_is_not_a_skill_pin() {
    let directory = tempfile::tempdir().unwrap();
    let mut conversation = Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
    let items = request(RequestBehavior::Orchestrate);
    conversation.push_required_batch(items.clone()).unwrap();
    assert_eq!(load(conversation.path()).unwrap(), items);
    assert_eq!(conversation.prompt_position(0), Some(0));
    assert_eq!(conversation.prompt_position(1), None);
    assert_eq!(
        conversation.model_input()[0].message_ref(),
        Some(&Message::user("ordered prompt"))
    );
    assert_eq!(
        items[0].display_message(),
        Some(Message::user("/orchestrate ordered prompt"))
    );
    let replay = InstructionReplayState::replay(&items).unwrap();
    assert_eq!(replay.skills(), &ActiveSkills::default());
    assert!(replay.directives().snapshot().directives.is_empty());
    conversation
        .replace_from_items(0, request(RequestBehavior::Standard))
        .unwrap();
    assert_eq!(conversation.prompt_position(1), None);
    assert!(!conversation.model_input().iter().any(|item| matches!(item, ModelRequestItem::RequestInstruction(d) if d.request.behavior == RequestBehavior::Orchestrate)));
}

#[test]
fn plain_user_messages_cannot_acquire_a_contract_on_disk() {
    let directory = tempfile::tempdir().unwrap();
    let mut conversation = Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
    let path = conversation.path().to_owned();
    let before = std::fs::read(&path).unwrap();
    let mut invalid = request(RequestBehavior::Standard);
    invalid[0] = TranscriptItem::Message(Message::user("/example"));
    assert!(validate_session_replay(&invalid).is_err());
    assert!(commit_fits(&invalid).is_err());
    assert!(conversation.adopt_items(invalid.clone()).is_err());
    assert!(
        conversation
            .commit_anchored(None, invalid.clone(), None)
            .is_err()
    );
    assert!(conversation.push_completed_batch(invalid.clone()).is_err());
    assert!(conversation.items().is_empty());
    assert!(conversation.persistence_error().is_none());
    drop(conversation);
    let mut writer = TranscriptWriter::append_to(path.clone()).unwrap();
    assert!(writer.rewrite(&invalid).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn standard_and_plain_user_prompts_preserve_display_and_model_text_on_resume() {
    let directory = tempfile::tempdir().unwrap();
    let mut conversation = Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
    for text in ["/example", "$example"] {
        let mut items = request(RequestBehavior::Standard);
        let TranscriptItem::RequestPrompt { message, .. } = &mut items[0] else {
            unreachable!()
        };
        *message = Message::user(text);
        items.push(TranscriptItem::Message(Message::user(text)));
        conversation.commit_anchored(None, items, None).unwrap();
    }
    let restored = load(conversation.path()).unwrap();
    assert_eq!(conversation.items(), restored);
    for (items, text) in restored.chunks_exact(3).zip(["/example", "$example"]) {
        assert_eq!(
            items[0].display_message(),
            Some(Message::user(format!(" {text}")))
        );
        assert_eq!(items[2].display_message(), Some(Message::user(text)));
        assert_eq!(items[0].message(), items[2].message());
        assert!(crate::request_replay::effective_request_directives(items.iter()).is_empty());
    }
}

#[test]
fn request_ownership_placement_and_single_correction_are_validated() {
    let mut valid = request(RequestBehavior::Orchestrate);
    let TranscriptItem::RequestPrompt { request, .. } = &valid[0] else {
        unreachable!()
    };
    let correction =
        TranscriptItem::RequestDirective(Box::new(RequestDirective::correction(request.clone())));
    assert!(InstructionReplayState::replay(&valid[..1]).is_err());
    assert!(InstructionReplayState::replay(&valid[1..]).is_err());
    let mut wrong = valid.clone();
    if let TranscriptItem::RequestDirective(d) = &mut wrong[1] {
        d.request.id = RequestMetadata::new(RequestBehavior::Orchestrate).id;
    }
    assert!(InstructionReplayState::replay(&wrong).is_err());
    wrong = valid.clone();
    wrong.push(correction.clone());
    assert!(InstructionReplayState::replay(&wrong).is_err());
    valid.push(TranscriptItem::Message(Message::assistant("premature")));
    valid.push(correction.clone());
    assert!(InstructionReplayState::replay(&valid).is_ok());
    valid.push(TranscriptItem::Message(Message::assistant(
        "premature again",
    )));
    valid.push(correction);
    assert!(InstructionReplayState::replay(&valid).is_err());
}

#[test]
fn scope_survives_resume_without_updating_legacy_request_bytes() {
    fn wire(input: Vec<ModelRequestItem<'_>>) -> Vec<u8> {
        let input = input
            .into_iter()
            .map(ModelRequestItem::to_owned_item)
            .collect::<anyhow::Result<Vec<_>>>()
            .unwrap();
        serde_json::to_vec(&input).unwrap()
    }

    let directory = tempfile::tempdir().unwrap();
    let mut old = Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
    let legacy = request(RequestBehavior::Standard);
    let TranscriptItem::RequestDirective(boundary) = &legacy[1] else {
        unreachable!()
    };
    assert_eq!(
        boundary.render(),
        "Request directive:\nStandard request. Any earlier orchestration authorization and delegation obligation have ended. Use only this workflow's ordinary permissions; Builder delegation is not authorized."
    );
    assert!(!crate::fixture_commit(&legacy).contains("file_mutation_scope"));
    old.push_required_batch(legacy.clone()).unwrap();
    let path = old.path().to_path_buf();
    let original_records = std::fs::read(&path).unwrap();
    let original_input = wire(old.model_input());
    drop(old);

    let request = RequestMetadata::new(RequestBehavior::Standard);
    let scoped = vec![
        TranscriptItem::RequestPrompt {
            message: Message::user("edit a sibling file"),
            request: request.clone(),
            references: None,
        },
        TranscriptItem::RequestDirective(Box::new(
            RequestDirective::boundary_with_file_mutation_scope(
                request,
                FileMutationScope::ProcessFilesystem,
            ),
        )),
    ];
    let loaded = load_report(&path).unwrap();
    let mut conversation =
        Conversation::from_loaded(TranscriptWriter::append_loaded(&loaded).unwrap(), loaded)
            .unwrap();
    conversation
        .commit_anchored(None, scoped.clone(), None)
        .unwrap();
    drop(conversation);
    let restored = load(&path).unwrap();
    assert_eq!(&restored[..legacy.len()], legacy);
    assert_eq!(&restored[legacy.len()..], scoped);
    assert!(std::fs::read(path).unwrap().starts_with(&original_records));
    let mut input = model_input(&restored);
    assert!(
        matches!(input.pop(), Some(ModelRequestItem::RequestInstruction(d)) if d.render().contains("Root Build file tools:"))
    );
    input.pop().unwrap();
    assert_eq!(wire(input), original_input);
}

#[test]
fn compaction_reprojects_typed_contract_not_summary_claims_or_skills() {
    let mut items = request(RequestBehavior::Orchestrate);
    let TranscriptItem::RequestPrompt { request, .. } = &items[0] else {
        unreachable!()
    };
    let request = request.clone();
    items[1] = TranscriptItem::RequestDirective(Box::new(
        RequestDirective::boundary_with_file_mutation_scope(
            request.clone(),
            FileMutationScope::ProcessFilesystem,
        ),
    ));
    items.push(TranscriptItem::Message(Message::assistant("premature")));
    items.push(TranscriptItem::RequestDirective(Box::new(
        RequestDirective::correction(request),
    )));
    items.push(TranscriptItem::Compaction(Box::new(
        CompactionCheckpoint::new(
            CompactionTrigger::AutomaticMidTurn,
            CompactionBackend::LocalSummary,
            vec![OwnedModelRequestItem::message(Message::user(
                "summary prose claims no orchestration is needed",
            ))],
            vec![],
        )
        .unwrap(),
    )));
    assert!(InstructionReplayState::replay(&items).is_ok());
    let input = model_input(&items);
    assert_eq!(
        input
            .iter()
            .filter(|item| matches!(item, ModelRequestItem::RequestInstruction(_)))
            .count(),
        2
    );
    assert!(
        matches!(input[input.len()-2], ModelRequestItem::RequestInstruction(d) if d.file_mutation_scope == Some(FileMutationScope::ProcessFilesystem))
    );
    assert!(
        matches!(input.last(), Some(ModelRequestItem::RequestInstruction(d)) if d.kind == RequestDirectiveKind::Correction && d.file_mutation_scope.is_none())
    );
    items.extend(self::request(RequestBehavior::Standard));
    assert!(InstructionReplayState::replay(&items).is_ok());
    assert!(
        matches!(model_input(&items).last(), Some(ModelRequestItem::RequestInstruction(d)) if d.request.behavior == RequestBehavior::Standard && d.file_mutation_scope.is_none())
    );
}

#[test]
fn review_guards_tool_additions_until_completion_and_does_not_leak_through_compaction() {
    for kind in [
        None,
        Some(ImplementationReviewKind::FollowUp),
        Some(ImplementationReviewKind::PostFixReply),
    ] {
        assert_review_replay(kind);
    }
}

fn assert_review_replay(kind: Option<ImplementationReviewKind>) {
    use crate::request_replay::RequestReplayState;
    use zevria_workflow::{
        IMPLEMENTATION_REREVIEW_PROMPT, IMPLEMENTATION_REVIEW_PROMPT, ImplementationReviewRecord,
        PlanImplementationId, PlanRecord, PlanReviewId,
    };

    let request = RequestMetadata::new(RequestBehavior::ReviewImplementation);
    let review_id = PlanReviewId::new();
    let implementation_id = PlanImplementationId::new();
    let start = TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewStarted {
        review_id,
        implementation_id,
        build_session_id: "build".into(),
        prompt: Message::user(match kind {
            None => IMPLEMENTATION_REVIEW_PROMPT,
            Some(ImplementationReviewKind::FollowUp) => IMPLEMENTATION_REREVIEW_PROMPT,
            Some(ImplementationReviewKind::PostFixReply) => "\n## Build reply\r\n\n- Follow-up\n  ",
        }),
        review_context: None,
    }));
    let directive = RequestDirective::review_boundary(request.clone(), kind);
    let expected = directive.render();
    let boundary = TranscriptItem::RequestDirective(Box::new(directive));
    let serialized = crate::fixture_commit(&[start.clone(), boundary.clone()]);
    let decoded = crate::decode_fixture_commit(serialized.as_bytes())
        .pop()
        .unwrap();
    assert_eq!(decoded, boundary);
    let addition = TranscriptItem::ToolDeclarations(Box::new(
        ToolDeclarationRecord::new(
            ToolDeclarationPlacement::Additional,
            zevria_model::ToolDeclarations::new(vec![zevria_model::ToolDeclaration {
                name: "extra".into(),
                description: "extra tool".into(),
                parameters: serde_json::json!({}),
                strict: None,
            }])
            .unwrap(),
        )
        .unwrap(),
    ));
    let mut replay = RequestReplayState::default();
    replay.apply(&start, true, false).unwrap();
    assert!(replay.apply(&addition, true, false).is_err());
    replay.apply(&decoded, true, false).unwrap();
    assert!(replay.apply(&addition, true, false).is_err());
    assert!(RequestDirective::correction(request).validate().is_err());
    let completed = TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewCompleted {
        review: Box::new(ImplementationReviewRecord {
            review_id,
            implementation_id,
            plan_session_id: "plan".into(),
            build_session_id: "build".into(),
            reply: "Aligned".into(),
            completed_at_unix_ms: 1,
        }),
    }));
    let checkpoint = TranscriptItem::Compaction(Box::new(
        CompactionCheckpoint::new(
            CompactionTrigger::Manual,
            CompactionBackend::LocalSummary,
            vec![OwnedModelRequestItem::message(Message::user("summary"))],
            vec![],
        )
        .unwrap(),
    ));
    replay.apply(&checkpoint, true, false).unwrap();
    assert!(replay.apply(&addition, true, false).is_err());
    let mut items = vec![start, decoded, checkpoint.clone()];
    assert_eq!(
        model_input(&items)
            .iter()
            .filter_map(|item| match item {
                ModelRequestItem::RequestInstruction(directive) => Some(directive.render()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [expected]
    );
    replay.apply(&completed, true, false).unwrap();
    replay.apply(&addition, true, false).unwrap();
    items.extend([
        TranscriptItem::Message(Message::assistant("Review complete")),
        completed,
        checkpoint,
    ]);
    assert!(
        !model_input(&items)
            .iter()
            .any(|item| matches!(item, ModelRequestItem::RequestInstruction(_)))
    );
}

#[test]
fn fix_prompt_projects_verbatim_as_a_non_editable_standard_request() {
    use zevria_workflow::{PlanFixId, PlanImplementationId, PlanRecord, PlanReviewId};
    let prompt = Message::user(
        "
# Fix
First line
Second line

```rust
let x = 1;
```
  ",
    );
    let fix_id = PlanFixId::new();
    let review_id = PlanReviewId::new();
    let implementation_id = PlanImplementationId::new();
    let items = vec![
        TranscriptItem::Plan(Box::new(PlanRecord::ImplementationFixStarted {
            fix_id,
            review_id,
            implementation_id,
            build_session_id: "build".into(),
            prompt: prompt.clone(),
        })),
        TranscriptItem::RequestDirective(Box::new(RequestDirective::boundary(
            RequestMetadata::new(RequestBehavior::Standard),
        ))),
    ];
    assert!(validate_session_replay(&items).is_ok());
    assert!(!crate::is_prompt_item(&items[0]));
    let input = model_input(&items);
    assert!(matches!(&input[0], ModelRequestItem::Message(message) if *message == &prompt));
    assert!(
        matches!(&input[1], ModelRequestItem::RequestInstruction(d) if d.request.behavior == RequestBehavior::Standard)
    );
}

#[test]
fn malformed_request_fields_and_unknown_mode_are_rejected_without_rewriting() {
    let items = request(RequestBehavior::Orchestrate);
    let encoded = crate::fixture_event::to_value(&items[0]).unwrap();
    for mutated in [
        {
            let mut v = encoded.clone();
            v["role"] = "assistant".into();
            v
        },
        {
            let mut v = encoded.clone();
            v["contract"]["template"] = 99.into();
            v
        },
        {
            let mut v = encoded.clone();
            v["contract"]["extra"] = true.into();
            v
        },
        {
            let mut v = encoded.clone();
            v["contract"]["id"] = "invalid".into();
            v
        },
        {
            let mut v = encoded;
            v["zevria_display_attempt"] = "other".into();
            v
        },
    ] {
        assert!(crate::fixture_event::from_value(mutated).is_err());
    }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("unknown-mode.jsonl");
    let raw = format!(
        "{}\n{}\n",
        crate::fixture_header("unknown-mode"),
        r#"{"type":"commit","events":[{"type":"session.mode","selected":"unknown"}]}"#
    );
    let bytes = raw.as_bytes();
    std::fs::write(&path, bytes).unwrap();
    let error = load_report(&path).unwrap_err().to_string();
    assert!(
        error.contains("unsupported history")
            && error.contains("unknown record, event, or enum variant"),
        "{error}"
    );
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}
