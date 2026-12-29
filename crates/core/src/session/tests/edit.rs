use super::*;
use zevria_session_api::TurnEvent;

#[tokio::test]
async fn submit_edit_replaces_the_message_and_rewrites_the_transcript() {
    let provider = ScriptedProvider::new([
        Ok(Message::assistant("first answer")),
        Ok(Message::assistant("second answer")),
        Ok(Message::assistant("revised answer")),
    ]);
    let requests = provider.requests.clone();
    let tools = RegistryBuilder::new().build();
    let (_directory, transcript) = test_transcript();
    let mut engine = SessionEngine::new(
        provider,
        tools,
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .expect("valid engine");
    let (events, mut receiver) = session_event_channel(1024);

    engine
        .handle_command(
            SessionCommand::Turn(crate::session::TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                text: "first".into(),
                mode: SessionMode::Build,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    engine
        .handle_command(
            SessionCommand::Turn(crate::session::TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                text: "second".into(),
                mode: SessionMode::Build,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    engine
        .handle_command(
            prompt_message_edit(0, "first revised", SessionMode::Build),
            &events,
        )
        .await
        .unwrap();

    // The target and everything after it are gone; the revision runs as
    // the newest turn with a fresh request history.
    assert_eq!(
        engine.history(),
        vec![
            Message::user("first revised"),
            Message::assistant("revised answer")
        ]
    );
    {
        let requests = requests.lock().expect("requests lock");
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2].prompt, Message::user("first revised"));
        assert!(requests[2].history.is_empty());
    }
    // The persisted transcript drops the edited turn's items too.
    let loaded = zevria_transcript::transcript::load(engine.conversation().path())
        .expect("transcript loads");
    assert_eq!(
        conversation_records(&loaded),
        vec![
            TranscriptItem::Message(Message::user("first revised")),
            TranscriptItem::Message(Message::assistant("revised answer")),
        ]
    );
    // The live TurnStarted carried the revision as the newest turn.
    let started = collect_events(&mut receiver)
        .await
        .into_iter()
        .filter_map(|event| match event {
            SessionEvent::Turn(TurnEvent::Started { message, .. }) => Some(message),
            _ => None,
        })
        .next_back()
        .expect("a turn started");
    assert_eq!(started, Message::user("first revised"));
}

#[tokio::test]
async fn side_chat_edit_rejects_before_commit_and_keeps_an_accepted_provider_failure() {
    use zevria_foundation::{RequestBehavior, SideChatId, SideChatOrigin};
    use zevria_session_api::{TranscriptEdit, TranscriptEditReplacement, TranscriptEditTarget};
    use zevria_transcript::{Conversation, SideChatFork, transcript};
    let dir = tempfile::tempdir().unwrap();
    let mut parent = Conversation::new(
        TranscriptWriter::allocate(&transcript::sessions_dir(dir.path())).unwrap(),
    );
    parent
        .commit_anchored(
            None,
            vec![TranscriptItem::Message(Message::user("inherited"))],
            None,
        )
        .unwrap();
    let id = SideChatId::random();
    let fork = SideChatFork {
        origin: SideChatOrigin {
            version: 1,
            id,
            parent_session_id: parent.session_id().into(),
            title: "original".into(),
            forked_mode: SessionMode::Plan,
            forked_model_role: ModelRole::Plan,
            forked_profile: test_profile(),
            forked_reasoning: zevria_foundation::ReasoningLevel::Medium,
            forked_service_tier: None,
            inherited_turn_count: 1,
            quoted_excerpt: Some("fixed selection".into()),
        },
        instructions: "fixed".into(),
        initial_tools: Default::default(),
        skills_enabled: false,
    };
    let seed = parent.parent_prefix().unwrap().bind(&fork, None).unwrap();
    let writer = TranscriptWriter::allocate_with_id(
        &transcript::side_chats_dir(dir.path(), parent.session_id()),
        &id.to_string(),
    )
    .unwrap();
    let mut engine = SessionEngine::builder(
        ScriptedProvider::new([
            Ok(Message::assistant("old answer")),
            Err(anyhow::anyhow!("provider failed")),
        ]),
        RegistryBuilder::new().build(),
        test_policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_fork(&seed)
    .unwrap()
    .with_read_only_side_chat(crate::SideChatReadOnlyConfig {
        quoted_excerpt: fork.origin.quoted_excerpt,
        skills_enabled: false,
        mode: SessionMode::Plan,
        instructions: fork.instructions.into(),
        frozen_tools: Arc::new(fork.initial_tools),
        mcp_tools: None,
        mcp: None,
    })
    .with_compaction_policy(test_compaction_policy(4000, 95, 0))
    .build()
    .unwrap();
    let (events, mut receiver) = session_event_channel(256);
    let behavior = RequestBehavior::SideChat;
    let mode = SessionMode::Plan;
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                text: "initial".into(),
                behavior,
                mode,
                references: vec![],
            }),
            &events,
        )
        .await
        .unwrap();
    let _ = collect_events(&mut receiver).await;
    let original = engine.conversation.items().to_vec();
    assert_eq!(engine.conversation.side_prompt_position(0), Some(3));
    let resets = engine.provider.resets;
    let edit = |n, mode, behavior, text| {
        SessionCommand::Turn(TurnCommand::EditTranscript(TranscriptEdit {
            target: TranscriptEditTarget::PromptOrdinal(n),
            replacement: TranscriptEditReplacement::Message {
                text,
                mode,
                behavior,
                references: vec![],
            },
        }))
    };
    for invalid in [
        edit(1, mode, behavior, "no target".into()),
        edit(0, mode, RequestBehavior::Standard, "wrong intent".into()),
        edit(0, SessionMode::Build, behavior, "wrong mode".into()),
        edit(0, mode, behavior, "too large ".repeat(10_000).into()),
    ] {
        engine.handle_command(invalid, &events).await.unwrap();
        let updates = collect_events(&mut receiver).await;
        assert!(
            updates
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { .. }))),
            "{updates:?}"
        );
        assert_eq!(engine.conversation.items(), original);
        assert_eq!(
            transcript::load(engine.conversation.path()).unwrap(),
            original
        );
        assert_eq!(engine.provider.resets, resets);
    }
    engine
        .handle_command(edit(0, mode, behavior, "replaced".into()), &events)
        .await
        .unwrap();
    let updates = collect_events(&mut receiver).await;
    assert!(
        updates
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Started { .. }))),
        "{updates:?}"
    );
    assert!(
        updates
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. }))),
        "{updates:?}"
    );
    assert!(engine.provider.resets > resets);
    let local = engine.conversation.side_prompt_position(0).unwrap();
    assert!(
        matches!(engine.conversation.items().get(local), Some(TranscriptItem::RequestPrompt { message, references: Some(r), .. }) if message == &Message::user("replaced") && r.quoted_excerpt() == Some("fixed selection"))
    );
    assert_eq!(
        transcript::load(engine.conversation.path()).unwrap(),
        engine.conversation.items()
    );
    assert!(!engine.conversation.items().iter().any(|item| matches!(
        item,
        TranscriptItem::Plan(_) | TranscriptItem::Compaction(_)
    )));
}

#[tokio::test]
async fn edit_references_survive_acceptance_and_replay_and_invalidate_the_old_fork() {
    use zevria_foundation::{RequestBehavior, SideChatId, SideChatReferenceAttachment};
    use zevria_session_api::{TranscriptEditReplacement, TranscriptEditTarget};

    let provider = ScriptedProvider::new([
        Ok(Message::assistant("first answer")),
        Ok(Message::assistant("revised answer")),
    ]);
    let requests = provider.requests.clone();
    let (_directory, transcript) = test_transcript();
    let mut engine = SessionEngine::new(
        provider,
        RegistryBuilder::new().build(),
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_mode_management();
    let (side, _commands) = tokio::sync::mpsc::unbounded_channel();
    let parent = engine.enable_side_chats(side);
    let empty = parent.borrow().clone().unwrap();
    assert_eq!(empty.inherited_turn_count, 0);
    let (events, mut receiver) = session_event_channel(64);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                text: "first".into(),
                mode: SessionMode::Build,
                behavior: RequestBehavior::Standard,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    let committed = parent.borrow().clone().unwrap();
    assert_eq!(committed.inherited_turn_count, 1);
    assert!(
        committed.prefix.is_some(),
        "a safe view accompanies the published cursor"
    );
    assert_eq!(committed.safe_len, engine.conversation.items().len());
    assert!(committed.safe_len > empty.safe_len && empty.still_current());

    engine
        .handle_command(
            SessionCommand::Manage(ManagementCommand::SetMode {
                request_id: "plan-before-fork".into(),
                mode: SessionMode::Plan,
            }),
            &events,
        )
        .await
        .unwrap();
    let plan = parent.borrow().clone().unwrap();
    assert_eq!(
        (plan.mode, plan.policy.model_role),
        (SessionMode::Plan, ModelRole::Plan)
    );
    assert_eq!(plan.inherited_turn_count, 1);

    let mut files = zevria_foundation::FileSelections::default();
    files
        .push(zevria_foundation::FileSelectionReference {
            path: "missing & file.rs".into(),
            start_line: 8,
            end_line: 8,
            start_column: Some(2),
            end_column: Some(5),
            excerpt: "a<b>".into(),
        })
        .unwrap();
    let id = SideChatId::random();
    let reference = SideChatReferenceAttachment {
        id,
        short_id: id.short(),
        title: "Review notes".into(),
        turn_ordinal: Some(1),
        question_preview: "What was checked?".into(),
        excerpt: "The parser handles empty records.".into(),
    };
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::EditTranscript(
                zevria_session_api::TranscriptEdit {
                    target: TranscriptEditTarget::PromptOrdinal(0),
                    replacement: TranscriptEditReplacement::Message {
                        text: zevria_content::UserPrompt::from(format!(
                            "Revisit @side:{}#1",
                            id.short()
                        ))
                        .with_file_selections(files.clone()),
                        mode: SessionMode::Plan,
                        behavior: RequestBehavior::Standard,
                        references: vec![reference.clone()],
                    },
                },
            )),
            &events,
        )
        .await
        .unwrap();
    assert!(
        !committed.still_current(),
        "a rewrite must invalidate a captured fork"
    );
    let rewritten = parent.borrow().clone().unwrap();
    assert!(rewritten.still_current());
    assert!(rewritten.prefix.is_some());
    assert!(
        !zevria_transcript::side_chats_dir(_directory.path(), engine.conversation.session_id())
            .join("snapshots")
            .exists(),
        "unreferenced edits do not archive"
    );
    assert_eq!(rewritten.inherited_turn_count, 1);
    assert_eq!(rewritten.safe_len, engine.conversation.items().len());
    let events = collect_events(&mut receiver).await;
    assert!(events.iter().any(|event| matches!(event,
        SessionEvent::Turn(TurnEvent::Started { references, selections, message, .. }) if references == std::slice::from_ref(&reference) && selections.files() == &files && message == &Message::user(format!("Revisit @side:{}#1", id.short()))
    )));
    let items = zevria_transcript::transcript::load(engine.conversation.path()).unwrap();
    assert!(items.iter().any(|item| matches!(item,
        TranscriptItem::RequestPrompt { references: Some(references), .. }
            if references.attachments() == std::slice::from_ref(&reference) && references.selections().files() == &files
    )));
    let requests = requests.lock().unwrap();
    let sent = zevria_content::UserPrompt::from_message(&requests[1].prompt)
        .unwrap()
        .text_projection();
    assert!(sent.contains(&reference.excerpt));
    assert_eq!(sent.matches("<file_selection ").count(), 1);
    assert!(sent.contains("path=\"missing &amp; file.rs\" start_line=\"8\" end_line=\"8\" start_column=\"2\" end_column=\"5\">a&lt;b&gt;</file_selection>"));
}

#[tokio::test]
async fn submit_edit_out_of_range_fails_without_touching_history_or_transcript() {
    let provider = ScriptedProvider::new([Ok(Message::assistant("answer"))]);
    let tools = RegistryBuilder::new().build();
    let (_directory, transcript) = test_transcript();
    let mut engine = SessionEngine::new(
        provider,
        tools,
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .expect("valid engine");
    let (events, mut receiver) = session_event_channel(1024);
    engine
        .handle_command(
            SessionCommand::Turn(crate::session::TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                text: "question".into(),
                mode: SessionMode::Build,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();

    let before = engine.history().to_vec();
    let before_items = engine.conversation.items().to_vec();
    engine
        .handle_command(
            // The session holds exactly one prompt, numbered zero.
            prompt_message_edit(1, "revised", SessionMode::Build),
            &events,
        )
        .await
        .unwrap();

    assert_eq!(engine.history(), before);
    assert_eq!(engine.conversation.items(), before_items);
    let loaded = zevria_transcript::transcript::load(engine.conversation().path())
        .expect("transcript loads");
    assert_eq!(
        conversation_records(&loaded),
        vec![
            TranscriptItem::Message(Message::user("question")),
            TranscriptItem::Message(Message::assistant("answer")),
        ],
        "a stale edit address must not append through the old tail"
    );
    assert!(
        collect_events(&mut receiver)
            .await
            .iter()
            .any(|event| { matches!(event, SessionEvent::Turn(TurnEvent::Rejected { .. })) })
    );
}

#[tokio::test]
async fn submit_edit_on_a_resumed_session_rewrites_the_reopened_transcript() {
    let provider = ScriptedProvider::new([Ok(Message::assistant("new answer"))]);
    let requests = provider.requests.clone();
    let tools = RegistryBuilder::new().build();
    let (directory, mut transcript) = test_transcript();
    let prior = vec![
        TranscriptItem::Message(Message::user("old question")),
        TranscriptItem::provider_message(ProviderReplay::openai_responses(
            test_profile(),
            vec![json!({
                "type": "message",
                "id": "msg_old",
                "role": "assistant",
                "status": "completed",
                "content": [{"type": "output_text", "text": "old answer"}]
            })],
        ))
        .expect("native replay should derive a message"),
    ];
    for item in &prior {
        transcript.append(item).expect("append should succeed");
    }
    let mut engine = SessionEngine::new(
        provider,
        tools,
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .expect("valid engine")
    .with_fixture(prior)
    .unwrap();
    let (events, _receiver) = session_event_channel(1024);

    engine
        .handle_command(
            prompt_message_edit(0, "edited question", SessionMode::Build),
            &events,
        )
        .await
        .unwrap();

    assert_eq!(
        engine.history(),
        vec![
            Message::user("edited question"),
            Message::assistant("new answer")
        ]
    );
    {
        let requests = requests.lock().expect("requests lock");
        assert!(requests[0].history.is_empty());
    }
    // The resumed session's file on disk is truncated to the edit point.
    let reloaded = zevria_transcript::transcript::load(
        &directory
            .path()
            .join(format!("{}.jsonl", engine.conversation().session_id())),
    )
    .expect("transcript reloads");
    assert_eq!(
        conversation_records(&reloaded),
        vec![
            TranscriptItem::Message(Message::user("edited question")),
            TranscriptItem::Message(Message::assistant("new answer")),
        ]
    );
}

#[tokio::test]
async fn submit_edit_addresses_the_numbered_prompt_not_the_last_matching_text() {
    let provider = ScriptedProvider::new([
        Ok(Message::assistant("first answer")),
        Ok(Message::assistant("middle answer")),
        Ok(Message::assistant("last answer")),
        Ok(Message::assistant("revised answer")),
    ]);
    let tools = RegistryBuilder::new().build();
    let (_directory, transcript) = test_transcript();
    let mut engine = SessionEngine::new(
        provider,
        tools,
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .expect("valid engine");
    let (events, _receiver) = session_event_channel(1024);
    // Repeating a prompt verbatim is ordinary ("continue", "yes"), so the
    // ordinal — not the text — has to decide which turn is replaced.
    for text in ["continue", "middle", "continue"] {
        engine
            .handle_command(
                SessionCommand::Turn(crate::session::TurnCommand::Submit {
                    behavior: zevria_foundation::RequestBehavior::Standard,
                    text: text.into(),
                    mode: SessionMode::Build,
                    references: Vec::new(),
                }),
                &events,
            )
            .await
            .unwrap();
    }

    engine
        .handle_command(
            prompt_message_edit(0, "continue please", SessionMode::Build),
            &events,
        )
        .await
        .unwrap();

    // The *first* "continue" is replaced, taking the later duplicate and
    // everything between them with it.
    assert_eq!(
        engine.history(),
        vec![
            Message::user("continue please"),
            Message::assistant("revised answer")
        ]
    );
    let loaded = zevria_transcript::transcript::load(engine.conversation().path())
        .expect("transcript loads");
    assert_eq!(
        conversation_records(&loaded),
        vec![
            TranscriptItem::Message(Message::user("continue please")),
            TranscriptItem::Message(Message::assistant("revised answer")),
        ]
    );
}
