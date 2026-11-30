use super::*;
use crate::blocks::{PresentationBlockKind, PresentedTool};
use crate::conversation::HistoryEntry;
use rig_core::message::{AssistantContent, CallId, Message, ToolCall, ToolFunction, ToolName};
use zevria_foundation::{
    LAUNCH_SUBTASKS_TOOL_NAME, SubtaskEntryMetadata, ToolCallOutcome, ToolResultDetail,
    ToolResultMetadata,
};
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
