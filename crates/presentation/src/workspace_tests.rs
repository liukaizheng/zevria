use super::*;
use crate::blocks::{PresentationBlockKind, PresentedTool};
use crate::conversation::HistoryEntry;
use zevria_foundation::message::{
    AssistantContent, CallId, Message, ToolCall, ToolFunction, ToolName,
};
use zevria_foundation::{
    LAUNCH_SUBTASKS_TOOL_NAME, SubtaskEntryMetadata, SubtaskKind, SubtaskStatus, ToolCallOutcome,
    ToolResultDetail, ToolResultMetadata,
};
use zevria_session_api::TurnCommand;
use zevria_session_api::event::{NetworkStatus, NetworkTransport};
use zevria_transcript::TranscriptItem;

const TURN: TurnId = TurnId::new(1);

fn launch_round() -> (Message, Message, Vec<ToolResultMetadata>) {
    let name = ToolName::new(LAUNCH_SUBTASKS_TOOL_NAME).unwrap();
    let call = Message::from(vec![AssistantContent::ToolCall(ToolCall::from_wire(
        "launch",
        ToolFunction::new(name.clone(), serde_json::json!({})),
    ))]);
    let result = Message::tool_result(CallId::from_wire("launch"), name, "Launch summary");
    let entries = [
        ("starting", SubtaskStatus::Starting),
        ("running", SubtaskStatus::Running),
        ("done", SubtaskStatus::Completed),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (id, status))| SubtaskEntryMetadata {
        index,
        status,
        launch: Some(SubtaskLaunchMetadata {
            id: SubtaskId::new(id),
            title: id.into(),
            kind: SubtaskKind::Explore,
            workspace: None,
        }),
    })
    .collect();
    let metadata = vec![ToolResultMetadata {
        id: "launch".into(),
        call_id: None,
        tool_name: LAUNCH_SUBTASKS_TOOL_NAME.into(),
        outcome: ToolCallOutcome::Success,
        diagnostic: None,
        detail: Some(ToolResultDetail::Subtasks(entries)),
    }];
    (call, result, metadata)
}

fn assert_children_settled(workspace: &WorkspaceModel) {
    use SubtaskStatus::{Cancelled, Completed};
    let expected = [Cancelled, Cancelled, Completed];
    assert_eq!(workspace.children.len(), expected.len());
    for (child, expected) in workspace.children.iter().zip(expected) {
        assert_eq!(child.state.status, Some(expected));
        assert!(!child.model.session.has_turn_work());
    }
    let blocks = workspace
        .root
        .conversation
        .history()
        .iter()
        .flat_map(|entry| match entry {
            HistoryEntry::Conversation(entry) => entry.blocks.as_slice(),
            _ => &[],
        });
    let mut rows = Vec::new();
    for block in blocks {
        match &block.kind {
            PresentationBlockKind::Tool(PresentedTool::Native { state, .. }) => {
                assert_eq!(
                    state
                        .subtasks
                        .values()
                        .map(|d| d.status)
                        .collect::<Vec<_>>(),
                    expected
                );
            }
            PresentationBlockKind::Subtask { descriptor, .. } => rows.push(descriptor.status),
            _ => {}
        }
    }
    assert_eq!(rows, expected);
}

fn restore_workspace(items: Vec<TranscriptItem>, subtasks: Vec<RestoredChild>) -> WorkspaceModel {
    WorkspaceModel::restore(WorkspaceRestoration {
        session_id: "root".into(),
        transcript_path: PathBuf::new(),
        session: RestorationInput {
            opening_work: None,
            fresh_handoff_pending: false,
            items,
            workflow: PlanWorkflowState::Idle,
            selected_mode: SessionMode::Build,
            model_profiles: vec![],
            contexts: vec![],
            reasoning: [zevria_foundation::ReasoningLevel::Medium; ModelRole::COUNT],
            service_tiers: Default::default(),
            persistence_error: None,
        },
        skills: vec![],
        mcp_prompts: vec![],
        notices: vec![],
        subtasks,
    })
}

#[test]
fn implementation_command_visibility_and_manual_admission_follow_the_session_role() {
    use crate::command::{ClassificationError, CommandContext};
    let mut registry = CommandRegistry::default();
    for (mode, linked, approved, review, fix) in [
        (SessionMode::Build, false, false, false, false),
        (SessionMode::Build, true, true, true, false),
        (SessionMode::Plan, false, false, false, false),
        (SessionMode::Plan, false, true, false, true),
        (SessionMode::Plan, true, false, false, false),
        (SessionMode::Plan, true, true, false, true),
    ] {
        registry.set_context(CommandContext {
            mode,
            is_linked_build: linked,
            has_implementation_approval: approved,
        });
        let matches = registry.matches("/", 1);
        assert_eq!(
            matches
                .iter()
                .any(|entry| entry.name() == "review-implementation"),
            review
        );
        assert_eq!(
            matches
                .iter()
                .any(|entry| entry.name() == "fix-implementation"),
            fix
        );
        assert!(matches!(
            registry.classify("/review-implementation").unwrap(),
            ClassifiedInput::Builtin(SlashCommand::ReviewImplementation)
        ));
        assert!(matches!(
            registry.classify("/review-implementation extra"),
            Err(ClassificationError::UnknownCommand(_))
        ));
        assert!(matches!(
            registry.classify("/fix-implementation").unwrap(),
            ClassifiedInput::Builtin(SlashCommand::FixImplementation)
        ));
    }
    let mut root = SessionModel::default();
    let admit = |input, root: &mut SessionModel| {
        let mode = root.next_mode();
        admit_work(
            root,
            registry.classify(input).unwrap(),
            RequestBehavior::Standard,
            mode,
        )
    };
    assert!(
        matches!(admit("/review-implementation", &mut root), InputRoute::Notice(notice) if notice.contains("linked Build session"))
    );
    assert!(
        matches!(admit("/fix-implementation", &mut root), InputRoute::Notice(notice) if notice.contains("original Plan session"))
    );
    assert!(!root.is_busy());
    root.apply_selected_mode(SessionMode::Plan);
    assert!(registry.classify("/fix-implementation F1").is_err());
    assert!(
        matches!(admit("/fix-implementation", &mut root), InputRoute::Control(command)
        if matches!(command.as_ref(), SessionCommand::Turn(TurnCommand::FixImplementation)))
    );
}

#[test]
fn restore_normalizes_unfinished_launch_results_in_both_panes() {
    let (call, message, metadata) = launch_round();
    let workspace = restore_workspace(
        vec![
            TranscriptItem::Message(Message::user("Launch children")),
            TranscriptItem::Message(call),
            TranscriptItem::fixture_results(message, metadata, vec![]),
        ],
        vec![],
    );
    assert_children_settled(&workspace);
}

#[test]
fn restore_cancels_a_child_without_root_tool_results() {
    let (call, _, _) = launch_round();
    let id = SubtaskId::new("orphan");
    let workspace = restore_workspace(
        vec![
            TranscriptItem::Message(Message::user("Launch children")),
            TranscriptItem::Message(call),
        ],
        vec![RestoredChild {
            id: id.clone(),
            launch: Some(SubtaskLaunchMetadata {
                id,
                title: "Inspect source".into(),
                kind: SubtaskKind::Explore,
                workspace: None,
            }),
            items: vec![TranscriptItem::Message(Message::user("Inspect the source"))],
        }],
    );
    let [child] = workspace.children.as_slice() else {
        panic!("expected one restored child")
    };
    assert_eq!(child.state.title, "Inspect source");
    assert_eq!(child.state.status, Some(SubtaskStatus::Cancelled));
    assert_eq!(crate::subtasks::active_count([child.state.status]), 0);
    assert!(!child.model.conversation.history().is_empty());
}

fn start_child_turn(workspace: &mut WorkspaceModel, id: &str) {
    workspace.apply(SessionUpdate::Lifecycle(SessionEvent::Subtask(
        SubtaskEvent::Session {
            id: SubtaskId::new(id),
            event: Box::new(SessionEvent::Turn(TurnEvent::Started {
                turn_id: TURN,
                mode: SessionMode::Build,
                message: Message::user("Child work"),
                file_selections: Default::default(),
                references: vec![],
            })),
        },
    )));
}

fn transport_label(model: &SessionModel) -> Option<&'static str> {
    crate::status::StatusSnapshot::observe(
        &model.session,
        &model.model_profiles,
        model.display_role(),
    )
    .transport_label()
}

fn network(call: usize, attempt: usize, transport: NetworkTransport) -> SessionEvent {
    SessionEvent::Turn(TurnEvent::NetworkStatus {
        turn_id: TURN,
        call,
        attempt,
        transport,
        status: NetworkStatus::AttemptStarted,
    })
}

#[test]
fn transport_tracks_attempts_not_warnings_retries_or_tool_execution() {
    use zevria_session_api::event::NetworkTransport::{Http, WebSocket};
    let mut model = SessionModel::default();
    model
        .session
        .start_turn(TURN, SessionMode::Build, ModelRole::Build)
        .unwrap();
    let call = |call| {
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TURN,
            call,
        })
    };
    model.reduce(call(1));
    assert_eq!(transport_label(&model), None);
    model.reduce(network(1, 1, WebSocket));
    assert_eq!(transport_label(&model), Some("WS"));
    assert!(model.session.network_message().is_none());
    model.reduce(SessionEvent::Turn(TurnEvent::Retrying {
        turn_id: TURN,
        call: 1,
        attempt: 2,
        retry_after: std::time::Duration::from_secs(1),
        retrying_for: std::time::Duration::from_secs(10),
        error: "socket closed".into(),
    }));
    model.reduce(network(1, 1, Http));
    assert_eq!(transport_label(&model), Some("Last: WS"));
    model.reduce(network(1, 2, Http));
    assert_eq!(transport_label(&model), Some("HTTP"));
    model.reduce(SessionEvent::Turn(TurnEvent::NetworkStatus {
        turn_id: TURN,
        call: 1,
        attempt: 2,
        transport: Http,
        status: NetworkStatus::ProgressResumed,
    }));
    model.apply_stream(zevria_session_api::SessionStreamState::new(
        TURN,
        Message::assistant("preview").into(),
    ));
    model.reduce(network(1, 1, WebSocket));
    assert!(model.session.network_message().is_none());
    assert_eq!(transport_label(&model), Some("HTTP"));

    // No usage event for this tool call. A late network phase cannot reopen it.
    let (call_message, message, metadata) = launch_round();
    model.reduce(SessionEvent::Turn(TurnEvent::Intermediate {
        turn_id: TURN,
        message: call_message,
        attempt_id: None,
    }));
    model.reduce(network(1, 2, WebSocket));
    assert_eq!(transport_label(&model), Some("Last: HTTP"));
    model.reduce(SessionEvent::Turn(TurnEvent::ToolResults {
        turn_id: TURN,
        message,
        metadata,
    }));
    model.reduce(call(2));
    model.reduce(network(1, 3, WebSocket));
    assert_eq!(transport_label(&model), Some("Last: HTTP"));
    model.reduce(network(2, 1, WebSocket));
    assert_eq!(transport_label(&model), Some("WS"));
    model.reduce(call(3));
    assert_eq!(transport_label(&model), Some("Last: WS"));
    model.reduce(network(3, 1, Http));
    model.reduce(SessionEvent::Turn(TurnEvent::CompactionStarted {
        turn_id: TURN,
        trigger: zevria_model::CompactionTrigger::AutomaticMidTurn,
    }));
    model.reduce(network(3, 2, WebSocket));
    assert_eq!(transport_label(&model), Some("Last: HTTP"));
}

#[test]
fn transport_is_local_to_the_visible_pane_and_role() {
    use zevria_foundation::ModelProfileRef;
    let mut workspace = restore_workspace(
        vec![TranscriptItem::Message(Message::user("prior"))],
        vec![],
    );
    let build = ModelRole::Build;
    let profile = ModelProfileRef::new("provider", "model");
    workspace
        .root
        .session
        .install_model(build, profile.clone(), None);
    assert_eq!(transport_label(&workspace.root), None);
    workspace
        .root
        .session
        .start_turn(TURN, SessionMode::Build, build)
        .unwrap();
    workspace.apply(network(1, 1, NetworkTransport::Http).into());
    start_child_turn(&mut workspace, "child");
    assert_eq!(transport_label(&workspace.children[0].model), None);
    let child = |event| {
        SessionEvent::Subtask(SubtaskEvent::Session {
            id: SubtaskId::new("child"),
            event: Box::new(event),
        })
    };
    workspace.apply(child(network(1, 1, NetworkTransport::WebSocket)).into());
    assert_eq!(transport_label(&workspace.children[0].model), Some("WS"));
    workspace.apply(child(SessionEvent::Turn(TurnEvent::Cancelled { turn_id: TURN })).into());
    assert_eq!(
        transport_label(&workspace.children[0].model),
        Some("Last: WS")
    );
    let root = &mut workspace.root;
    let usage = |model_role| {
        SessionEvent::Turn(TurnEvent::UsageUpdated {
            turn_id: TURN,
            usage: Default::default(),
            profile: profile.clone(),
            model_role,
            input_token_limit: 100,
            context_window_tokens: 100,
        })
    };
    root.reduce(usage(ModelRole::Plan));
    assert_eq!(transport_label(root), Some("HTTP"));
    root.reduce(usage(build));
    assert_eq!(transport_label(root), Some("Last: HTTP"));
    root.reduce(SessionEvent::Turn(TurnEvent::Completed {
        turn_id: TURN,
        message: Message::assistant("done"),
        attempt_id: None,
    }));
    root.apply_selected_mode(SessionMode::Plan);
    assert_eq!(transport_label(root), None);
    root.apply_selected_mode(SessionMode::Build);
    assert_eq!(transport_label(root), Some("Last: HTTP"));
}

#[test]
fn transport_survives_settings_changes_but_not_profile_changes_or_restore() {
    use zevria_foundation::{ModelProfileRef, ReasoningLevel, ServiceTier};
    let mut root = SessionModel::default();
    let build = ModelRole::Build;
    root.session
        .install_model(build, ModelProfileRef::new("provider", "model"), None);
    root.session
        .start_turn(TURN, SessionMode::Build, build)
        .unwrap();
    root.reduce(network(1, 1, NetworkTransport::Http));
    root.reduce(SessionEvent::Turn(TurnEvent::Cancelled { turn_id: TURN }));
    root.install_reasoning(build, ReasoningLevel::High);
    root.session
        .install_service_tier(build, Some(ServiceTier::Priority));
    assert_eq!(transport_label(&root), Some("Last: HTTP"));
    for (id, replacement) in [
        (TurnId::new(2), ModelProfileRef::new("other", "model")),
        (TurnId::new(3), ModelProfileRef::new("other", "next")),
    ] {
        root.session.install_model(build, replacement, None);
        assert_eq!(transport_label(&root), None);
        root.session
            .start_turn(id, SessionMode::Build, build)
            .unwrap();
        root.reduce(network(1, 1, NetworkTransport::WebSocket)); // old turn
        assert_eq!(transport_label(&root), None);
        root.session.network_status(
            id,
            1,
            1,
            NetworkTransport::Http,
            NetworkStatus::AttemptStarted,
        );
        root.reduce(SessionEvent::Turn(TurnEvent::Failed {
            turn_id: id,
            error: "failed".into(),
        }));
        assert_eq!(transport_label(&root), Some("Last: HTTP"));
    }
    root.restore_transcript(vec![TranscriptItem::Message(Message::assistant("done"))]);
    assert_eq!(transport_label(&root), None);
}

fn workspace_with_unfinished_children() -> WorkspaceModel {
    let mut workspace = WorkspaceModel::default();
    let (call, message, metadata) = launch_round();
    for event in [
        SessionEvent::Turn(TurnEvent::Started {
            turn_id: TURN,
            mode: SessionMode::Build,
            message: Message::user("Launch children"),
            file_selections: Default::default(),
            references: vec![],
        }),
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TURN,
            call: 1,
        }),
        SessionEvent::Turn(TurnEvent::Intermediate {
            turn_id: TURN,
            message: call,
            attempt_id: None,
        }),
        SessionEvent::Turn(TurnEvent::ToolResults {
            turn_id: TURN,
            message,
            metadata,
        }),
    ] {
        workspace.apply(SessionUpdate::Lifecycle(event));
    }
    start_child_turn(&mut workspace, "running");
    assert!(workspace.children[1].model.session.has_turn_work());
    workspace
}

#[test]
fn only_an_accepted_terminal_turn_settles_unfinished_children() {
    let mut workspace = workspace_with_unfinished_children();
    workspace.apply(SessionUpdate::Lifecycle(SessionEvent::Turn(
        TurnEvent::Cancelled {
            turn_id: TurnId::new(2),
        },
    )));
    assert_eq!(
        workspace.children[1].state.status,
        Some(SubtaskStatus::Running)
    );
    workspace.apply(SessionUpdate::Lifecycle(SessionEvent::Turn(
        TurnEvent::Failed {
            turn_id: TURN,
            error: "Turn failed".into(),
        },
    )));
    assert_children_settled(&workspace);
    workspace.apply(SessionUpdate::Lifecycle(SessionEvent::Subtask(
        SubtaskEvent::Status {
            turn_id: TURN,
            id: SubtaskId::new("running"),
            status: SubtaskStatus::Running,
        },
    )));
    assert_children_settled(&workspace);
}

#[test]
fn terminal_and_disconnect_settle_out_of_order_child_turns() {
    for disconnect in [false, true] {
        let mut workspace = workspace_with_unfinished_children();
        start_child_turn(&mut workspace, "orphan");
        start_child_turn(&mut workspace, "done");
        let status = |id| {
            if id == "done" {
                Some(SubtaskStatus::Completed)
            } else {
                None
            }
        };
        for id in ["orphan", "done"] {
            let child = workspace.child_mut(&SubtaskId::new(id));
            assert!(child.model.session.has_turn_work());
            assert_eq!(child.state.status, status(id));
        }
        if disconnect {
            workspace.disconnected();
        } else {
            workspace.apply(SessionUpdate::Lifecycle(SessionEvent::Turn(
                TurnEvent::Cancelled { turn_id: TURN },
            )));
        }
        for (id, expected) in [
            ("orphan", SubtaskStatus::Cancelled),
            ("done", SubtaskStatus::Completed),
        ] {
            let child = workspace.child_mut(&SubtaskId::new(id));
            assert!(!child.model.session.has_turn_work());
            assert_eq!(child.state.status, Some(expected));
        }
        assert_eq!(
            crate::subtasks::active_count(workspace.children.iter().map(|c| c.state.status)),
            0
        );
    }
}

#[test]
fn disconnected_settles_children_even_after_launch_results_are_committed() {
    let mut workspace = workspace_with_unfinished_children();
    workspace.disconnected();
    assert!(!workspace.root.session.has_turn_work());
    assert_children_settled(&workspace);
}

#[test]
fn closing_or_preempting_an_unused_empty_side_chat_discards_it() {
    use zevria_foundation::{
        ModelProfileRef, ReasoningLevel, SideChatDescriptor, SideChatId, SideChatStatus,
    };
    use zevria_session_api::SideChatEvent;
    use zevria_workflow::{PlanArtifact, PlanId, PlanVersion, PlanWorkflowState};

    let make_created = |id: SideChatId, awaiting_initial_turn| {
        SessionUpdate::Lifecycle(SessionEvent::SideChat(SideChatEvent::Created {
            request_id: id.short(),
            descriptor: Box::new(SideChatDescriptor {
                id,
                short_id: id.short(),
                title: "New side chat".into(),
                forked_mode: SessionMode::Build,
                forked_profile: ModelProfileRef::new("test", "model"),
                forked_reasoning: ReasoningLevel::Medium,
                forked_service_tier: None,
                inherited_turn_count: 0,
                turn_count: 0,
                status: SideChatStatus::Idle,
            }),
            quoted_excerpt: Some("excerpt".into()),
            awaiting_initial_turn,
        }))
    };

    let mut workspace = WorkspaceModel::default();
    let keep = SideChatId::random();
    let empty = SideChatId::random();
    workspace.apply(make_created(keep, false));
    workspace.side_chats[0].draft = "unsent draft".into();
    workspace.apply(make_created(empty, false));
    assert_eq!(workspace.side_chats.len(), 2);
    assert_eq!(workspace.controls.selected_side_chat, Some(empty));

    assert_eq!(workspace.close_side_chat(), Some(empty));
    assert_eq!(workspace.side_chats.len(), 1);
    assert_eq!(workspace.side_chats[0].descriptor.id, keep);
    assert_eq!(workspace.controls.selected_side_chat, Some(keep));
    assert_eq!(
        workspace.controls.discarded_side_chats.pop_front(),
        Some(empty)
    );

    // Reopening and closing the drafted thread keeps it intact.
    assert!(workspace.open_side_chat(Some(keep)));
    assert_eq!(workspace.close_side_chat(), None);
    assert_eq!(workspace.side_chats.len(), 1);
    assert!(workspace.controls.discarded_side_chats.is_empty());

    // PlanReady closing an open empty thread discards it, and a late empty Created while
    // the Plan dialog is open is discarded immediately without being recorded.
    let plan_preempted = SideChatId::random();
    workspace.apply(make_created(plan_preempted, false));
    assert_eq!(workspace.side_chats.len(), 2);
    workspace.apply(SessionUpdate::Lifecycle(SessionEvent::Plan(
        PlanEvent::StateChanged {
            state: Box::new(PlanWorkflowState::Ready {
                artifact: PlanArtifact {
                    version: PlanVersion {
                        id: PlanId::new(),
                        revision: 1,
                    },
                    title: "Plan".into(),
                    markdown: "Details".into(),
                    source_turn_id: TURN,
                },
            }),
        },
    )));
    assert!(!workspace.controls.side_chat_open);
    assert_eq!(workspace.side_chats.len(), 1);
    assert_eq!(
        workspace.controls.discarded_side_chats.pop_front(),
        Some(plan_preempted)
    );

    let blocked = SideChatId::random();
    workspace.apply(make_created(blocked, false));
    assert_eq!(workspace.side_chats.len(), 1);
    assert_eq!(
        workspace.controls.discarded_side_chats.pop_front(),
        Some(blocked)
    );
}

#[test]
fn mcp_loading_and_lazy_startup_diagnostics_update_workspace_state() {
    use zevria_foundation::McpServerStatus;
    use zevria_session_api::ManagementEvent;

    assert_eq!(
        crate::mcp::status_label(&McpServerStatus::Pending),
        "Pending"
    );

    let mut workspace = restore_workspace(vec![], vec![]);
    workspace.apply(SessionUpdate::Lifecycle(SessionEvent::Manage(
        ManagementEvent::McpLoading {
            loading: true,
            pending: 2,
        },
    )));
    assert!(workspace.root.session.is_mcp_loading());

    workspace.apply(SessionUpdate::Lifecycle(SessionEvent::Manage(
        ManagementEvent::McpLoading {
            loading: false,
            pending: 0,
        },
    )));
    assert!(!workspace.root.session.is_mcp_loading());

    workspace.apply(SessionUpdate::Lifecycle(SessionEvent::Manage(
        ManagementEvent::McpChanged {
            revision: "rev:1".into(),
            connected: 1,
            total: 2,
            tool_count: 3,
            diagnostics: vec!["MCP 'broken': failed to start".into()],
        },
    )));
    assert!(
        workspace
            .root
            .conversation
            .history()
            .iter()
            .any(|entry| matches!(
                entry,
                crate::conversation::HistoryEntry::Error(msg) if msg.contains("MCP 'broken'")
            )),
        "lazy MCP diagnostics must appear in root conversation notices"
    );
    assert!(
        !workspace.controls.mcp.commands.is_empty(),
        "McpChanged must queue an inspector/prompt refresh"
    );
}
