use super::*;
use crate::blocks::{PresentationBlockKind, PresentedTool};
use crate::conversation::HistoryEntry;
use rig_core::message::{AssistantContent, CallId, Message, ToolCall, ToolFunction, ToolName};
use zevria_foundation::{
    LAUNCH_SUBTASKS_TOOL_NAME, SubtaskEntryMetadata, ToolCallOutcome, ToolResultDetail,
    ToolResultMetadata,
};
use zevria_session_api::TurnCommand;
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
        assert_eq!(child.status, Some(expected));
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
            implementation_fixes: Vec::new(),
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
            ClassifiedInput::FixImplementation(None)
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
    assert!(
        matches!(admit("/fix-implementation", &mut root), InputRoute::Notice(notice) if notice.contains("has not approved"))
    );
    root.reduce(SessionEvent::Plan(
        PlanEvent::ImplementationApprovalChanged { has_approval: true },
    ));
    assert!(
        matches!(admit("/fix-implementation F1", &mut root), InputRoute::Control(command)
        if matches!(command.as_ref(), SessionCommand::Turn(TurnCommand::FixImplementation { scope: Some(scope) }) if scope == "F1"))
    );
}

#[test]
fn restore_normalizes_unfinished_launch_results_in_both_panes() {
    let (call, message, metadata) = launch_round();
    let workspace = restore_workspace(
        vec![
            TranscriptItem::Message(Message::user("Launch children")),
            TranscriptItem::Message(call),
            TranscriptItem::ToolResults {
                message,
                metadata,
                skill_applications: vec![],
            },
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
    assert_eq!(child.title, "Inspect source");
    assert_eq!(child.status, Some(SubtaskStatus::Cancelled));
    assert_eq!(crate::subtasks::active_count([child.status]), 0);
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
                references: vec![],
            })),
        },
    )));
}

fn workspace_with_unfinished_children() -> WorkspaceModel {
    let mut workspace = WorkspaceModel::default();
    let (call, message, metadata) = launch_round();
    for event in [
        SessionEvent::Turn(TurnEvent::Started {
            turn_id: TURN,
            mode: SessionMode::Build,
            message: Message::user("Launch children"),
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
    assert_eq!(workspace.children[1].status, Some(SubtaskStatus::Running));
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
            let child = workspace.child(&SubtaskId::new(id));
            assert!(child.model.session.has_turn_work());
            assert_eq!(child.status, status(id));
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
            let child = workspace.child(&SubtaskId::new(id));
            assert!(!child.model.session.has_turn_work());
            assert_eq!(child.status, Some(expected));
        }
        assert_eq!(
            crate::subtasks::active_count(workspace.children.iter().map(|c| c.status)),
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
