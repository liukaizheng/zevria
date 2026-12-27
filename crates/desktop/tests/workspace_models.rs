use zevria_desktop::session::{InputRoute, WorkspaceModel};
use zevria_foundation::message::Message;
use zevria_foundation::{
    ModelContextPolicy, ModelProfileRef, ModelRole, ReasoningLevel as Level, ServiceTier,
    SessionMode, SubtaskId, TurnId,
};
use zevria_model::{
    ContextTokenSnapshot, ContextTokenSource, ProviderReplay, TokenUsage,
    models::{
        ModelCandidate, ModelManagementResult as Result, ModelSelection,
        ModelSelectionScope as Scope, mode_role,
    },
};
use zevria_presentation::{ConversationTail, conversation::HistoryEntry};
use zevria_session_api::{ManagementEvent, TurnEvent};
use zevria_session_api::{SessionEvent as E, SessionUpdate as U};
const TURN: TurnId = TurnId::new(1);
fn context() -> ModelContextPolicy {
    ModelContextPolicy {
        profile: ModelProfileRef::new("p", "model"),
        context_window_tokens: 128_000,
        input_token_limit: 100_000,
        retained_user_tokens: 100,
        image_accounting: Default::default(),
    }
}
fn fixture(mode: SessionMode) -> WorkspaceModel {
    let mut model = WorkspaceModel::default();
    for role in ModelRole::ALL {
        model.root.install_model(role, &context(), None);
        model.root.install_reasoning(role, Level::Medium);
    }
    model.apply(U::Lifecycle(E::Turn(TurnEvent::ModeChanged { mode })));
    model.apply(U::Lifecycle(E::Turn(TurnEvent::Started {
        turn_id: TURN,
        mode,
        message: Message::user("saved prompt"),
        file_selections: Default::default(),
        references: Vec::new(),
    })));
    let role = mode_role(mode);
    model.apply(U::Lifecycle(E::Turn(TurnEvent::UsageUpdated {
        turn_id: TURN,
        usage: TokenUsage {
            input_tokens: 2000,
            cached_tokens: 1600,
            output_tokens: 100,
            total_tokens: 2100,
        },
        profile: context().profile,
        model_role: role,
        input_token_limit: 100_000,
        context_window_tokens: 128_000,
    })));
    model.apply(U::Lifecycle(E::Turn(TurnEvent::ContextUsageUpdated {
        turn_id: TURN,
        snapshot: Box::new(ContextTokenSnapshot {
            profile: context().profile,
            model_role: role,
            projected_input_tokens: Some(3200),
            known_input_tokens: 3200,
            unresolved_media: Default::default(),
            source: ContextTokenSource::UsagePlusDelta,
            automatic_trigger: 80_000,
            input_token_limit: 100_000,
            context_window_tokens: 128_000,
        }),
    })));
    let replay = ProviderReplay::openai_responses(
        context().profile,
        vec![
            serde_json::json!({"type":"reasoning","id":"thinking","summary":[{"type":"summary_text","text":"saved visible thinking"}],"encrypted_content":"native-cipher"}),
            serde_json::json!({"type":"message","role":"assistant","id":"message","status":"completed","content":[{"type":"output_text","text":"saved answer","annotations":[]}]}),
        ],
    );
    model.apply(U::Lifecycle(E::Turn(TurnEvent::Completed {
        turn_id: TURN,
        message: replay.to_message().unwrap(),
        attempt_id: None,
    })));
    model
}
fn load(model: &mut WorkspaceModel, mode: SessionMode, scope: Scope) -> String {
    assert!(model.open_model_picker(scope));
    let id = model.controls.models.request_id.clone();
    let current = ModelSelection::new(context().profile, Level::Medium);
    model.apply(U::Lifecycle(E::Manage(ManagementEvent::ModelsResult {
        request_id: id.clone(),
        result: Box::new(Result::Catalog {
            session_generation: "test-runtime".into(),
            mode,
            scope,
            current: current.clone(),
            profiles: vec![ModelCandidate {
                context: context(),
                reasoning_levels: vec![Level::Medium, Level::High],
                service_tiers: vec![ServiceTier::Flex, ServiceTier::Priority],
            }],
            revision: "r".into(),
        }),
    })));
    assert_eq!(model.controls.models.staged_selection(), Some(current));
    assert!(model.controls.models.choose_effort(1));
    assert!(
        model
            .controls
            .models
            .choose_service_tier(Some(ServiceTier::Priority))
    );
    assert!(model.controls.models.apply());
    id
}
fn changed(mode: SessionMode, scope: Scope) -> Result {
    Result::Changed {
        role: mode_role(mode),
        scope,
        context: context(),
        reasoning_level: Level::High,
        service_tier: Some(ServiceTier::Priority),
        snapshot: None,
        revision: "r".into(),
        unchanged: false,
    }
}
#[test]
fn model_settings_success_is_correlated_in_place_and_retains_telemetry_and_block_identity() {
    for mode in SessionMode::ALL {
        for scope in [Scope::SessionOnly, Scope::SessionAndDefault] {
            let mut model = fixture(mode);
            let epoch = model.root.conversation.epoch();
            let ids = model
                .root
                .conversation
                .history()
                .iter()
                .filter_map(|entry| {
                    if let HistoryEntry::Conversation(entry) = entry {
                        Some(entry.blocks.iter().map(|b| b.id).collect::<Vec<_>>())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            let history = format!("{:?}", model.root.conversation.history());
            let telemetry = model.root.session.telemetry(mode_role(mode)).clone();
            let profiles = model.root.model_profiles.clone();
            let id = load(&mut model, mode, scope);
            assert!(matches!(
                model.root.tail(std::time::Instant::now()),
                ConversationTail::None
            ));
            assert!(!model.open_model_picker(scope));
            assert!(matches!(
                model.route_input("must remain a draft", false),
                InputRoute::Retained
            ));
            assert!(model.root.select_mode(SessionMode::Plan).is_none());
            model.apply(U::Lifecycle(E::Manage(ManagementEvent::ModelsResult {
                request_id: "old-picker".into(),
                result: Box::new(changed(mode, scope)),
            })));
            assert_eq!(
                model.root.session.reasoning(mode_role(mode)),
                Some(Level::Medium)
            );
            model.controls.models.cancel(); // Authoritative commit wins a cancellation race.
            model.apply(U::Lifecycle(E::Manage(ManagementEvent::ModelsResult {
                request_id: id,
                result: Box::new(changed(mode, scope)),
            })));
            assert!(!model.controls.models.is_open() && !model.root.is_busy());
            assert_eq!(
                model.root.session.reasoning(mode_role(mode)),
                Some(Level::High)
            );
            assert_eq!(model.root.session.telemetry(mode_role(mode)), &telemetry);
            assert_eq!(model.root.conversation.epoch(), epoch);
            assert_eq!(format!("{:?}", model.root.conversation.history()), history);
            assert_eq!(
                model
                    .root
                    .conversation
                    .history()
                    .iter()
                    .filter_map(|entry| if let HistoryEntry::Conversation(entry) = entry {
                        Some(entry.blocks.iter().map(|b| b.id).collect::<Vec<_>>())
                    } else {
                        None
                    })
                    .collect::<Vec<_>>(),
                ids
            );
            assert!(std::sync::Arc::ptr_eq(
                &profiles,
                &model.root.model_profiles
            ));
            let saved = model.root.session_models().unwrap();
            assert_eq!(saved.reasoning_for_mode(mode), Level::High);
            assert_eq!(
                saved.for_mode(mode).service_tier,
                Some(ServiceTier::Priority)
            );
            assert_eq!(
                model.root.session.service_tier(mode_role(mode)),
                Some(ServiceTier::Priority)
            );
            assert_eq!(
                model
                    .root
                    .session
                    .service_tier(mode_role(if mode == SessionMode::Build {
                        SessionMode::Plan
                    } else {
                        SessionMode::Build
                    })),
                None
            );
            assert_eq!(
                saved.reasoning_for_mode(if mode == SessionMode::Build {
                    SessionMode::Plan
                } else {
                    SessionMode::Build
                }),
                Level::Medium
            );
        }
    }
}
#[test]
fn cancellation_cannot_hide_a_partially_saved_global_default() {
    let mut model = fixture(SessionMode::Build);
    let id = load(&mut model, SessionMode::Build, Scope::SessionAndDefault);
    model.controls.models.cancel();
    model.apply(U::Lifecycle(E::Manage(ManagementEvent::ModelsResult { request_id: id.clone(), result: Box::new(Result::Rejected { code: "session_save_failed".into(), message: "The global default was saved, but this session's active and durable selections are unchanged.".into(), checkpoint_installed: false, current_revision: Some("saved-global-revision".into()), queue_paused: false, }) })));
    assert!(!model.controls.models.is_open() && !model.root.is_busy());
    assert_eq!(
        model.root.session.reasoning(ModelRole::Build),
        Some(Level::Medium)
    );
    assert!(model.root.conversation.history().iter().any(|entry| matches!(entry, HistoryEntry::Error(message) if message.contains("global default was saved"))));
    model.apply(U::Lifecycle(E::Manage(ManagementEvent::ModelsResult {
        request_id: id,
        result: Box::new(Result::Cancelled),
    })));
    assert_eq!(
        model.root.session.reasoning(ModelRole::Build),
        Some(Level::Medium)
    );
}

#[test]
fn slash_routes_have_explicit_scopes_and_do_not_acquire_turn_bookkeeping() {
    let mut model = fixture(SessionMode::Build);
    for (command, scope) in [
        ("/model", Scope::SessionAndDefault),
        ("/model-session", Scope::SessionOnly),
    ] {
        assert!(
            matches!(model.route_input(command, false), InputRoute::Models(actual) if actual == scope)
        );
        assert!(!model.root.is_busy());
    }
}
#[test]
fn hidden_ready_plan_children_busy_roots_and_errors_block_opening_and_disconnect_retires_ids() {
    let mut model = fixture(SessionMode::Build);
    model.controls.selected_child = Some(SubtaskId::new("read-only"));
    assert!(!model.open_model_picker(Scope::SessionOnly));
    model.controls.selected_child = None;
    model
        .root
        .workflow
        .apply_snapshot(zevria_workflow::PlanWorkflowState::Ready {
            artifact: zevria_workflow::PlanArtifact {
                version: zevria_workflow::PlanVersion {
                    id: zevria_workflow::PlanId::new(),
                    revision: 1,
                },
                title: "Plan".into(),
                markdown: "Approved implementation".into(),
                source_turn_id: TURN,
            },
        });
    model.root.workflow.hide();
    assert!(model.root.workflow.dialog().is_none());
    assert!(!model.open_model_picker(Scope::SessionOnly));
    model
        .root
        .workflow
        .apply_snapshot(zevria_workflow::PlanWorkflowState::Idle);
    let id = load(&mut model, SessionMode::Build, Scope::SessionOnly);
    model.apply(U::Lifecycle(E::Manage(ManagementEvent::ModelsResult {
        request_id: id.clone(),
        result: Box::new(Result::Rejected {
            code: "save_failed".into(),
            message: "Fix the config and retry".into(),
            checkpoint_installed: false,
            current_revision: None,
            queue_paused: false,
        }),
    })));
    assert!(model.controls.models.error().is_some() && model.root.is_busy());
    model.disconnected();
    assert!(!model.controls.models.is_open() && !model.root.is_busy());
    assert!(model.open_model_picker(Scope::SessionOnly));
    assert_ne!(model.controls.models.request_id, id);
    model.apply(U::Lifecycle(E::Manage(ManagementEvent::ModelsResult {
        request_id: id,
        result: Box::new(changed(SessionMode::Build, Scope::SessionOnly)),
    })));
    assert_eq!(
        model.root.session.reasoning(ModelRole::Build),
        Some(Level::Medium)
    );
}

#[test]
fn live_selection_stays_with_the_originating_workspace_until_acknowledged() {
    use zevria_model::models::ModelManagementRequest;
    use zevria_session_api::{ManagementCommand, SessionCommand};

    let mode = SessionMode::Build;
    let scope = Scope::SessionAndDefault;
    let mut origin = fixture(mode);
    let mut background_neighbor = fixture(mode);
    assert!(matches!(
        origin.route_input("in progress", false),
        InputRoute::Prompt(_)
    ));
    assert!(
        !origin.open_model_picker(scope),
        "not until engine acceptance"
    );
    let turn_id = TurnId::new(2);
    origin.apply(U::Lifecycle(E::Turn(TurnEvent::Started {
        turn_id,
        mode,
        message: Message::user("in progress"),
        file_selections: Default::default(),
        references: Vec::new(),
    })));
    assert!(
        matches!(origin.route_input("/model", false), InputRoute::Models(actual) if actual == scope)
    );
    let id = load(&mut origin, mode, scope);
    assert!(!origin.controls.models.is_open());
    origin.controls.models.commands.pop_front(); // catalog request
    let Some(SessionCommand::Manage(ManagementCommand::Models {
        request: ModelManagementRequest::SelectAfterTurn(selection),
        ..
    })) = origin.controls.models.commands.pop_front()
    else {
        panic!("deferred selection")
    };
    assert_eq!(selection.turn_id, turn_id);
    let event = |result| {
        U::Lifecycle(E::Manage(ManagementEvent::ModelsResult {
            request_id: id.clone(),
            result: Box::new(result),
        }))
    };
    origin.apply(event(Result::Registered(selection)));
    origin.apply(U::Lifecycle(E::Turn(TurnEvent::Completed {
        turn_id,
        message: Message::assistant("done"),
        attempt_id: None,
    })));
    origin.apply(U::Lifecycle(E::EngineIdle));
    assert!(matches!(
        origin.route_input("retain this draft", false),
        InputRoute::Retained
    ));
    assert_eq!(
        origin.root.session.reasoning(ModelRole::Build),
        Some(Level::Medium)
    );
    background_neighbor.apply(event(changed(mode, scope)));
    assert_eq!(
        background_neighbor.root.session.reasoning(ModelRole::Build),
        Some(Level::Medium)
    );
    origin.apply(event(changed(mode, scope)));
    assert_eq!(
        origin.root.session.reasoning(ModelRole::Build),
        Some(Level::High)
    );
    assert!(matches!(
        origin.route_input("retain this draft", false),
        InputRoute::Prompt(_)
    ));
}
