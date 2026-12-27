use super::*;
use zevria_presentation::workspace::{WorkspaceModel, WorkspaceRestoration};
use zevria_session_api::{SubtaskEvent, TurnEvent};

fn assistant() -> Message {
    assistant_message(vec![tool_call(
        "fc-batch",
        Some("batch"),
        "launch_subtasks",
        json!({"tasks": [
            {"title":"Duplicate title","prompt":"SECRET FIRST","type":"build","workspace":"pages/a"},
            {"title":"Duplicate title","prompt":"SECRET SECOND","type":"explore","workspace":null}
        ]}),
    )])
}
fn descriptor(index: usize) -> SubtaskDescriptor {
    SubtaskDescriptor {
        id: SubtaskId::new(format!("child-{index}")),
        parent_session_id: "root".into(),
        title: "Duplicate title".into(),
        kind: if index == 0 {
            SubtaskKind::Build
        } else {
            SubtaskKind::Explore
        },
        workspace: (index == 0).then(|| "pages/a".into()),
        status: SubtaskStatus::Starting,
    }
}
fn metadata() -> ToolResultMetadata {
    ToolResultMetadata {
        diagnostic: None,
        id: "batch".into(),
        call_id: Some("batch".into()),
        tool_name: "launch_subtasks".into(),
        outcome: ToolCallOutcome::Cancelled,
        detail: Some(ToolResultDetail::Subtasks(
            (0..2)
                .map(|index| {
                    let child = descriptor(index);
                    zevria_foundation::SubtaskEntryMetadata {
                        index,
                        status: if index == 0 {
                            SubtaskStatus::Completed
                        } else {
                            SubtaskStatus::Cancelled
                        },
                        launch: Some(SubtaskLaunchMetadata {
                            id: child.id,
                            title: child.title,
                            kind: child.kind,
                            workspace: child.workspace,
                        }),
                    }
                })
                .collect(),
        )),
    }
}
fn result() -> Message {
    Message::tool_result_with_outcome(
        zevria_foundation::message::CallId::from_wire("batch"),
        zevria_foundation::message::ToolName::new("launch_subtasks").unwrap(),
        "SECRET REPORTS",
        ToolCallOutcome::Cancelled,
    )
}

fn rows(
    app: &App,
) -> Vec<(
    crate::presentation::PresentationBlockId,
    usize,
    SubtaskDescriptor,
)> {
    app.history()
        .iter()
        .filter_map(|entry| match entry {
            HistoryEntry::Conversation(entry) => Some(entry),
            _ => None,
        })
        .flat_map(|entry| &entry.blocks)
        .filter_map(|block| match &block.kind {
            PresentationBlockKind::Subtask {
                entry_index,
                descriptor,
                ..
            } => Some((block.id, *entry_index, descriptor.clone())),
            _ => None,
        })
        .collect()
}

fn apply_both(views: &mut SessionViews, desktop: &mut WorkspaceModel, event: SessionEvent) {
    desktop.apply(SessionUpdate::Lifecycle(event.clone()));
    views.apply(event);
}

fn status_event(status: SubtaskStatus) -> SessionEvent {
    SessionEvent::Subtask(SubtaskEvent::Status {
        turn_id: TEST_TURN_ID,
        id: descriptor(0).id,
        status,
    })
}

fn running_child() -> (SessionViews, WorkspaceModel) {
    let mut views = test_session_views(App::new());
    let mut desktop = WorkspaceModel::default();
    for event in [
        SessionEvent::Turn(TurnEvent::Started {
            turn_id: TEST_TURN_ID,
            message: Message::user("launch"),
            mode: SessionMode::Build,
            file_selections: Default::default(),
            references: vec![],
        }),
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TEST_TURN_ID,
            call: 1,
        }),
        SessionEvent::Turn(TurnEvent::Intermediate {
            turn_id: TEST_TURN_ID,
            message: assistant(),
            attempt_id: None,
        }),
        SessionEvent::Subtask(SubtaskEvent::Launched {
            turn_id: TEST_TURN_ID,
            call_id: "batch".into(),
            entry_index: 0,
            descriptor: Box::new(descriptor(0)),
        }),
        status_event(SubtaskStatus::Running),
    ] {
        apply_both(&mut views, &mut desktop, event);
    }
    views.handle_event(modified_key(KeyCode::Char('s'), KeyModifiers::ALT));
    (views, desktop)
}

fn assert_child_views(
    views: &mut SessionViews,
    desktop: &WorkspaceModel,
    expected: SubtaskStatus,
    historical: bool,
) {
    let running = usize::from(!expected.is_terminal());
    assert_eq!(desktop.children.len(), 1);
    let child = &desktop.children[0].state;
    assert_eq!(child.status, Some(expected));
    assert_eq!(child.historical, historical);
    assert_eq!(
        zevria_presentation::subtasks::active_count([child.status]),
        running
    );
    let list = rendered_views_text(views, 160, 30);
    assert!(
        list.contains(&format!("Subtasks · {running} running · 1 total")),
        "{list}"
    );
    assert!(
        list.contains(&format!(
            "{expected} · {}",
            if historical { "historical" } else { "pages/a" }
        )),
        "{list}"
    );
    let header = views
        .child(&child.id)
        .unwrap()
        .pane_header_for_test()
        .unwrap();
    assert_eq!(
        header.lifecycle_label(),
        Some(expected.to_string().as_str())
    );
    assert_eq!(header.has_badge("historical"), historical);
    views.handle_event(key(KeyCode::Esc));
    let root = rendered_views_rows(views, 160, 30);
    assert_eq!(
        root.last().unwrap().contains("1 subtask"),
        running == 1,
        "{root:#?}"
    );
    assert_eq!(views.workspace.root.status_for_test().subtasks, running);
}

#[test]
fn accepted_cancellation_settles_the_open_list_and_ignores_late_progress() {
    for late in [false, true] {
        let (mut views, mut desktop) = running_child();
        let id = rows(views.root())[0].0;
        apply_both(
            &mut views,
            &mut desktop,
            SessionEvent::Turn(TurnEvent::Cancelled {
                turn_id: TEST_TURN_ID,
            }),
        );
        if late {
            apply_both(
                &mut views,
                &mut desktop,
                status_event(SubtaskStatus::Running),
            );
        }
        let row = &rows(views.root())[0];
        assert_eq!(row.0, id);
        assert_eq!(row.2.status, SubtaskStatus::Cancelled);
        assert_child_views(&mut views, &desktop, SubtaskStatus::Cancelled, false);
    }
}

#[test]
fn another_turn_cannot_cancel_a_running_child() {
    let (mut views, mut desktop) = running_child();
    apply_both(
        &mut views,
        &mut desktop,
        SessionEvent::Turn(TurnEvent::Cancelled {
            turn_id: TurnId::new(999),
        }),
    );
    assert_eq!(rows(views.root())[0].2.status, SubtaskStatus::Running);
    assert_child_views(&mut views, &desktop, SubtaskStatus::Running, false);
}

#[test]
fn cancelling_after_completion_preserves_the_result() {
    let (mut views, mut desktop) = running_child();
    apply_both(
        &mut views,
        &mut desktop,
        status_event(SubtaskStatus::Completed),
    );
    apply_both(
        &mut views,
        &mut desktop,
        SessionEvent::Turn(TurnEvent::Cancelled {
            turn_id: TEST_TURN_ID,
        }),
    );
    assert_eq!(rows(views.root())[0].2.status, SubtaskStatus::Completed);
    assert_child_views(&mut views, &desktop, SubtaskStatus::Completed, false);
}

#[test]
fn a_starting_snapshot_and_a_rejected_slot_do_not_replace_a_running_child() {
    let (mut views, mut desktop) = running_child();
    let row = rows(views.root())[0].0;
    let mut snapshot = metadata();
    let Some(ToolResultDetail::Subtasks(entries)) = &mut snapshot.detail else {
        unreachable!()
    };
    entries[0].status = SubtaskStatus::Starting;
    entries[1].launch = None;
    apply_both(
        &mut views,
        &mut desktop,
        SessionEvent::Turn(TurnEvent::ToolResults {
            turn_id: TEST_TURN_ID,
            message: result(),
            metadata: vec![snapshot],
        }),
    );
    let current = rows(views.root());
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].0, row);
    assert_eq!(current[0].2.status, SubtaskStatus::Running);
    assert!(views.child(&descriptor(1).id).is_none());
    assert_child_views(&mut views, &desktop, SubtaskStatus::Running, false);
}

#[test]
fn disconnect_and_root_failure_stop_busy_children_without_changing_a_finished_result_or_selection()
{
    for disconnect in [false, true] {
        let (mut views, mut desktop) = running_child();
        let mut snapshot = metadata();
        let Some(ToolResultDetail::Subtasks(entries)) = &mut snapshot.detail else {
            unreachable!()
        };
        entries[1].status = SubtaskStatus::Running;
        apply_both(
            &mut views,
            &mut desktop,
            SessionEvent::Turn(TurnEvent::ToolResults {
                turn_id: TEST_TURN_ID,
                message: result(),
                metadata: vec![snapshot],
            }),
        );
        let placeholder = SubtaskId::new("placeholder");
        for id in [descriptor(0).id, placeholder.clone()] {
            apply_both(
                &mut views,
                &mut desktop,
                SessionEvent::Subtask(SubtaskEvent::Session {
                    id: id.clone(),
                    event: Box::new(SessionEvent::Turn(TurnEvent::Started {
                        turn_id: TEST_TURN_ID,
                        message: Message::user("child work"),
                        mode: SessionMode::Build,
                        file_selections: Default::default(),
                        references: vec![],
                    })),
                }),
            );
            assert!(views.child(&id).unwrap().is_busy());
        }
        let initial = rows(views.root());
        assert!(
            rendered_views_text(&mut views, 160, 30).contains("Subtasks · 2 running · 3 total")
        );
        views.handle_event(key(KeyCode::Down));
        if disconnect {
            for _ in 0..2 {
                views.engine_disconnected();
                desktop.disconnected();
            }
        } else {
            apply_both(
                &mut views,
                &mut desktop,
                SessionEvent::Turn(TurnEvent::Failed {
                    turn_id: TEST_TURN_ID,
                    error: "failed".into(),
                }),
            );
        }
        let current = rows(views.root());
        assert_eq!(current.len(), 2);
        for (index, status) in [
            SubtaskStatus::Completed,
            SubtaskStatus::Cancelled,
            SubtaskStatus::Cancelled,
        ]
        .into_iter()
        .enumerate()
        {
            let pane = &desktop.children[index];
            assert_eq!(pane.state.status, Some(status));
            assert!(!pane.model.is_busy());
            let child = views.child(&pane.state.id).unwrap();
            assert!(!child.is_busy());
            assert_eq!(
                child.pane_header_for_test().unwrap().lifecycle_label(),
                Some(status.to_string().as_str())
            );
            if index < 2 {
                assert_eq!(current[index].0, initial[index].0);
                assert_eq!(current[index].2.status, status);
            }
        }
        assert_eq!(views.child(&placeholder).unwrap().history().len(), 1);
        assert_eq!(views.child(&descriptor(0).id).unwrap().history().len(), 1);
        let list = rendered_views_text(&mut views, 160, 30);
        assert!(list.contains("Subtasks · 0 running · 3 total"), "{list}");
        assert_eq!(views.workspace.root.status_for_test().subtasks, 0);
        views.handle_event(key(KeyCode::Enter));
        assert_eq!(views.visible_child_id(), Some(&descriptor(1).id));
    }
}

fn restore_both(
    items: Vec<TranscriptItem>,
    children: impl Fn() -> Vec<RestoredChild>,
) -> (SessionViews, WorkspaceModel) {
    let desktop = WorkspaceModel::restore(WorkspaceRestoration {
        session_id: "root".into(),
        transcript_path: PathBuf::new(),
        session: restoration(items.clone()),
        skills: vec![],
        mcp_prompts: vec![],
        notices: vec![],
        subtasks: children(),
    });
    let views = SessionViews::new_restored(
        App::new(),
        deterministic_test_workspace(),
        restoration(items),
        children(),
    );
    (views, desktop)
}

#[test]
fn child_history_without_a_launch_result_is_inspectable_but_not_running() {
    let items = vec![
        TranscriptItem::Message(Message::user("launch")),
        TranscriptItem::Message(assistant()),
    ];
    let id = SubtaskId::new("orphan");
    let (mut views, desktop) = restore_both(items, || {
        vec![RestoredChild {
            id: id.clone(),
            launch: None,
            items: vec![TranscriptItem::Message(Message::user("inspect source"))],
        }]
    });
    assert!(rows(views.root()).is_empty());
    views.handle_event(modified_key(KeyCode::Char('s'), KeyModifiers::ALT));
    assert_child_views(&mut views, &desktop, SubtaskStatus::Cancelled, true);
    views.handle_event(ctrl('i'));
    assert_eq!(views.visible_child_id(), Some(&id));
    assert!(rendered_views_text(&mut views, 120, 24).contains("inspect source"));
}

#[test]
fn restore_merges_all_results_before_settling_and_keeps_root_launch_order() {
    let mut items = vec![TranscriptItem::Message(Message::user("launch"))];
    for status in [SubtaskStatus::Running, SubtaskStatus::Completed] {
        let mut snapshot = metadata();
        let Some(ToolResultDetail::Subtasks(entries)) = &mut snapshot.detail else {
            unreachable!()
        };
        entries[0].status = status;
        entries[1].status = SubtaskStatus::Starting;
        items.push(TranscriptItem::Message(assistant()));
        items.push(TranscriptItem::ToolResults {
            message: result(),
            metadata: vec![snapshot],
            skill_applications: vec![],
        });
    }
    let (mut views, desktop) = restore_both(items, || {
        [1, 0]
            .into_iter()
            .map(|index| RestoredChild {
                id: descriptor(index).id,
                launch: None,
                items: vec![TranscriptItem::Message(Message::user(format!(
                    "child work {index}"
                )))],
            })
            .collect()
    });
    assert_eq!(desktop.children.len(), 2);
    let current = rows(views.root());
    assert_eq!(current.len(), 4);
    for (index, status) in [SubtaskStatus::Completed, SubtaskStatus::Cancelled]
        .into_iter()
        .enumerate()
    {
        assert_eq!(desktop.children[index].state.id, descriptor(index).id);
        assert_eq!(desktop.children[index].state.status, Some(status));
        assert_eq!(current[index].2.status, status);
        assert_eq!(current[index + 2].2.status, status);
        let child = views.child(&descriptor(index).id).unwrap();
        let header = child.pane_header_for_test().unwrap();
        assert!(header.has_badge("historical"));
        assert_eq!(header.lifecycle_label(), Some(status.to_string().as_str()));
    }
    views.handle_event(modified_key(KeyCode::Char('s'), KeyModifiers::ALT));
    let list = rendered_views_text(&mut views, 160, 30);
    assert!(list.contains("Subtasks · 0 running · 2 total"), "{list}");
    views.handle_event(key(KeyCode::Enter));
    assert_eq!(views.visible_child_id(), Some(&descriptor(0).id));
    assert!(rendered_views_text(&mut views, 120, 24).contains("child work 0"));
}

#[test]
fn one_batch_rows_keep_stable_selection_and_independent_panes_with_duplicate_titles_and_reordered_events()
 {
    let mut views = test_session_views(App::new());
    views.apply(SessionEvent::Turn(TurnEvent::Started {
        turn_id: TEST_TURN_ID,
        message: Message::user("launch both"),
        mode: SessionMode::Build,
        file_selections: Default::default(),
        references: Vec::new(),
    }));
    views.apply(SessionEvent::Turn(TurnEvent::Intermediate {
        turn_id: TEST_TURN_ID,
        message: assistant(),
        attempt_id: None,
    }));
    views.apply(SessionEvent::Subtask(SubtaskEvent::Status {
        turn_id: TEST_TURN_ID,
        id: descriptor(1).id,
        status: SubtaskStatus::Running,
    }));
    views.apply(SessionEvent::Subtask(SubtaskEvent::Launched {
        turn_id: TEST_TURN_ID,
        call_id: "batch".into(),
        entry_index: 1,
        descriptor: Box::new(descriptor(1)),
    }));
    let stable_second = rows(views.root())[0].0;
    rendered_views_text(&mut views, 120, 24);
    views.handle_event(key(KeyCode::Esc));
    views.handle_event(key(KeyCode::Esc));
    assert_eq!(views.root().selection(), cursor(1, 1));
    views.apply(SessionEvent::Subtask(SubtaskEvent::Launched {
        turn_id: TEST_TURN_ID,
        call_id: "batch".into(),
        entry_index: 0,
        descriptor: Box::new(descriptor(0)),
    }));
    let current = rows(views.root());
    assert_eq!(
        current.iter().map(|row| row.1).collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_eq!(current[1].0, stable_second);
    assert_eq!(current[1].2.status, SubtaskStatus::Running);
    assert_eq!(
        views.root().selection(),
        cursor(1, 2),
        "selection follows stable child, not old position or duplicate title"
    );
    // Enter promotes block selection then opens the independently selectable child pane.
    views.handle_event(key(KeyCode::Enter));
    views.handle_event(key(KeyCode::Enter));
    assert_eq!(views.visible_child_id(), Some(&descriptor(1).id));
    views.handle_event(ctrl('o'));
    views.handle_event(key(KeyCode::Up));
    views.handle_event(key(KeyCode::Enter));
    assert_eq!(views.visible_child_id(), Some(&descriptor(0).id));
    views.handle_event(ctrl('o'));
    views.apply(SessionEvent::Turn(TurnEvent::ToolResults {
        turn_id: TEST_TURN_ID,
        message: result(),
        metadata: vec![metadata()],
    }));
    // Delayed duplicates cannot add rows or regress individual terminal states.
    for index in [1, 0] {
        views.apply(SessionEvent::Subtask(SubtaskEvent::Launched {
            turn_id: TEST_TURN_ID,
            call_id: "batch".into(),
            entry_index: index,
            descriptor: Box::new(descriptor(index)),
        }));
        views.apply(SessionEvent::Subtask(SubtaskEvent::Status {
            turn_id: TEST_TURN_ID,
            id: descriptor(index).id,
            status: SubtaskStatus::Running,
        }));
    }
    let current = rows(views.root());
    assert_eq!(current.len(), 2);
    assert_eq!(current[0].2.status, SubtaskStatus::Completed);
    assert_eq!(current[1].2.status, SubtaskStatus::Cancelled);
    let rendered = rendered_views_text(&mut views, 160, 30);
    assert!(!rendered.contains("subtasks ·"));
    assert!(!rendered.contains("subtask launch"));
    assert!(rendered.contains("◇ build · Duplicate title · pages/a ✓"));
    assert!(rendered.contains("◇ explore · Duplicate title ◼"));
    assert!(!rendered.contains("SECRET"));
}

#[test]
fn plural_terminal_fallback_and_restore_create_both_rows_and_panes_without_launch_events() {
    let items = vec![
        TranscriptItem::Message(Message::user("launch both")),
        TranscriptItem::Message(assistant()),
        TranscriptItem::ToolResults {
            message: result(),
            metadata: vec![metadata()],
            skill_applications: vec![],
        },
    ];
    let items: Vec<TranscriptItem> =
        serde_json::from_str(&serde_json::to_string(&items).unwrap()).unwrap();
    for restored in [false, true] {
        let views = if restored {
            SessionViews::new_restored(
                App::new(),
                deterministic_test_workspace(),
                restoration(items.clone()),
                [],
            )
        } else {
            let mut views = test_session_views(App::new());
            views.apply(SessionEvent::Turn(TurnEvent::Started {
                turn_id: TEST_TURN_ID,
                message: Message::user("launch both"),
                mode: SessionMode::Build,
                file_selections: Default::default(),
                references: Vec::new(),
            }));
            views.apply(SessionEvent::Turn(TurnEvent::Intermediate {
                turn_id: TEST_TURN_ID,
                message: assistant(),
                attempt_id: None,
            }));
            views.apply(SessionEvent::Turn(TurnEvent::ToolResults {
                turn_id: TEST_TURN_ID,
                message: result(),
                metadata: vec![metadata()],
            }));
            views
        };
        let current = rows(views.root());
        assert_eq!(current.len(), 2);
        assert_eq!(current[0].2.status, SubtaskStatus::Completed);
        assert_eq!(current[1].2.status, SubtaskStatus::Cancelled);
        for index in 0..2 {
            let child = views
                .child(&descriptor(index).id)
                .expect("accepted child pane even without a launch event or child transcript");
            assert!(child.inspect_only());
            let header = child.pane_header_for_test().unwrap();
            assert_eq!(
                header.lifecycle_label(),
                Some(if index == 0 { "completed" } else { "cancelled" })
            );
            assert_eq!(header.has_badge("historical"), restored);
        }
    }
}
