//! Production replacement wiring, durable model headers and isolation.
#[path = "session_handoff_tests.rs"]
mod handoff_tests;
use super::*;
use zevria_foundation::ReasoningLevel as Level;
use zevria_instructions::{DirectiveContent, SkillName, SkillSnapshot};
use zevria_model::models::{ModelSelection, SessionModels};
use zevria_session_api::{JobEvent, ManagementEvent, PlanEvent, TurnEvent};
use zevria_session_api::{ManagementCommand, ModeSelectionResult, TurnCommand};
use zevria_tui::{App, RestorationInput, UiOutcome};
use zevria_workflow::{PlanDecision, PlanRecord, PlanWorkflowState};

fn tui_models(restoration: &runtime::RestoredSession) -> SessionModels {
    let mut root = App::new();
    root.restore_session(RestorationInput {
        opening_work: restoration.opening_work,
        fresh_handoff_pending: false,
        items: restoration.transcript_items.clone(),
        workflow: restoration.plan_state.clone(),
        selected_mode: restoration.selected_mode,
        model_profiles: ModelRole::ALL
            .into_iter()
            .map(|role| {
                (
                    role,
                    restoration.model_contexts[role.index()].profile.clone(),
                )
            })
            .collect(),
        contexts: restoration.model_snapshots.clone(),
        reasoning: restoration.reasoning_levels,
        service_tiers: restoration.service_tiers,
        persistence_error: None,
    });
    root.session_models().unwrap()
}

async fn select_complete(
    running: &runtime::StartedSession,
    events: &mut SessionEventReceiver,
    mode: SessionMode,
    target: ModelSelection,
    revision: &str,
) {
    running
        .running
        .command_sender()
        .send(SessionCommand::Manage(ManagementCommand::Models {
            request_id: "committed-selection".into(),
            request: Request::Select {
                mode,
                scope: Scope::SessionOnly,
                target: target.clone(),
                revision: revision.into(),
            },
        }))
        .unwrap();
    loop {
        if let SessionEvent::Manage(ManagementEvent::ModelsResult { request_id, result }) =
            event(events).await
        {
            assert_eq!(request_id, "committed-selection");
            assert!(
                matches!(*result, Result::Changed { role, reasoning_level, context, scope: Scope::SessionOnly, .. } if role == zevria_model::models::mode_role(mode) && context.profile == target.profile && reasoning_level == target.reasoning_level)
            );
            return;
        }
    }
}

async fn set_mode(
    running: &runtime::StartedSession,
    events: &mut SessionEventReceiver,
    mode: SessionMode,
) {
    running
        .running
        .command_sender()
        .send(SessionCommand::Manage(ManagementCommand::SetMode {
            request_id: "mode-round-trip".into(),
            mode,
        }))
        .unwrap();
    let result = loop {
        let event = event(events).await;
        if !matches!(
            event,
            SessionEvent::Job(JobEvent::ContinuationChanged { mode: None })
        ) {
            break event;
        }
    };
    assert!(
        matches!(result, SessionEvent::Manage(ManagementEvent::ModeResult {
        request_id, result: ModeSelectionResult::Accepted { mode: actual, .. },
    }) if request_id == "mode-round-trip" && actual == mode)
    );
    while let Ok(update) = events.try_recv() {
        assert!(
            matches!(
                update,
                SessionUpdate::Lifecycle(SessionEvent::Job(JobEvent::ContinuationChanged {
                    mode: None
                }))
            ),
            "mode management must not allocate a turn or call a provider: {update:?}"
        );
    }
}

fn assert_models(
    restoration: &runtime::RestoredSession,
    expected: &SessionModels,
    config: &Config,
) {
    assert_eq!(&tui_models(restoration), expected);
    let policies = config.routing().context_policies();
    for mode in SessionMode::ALL {
        let role = zevria_model::models::mode_role(mode);
        let selected = expected.for_mode(mode);
        let context = &restoration.model_contexts[role.index()];
        assert_eq!(&context.profile, &selected.profile);
        assert_eq!(
            restoration.reasoning_levels[role.index()],
            selected.reasoning_level
        );
        let model = &config.providers()[&selected.profile.provider]
            .as_responses()
            .unwrap()
            .models[&selected.profile.model];
        assert_eq!(context.context_window_tokens, model.context_window_tokens);
        assert_eq!(
            context.input_token_limit,
            model
                .input_token_limit
                .unwrap_or(model.context_window_tokens)
        );
        assert_eq!(context.retained_user_tokens, model.retained_user_tokens);
    }
    for role in [ModelRole::Review, ModelRole::Explore, ModelRole::Builder] {
        assert_eq!(
            restoration.model_contexts[role.index()],
            policies[role.index()]
        );
        assert_eq!(
            restoration.reasoning_levels[role.index()],
            config.modes().for_role(role).reasoning_level
        );
    }
    for snapshot in &restoration.model_snapshots {
        let policy = &restoration.model_contexts[snapshot.model_role.index()];
        assert_eq!(snapshot.profile, policy.profile);
        assert_eq!(snapshot.context_window_tokens, policy.context_window_tokens);
        assert_eq!(snapshot.input_token_limit, policy.input_token_limit);
        assert_eq!(
            snapshot.automatic_trigger,
            policy.input_token_limit * config.compaction_policy().auto_trigger_percent() / 100
        );
    }
}

async fn submit(
    running: &runtime::StartedSession,
    events: &mut SessionEventReceiver,
    mode: SessionMode,
    expected: &SessionModels,
    server: &mut Server,
) -> Value {
    let selected = expected.for_mode(mode);
    let context = &running.restored.model_contexts[zevria_model::models::mode_role(mode).index()];
    running
        .running
        .command_sender()
        .send(SessionCommand::Turn(TurnCommand::Submit {
            text: "new conversation only".into(),
            mode,
            behavior: zevria_foundation::RequestBehavior::Standard,
            references: Vec::new(),
        }))
        .unwrap();
    completed(events, &selected.profile, mode, context.input_token_limit).await;
    let request = server
        .expect(&selected.profile.provider, &selected.profile.model)
        .await;
    assert_eq!(
        request["reasoning"]["effort"],
        selected.reasoning_level.to_string()
    );
    assert!(
        !request["input"]
            .to_string()
            .contains("zevria_session_models")
    );
    assert!(!request["input"].to_string().contains("SOURCE_CONVERSATION"));
    request
}

#[tokio::test]
async fn repeated_new_replacements_inherit_configured_and_overridden_pairs_after_resume() {
    // Cover neither, either, and both overridden modes. Configuration-origin
    // choices must be inherited just as faithfully as /model-session choices.
    for overridden in [0, 1, 2, 3] {
        let mut server = Server::new().await;
        let fixture = Fixture::new(&server.url);
        let original_config = std::fs::read(&fixture.path).unwrap();
        let original_catalog = std::fs::read(&fixture.models_path).unwrap();
        let original_revision = revision(&load(&fixture.path).unwrap()).unwrap();
        let mut source = fixture
            .start(runtime::SessionStart::New {
                inherited_models: None,
            })
            .await;
        let source_path = source.restored.transcript_path.clone();
        let source_id = source.restored.session_id.clone();
        let mut expected = tui_models(&source.restored);
        let mut events = source.running.take_event_receiver().unwrap();
        for (bit, mode, profile, level) in [
            (
                1,
                SessionMode::Build,
                ModelProfileRef::new("q", "old"),
                Level::High,
            ),
            (
                2,
                SessionMode::Plan,
                ModelProfileRef::new("q", "new/with:separators"),
                Level::Low,
            ),
        ] {
            if overridden & bit != 0 {
                let target = ModelSelection::new(profile, level);
                select_complete(
                    &source,
                    &mut events,
                    mode,
                    target.clone(),
                    &original_revision,
                )
                .await;
                expected = expected.with_selection(mode, target).unwrap();
            }
        }
        source.running.shutdown().await.unwrap();
        assert_eq!(std::fs::read(&fixture.path).unwrap(), original_config);
        assert_eq!(
            std::fs::read(&fixture.models_path).unwrap(),
            original_catalog
        );
        assert_eq!(
            revision(&load(&fixture.path).unwrap()).unwrap(),
            original_revision
        );
        assert!(server.requests.try_recv().is_err());
        assert!(
            !source_path.exists(),
            "model-only selection does not save a new session"
        );

        // Explicitly seed historical source state to prove /new carries only choices.
        let mut items = vec![
            TranscriptItem::SessionModels(Box::new(expected.clone())),
            TranscriptItem::SessionMode(SessionMode::Plan),
        ];
        items.push(TranscriptItem::Message(
            zevria_foundation::message::Message::user("SOURCE_CONVERSATION"),
        ));
        let skill = SkillSnapshot::new(
            SkillName::parse("source-skill").unwrap(),
            "Source-only skill",
            "SOURCE_SKILL_BODY",
        )
        .unwrap();
        items.push(TranscriptItem::SkillInvocation(Box::new(
            zevria_instructions::SkillInvocation::new(
                skill.name().clone(),
                "",
                zevria_instructions::SkillApplication::Activate(skill.clone()),
            ),
        )));
        items.push(TranscriptItem::Directive(Box::new(
            DirectiveContent::skill(&skill),
        )));
        items.push(TranscriptItem::Plan(Box::new(PlanRecord::Started {
            id: zevria_workflow::PlanId::new(),
        })));
        let mut writer =
            TranscriptWriter::create_with_id(source_path.parent().unwrap(), &source_id).unwrap();
        writer.rewrite(&items).unwrap();
        drop(writer);
        let source_before = std::fs::read(&source_path).unwrap();
        fixture.change_globals();
        let mut assignments: toml::Table =
            toml::from_str(&std::fs::read_to_string(&fixture.path).unwrap()).unwrap();
        for (role, level) in [
            ("build", "high"),
            ("plan", "medium"),
            ("review", "low"),
            ("explore", "high"),
            ("builder", "low"),
        ] {
            assignments["modes"][role]["reasoning_level"] = level.into();
        }
        std::fs::write(&fixture.path, toml::to_string(&assignments).unwrap()).unwrap();
        for path in [&fixture.path, &fixture.models_path] {
            let mut permissions = std::fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(path, permissions).unwrap();
        }
        let current_config = load(&fixture.path).unwrap();
        let config_before = std::fs::read(&fixture.path).unwrap();
        let catalog_before = std::fs::read(&fixture.models_path).unwrap();
        let revision_before = revision(&current_config).unwrap();
        let config_metadata = std::fs::metadata(&fixture.path).unwrap();
        let catalog_metadata = std::fs::metadata(&fixture.models_path).unwrap();
        let assert_config_unchanged = || {
            assert_eq!(std::fs::read(&fixture.path).unwrap(), config_before);
            assert_eq!(std::fs::read(&fixture.models_path).unwrap(), catalog_before);
            assert_eq!(
                revision(&load(&fixture.path).unwrap()).unwrap(),
                revision_before
            );
            for (path, before) in [
                (&fixture.path, &config_metadata),
                (&fixture.models_path, &catalog_metadata),
            ] {
                let after = std::fs::metadata(path).unwrap();
                assert_eq!(after.modified().unwrap(), before.modified().unwrap());
                assert_eq!(after.permissions(), before.permissions());
            }
        };
        let resumed = fixture
            .start(runtime::SessionStart::Resume(source_path.clone()))
            .await;
        assert_models(&resumed.restored, &expected, &current_config);
        assert_eq!(resumed.restored.selected_mode, SessionMode::Plan);
        assert!(matches!(
            resumed.restored.plan_state,
            PlanWorkflowState::Planning { .. }
        ));
        assert!(!resumed.restored.skill_context.pins.is_empty());
        let mut inherited = tui_models(&resumed.restored);
        resumed.running.shutdown().await.unwrap();
        let mut previous_id = source_id;
        let mut previous_path = source_path.clone();
        let mut prefix = None;
        let mut build_cache_key = None;
        for replacement in 0..3 {
            let outcome = UiOutcome::New { models: inherited };
            let mut running = fixture
                .start(crate::replacement_start(outcome).unwrap())
                .await;
            assert_models(&running.restored, &expected, &current_config);
            assert_ne!(running.restored.session_id, previous_id);
            assert_ne!(running.restored.transcript_path, previous_path);
            assert_eq!(running.restored.selected_mode, SessionMode::Build);
            assert_eq!(running.restored.plan_state, PlanWorkflowState::Idle);
            assert_eq!(
                running.restored.transcript_items,
                vec![
                    TranscriptItem::SessionModels(Box::new(expected.clone())),
                    TranscriptItem::SessionMode(SessionMode::Build),
                ]
            );
            assert!(transcript::model_input(&running.restored.transcript_items).is_empty());
            assert!(running.restored.skill_context.pins.is_empty());
            let path = running.restored.transcript_path.clone();
            assert!(!path.exists());
            let live_models = tui_models(&running.restored);
            previous_id = running.restored.session_id.clone();
            previous_path = path.clone();
            let mut events = running.running.take_event_receiver().unwrap();
            assert!(events.try_recv().is_err());
            assert!(
                server.requests.try_recv().is_err(),
                "/new has no opening generation"
            );
            if replacement != 0 {
                let mut per_role_keys = std::collections::HashMap::new();
                for mode in [
                    SessionMode::Plan,
                    SessionMode::Build,
                    SessionMode::Plan,
                    SessionMode::Build,
                ] {
                    set_mode(&running, &mut events, mode).await;
                    assert!(server.requests.try_recv().is_err());
                    let request = submit(&running, &mut events, mode, &expected, &mut server).await;
                    let stable = request["instructions"]
                        .as_str()
                        .unwrap()
                        .split_once("## Workflow policy:")
                        .unwrap()
                        .0
                        .to_string();
                    if let Some(prefix) = &prefix {
                        assert_eq!(&stable, prefix);
                    } else {
                        prefix = Some(stable);
                    }
                    let key = request["prompt_cache_key"].as_str().unwrap().to_string();
                    if let Some(previous) = per_role_keys.insert(mode, key.clone()) {
                        assert_eq!(previous, key);
                    }
                }
                let key = per_role_keys[&SessionMode::Build].clone();
                if let Some(previous) = &build_cache_key {
                    assert_ne!(
                        &key, previous,
                        "replacement retains a new session/cache identity"
                    );
                }
                build_cache_key = Some(key);
            }
            running.running.shutdown().await.unwrap();
            if replacement == 0 {
                assert!(!path.exists());
                inherited = live_models;
            } else {
                assert_eq!(
                    transcript::load_report(&path)
                        .unwrap()
                        .session_models()
                        .unwrap()
                        .unwrap(),
                    &expected
                );
                let restored = fixture.start(runtime::SessionStart::Resume(path)).await;
                assert_models(&restored.restored, &expected, &current_config);
                inherited = tui_models(&restored.restored);
                restored.running.shutdown().await.unwrap();
            }
            assert_eq!(std::fs::read(&source_path).unwrap(), source_before);
            assert_config_unchanged();
        }
        let mut independent = fixture
            .start(runtime::SessionStart::New {
                inherited_models: None,
            })
            .await;
        assert_eq!(
            independent.restored.model_contexts,
            current_config.routing().context_policies()
        );
        let defaults = tui_models(&independent.restored);
        assert_ne!(defaults, expected);
        let mut events = independent.running.take_event_receiver().unwrap();
        let request = submit(
            &independent,
            &mut events,
            SessionMode::Build,
            &defaults,
            &mut server,
        )
        .await;
        assert_eq!(
            Some(
                request["instructions"]
                    .as_str()
                    .unwrap()
                    .split_once("## Workflow policy:")
                    .unwrap()
                    .0
            ),
            prefix.as_deref(),
            "selection inheritance never changes the cacheable instruction prefix"
        );
        independent.running.shutdown().await.unwrap();
        assert_config_unchanged();
        assert!(server.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn linked_resume_that_loses_the_lease_race_leaves_the_origin_live() {
    use zevria_host::test_support::RootSessionLease;

    let mut server = Server::new().await;
    let fixture = Fixture::new(&server.url);
    let config = load(&fixture.path).unwrap();
    let expected = SessionModels::new(
        ModelSelection::new(ModelProfileRef::new("q", "old"), Level::High),
        ModelSelection::new(ModelProfileRef::new("p", "new/with:separators"), Level::Low),
    )
    .unwrap();
    let seed = |directory: &std::path::Path, id: &str, mode| {
        let mut writer = TranscriptWriter::create_with_id(directory, id).unwrap();
        writer
            .rewrite(&[
                TranscriptItem::SessionModels(Box::new(expected.clone())),
                TranscriptItem::SessionMode(mode),
                TranscriptItem::Message(zevria_foundation::message::Message::user(
                    "retained history",
                )),
            ])
            .unwrap();
        writer.path().to_path_buf()
    };
    let origin_path = seed(
        &transcript::sessions_dir(fixture.directory.path()),
        "origin-build",
        SessionMode::Build,
    );
    let mut origin = fixture
        .start(runtime::SessionStart::Resume(origin_path.clone()))
        .await;
    let target = seed(
        &origin.restored.sessions_dir,
        "target-plan",
        SessionMode::Plan,
    );
    let target_history = std::fs::read(&target).unwrap();
    assert!(
        zevria_host::implementations::preflight_session_target(
            fixture.directory.path(),
            &target,
            SessionMode::Plan
        )
        .is_ok()
    );

    // Acquire the very lease the startup needs, after the UI's successful probe.
    let competing = RootSessionLease::acquire(&target).unwrap();
    let mut notice = None;
    let replacement = crate::open_linked_replacement(
        &config,
        fixture.directory.path(),
        runtime::SessionStart::ResumeWithCommand {
            path: target.clone(),
            command: TurnCommand::ReviewImplementation {
                implementation_id: zevria_workflow::PlanImplementationId::new(),
                build_session_id: "origin-build".into(),
                latest_fix: None,
            },
        },
        |message| notice = Some(message),
    )
    .await;
    assert!(replacement.is_none());
    let notice = notice.expect("show rejection on the original pane");
    assert!(
        notice.contains("target-plan") && notice.contains("stayed in the original session"),
        "{notice}"
    );
    assert!(notice.contains("held by another runtime"), "{notice}");
    assert_eq!(std::fs::read(&target).unwrap(), target_history);
    assert_eq!(origin.running.identity().session_id, "origin-build");
    assert!(
        RootSessionLease::acquire(&origin_path).is_err(),
        "the original lease must stay held"
    );
    let mut events = origin.running.take_event_receiver().unwrap();
    set_mode(&origin, &mut events, SessionMode::Plan).await;
    assert!(server.requests.try_recv().is_err());
    drop(competing);
    drop(events);
    origin.running.shutdown().await.unwrap();
}

#[tokio::test]
async fn fresh_implementation_uses_saved_build_route_and_keeps_source_in_plan() {
    let mut server = Server::new().await;
    let fixture = Fixture::new(&server.url);
    let expected = SessionModels::new(
        ModelSelection::new(ModelProfileRef::new("q", "old"), Level::High),
        ModelSelection::new(ModelProfileRef::new("p", "new/with:separators"), Level::Low),
    )
    .unwrap();
    let mut writer = TranscriptWriter::create_with_id(
        &transcript::sessions_dir(fixture.directory.path()),
        "source-plan",
    )
    .unwrap();
    let approved = plan_handoff("source-plan");
    writer
        .rewrite(&[
            TranscriptItem::SessionModels(Box::new(expected.clone())),
            TranscriptItem::SessionMode(SessionMode::Plan),
            TranscriptItem::Message(zevria_foundation::message::Message::user(
                "prepare the Plan",
            )),
            TranscriptItem::Plan(Box::new(PlanRecord::Started {
                id: approved.artifact.version.id,
            })),
            TranscriptItem::Plan(Box::new(PlanRecord::Ready {
                artifact: approved.artifact.clone(),
            })),
        ])
        .unwrap();
    let source_path = writer.path().to_path_buf();
    drop(writer);
    let config_before = std::fs::read(&fixture.path).unwrap();
    let catalog_before = std::fs::read(&fixture.models_path).unwrap();
    let mut source = fixture
        .start(runtime::SessionStart::Resume(source_path.clone()))
        .await;
    let models = tui_models(&source.restored);
    assert_eq!(models, expected);
    let mut events = source.running.take_event_receiver().unwrap();
    source
        .running
        .command_sender()
        .send(SessionCommand::Turn(TurnCommand::ResolvePlan {
            expected: approved.artifact.version,
            decision: PlanDecision::Implement,
        }))
        .unwrap();
    let handoff = loop {
        match event(&mut events).await {
            SessionEvent::Plan(PlanEvent::FreshHandoffRequested { handoff }) => {
                break handoff;
            }
            SessionEvent::Turn(TurnEvent::Failed { error, .. })
            | SessionEvent::Turn(TurnEvent::Rejected { error, .. }) => {
                panic!("Plan approval failed: {error}")
            }
            _ => {}
        }
    };
    assert_eq!(handoff.artifact, approved.artifact);
    let approved = *handoff;
    assert!(approved.is_canonical());
    assert!(
        server.requests.try_recv().is_err(),
        "source never performs fresh implementation"
    );
    source.running.shutdown().await.unwrap();
    let source_before = std::fs::read(&source_path).unwrap();
    let mut running = fixture
        .start(
            crate::replacement_start(UiOutcome::Fresh {
                handoff: approved.clone(),
                models,
            })
            .unwrap(),
        )
        .await;
    assert_eq!(
        running.restored.opening_work,
        Some(zevria_session_api::OpeningWork::PlanHandoff)
    );
    assert_ne!(running.restored.session_id, "source-plan");
    assert_ne!(running.restored.transcript_path, source_path);
    assert_eq!(
        running.restored.transcript_items,
        vec![
            TranscriptItem::SessionModels(Box::new(expected.clone())),
            TranscriptItem::SessionMode(SessionMode::Build)
        ]
    );
    events = running.running.take_event_receiver().unwrap();
    assert_models(&running.restored, &expected, &fixture.config);
    completed(
        &mut events,
        &expected.for_mode(SessionMode::Build).profile,
        SessionMode::Build,
        100000,
    )
    .await;
    let request = server.expect("q", "old").await;
    assert_eq!(request["reasoning"]["effort"], "high");
    assert!(
        request["input"]
            .to_string()
            .contains("Implement approved test plan")
    );
    assert!(
        !request["input"]
            .to_string()
            .contains("zevria_session_models")
    );
    let destination = running.restored.transcript_path.clone();
    assert_persisted_handoff(&destination, &approved, &expected);
    // Returning to Plan after implementation still uses its independent choice.
    set_mode(&running, &mut events, SessionMode::Plan).await;
    let plan_request = submit(
        &running,
        &mut events,
        SessionMode::Plan,
        &expected,
        &mut server,
    )
    .await;
    assert_eq!(plan_request["reasoning"]["effort"], "low");
    running.running.shutdown().await.unwrap();
    assert_eq!(std::fs::read(&source_path).unwrap(), source_before);
    let source = fixture
        .start(runtime::SessionStart::Resume(source_path))
        .await;
    assert_eq!(source.restored.selected_mode, SessionMode::Plan);
    assert!(!source.restored.fresh_handoff_pending);
    assert_models(&source.restored, &expected, &fixture.config);
    source.running.shutdown().await.unwrap();
    let restored = fixture
        .start(runtime::SessionStart::Resume(destination))
        .await;
    assert_models(&restored.restored, &expected, &fixture.config);
    restored.running.shutdown().await.unwrap();
    assert_eq!(std::fs::read(&fixture.path).unwrap(), config_before);
    assert_eq!(std::fs::read(&fixture.models_path).unwrap(), catalog_before);
    assert!(server.requests.try_recv().is_err());
}

#[tokio::test]
async fn linked_review_reopens_an_older_tool_window_without_an_extra_plan_turn() {
    use zevria_session_api::OpeningWork;
    use zevria_transcript::{ToolDeclarationPlacement, ToolDeclarationRecord};
    let mut server = Server::new().await;
    let fixture = Fixture::new(&server.url);
    let original = fixture
        .start(runtime::SessionStart::New {
            inherited_models: None,
        })
        .await;
    let models = tui_models(&original.restored);
    let directory = original.restored.sessions_dir;
    original.running.shutdown().await.unwrap();
    let mut writer = TranscriptWriter::create_with_id(&directory, "review-source").unwrap();
    let handoff = plan_handoff("review-source");
    let id = handoff.artifact.version.id;
    let implementation_id = handoff.implementation_id;
    // An explicit empty Initial must not be mistaken for an unopened window.
    let declaration =
        ToolDeclarationRecord::new(ToolDeclarationPlacement::Initial, Default::default()).unwrap();
    writer
        .rewrite(&[
            TranscriptItem::SessionModels(Box::new(models)),
            TranscriptItem::SessionMode(SessionMode::Plan),
            TranscriptItem::Message(zevria_foundation::message::Message::user("Plan the work")),
            TranscriptItem::ToolDeclarations(Box::new(declaration)),
            TranscriptItem::Plan(Box::new(PlanRecord::Started { id })),
            TranscriptItem::Plan(Box::new(PlanRecord::Ready {
                artifact: handoff.artifact.clone(),
            })),
            TranscriptItem::Plan(Box::new(PlanRecord::Resolved {
                build_session_id: None,
                id,
                artifact: Some(handoff.artifact),
                resolution: zevria_workflow::PlanResolution::Implemented { implementation_id },
            })),
        ])
        .unwrap();
    let path = writer.path().to_owned();
    drop(writer);
    let mut target = fixture
        .start(runtime::SessionStart::ResumeWithCommand {
            path: path.clone(),
            command: TurnCommand::ReviewImplementation {
                implementation_id,
                build_session_id: "original-build".into(),
                latest_fix: None,
            },
        })
        .await;
    assert_eq!(
        target.restored.opening_work,
        Some(OpeningWork::ImplementationReview)
    );
    let mut events = target.running.take_event_receiver().unwrap();
    let mut starts = 0;
    loop {
        match event(&mut events).await {
            SessionEvent::Plan(PlanEvent::ImplementationReviewStarted { .. }) => starts += 1,
            SessionEvent::Turn(
                TurnEvent::Rejected { error, .. } | TurnEvent::Failed { error, .. },
            ) => panic!("{error}"),
            SessionEvent::EngineIdle => break,
            _ => {}
        }
    }
    assert_eq!(starts, 1);
    let request = server.expect("p", "new/with:separators").await;
    assert!(
        request["input"]
            .to_string()
            .contains(zevria_workflow::IMPLEMENTATION_REVIEW_PROMPT)
    );
    assert!(server.requests.try_recv().is_err());
    target.running.shutdown().await.unwrap();
    let items = transcript::load(&path).unwrap();
    assert_eq!(
        items
            .iter()
            .filter(|item| matches!(item, TranscriptItem::ToolDeclarations(_)))
            .count(),
        1
    );
    assert!(items.iter().any(|item| matches!(item.plan_record(),
        Some(PlanRecord::ImplementationReviewCompleted { review }) if review.reply == "done"
    )));
    let restored = fixture.start(runtime::SessionStart::Resume(path)).await;
    assert_eq!(restored.restored.opening_work, None);
    assert!(matches!(
        restored.restored.plan_state,
        PlanWorkflowState::Resolved { .. }
    ));
    restored.running.shutdown().await.unwrap();
}

#[tokio::test]
async fn unavailable_inherited_catalog_entries_and_levels_fail_before_generation_without_fallback()
{
    for mode in SessionMode::ALL {
        for failure in ["provider", "model", "reasoning"] {
            let mut server = Server::new().await;
            let fixture = Fixture::new(&server.url);
            let expected = SessionModels::new(
                ModelSelection::new(ModelProfileRef::new("q", "old"), Level::High),
                ModelSelection::new(
                    ModelProfileRef::new("q", "new/with:separators"),
                    Level::High,
                ),
            )
            .unwrap();
            let mut writer = TranscriptWriter::create_with_id(
                &transcript::sessions_dir(fixture.directory.path()),
                "catalog-source",
            )
            .unwrap();
            writer
                .rewrite(&[
                    TranscriptItem::SessionModels(Box::new(expected.clone())),
                    TranscriptItem::SessionMode(SessionMode::Build),
                ])
                .unwrap();
            let handoff = plan_handoff("catalog-source");
            zevria_host::test_support::append_approval(
                &mut writer,
                &handoff,
                Some(transcript::pick_session_id()),
            );
            let path = writer.path().to_path_buf();
            drop(writer);
            let source_before = std::fs::read(&path).unwrap();
            let mut catalog: Value =
                serde_json::from_slice(&std::fs::read(&fixture.models_path).unwrap()).unwrap();
            let model = &expected.for_mode(mode).profile.model;
            match failure {
                "provider" => {
                    catalog["providers"].as_object_mut().unwrap().remove("q");
                }
                "model" => {
                    catalog["providers"]["q"]["models"]
                        .as_object_mut()
                        .unwrap()
                        .remove(model);
                }
                "reasoning" => {
                    catalog["providers"]["q"]["models"][model]["reasoning_levels"] =
                        json!(["low", "medium"]);
                }
                _ => unreachable!(),
            }
            std::fs::write(
                &fixture.models_path,
                serde_json::to_vec_pretty(&catalog).unwrap(),
            )
            .unwrap();
            let config_before = std::fs::read(&fixture.path).unwrap();
            let catalog_before = std::fs::read(&fixture.models_path).unwrap();
            for outcome in [
                UiOutcome::New {
                    models: expected.clone(),
                },
                UiOutcome::Fresh {
                    handoff,
                    models: expected.clone(),
                },
            ] {
                let error = match runtime::start_session(
                    &fixture.config,
                    fixture.directory.path(),
                    crate::replacement_start(outcome).unwrap(),
                )
                .await
                {
                    Ok(running) => {
                        running.running.shutdown().await.unwrap();
                        panic!("unavailable inherited selection was substituted");
                    }
                    Err(error) => format!("{error:#}"),
                };
                let failed_mode = if failure == "provider" {
                    SessionMode::Build
                } else {
                    mode
                };
                assert!(
                    error.contains(&format!("{failed_mode:?}")) && error.contains("inherited"),
                    "{error}"
                );
                assert!(
                    error.contains("independent new session")
                        && error.contains("not an inheriting /new")
                        && error.contains("no fallback"),
                    "{error}"
                );
                if failure == "reasoning" {
                    assert!(error.contains("reasoning level high"), "{error}");
                }
                assert_eq!(std::fs::read(&path).unwrap(), source_before);
                assert_eq!(std::fs::read(&fixture.path).unwrap(), config_before);
                assert_eq!(std::fs::read(&fixture.models_path).unwrap(), catalog_before);
                assert_eq!(
                    transcript::list_sessions(path.parent().unwrap())
                        .unwrap()
                        .len(),
                    1,
                    "failed startup never writes a destination header"
                );
                assert!(server.requests.try_recv().is_err());
            }
            let independent = fixture
                .start(runtime::SessionStart::New {
                    inherited_models: None,
                })
                .await;
            assert_eq!(
                independent.restored.model_contexts,
                load(&fixture.path).unwrap().routing().context_policies()
            );
            independent.running.shutdown().await.unwrap();
            assert!(server.requests.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn native_workers_cannot_receive_root_replacement_inheritance() {
    let mut server = Server::new().await;
    let fixture = Fixture::new(&server.url);
    let selections = SessionModels::new(
        fixture.config.modes().build.selection(),
        fixture.config.modes().plan.selection(),
    )
    .unwrap();
    let error = match runtime::start_session_with_profile(
        &fixture.config,
        fixture.directory.path(),
        runtime::SessionStart::New {
            inherited_models: Some(selections),
        },
        zevria_acp::ExecutionProfile::EnsembleWorker,
    )
    .await
    {
        Ok(_) => panic!("worker accepted root inheritance"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("interactive root replacements"));
    assert!(!fixture.directory.path().join(".zevria").exists());
    assert!(server.requests.try_recv().is_err());
}
