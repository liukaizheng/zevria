//! Exact image measurement is needed only until compatible usage covers it.

#[tokio::test]
async fn side_chat_never_summarizes_a_frozen_prefix() {
    use zevria_foundation::{RequestBehavior, SideChatId, SideChatOrigin};
    for (threshold, provider_rejects) in [(10, false), (95, true)] {
        let (_directory, transcript) = test_transcript();
        let instructions = "Frozen parent instructions";
        let fork = zevria_transcript::SideChatFork {
            origin: SideChatOrigin {
                version: 1,
                id: SideChatId::random(),
                parent_session_id: "parent".into(),
                title: "Test fork".into(),
                forked_mode: SessionMode::Plan,
                forked_model_role: ModelRole::Plan,
                forked_profile: ModelProfileRef::new("fake", "test-model"),
                forked_reasoning: zevria_foundation::ReasoningLevel::Medium,
                forked_service_tier: None,
                inherited_turn_count: 1,
                quoted_excerpt: None,
            },
            instructions: instructions.into(),
            initial_tools: ToolDeclarations::default(),
            skills_enabled: false,
        };
        let response = if provider_rejects {
            Err(
                zevria_model::ModelInputTooLarge::pre_execution(anyhow::anyhow!("window full"))
                    .into(),
            )
        } else {
            response(Message::assistant("done"), true)
        };
        let mut engine = SessionEngine::builder(
            ScriptedProvider::with_model_responses(vec![response]),
            RegistryBuilder::new().build(),
            test_policies(),
            transcript,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_transcript_items(vec![
            TranscriptItem::SideChatOrigin(Box::new(fork)),
            TranscriptItem::SessionMode(SessionMode::Build),
            TranscriptItem::Message(Message::user("parent question with context ".repeat(400))),
            TranscriptItem::SideChatForkBoundary,
        ])
        .unwrap()
        .with_read_only_side_chat(crate::SideChatReadOnlyConfig {
            quoted_excerpt: None,
            skills_enabled: false,
            mode: SessionMode::Plan,
            instructions: Arc::from(instructions),
            frozen_tools: Arc::new(ToolDeclarations::default()),
            mcp_tools: None,
            mcp: None,
        })
        .with_compaction_policy(test_compaction_policy(10_000, threshold, 0))
        .build()
        .unwrap();
        engine.context.arm(ModelRole::Plan);
        let (events, mut receiver) = session_event_channel(256);
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::Submit {
                    text: "How does this work?".into(),
                    mode: SessionMode::Plan,
                    behavior: RequestBehavior::SideChat,
                    references: Vec::new(),
                }),
                &events,
            )
            .await
            .unwrap();
        let updates = collect_events(&mut receiver).await;
        assert!(
            updates.iter().any(|event| match event {
                SessionEvent::Turn(TurnEvent::Completed { .. }) => !provider_rejects,
                SessionEvent::Turn(TurnEvent::Failed { error, .. }) =>
                    provider_rejects && error.contains("context window"),
                _ => false,
            }),
            "{updates:?}"
        );
        assert_eq!(engine.provider.requests.lock().unwrap().len(), 1);
        assert_eq!(
            engine
                .conversation
                .replay()
                .unwrap()
                .instructions
                .persisted_mode(),
            Some(SessionMode::Build)
        );
        assert!(
            !engine
                .conversation
                .items()
                .iter()
                .any(|item| matches!(item, TranscriptItem::Compaction(_)))
        );
    }
}

#[tokio::test]
async fn side_chat_rejects_non_side_commands_and_reports_disabled_compaction_over_limit() {
    use zevria_foundation::{
        RequestBehavior, SideChatId, SideChatOrigin, SideChatReferenceAttachment,
    };
    let (_directory, transcript) = test_transcript();
    let instructions = "Frozen parent instructions";
    let fork = zevria_transcript::SideChatFork {
        origin: SideChatOrigin {
            version: 1,
            id: SideChatId::random(),
            parent_session_id: "parent".into(),
            title: "Test fork".into(),
            forked_mode: SessionMode::Build,
            forked_model_role: ModelRole::Build,
            forked_profile: ModelProfileRef::new("fake", "test-model"),
            forked_reasoning: zevria_foundation::ReasoningLevel::Medium,
            forked_service_tier: None,
            inherited_turn_count: 1,
            quoted_excerpt: None,
        },
        instructions: instructions.into(),
        initial_tools: ToolDeclarations::default(),
        skills_enabled: false,
    };
    let mut engine = SessionEngine::builder(
        ScriptedProvider::with_model_responses(Vec::new()),
        RegistryBuilder::new().build(),
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_transcript_items(vec![
        TranscriptItem::SideChatOrigin(Box::new(fork)),
        TranscriptItem::Message(Message::user("parent question with context ".repeat(200))),
        TranscriptItem::SideChatForkBoundary,
    ])
    .unwrap()
    .with_compaction_policy(test_compaction_policy(400, 10, 0))
    .with_read_only_side_chat(crate::SideChatReadOnlyConfig {
        quoted_excerpt: None,
        skills_enabled: false,
        mode: SessionMode::Build,
        instructions: Arc::from(instructions),
        frozen_tools: Arc::new(ToolDeclarations::default()),
        mcp_tools: None,
        mcp: None,
    })
    .build()
    .unwrap();
    engine.context.arm(ModelRole::Build);

    let reference = SideChatReferenceAttachment {
        id: SideChatId::random(),
        short_id: "sc-12345678".into(),
        title: "Other side".into(),
        turn_ordinal: Some(1),
        question_preview: "q".into(),
        excerpt: "a".into(),
    };
    for command in [
        TurnCommand::Submit {
            text: "not side behavior".into(),
            mode: SessionMode::Build,
            behavior: RequestBehavior::Standard,
            references: Vec::new(),
        },
        TurnCommand::Submit {
            text: "orchestrate rejected".into(),
            mode: SessionMode::Build,
            behavior: RequestBehavior::Orchestrate,
            references: Vec::new(),
        },
        TurnCommand::Submit {
            text: "nested ref".into(),
            mode: SessionMode::Build,
            behavior: RequestBehavior::SideChat,
            references: vec![reference],
        },
        TurnCommand::Compact {
            mode: SessionMode::Build,
        },
    ] {
        let (events, mut receiver) = session_event_channel(64);
        engine
            .handle_command(SessionCommand::Turn(command), &events)
            .await
            .unwrap();
        let updates = collect_events(&mut receiver).await;
        assert!(
            updates.iter().any(|event| matches!(
                event,
                SessionEvent::Turn(TurnEvent::Rejected { error, .. })
                if error.contains("only Side Chat message submission")
            )),
            "{updates:?}"
        );
    }

    let (events, mut receiver) = session_event_channel(64);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                text: "too large for tiny limit ".repeat(120).into(),
                mode: SessionMode::Build,
                behavior: RequestBehavior::SideChat,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    let updates = collect_events(&mut receiver).await;
    assert!(
        updates.iter().any(|event| matches!(
            event,
            SessionEvent::Turn(TurnEvent::Rejected { error, .. })
            if error.contains("automatic compaction is disabled for Side Chat")
        )),
        "{updates:?}"
    );
    assert!(engine.provider.requests.lock().unwrap().is_empty());
}

#[test]
fn persisted_same_mode_append_preserves_measured_image_baseline() {
    use crate::session::kernel::records::{RecordChange, TurnAnchor};
    let (_directory, transcript) = test_transcript();
    let mut engine = SessionEngine::new(
        ScriptedProvider::new([]),
        RegistryBuilder::new().build(),
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000))
    .with_mode_management();
    // Establish a real persisted root mode before reporting provider usage.
    engine
        .commit(RecordChange::anchored(
            TurnAnchor::Append,
            vec![TranscriptItem::Message(image_prompt().to_message())],
            SessionMode::Build,
        ))
        .unwrap();
    let policy = engine.policies.policy(SessionMode::Build).clone();
    engine.reconcile_before_dispatch(&policy).unwrap();
    engine.report_provider_usage(&policy, 172_483).unwrap();
    let profile = engine.context_policy(ModelRole::Build).profile.clone();
    let before = engine.conversation.items().len();
    let committed = engine
        .commit(RecordChange::anchored(
            TurnAnchor::Append,
            vec![TranscriptItem::Message(Message::user("commit the changes"))],
            SessionMode::Build,
        ))
        .unwrap();
    assert_eq!(
        committed.range.start, before,
        "only the committed suffix is new"
    );
    assert_eq!(
        engine.context.usage[&profile].last_provider_total,
        Some(172_483)
    );
    assert!(!engine.context.usage[&profile].unmeasured_images);
}
use super::*;
use zevria_session_api::TurnEvent;

fn image_prompt() -> zevria_content::UserPrompt {
    zevria_content::UserPrompt::new(vec![zevria_content::PromptBlock::Image(
        zevria_content::PromptImage::from_rgba(1, 1, &[1, 2, 3, 255]).unwrap(),
    )])
    .unwrap()
}

fn response(message: Message, usage: bool) -> anyhow::Result<ModelResponse> {
    Ok(
        ModelResponse::plain(message)?.with_usage(usage.then_some(TokenUsage {
            input_tokens: 11_000,
            cached_tokens: 10_000,
            output_tokens: 1_000,
            total_tokens: 12_000,
        })),
    )
}

#[tokio::test]
async fn three_image_tool_rounds_count_once_when_usage_covers_images_and_recount_new_batches() {
    for usage in [true, false] {
        let (_directory, transcript) = test_transcript();
        let responses = (0..3)
            .map(|index| {
                response(
                    Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
                        tool_call(&format!("image-call-{index}"), "echo"),
                    ])),
                    usage,
                )
            })
            .chain((0..4).map(|_| response(Message::assistant("done"), usage)));
        let provider = ScriptedProvider::with_model_responses(responses)
            .with_input_counts((0..8).map(|_| Ok(InputTokenCount::Exact(15_000))));
        let counts = provider.input_count_calls.clone();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let tools = RegistryBuilder::new()
            .tool(EchoTool {
                calls: calls.clone(),
            })
            .build();
        let mut engine = SessionEngine::new(
            provider,
            tools,
            test_policies(),
            transcript,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000));
        let (events, mut receiver) = session_event_channel(256);
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::Submit {
                    behavior: zevria_foundation::RequestBehavior::Standard,
                    text: image_prompt(),
                    mode: SessionMode::Build,
                    references: Vec::new(),
                }),
                &events,
            )
            .await
            .unwrap();
        let updates = collect_events(&mut receiver).await;
        assert!(
            updates
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
        );
        assert!(!updates.iter().any(|event| matches!(
            event,
            SessionEvent::Turn(TurnEvent::Failed { .. })
                | SessionEvent::Turn(TurnEvent::Rejected { .. })
        )));
        assert_eq!(engine.provider.requests.lock().unwrap().len(), 4);
        assert_eq!(calls.lock().unwrap().len(), 3);
        assert_eq!(
            counts.load(Ordering::SeqCst),
            if usage { 1 } else { 4 },
            "absent usage must not invent an image baseline"
        );
        if !usage {
            continue;
        }
        // A new image batch counts once; following text with old images reuses
        // the compatible baseline. A different request shape must count again.
        for (prompt, mode, expected) in [
            (image_prompt(), SessionMode::Build, 2),
            ("text only".into(), SessionMode::Build, 2),
            ("different policy".into(), SessionMode::Plan, 3),
        ] {
            engine
                .handle_command(
                    SessionCommand::Turn(TurnCommand::Submit {
                        behavior: zevria_foundation::RequestBehavior::Standard,
                        text: prompt,
                        mode,
                        references: Vec::new(),
                    }),
                    &events,
                )
                .await
                .unwrap();
            let updates = collect_events(&mut receiver).await;
            assert!(
                updates
                    .iter()
                    .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
            );
            assert_eq!(counts.load(Ordering::SeqCst), expected);
        }
        assert_eq!(engine.provider.requests.lock().unwrap().len(), 7);
    }
}

#[tokio::test]
async fn tool_result_images_trigger_exact_counts_and_usage_covers_only_existing_batches() {
    for usage in [true, false] {
        let (_directory, transcript) = test_transcript();
        let responses = (0..3)
            .map(|index| {
                response(
                    Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
                        named_tool_call(&format!("tool-image-{index}"), "rich_output", json!({})),
                    ])),
                    usage,
                )
            })
            .chain((0..2).map(|_| response(Message::assistant("done"), usage)));
        let provider = ScriptedProvider::with_model_responses(responses)
            .with_input_counts((0..8).map(|_| Ok(InputTokenCount::Exact(15_000))));
        let counts = provider.input_count_calls.clone();
        let tools = RegistryBuilder::new()
            .tool(RichOutputTestTool(
                zevria_tool_runtime::ToolOutput::content(vec![
                    ToolResultContent::text("image summary"),
                    zevria_content::PromptImage::from_rgba(1, 1, &[1, 2, 3, 255])
                        .unwrap()
                        .to_tool_result_content(),
                ])
                .unwrap(),
            ))
            .build();
        let mut engine = SessionEngine::new(
            provider,
            tools,
            test_policies(),
            transcript,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000));
        let (events, mut receiver) = session_event_channel(256);
        for (text, expected) in [
            ("read three images", 3),
            ("text follow-up", if usage { 3 } else { 4 }),
        ] {
            engine
                .handle_command(
                    SessionCommand::Turn(TurnCommand::Submit {
                        behavior: zevria_foundation::RequestBehavior::Standard,
                        text: text.into(),
                        mode: SessionMode::Build,
                        references: Vec::new(),
                    }),
                    &events,
                )
                .await
                .unwrap();
            let updates = collect_events(&mut receiver).await;
            assert!(
                updates
                    .iter()
                    .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
            );
            assert!(!updates.iter().any(|event| matches!(
                event,
                SessionEvent::Turn(TurnEvent::Failed { .. })
                    | SessionEvent::Turn(TurnEvent::Rejected { .. })
            )));
            assert_eq!(
                counts.load(Ordering::SeqCst),
                expected,
                "usage={usage}, prompt={text}"
            );
        }
        let requests = engine.provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests[0].prompt.images().next().is_none());
        assert_eq!(requests[1].prompt.images().count(), 1);
        assert!(engine.conversation.has_images());
    }
}

#[tokio::test]
async fn measured_images_still_count_near_the_trigger() {
    let (_directory, transcript) = test_transcript();
    let provider =
        ScriptedProvider::new([]).with_input_counts([Ok(InputTokenCount::Exact(50_000))]);
    let counts = provider.input_count_calls.clone();
    let mut engine = SessionEngine::new(
        provider,
        RegistryBuilder::new().build(),
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000));
    let policy = engine.policies.policy(SessionMode::Build).clone();
    engine.reconcile_before_dispatch(&policy).unwrap();
    engine
        .commit(TranscriptItem::Message(image_prompt().to_message()))
        .unwrap();
    engine.report_provider_usage(&policy, 900_001).unwrap();
    let profile = engine.context_policy(ModelRole::Build).profile.clone();
    assert!(!engine.context.usage[&profile].unmeasured_images);
    let (events, _receiver) = session_event_channel(32);
    let progress = ProgressReporter::for_turn(
        events,
        TurnContext::new(TurnId::new(1), SessionMode::Build, CancellationToken::new()),
        ModelRole::Build,
        engine.context_policy(ModelRole::Build),
    );
    let snapshot = engine
        .assess_current_request(&policy, &progress, true, false)
        .await
        .unwrap();
    assert_eq!(counts.load(Ordering::SeqCst), 1);
    assert_eq!(snapshot.source, ContextTokenSource::Exact);
    assert_eq!(snapshot.projected_input_tokens, Some(50_000));
}

#[tokio::test]
async fn image_flags_are_profile_local_and_reestimation_discards_measurement() {
    let (_directory, transcript) = test_transcript();
    let mut engine = SessionEngine::new(
        ScriptedProvider::new([]),
        RegistryBuilder::new().build(),
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_compaction_policy(role_compaction_policy(
        90,
        ("build", 1_000_000, 20_000),
        ("plan", 1_000_000, 20_000),
        ("review", 1_000_000, 20_000),
        ("explore", 1_000_000, 20_000),
        ("builder", 1_000_000, 20_000),
    ));
    let policy = engine.policies.policy(SessionMode::Build).clone();
    engine.reconcile_before_dispatch(&policy).unwrap();
    engine
        .commit(TranscriptItem::Message(image_prompt().to_message()))
        .unwrap();
    assert!(
        engine
            .context
            .usage
            .values()
            .all(|tracker| tracker.unmeasured_images)
    );
    let profile = engine.context_policy(ModelRole::Build).profile.clone();
    engine.report_provider_usage(&policy, 12_000).unwrap();
    assert!(!engine.context.usage[&profile].unmeasured_images);
    assert!(
        engine
            .context
            .usage
            .iter()
            .filter(|(key, _)| *key != &profile)
            .all(|(_, tracker)| tracker.unmeasured_images)
    );
    engine
        .commit(TranscriptItem::Message(Message::user("text only")))
        .unwrap();
    assert!(!engine.context.usage[&profile].unmeasured_images);
    engine
        .commit(TranscriptItem::Message(image_prompt().to_message()))
        .unwrap();
    assert!(engine.context.usage[&profile].unmeasured_images);
    engine.report_provider_usage(&policy, 12_000).unwrap();
    engine.reestimate_context_usage();
    assert!(
        engine
            .context
            .usage
            .values()
            .all(|tracker| tracker.unmeasured_images && tracker.last_provider_total.is_none())
    );
}

#[tokio::test]
async fn quoted_user_turn_survives_first_dispatch_window_rejection() {
    let (_directory, transcript) = test_transcript();
    let provider = ScriptedProvider::with_model_responses(vec![
        response(Message::assistant("older reply"), true),
        Err(zevria_model::ModelInputTooLarge::pre_execution(anyhow::anyhow!("test limit")).into()),
        response(Message::assistant("older summary"), false),
        response(Message::assistant("done"), true),
    ]);
    let mut engine = SessionEngine::new(
        provider,
        RegistryBuilder::new().build(),
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000));
    let (events, mut receiver) = session_event_channel(256);
    let mut files = zevria_foundation::FileSelections::default();
    files
        .push(zevria_foundation::FileSelectionReference {
            path: "a.rs".into(),
            start_line: 8,
            end_line: 8,
            start_column: None,
            end_column: None,
            excerpt: "original snapshot".into(),
        })
        .unwrap();
    for text in [
        "older request".into(),
        image_prompt().with_file_selections(files),
    ] {
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::Submit {
                    behavior: zevria_foundation::RequestBehavior::Standard,
                    text,
                    mode: SessionMode::Build,
                    references: vec![],
                }),
                &events,
            )
            .await
            .unwrap();
    }
    let updates = collect_events(&mut receiver).await;
    assert_eq!(
        updates
            .iter()
            .filter(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
            .count(),
        2
    );
    let requests = engine.provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[1].prompt, requests[3].prompt);
    let text = zevria_content::UserPrompt::from_message(&requests[3].prompt).unwrap();
    assert!(text.has_images());
    assert_eq!(
        text.text_projection().matches("original snapshot").count(),
        1
    );
}

fn mid_turn_recovery_provider(reject_again: bool) -> ScriptedProvider {
    let rejection = || {
        Err(
            zevria_model::ModelInputTooLarge::pre_execution(anyhow::anyhow!(
                "synthetic pre-execution token rejection"
            ))
            .into(),
        )
    };
    ScriptedProvider::with_model_responses([
        response(
            Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
                tool_call("once", "echo"),
            ])),
            true,
        ),
        rejection(),
        response(Message::assistant("compact summary"), false),
        if reject_again {
            rejection()
        } else {
            response(Message::assistant("done after recovery"), true)
        },
    ])
}

fn recovery_engine(
    provider: ScriptedProvider,
    transcript: TranscriptWriter,
    calls: &Arc<Mutex<Vec<String>>>,
) -> SessionEngine<ScriptedProvider> {
    SessionEngine::new(
        provider,
        RegistryBuilder::new()
            .tool(EchoTool {
                calls: calls.clone(),
            })
            .build(),
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000))
}

#[tokio::test]
async fn safe_token_rejection_compacts_and_retries_only_the_pending_round() {
    for reject_again in [false, true] {
        let (_directory, transcript) = test_transcript();
        let calls = Arc::default();
        let mut engine =
            recovery_engine(mid_turn_recovery_provider(reject_again), transcript, &calls);
        let updates = submit_for_recovery(&mut engine, image_prompt()).await;
        assert_eq!(
            calls.lock().unwrap().len(),
            1,
            "completed local effects must never be rerun"
        );
        assert_eq!(
            engine.provider.requests.lock().unwrap().len(),
            4,
            "two normal attempts plus previous tool round and one synthetic summary"
        );
        assert_eq!(
            engine
                .conversation
                .items()
                .iter()
                .filter(|item| matches!(item, TranscriptItem::Compaction(_)))
                .count(),
            1
        );
        assert_eq!(
            updates
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. }))),
            !reject_again
        );
        assert_eq!(
            updates
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. }))),
            reject_again
        );
        let rejections = engine.conversation.items().iter().filter(|item| matches!(item,TranscriptItem::IncompleteResponse(record) if record.input_rejection.is_some())).collect::<Vec<_>>();
        assert_eq!(
            rejections.len(),
            if reject_again { 2 } else { 1 },
            "every rejected ordinary attempt must be durable"
        );
        assert!(
            rejections
                .iter()
                .all(|item| item.model_request_item().is_none())
        );
        assert!(
            engine
                .provider
                .requests
                .lock()
                .unwrap()
                .iter()
                .all(|request| !serde_json::to_string(&request.history)
                    .unwrap()
                    .contains("Zevria diagnostic")),
            "failed attempt diagnostics must never enter replay input"
        );
        if !reject_again {
            let profile = engine.context_policy(ModelRole::Build).profile.clone();
            assert_eq!(
                engine.context.usage[&profile].last_provider_total,
                Some(12_000)
            );
        }
    }
}

async fn submit_for_recovery(
    engine: &mut SessionEngine<ScriptedProvider>,
    text: zevria_content::UserPrompt,
) -> Vec<SessionEvent> {
    let (events, mut receiver) = session_event_channel(256);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                text,
                mode: SessionMode::Build,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    collect_events(&mut receiver).await
}

async fn assert_admission_after_recovery(retry_succeeded: bool, failed_prompts: usize) {
    let (directory, transcript) = test_transcript();
    let calls = Arc::default();
    let mut live = recovery_engine(
        mid_turn_recovery_provider(!retry_succeeded),
        transcript,
        &calls,
    );
    submit_for_recovery(&mut live, image_prompt()).await;
    for index in 0..failed_prompts {
        live.provider
            .responses
            .push_back(Err(anyhow::anyhow!("failed response")));
        let updates = submit_for_recovery(&mut live, format!("follow-up {index}").into()).await;
        assert!(matches!(
            updates.last(),
            Some(SessionEvent::Turn(TurnEvent::Failed { .. }))
        ));
    }
    let previous = {
        let requests = live.provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 4 + failed_prompts);
        requests.last().unwrap().clone()
    };
    // Structural equality alone would miss a change in declaration key order.
    let prefix_bytes = |request: &CapturedRequest| {
        serde_json::to_vec(&(
            &request.instructions,
            &request.tools,
            &request.input[..previous.input.len()],
        ))
        .unwrap()
    };
    let copy = directory.path().join("copy");
    std::fs::create_dir(&copy).unwrap();
    let path = copy.join(live.conversation.path().file_name().unwrap());
    std::fs::copy(live.conversation.path(), &path).unwrap();
    let mut resumed = recovery_engine(
        ScriptedProvider::new([]),
        TranscriptWriter::append_to(path).unwrap(),
        &calls,
    );
    assert_eq!(live.conversation.items(), resumed.conversation.items());

    // New media forces the same exact measurement even with a live usage baseline.
    let mut first_count = None;
    for engine in [&mut live, &mut resumed] {
        let armed = engine.context.is_armed(ModelRole::Build);
        let records = engine.conversation.items().len();
        let requests = engine.provider.requests.lock().unwrap().len();
        let counts = engine.provider.counted_requests.lock().unwrap().len();
        engine.provider.input_counts.extend([
            Ok(InputTokenCount::Exact(1_100_000)),
            Ok(InputTokenCount::Exact(16_000)),
        ]);
        engine.provider.responses.extend([
            response(Message::assistant("next summary"), false),
            response(Message::assistant("next answer"), true),
        ]);
        let updates = submit_for_recovery(engine, image_prompt()).await;
        let counted = engine.provider.counted_requests.lock().unwrap();
        let measured = &counted[counts..];
        if let Some(live_request) = &first_count {
            assert_eq!(live_request, &measured[0]);
        } else {
            first_count = Some(measured[0].clone());
        }
        assert_eq!(prefix_bytes(&measured[0]), prefix_bytes(&previous));
        let expected = usize::from(retry_succeeded);
        assert_eq!(
            updates
                .iter()
                .filter(|event| matches!(event, SessionEvent::Turn(TurnEvent::Started { .. })))
                .count(),
            expected
        );
        assert_eq!(
            updates
                .iter()
                .filter(|event| matches!(
                    event,
                    SessionEvent::Turn(TurnEvent::CompactionCompleted { .. })
                ))
                .count(),
            expected
        );
        assert_eq!(
            engine
                .conversation
                .items()
                .iter()
                .filter(|item| matches!(item, TranscriptItem::Compaction(_)))
                .count(),
            1 + expected
        );
        assert_eq!(measured.len(), 1 + expected);
        assert_eq!(
            engine.provider.requests.lock().unwrap().len(),
            requests + 2 * expected
        );
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(armed, retry_succeeded);
        if retry_succeeded {
            assert!(matches!(
                updates.last(),
                Some(SessionEvent::Turn(TurnEvent::Completed { .. }))
            ));
            assert_eq!(
                engine.provider.requests.lock().unwrap().last().unwrap(),
                &measured[1]
            );
        } else {
            assert!(
                matches!(updates.last(), Some(SessionEvent::Turn(TurnEvent::Rejected { error, .. })) if error.contains("prompt was not committed"))
            );
            assert_eq!(engine.conversation.items().len(), records);
        }
    }
}

#[tokio::test]
async fn resumed_mid_turn_checkpoint_rearms_after_one_final_answer() {
    assert_admission_after_recovery(true, 0).await;
}

#[tokio::test]
async fn resumed_mid_turn_checkpoint_stays_disarmed_after_failed_prompts() {
    for failed_prompts in 0..=2 {
        assert_admission_after_recovery(false, failed_prompts).await;
    }
}

#[tokio::test]
async fn ambiguous_or_upload_size_failures_never_authorize_context_replay() {
    for error in [
        zevria_model::ModelInputTooLarge::new(anyhow::anyhow!(
            "failed response; hosted execution may have happened"
        ))
        .into(),
        zevria_model::ModelRequestBodyTooLarge(anyhow::anyhow!("HTTP 413")).into(),
        anyhow::anyhow!("authentication failure"),
    ] {
        let (_directory, transcript) = test_transcript();
        let provider = ScriptedProvider::with_model_responses([Err(error)]);
        let mut engine = SessionEngine::new(
            provider,
            RegistryBuilder::new().build(),
            test_policies(),
            transcript,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000));
        let (events, mut receiver) = session_event_channel(128);
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::Submit {
                    behavior: zevria_foundation::RequestBehavior::Standard,
                    text: image_prompt(),
                    mode: SessionMode::Build,
                    references: Vec::new(),
                }),
                &events,
            )
            .await
            .unwrap();
        assert!(
            collect_events(&mut receiver)
                .await
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. })))
        );
        assert_eq!(engine.provider.requests.lock().unwrap().len(), 1);
        assert!(
            !engine
                .conversation
                .items()
                .iter()
                .any(|item| matches!(item, TranscriptItem::Compaction(_)))
        );
    }
}

#[tokio::test]
async fn unresolved_image_admission_is_explicit_and_transitions_back_to_usage() {
    let (_directory, transcript) = test_transcript();
    let provider =
        ScriptedProvider::with_model_responses([response(Message::assistant("measured"), true)]);
    let mut engine = SessionEngine::new(
        provider,
        RegistryBuilder::new().build(),
        test_policies(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000))
    .with_mode_management();
    let (events, mut receiver) = session_event_channel(128);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                text: image_prompt(),
                mode: SessionMode::Build,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    let updates = collect_events(&mut receiver).await;
    let before = updates
        .iter()
        .find_map(|event| match event {
            SessionEvent::Turn(TurnEvent::ContextUsageUpdated { snapshot, .. }) => Some(snapshot),
            _ => None,
        })
        .unwrap();
    assert_eq!(before.projected_input_tokens, None);
    assert_eq!(before.unresolved_media.images, 1);
    assert!(before.known_input_tokens > 0);
    assert!(before.known_input_tokens < 100_000);
    assert_eq!(before.source, ContextTokenSource::IncompleteEstimate);
    assert!(
        updates
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
    );
    let restored = engine.restored_model_contexts().unwrap();
    // An in-memory compatible baseline survives local restoration snapshots.
    assert!(
        restored
            .iter()
            .any(|snapshot| snapshot.model_role == ModelRole::Build
                && snapshot.projected_input_tokens.is_some()
                && snapshot.source == ContextTokenSource::UsagePlusDelta)
    );
    // Losing in-memory measurements (the resume case) derives local facts only.
    engine.reestimate_context_usage();
    assert!(
        engine
            .restored_model_contexts()
            .unwrap()
            .iter()
            .all(|snapshot| snapshot.projected_input_tokens.is_none())
    );
    engine
        .report_provider_usage(&engine.policies.policy(SessionMode::Build).clone(), 12_000)
        .unwrap();
    let policy = engine.policies.policy(SessionMode::Build).clone();
    let (_, usage) = engine.local_context_candidates(&policy).unwrap();
    assert!(usage.unwrap().complete_tokens().is_some());
}

#[tokio::test]
async fn observed_output_hosted_activity_or_accepted_response_veto_pre_execution_marker() {
    struct ObservedFailure {
        kind: u8,
        calls: Arc<AtomicUsize>,
    }
    impl ModelProvider for ObservedFailure {
        fn complete<'a>(
            &'a mut self,
            _request: ModelRequest<'a>,
            progress: ProgressReporter,
        ) -> ProviderFuture<'a> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let mut attempt = zevria_content::ResponseAttempt::new(test_profile());
                if self.kind == 0 {
                    attempt.response_id = Some("accepted-upstream".into());
                } else if self.kind == 1 {
                    attempt
                        .hosted_activity
                        .push(zevria_content::HostedActivity {
                            kind: zevria_content::HostedActivityKind::WebSearch,
                            item_id: None,
                            output_index: 0,
                            status: zevria_content::HostedActivityStatus::Searching,
                            action: None,
                        });
                } else {
                    attempt
                        .presentation
                        .push(zevria_content::AssistantPresentationPart {
                            source: zevria_content::AssistantSourceAddress {
                                output_index: 0,
                                part: zevria_content::AssistantPartIdentity::Tool,
                                item_id: None,
                            },
                            content: zevria_content::AssistantPresentationContent::NativeTool {
                                call_id: "partial-failed-call".into(),
                            },
                        });
                }
                attempt.close_uncommitted(zevria_content::ResponseAttemptOutcome::Failed);
                progress.collect_attempt(attempt);
                Err(
                    zevria_model::ModelInputTooLarge::pre_execution(anyhow::anyhow!(
                        "contradictory adapter proof"
                    ))
                    .into(),
                )
            })
        }
        fn reset(&mut self) {}
    }
    for kind in 0..3 {
        let (_directory, transcript) = test_transcript();
        let calls = Arc::new(AtomicUsize::new(0));
        let provider = ObservedFailure {
            kind,
            calls: calls.clone(),
        };
        let mut engine = SessionEngine::new(
            provider,
            RegistryBuilder::new().build(),
            test_policies(),
            transcript,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000));
        let (events, mut receiver) = session_event_channel(128);
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::Submit {
                    behavior: zevria_foundation::RequestBehavior::Standard,
                    text: image_prompt(),
                    mode: SessionMode::Build,
                    references: Vec::new(),
                }),
                &events,
            )
            .await
            .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "observed activity forbids a new upstream invocation"
        );
        assert!(collect_events(&mut receiver).await.iter().any(|event| matches!(event,SessionEvent::Turn(TurnEvent::Failed {error,..}) if error.contains("refusing automatic replay"))));
        assert!(
            !engine
                .conversation
                .items()
                .iter()
                .any(|item| matches!(item, TranscriptItem::Compaction(_)))
        );
    }
}

#[tokio::test]
async fn rejection_recovery_stops_for_resumed_disarm_spent_predictive_budget_or_failed_summary() {
    use crate::session::kernel::records::{RecordChange, TurnAnchor};
    for case in ["resumed", "predictive", "summary_failure"] {
        let (_directory, mut transcript) = test_transcript();
        if case == "resumed" {
            transcript
                .rewrite(&[
                    TranscriptItem::SessionMode(SessionMode::Build),
                    saved_checkpoint(),
                ])
                .unwrap();
        }
        let rejection = || -> anyhow::Result<ModelResponse> {
            Err(
                zevria_model::ModelInputTooLarge::pre_execution(anyhow::anyhow!(
                    "pre-execution token window"
                ))
                .into(),
            )
        };
        let responses = match case {
            "resumed" => vec![rejection()],
            "predictive" => vec![
                response(Message::assistant("checkpoint summary"), false),
                rejection(),
            ],
            _ => vec![rejection(), Err(anyhow::anyhow!("summary unavailable"))],
        };
        let mut engine = SessionEngine::new(
            ScriptedProvider::with_model_responses(responses),
            RegistryBuilder::new().build(),
            test_policies(),
            transcript,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_compaction_policy(test_compaction_policy(1_000_000, 90, 20_000))
        .with_mode_management();
        if case == "predictive" {
            engine
                .commit(RecordChange::anchored(
                    TurnAnchor::Append,
                    vec![TranscriptItem::Message(Message::user(
                        "old compactable context",
                    ))],
                    SessionMode::Build,
                ))
                .unwrap();
            let policy = engine.policies.policy(SessionMode::Build).clone();
            engine.reconcile_before_dispatch(&policy).unwrap();
            engine.report_provider_usage(&policy, 900_001).unwrap();
        }
        if case == "resumed" {
            assert!(!engine.context.is_armed(ModelRole::Build));
        }
        let (events, mut receiver) = session_event_channel(256);
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::Submit {
                    behavior: zevria_foundation::RequestBehavior::Standard,
                    text: image_prompt(),
                    mode: SessionMode::Build,
                    references: Vec::new(),
                }),
                &events,
            )
            .await
            .unwrap();
        let updates = collect_events(&mut receiver).await;
        assert!(
            updates
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. }))),
            "{case}"
        );
        assert_eq!(
            engine.provider.requests.lock().unwrap().len(),
            if case == "resumed" { 1 } else { 2 },
            "{case}"
        );
        assert_eq!(
            engine
                .conversation
                .items()
                .iter()
                .filter(|item| matches!(item, TranscriptItem::Compaction(_)))
                .count(),
            if case == "summary_failure" { 0 } else { 1 },
            "{case}"
        );
        assert_eq!(engine.conversation.items().iter().filter(|item| matches!(item,TranscriptItem::IncompleteResponse(record) if record.input_rejection.is_some())).count(),1,"{case}");
        assert_eq!(
            engine.context.is_armed(ModelRole::Build),
            case == "summary_failure",
            "{case}"
        );
    }
}

#[test]
fn tool_revisions_keep_inline_baselines_but_invalidate_folded_fixed_prefixes() {
    use crate::session::kernel::accounting::{ContextAccounting, ContextUsageTracker};
    for inline in [false, true] {
        let profile = test_profile();
        let shape = crate::session::kernel::state::RequestShapeFingerprint([7; 32]);
        let mut tracker = ContextUsageTracker::default();
        tracker.provider_reported(172_483, 100, shape);
        let mut context = ContextAccounting::default();
        context.usage.insert(profile.clone(), tracker);
        let tools = zevria_model::ToolDeclarations::new(vec![zevria_model::ToolDeclaration {
            name: "inspect".into(),
            description: "revised declaration".into(),
            strict: None,
            parameters: json!({"type":"object","properties":{}}),
        }])
        .unwrap();
        let item = TranscriptItem::ToolDeclarations(Box::new(
            zevria_transcript::ToolDeclarationRecord::new(
                zevria_transcript::ToolDeclarationPlacement::Additional,
                tools,
            )
            .unwrap(),
        ));
        context.on_committed(&[item], |_| inline);
        assert_eq!(
            context.projected_estimate(&profile, shape, 100).is_some(),
            inline
        );
        assert_eq!(
            context.usage[&profile].last_provider_total,
            Some(172_483),
            "last response usage remains available independently"
        );
    }
}
