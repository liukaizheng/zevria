use super::*;

fn messages() -> Vec<TranscriptItem> {
    vec![
        TranscriptItem::Message(Message::user("first")),
        TranscriptItem::Message(Message::assistant("second")),
    ]
}

#[test]
fn batches_append_one_line_without_changing_the_durable_prefix() {
    for required in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let mut conversation =
            Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
        conversation
            .push_required(TranscriptItem::Message(Message::user("prefix")))
            .unwrap();
        let prefix = std::fs::read(conversation.path()).unwrap();
        if required {
            conversation.push_required_batch(messages()).unwrap();
        } else {
            conversation.push_completed_batch(messages()).unwrap();
        }
        let bytes = std::fs::read(conversation.path()).unwrap();
        assert!(bytes.starts_with(&prefix));
        assert_eq!(
            bytes[prefix.len()..]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count(),
            1
        );
        let loaded = load_report(conversation.path()).unwrap();
        assert_eq!(loaded.items(), conversation.items());
        assert_eq!(loaded.source_lines, [2, 3, 3]);
    }
}

#[test]
fn torn_batch_line_restores_neither_half_and_repairs_before_appending() {
    let directory = tempfile::tempdir().unwrap();
    let mut conversation = Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
    conversation
        .push_required(TranscriptItem::Message(Message::user("prefix")))
        .unwrap();
    let path = conversation.path().to_path_buf();
    let prefix = std::fs::read(&path).unwrap();
    conversation.push_required_batch(messages()).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    // Exercise every torn byte, including the commit tag and array delimiters.
    let start = prefix.len() + 1;
    for end in start..bytes.len() - 1 {
        std::fs::write(&path, &bytes[..end]).unwrap();
        let loaded = load_report(&path).unwrap_or_else(|error| panic!("cut {end}: {error:#}"));
        assert_eq!(loaded.items.len(), 1, "cut {end}");
        assert_eq!(loaded.recoverable_lines, 1, "cut {end}");
    }
    let writer = TranscriptWriter::append_to(path.clone()).unwrap();
    assert_eq!(writer.recovered_malformed_lines(), 1);
    assert_eq!(std::fs::read(&path).unwrap(), prefix);
    let mut conversation = Conversation::new(writer);
    conversation.adopt_persisted(load(&path).unwrap());
    conversation.push_required_batch(messages()).unwrap();
    assert_eq!(load(&path).unwrap(), conversation.items());
}

#[test]
fn repairing_a_torn_tail_preserves_complete_batch_envelopes_and_prefix_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let mut conversation = Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
    conversation.push_required_batch(messages()).unwrap();
    let original = std::fs::read(conversation.path()).unwrap();
    let mut damaged = original.clone();
    damaged.extend_from_slice(b"{\"type\":\"commit\",\"events\":[");
    std::fs::write(conversation.path(), damaged).unwrap();
    let loaded = load_report(conversation.path()).unwrap();
    assert_eq!(loaded.recoverable_lines, 1);
    let writer = TranscriptWriter::append_loaded(&loaded).unwrap();
    assert_eq!(std::fs::read(conversation.path()).unwrap(), original);
    let mut restored = Conversation::from_loaded(writer, loaded).unwrap();
    restored.push_required_batch(messages()).unwrap();
    assert!(
        std::fs::read(restored.path())
            .unwrap()
            .starts_with(&original)
    );
    assert_eq!(load(restored.path()).unwrap(), restored.items());
}

#[test]
fn batches_reject_unknown_versions_nested_envelopes_and_invalid_complete_children() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("batch.jsonl");
    for line in [
        r#"{"type":"batch","version":1,"records":[{"type":"error","error":"x"}]}"#,
        r#"{"type":"batch","version":2,"records":[{"type":"batch","version":2,"records":[]}]}"#,
        r#"{"type":"batch","version":2,"records":[{"type":"future","payload":["#,
        r#"{"type":"batch","version":3,"records":["#,
        r#"{"type":"batch","version":2,"version":2,"records":[{"type":"error","error":"x"}]}"#,
        r#"{"version":2,"type":"batch","records":[]}"#,
        r#"{"type":"batch","version":2,"records":[]}"#,
    ] {
        std::fs::write(&path, line).unwrap();
        assert!(load_report(&path).is_err(), "{line}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), line);
    }
}

#[test]
fn partial_append_and_sync_failures_roll_back_or_explicitly_report_indeterminate_durability() {
    use std::cell::RefCell;
    for partial in [false, true] {
        for rollback_fails in [false, true] {
            let disk = RefCell::new(b"durable prefix\n".to_vec());
            let original_len = disk.borrow().len();
            let line = b"{\"type\":\"batch\",\"version\":2,\"records\":[{\"type\":\"error\",\"error\":\"one\"},{\"type\":\"error\",\"error\":\"two\"}]}\n";
            let error = append_or_rollback(
                || {
                    let length = if partial { line.len() / 2 } else { line.len() };
                    disk.borrow_mut().extend_from_slice(&line[..length]);
                    Err(std::io::Error::other(if partial {
                        "write failed"
                    } else {
                        "sync failed"
                    }))
                },
                || {
                    if rollback_fails {
                        return Err(std::io::Error::other("truncate failed"));
                    }
                    disk.borrow_mut().truncate(original_len);
                    Ok(())
                },
            )
            .unwrap_err();
            if rollback_fails {
                assert!(format!("{error:#}").contains("durability is indeterminate"));
                assert!(format!("{error:#}").contains("truncate failed"));
            } else {
                assert_eq!(&*disk.borrow(), b"durable prefix\n");
                assert!(!format!("{error:#}").contains("indeterminate"));
            }
        }
    }
}

#[test]
fn conversation_projection_caches_follow_append_compaction_edit_and_reload() {
    fn check(conversation: &Conversation) {
        let input = conversation.model_input();
        assert_eq!(
            conversation.input_identity().unwrap(),
            &zevria_model::ModelInputIdentity::from_items(&input).unwrap()
        );
        assert_eq!(
            conversation.has_images(),
            input
                .iter()
                .filter_map(|item| item.message_ref())
                .any(zevria_content::prompt::message_has_images)
        );
        assert_eq!(
            conversation.has_compaction_prompt(),
            conversation.items().iter().any(is_compaction_prompt_item)
        );
    }
    let directory = tempfile::tempdir().unwrap();
    let mut conversation = Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
    check(&conversation);
    let image = crate::prompt::PromptImage::from_rgba(1, 1, &[1, 2, 3, 255]).unwrap();
    let prompt =
        crate::prompt::UserPrompt::new(vec![crate::prompt::PromptBlock::Image(image)]).unwrap();
    conversation
        .push_required(TranscriptItem::Message(prompt.to_message()))
        .unwrap();
    check(&conversation);
    assert!(conversation.has_images());
    let checkpoint = CompactionCheckpoint::new(
        crate::compaction::CompactionTrigger::Manual,
        crate::compaction::CompactionBackend::LocalSummary,
        vec![zevria_model::OwnedModelRequestItem::message(Message::user(
            "compacted",
        ))],
        vec![],
    )
    .unwrap();
    conversation
        .push_required(TranscriptItem::Compaction(Box::new(checkpoint)))
        .unwrap();
    check(&conversation);
    assert!(!conversation.has_images());
    conversation.push_completed_batch(messages()).unwrap();
    check(&conversation);
    conversation
        .replace_from_items(
            0,
            vec![TranscriptItem::Error {
                error: "edited".into(),
            }],
        )
        .unwrap();
    check(&conversation);
    assert!(!conversation.has_compaction_prompt());
    let loaded = load_report(conversation.path()).unwrap();
    let writer = TranscriptWriter::append_loaded(&loaded).unwrap();
    let conversation = Conversation::from_loaded(writer, loaded).unwrap();
    check(&conversation);
}

#[test]
fn ensemble_load_error_is_not_attributed_to_an_unrelated_invalid_skill_line() {
    let directory = tempfile::tempdir().unwrap();
    let mut writer = TranscriptWriter::create(directory.path()).unwrap();
    writer
        .append(&TranscriptItem::SkillInvocation(Box::new(
            crate::skill::SkillInvocation::new(
                "commit".parse().unwrap(),
                "",
                crate::skill::SkillApplication::Reapply("commit".parse().unwrap()),
            ),
        )))
        .unwrap();
    writer
        .append(&TranscriptItem::Ensemble(Box::new(
            EnsembleRecord::ReviewStarted {
                run_id: EnsembleRunId::new(),
                version: crate::ENSEMBLE_REVIEW_VERSION,
            },
        )))
        .unwrap();
    let error = load_report(writer.path()).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<crate::SessionReplayError>(),
        Some(crate::SessionReplayError::Ensemble(_))
    ));
    assert_eq!(
        error.downcast_ref::<UnsupportedHistory>().unwrap().line,
        Some(3)
    );
}

#[test]
fn required_batch_append_failure_keeps_memory_and_disk_unchanged() {
    let directory = tempfile::tempdir().unwrap();
    let mut conversation = Conversation::new(TranscriptWriter::create(directory.path()).unwrap());
    conversation.push_required(messages().remove(0)).unwrap();
    let original = std::fs::read(conversation.path()).unwrap();
    let items = conversation.items().to_vec();
    conversation.writer.file =
        TranscriptFile::Writable(std::fs::File::open(conversation.path()).unwrap());
    assert!(conversation.push_required_batch(messages()).is_err());
    assert_eq!(conversation.items(), items);
    assert_eq!(std::fs::read(conversation.path()).unwrap(), original);
    assert!(conversation.persistence_error().is_some());
    conversation.ensure_durable().unwrap();
    conversation.push_required_batch(messages()).unwrap();
    assert_eq!(load(conversation.path()).unwrap(), conversation.items());
}

#[test]
fn zt3_contract_and_marker_are_one_transaction() {
    use serde_json::json;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sample.jsonl");
    let header = crate::fixture_header("sample");
    let prompt = json!({"type":"prompt.user","content":[{"type":"text","text":"list"}],"contract":{"id":"30210edf-66a0-4fe9-b24b-3bda7712a31d","behavior":"standard","template":1}});
    let marker = json!({"type":"request.boundary"});
    let commit = json!({"type":"commit","events":[prompt,marker]});
    std::fs::write(&path, format!("{header}\n{commit}")).unwrap();
    let loaded = load_report(&path).unwrap();
    assert_eq!(loaded.items().len(), 2);
    assert_eq!(loaded.items().source_location(1).unwrap().event, 2);
    let mut conversation =
        Conversation::from_loaded(TranscriptWriter::append_loaded(&loaded).unwrap(), loaded)
            .unwrap();
    conversation
        .commit_anchored(
            None,
            vec![TranscriptItem::Message(Message::assistant("ok"))],
            None,
        )
        .unwrap();
    assert_eq!(load(&path).unwrap(), conversation.items());
    let correct = std::fs::read_to_string(&path).unwrap();
    assert!(correct.starts_with(&format!("{header}\n{commit}\n")));
    for invalid in [
        json!({"type":"commit","events":[]}),
        json!({"type":"commit","events":[commit]}),
        json!({"type":"commit","events":[prompt]}),
        json!({"type":"commit","events":[marker,prompt]}),
        json!({"type":"commit","events":[prompt,marker,marker]}),
        json!({"type":"commit","events":[prompt,{"type":"turn.error","error":"later"},marker]}),
        json!({"type":"commit","events":[prompt,{"type":"request.boundary","id":"duplicate"}]}),
        json!({"type":"commit","events":[prompt,marker],"seq":34}),
        json!({"type":"commit","events":[{"type":"assistant.plain","role":"system","content":"arbitrary"}]}),
        json!({"type":"commit","events":[{"type":"future"}]}),
    ] {
        let record = invalid.to_string();
        for tail in [&record[..], &record[..record.len() - 1]] {
            let raw = format!("{header}\n{tail}");
            std::fs::write(&path, &raw).unwrap();
            assert!(TranscriptWriter::append_to(path.clone()).is_err(), "{raw}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        }
    }
}
