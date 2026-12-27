use super::*;
use crate::{
    disclosure::Phase,
    timeline::{BlockKind, NoticeLevel, Step, ThreadNode, TimelineRow},
};
use zevria_content::{AssistantStreamSnapshot, ResponseAttempt, ResponseAttemptOutcome};
use zevria_foundation::message::{AssistantContent, AssistantMessage, Reasoning};
use zevria_session_api::SessionStreamState;
use zevria_session_api::{PlanEvent, QuestionEvent, TurnEvent};
use zevria_transcript::transcript::TranscriptItem;

fn thinking(text: &str) -> Message {
    Message::Assistant(AssistantMessage::new(vec![AssistantContent::Reasoning(
        Reasoning::new(text),
    )]))
}
fn start(controller: &Entity<SessionController>, id: TurnId, cx: &mut TestAppContext) {
    event(
        controller,
        E::Turn(TurnEvent::Started {
            turn_id: id,
            mode: SessionMode::Build,
            message: Message::user("Trace the source"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    event(
        controller,
        E::Turn(TurnEvent::ModelCallStarted {
            turn_id: id,
            call: 1,
        }),
        cx,
    );
}
fn stream(
    controller: &Entity<SessionController>,
    id: TurnId,
    message: Message,
    cx: &mut TestAppContext,
) {
    event(
        controller,
        SessionStreamState::new(
            id,
            AssistantStreamSnapshot {
                message: Some(message),
                attempt: None,
            },
        ),
        cx,
    );
}
fn data(view: &Entity<DesktopWindow>, cx: &TestAppContext) -> Vec<TimelineRow> {
    view.read_with(cx, |view, cx| view.transcript.read(cx).test_data(cx))
}
fn thoughts(view: &Entity<DesktopWindow>, cx: &TestAppContext) -> Vec<TimelineRow> {
    data(view, cx)
        .into_iter()
        .filter(|row| row.data.thought().is_some())
        .collect()
}
fn render(window: Window, cx: &mut TestAppContext) {
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
        .unwrap();
}

#[gpui_kit::test]
fn work_thread_line_runs_only_between_nodes(cx: &mut TestAppContext) {
    let (window, _, controller, _) = setup(cx);
    controller.update(cx, |controller, cx| {
        let conversation = &mut controller.active_mut().unwrap().model.root.conversation;
        conversation.restore(vec![
            TranscriptItem::Message(Message::user("One answer")),
            TranscriptItem::Message(Message::assistant("Done.")),
            TranscriptItem::Message(Message::user("Think it through")),
            TranscriptItem::Message(Message::Assistant(AssistantMessage::new(vec![
                AssistantContent::Reasoning(Reasoning::new("Check the layout")),
                AssistantContent::text("The nodes are connected."),
            ]))),
        ]);
        conversation.push_entry(zevria_presentation::conversation::HistoryEntry::Compaction(
            zevria_presentation::compaction::TEST_CHECKPOINT,
        ));
        conversation.push_error("After compaction".into());
        cx.notify();
    });
    interact(window, cx, |window, _| {
        for index in [0, 2, 5] {
            let row = window.within(("transcript-row", index as usize));
            assert!(row.try_find("thread-node").is_none());
            assert!(row.try_find("thread-line").is_none());
        }
        for index in [1, 6] {
            let row = window.within(("transcript-row", index as usize));
            assert!(row.find("thread-node").visible());
            assert!(row.try_find("thread-line").is_none());
        }
        let thought = window.within(("transcript-row", 3_usize));
        let first = thought.find("thread-line");
        assert_eq!(
            first.bounds().top(),
            thought.find("thread-node").bounds().center().y
        );
        let answer = window.within(("transcript-row", 4_usize));
        let last = answer.find("thread-line");
        assert_eq!(last.bounds().top(), first.bounds().bottom());
        assert_eq!(
            last.bounds().bottom(),
            answer.find("thread-node").bounds().center().y
        );
    });
}

#[gpui_kit::test]
fn status_rows_align_the_first_line_and_keep_ensemble_activity_static(cx: &mut TestAppContext) {
    use zevria_presentation::status_icon::StatusIcon;
    use zevria_workflow::{
        AgentRunDescriptor, AgentRunId, AgentRunStatus, EnsembleRunId, EnsembleStart,
        EnsembleWorkflow,
    };

    let (window, view, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let run_id = EnsembleRunId::from_string("review");
    let worker_id = AgentRunId::from_string("reviewer");
    controller.update(cx, |controller, cx| {
        let conversation = &mut controller.active_mut().unwrap().model.root.conversation;
        conversation.push_error("A long warning about the current session. ".repeat(12));
        conversation.add_ensemble(
            EnsembleStart {
                run_id: run_id.clone(),
                workflow: EnsembleWorkflow::Review,
                prompt: "Check the layout".into(),
                agents: [
                    worker_id.clone(),
                    AgentRunId::from_string("second-reviewer"),
                ]
                .into_iter()
                .map(|id| AgentRunDescriptor {
                    id,
                    agent: "fixture".into(),
                    label: "Reviewer".into(),
                    safe_mode: "read-only".into(),
                })
                .collect(),
            },
            AgentRunStatus::Running,
            None,
        );
        cx.notify();
    });
    let rows = data(&view, cx);
    assert!(matches!(rows[0].data.kind, BlockKind::Notice(_)));
    assert!(matches!(
        rows[2].data.kind,
        BlockKind::Ensemble {
            status: Some(StatusIcon::Running)
        }
    ));
    let assert_first_line = |window: &mut NativeWindow, index, leading| {
        let row = window.within(("transcript-row", index));
        let text = row.find("thread-status-text").bounds();
        let node_y = row.find("thread-node").bounds().center().y;
        assert!((text.top() + px(leading / 2.) - node_y).abs() <= px(1.));
        text
    };
    for row in &rows[2..] {
        assert_eq!(
            row.thread.unwrap().node,
            ThreadNode::Status(StatusIcon::Running)
        );
    }
    let mut running_x = px(0.);
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert_eq!(spinner_count(&paths), 0);
        let notice = assert_first_line(window, 0_usize, style::SECONDARY.leading);
        assert!(notice.size.height > px(style::SECONDARY.leading));
        running_x = assert_first_line(window, 2_usize, style::READING.leading).left();
        assert!(window.try_find("ensemble-inline-status").is_none());
    });
    controller.update(cx, |controller, cx| {
        controller
            .active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .update_ensemble_worker(&run_id, &worker_id, AgentRunStatus::Completed, None);
        cx.notify();
    });
    interact(window, cx, |window, _| {
        let finished = assert_first_line(window, 2_usize, style::READING.leading);
        assert_eq!(finished.left(), running_x);
        assert!(window.find("ensemble-inline-status").visible());
    });
}

#[gpui_kit::test]
fn thought_disclosure_shows_a_focus_ring_only_with_keyboard_navigation(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let id = TurnId::new(100);
    start(&controller, id, cx);
    stream(&controller, id, thinking("Follow the rail"), cx);
    let row = thoughts(&view, cx).remove(0);
    interact(window, cx, |window, cx| {
        let mut thought = window.within(row.data.key.clone());
        assert_eq!(thought.find("block-disclosure").label(), Some("Thinking"));
        thought.click("block-disclosure", cx);
    });
    interact(window, cx, |window, cx| {
        let thought = window.within(row.data.key.clone());
        assert_eq!(thought.find("block-disclosure").focused(), Some(true));
        assert!(thought.try_find("disclosure-focus-ring").is_none());

        // Approach the disclosure from the sidebar, before the composer in
        // the tab order, rather than cycling through an input's own bindings.
        let sidebar_focus = view.read(cx).sidebar_focus[0].clone();
        window.focus(&sidebar_focus, cx);
        for _ in 0..16 {
            window.press("tab", cx);
            let thought = window.within(row.data.key.clone());
            if thought.find("block-disclosure").focused() == Some(true) {
                assert!(thought.find("disclosure-focus-ring").visible());
                return;
            }
        }
        panic!("Tab navigation did not reach the thought disclosure");
    });
}

#[gpui_kit::test]
fn streaming_thought_and_answer_keep_the_spinner_outside_the_thread(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let id = TurnId::new(100);
    start(&controller, id, cx);
    stream(&controller, id, thinking("Check the source"), cx);
    for expanded in [true, false] {
        let thought = thoughts(&view, cx).remove(0);
        assert_eq!(thought.phase, Phase::Live);
        assert_eq!(thought.expanded, expanded);
        assert_eq!(thought.thread.unwrap().node, ThreadNode::Hollow);
        paths.borrow_mut().clear();
        interact(window, cx, |window, cx| {
            assert_eq!(spinner_count(&paths), 1);
            assert_live_activity(window, "turn-live-activity", "Thinking");
            let mut block = window.within(thought.data.key.clone());
            assert_eq!(block.find("block-disclosure").label(), Some("Thinking"));
            assert!(block.find("thought-tail").visible());
            if expanded {
                block.click("block-disclosure", cx);
            }
        });
        if expanded {
            stream(&controller, id, thinking("Check the source again"), cx);
            assert_eq!(thoughts(&view, cx)[0].data.thought().unwrap().word_count, 4);
        }
    }
    stream(
        &controller,
        id,
        Message::assistant("The answer is streaming."),
        cx,
    );
    let rows = data(&view, cx);
    let row = rows.last().unwrap();
    assert!(matches!(row.data.kind, BlockKind::Prose { .. }));
    assert_eq!(row.phase, Phase::Live);
    assert_eq!(row.thread.unwrap().node, ThreadNode::Dot);
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert_eq!(spinner_count(&paths), 1);
        assert_live_activity(window, "turn-live-activity", "Writing");
        assert_status_activity(window, "Writing", true);
    });
}

#[gpui_kit::test]
fn settled_tools_return_the_strip_to_waiting_without_a_new_model_call(cx: &mut TestAppContext) {
    use zevria_foundation::message::{CallId, ToolCall, ToolFunction, ToolName};
    use zevria_presentation::status_icon::StatusIcon;

    let (window, view, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let turn_id = TurnId::new(100);
    start(&controller, turn_id, cx);
    let name = ToolName::new("command").unwrap();
    let command = |id, command| {
        AssistantContent::ToolCall(ToolCall::from_wire(
            id,
            ToolFunction::new(name.clone(), serde_json::json!({"command": command})),
        ))
    };
    event(
        &controller,
        E::Turn(TurnEvent::Intermediate {
            turn_id,
            message: Message::from(vec![
                AssistantContent::text("I'll run both checks."),
                command("first", "cargo check"),
                command("last", "cargo fmt --check"),
            ]),
            attempt_id: None,
        }),
        cx,
    );
    let mut running_bounds = None;
    interact(window, cx, |window, _| {
        running_bounds = Some(assert_live_activity(
            window,
            "turn-live-activity",
            "Running command",
        ));
    });
    for (call_id, waiting) in [("last", false), ("first", true)] {
        event(
            &controller,
            E::Turn(TurnEvent::ToolResults {
                turn_id,
                message: Message::tool_result(
                    CallId::from_wire(call_id),
                    name.clone(),
                    "exit_code: 0\nduration: 0.1s",
                ),
                metadata: vec![],
            }),
            cx,
        );
        let rows = data(&view, cx);
        let [_, _, first, last] = rows.as_slice() else {
            panic!("expected only the prompt, prose and two command rows");
        };
        assert_eq!(
            first.thread.unwrap().node,
            ThreadNode::Status(if waiting {
                StatusIcon::Done
            } else {
                StatusIcon::Running
            })
        );
        assert_eq!(
            last.thread.unwrap().node,
            ThreadNode::Status(StatusIcon::Done)
        );
        assert!(last.thread.unwrap().ends);
        paths.borrow_mut().clear();
        interact(window, cx, |window, _| {
            assert_eq!(spinner_count(&paths), 1);
            let label = if waiting {
                "Waiting for the model"
            } else {
                "Running command"
            };
            assert_eq!(
                Some(assert_live_activity(window, "turn-live-activity", label)),
                running_bounds
            );
            assert_status_activity(window, label, true);
        });
    }
}

#[gpui_kit::test]
fn context_boundary_opens_in_place_and_closes_from_the_keyboard(cx: &mut TestAppContext) {
    use zevria_model::{CompactionBackend, CompactionTrigger};
    let (window, view, controller, _receiver) = setup(cx);
    let turn_id = TurnId::new(81);
    let trigger = CompactionTrigger::Manual;
    event(
        &controller,
        E::Turn(TurnEvent::CompactionStarted { turn_id, trigger }),
        cx,
    );
    interact(window, cx, |window, _| {
        assert_live_activity(window, "turn-live-activity", "Compacting context…");
        assert_status_activity(window, "Compacting", true);
    });
    event(
        &controller,
        E::Turn(TurnEvent::CompactionCompleted {
            turn_id,
            trigger,
            backend: CompactionBackend::LocalSummary,
        }),
        cx,
    );
    let rows = data(&view, cx);
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].expanded);
    assert!(rows[0].thread.is_none());
    interact(window, cx, |window, cx| {
        let mut boundary = window.within("context-boundary");
        assert!(boundary.try_find("context-details").is_none());
        assert_eq!(
            boundary.find("block-disclosure").label(),
            Some("Context compacted. Manual. Model summary.")
        );
        boundary.click("block-disclosure", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(window.find("context-details").visible());
        window.press("enter", cx);
    });
    interact(window, cx, |window, _| {
        assert!(window.try_find("context-details").is_none())
    });
    assert_eq!(data(&view, cx).len(), 1);
}

#[gpui_kit::test]
fn live_activity_strip_stays_fixed_across_all_turn_phases(cx: &mut TestAppContext) {
    use std::time::Duration;
    use zevria_foundation::message::{CallId, ToolCall, ToolFunction, ToolName};
    use zevria_model::{CompactionBackend, CompactionTrigger};

    let (window, view, controller, mut receiver) = setup(cx);
    let paths = record_icon_paths(cx);
    let turn_id = TurnId::new(102);
    let strip = "turn-live-activity";
    let mut initial = None;
    let mut assert_frame = |expected: &str, row_count, cx: &mut TestAppContext| {
        assert_eq!(
            data(&view, cx).len(),
            row_count,
            "{expected}: content rows only"
        );
        paths.borrow_mut().clear();
        interact(window, cx, |window, _| {
            let (label, bounds) = live_activity(window, strip);
            if expected == "Reconnecting" {
                assert!(
                    label.starts_with("Reconnecting (attempt 2, next try in "),
                    "{label}"
                );
            } else {
                assert_eq!(label, expected);
            }
            assert_eq!(
                bounds.bottom() + px(8.),
                window.find("composer-panel").bounds().top()
            );
            assert_eq!(bounds, *initial.get_or_insert(bounds), "{label}");
            assert_eq!(spinner_count(&paths), 1, "{label}");
        });
    };
    start(&controller, turn_id, cx);
    assert_frame("Waiting for the model", 1, cx);
    let reason = "Check which files changed";
    stream(&controller, turn_id, thinking(reason), cx);
    assert_frame("Thinking", 2, cx);
    let name = ToolName::new("command").unwrap();
    event(
        &controller,
        E::Turn(TurnEvent::Intermediate {
            turn_id,
            message: Message::from(vec![
                AssistantContent::Reasoning(Reasoning::new(reason)),
                AssistantContent::ToolCall(ToolCall::from_wire(
                    "check",
                    ToolFunction::new(name.clone(), serde_json::json!({"command": "git status"})),
                )),
            ]),
            attempt_id: None,
        }),
        cx,
    );
    assert_frame("Running command", 3, cx);
    interact(window, cx, |window, _| {
        let node = window
            .within(("transcript-row", 2_usize))
            .find("thread-node")
            .bounds();
        let spinner = window.find((ElementId::from(strip), "spinner")).bounds();
        assert_eq!(node.size, size(px(6.), px(6.)));
        assert_eq!(node.center().x, spinner.center().x);
    });
    event(
        &controller,
        E::Turn(TurnEvent::ToolResults {
            turn_id,
            message: Message::tool_result(CallId::from_wire("check"), name, "exit_code: 0"),
            metadata: vec![],
        }),
        cx,
    );
    assert_frame("Waiting for the model", 3, cx);
    event(
        &controller,
        E::Turn(TurnEvent::ModelCallStarted { turn_id, call: 2 }),
        cx,
    );
    let answer = Message::assistant("No unexpected changes.");
    stream(&controller, turn_id, answer.clone(), cx);
    assert_frame("Writing", 4, cx);
    for update in [
        TurnEvent::Intermediate {
            turn_id,
            message: answer,
            attempt_id: None,
        },
        TurnEvent::CompactionStarted {
            turn_id,
            trigger: CompactionTrigger::AutomaticMidTurn,
        },
    ] {
        event(&controller, E::Turn(update), cx);
    }
    assert_frame("Compacting context…", 4, cx);
    for update in [
        TurnEvent::CompactionCompleted {
            turn_id,
            trigger: CompactionTrigger::AutomaticMidTurn,
            backend: CompactionBackend::LocalSummary,
        },
        TurnEvent::ModelCallStarted { turn_id, call: 3 },
        TurnEvent::Retrying {
            turn_id,
            call: 3,
            attempt: 2,
            retry_after: Duration::from_secs(2),
            retrying_for: Duration::from_secs(10),
            error: "connection lost".into(),
        },
    ] {
        event(&controller, E::Turn(update), cx);
    }
    assert_frame("Reconnecting", 5, cx);
    interact(window, cx, |window, cx| window.click("stop", cx));
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::CancelTurn { turn_id: Some(id) }) if id == turn_id
    ));
    assert_frame("Stopping", 5, cx);

    // Completion can win the race with a Stop request.
    event(
        &controller,
        E::Turn(TurnEvent::Completed {
            turn_id,
            message: Message::assistant("The checks are complete."),
            attempt_id: None,
        }),
        cx,
    );
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert!(window.try_find(strip).is_none());
        assert_eq!(spinner_count(&paths), 0);
    });
}

#[gpui_kit::test]
fn restored_task_list_with_an_in_progress_item_stays_static_when_open(cx: &mut TestAppContext) {
    use crate::timeline::tools::ToolDetail;
    use zevria_foundation::message::{CallId, ToolCall, ToolFunction, ToolName};
    use zevria_presentation::status_icon::StatusIcon;

    let (window, view, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let name = ToolName::new("task").unwrap();
    controller.update(cx, |controller, cx| {
        controller
            .active_mut()
            .unwrap()
            .model
            .root
            .restore_transcript(vec![
                TranscriptItem::Message(Message::user("Inspect the source")),
                TranscriptItem::Message(Message::from(vec![AssistantContent::ToolCall(
                    ToolCall::from_wire(
                        "tasks",
                        ToolFunction::new(
                            name.clone(),
                            serde_json::json!({
                                "tasks": [{"step": "Read the files", "status": "in_progress"}],
                            }),
                        ),
                    ),
                )])),
                TranscriptItem::ToolResults {
                    message: Message::tool_result(
                        CallId::from_wire("tasks"),
                        name,
                        "Task list updated",
                    ),
                    metadata: vec![],
                    skill_applications: vec![],
                },
            ]);
        cx.notify();
    });
    cx.run_until_parked();
    let row = data(&view, cx).remove(1);
    assert_eq!(row.phase, Phase::Restored);
    assert!(matches!(&row.data.kind, BlockKind::Step(Step::Tool(tool))
        if matches!(&tool.detail, ToolDetail::List { items, .. }
            if items[0].marker == zevria_presentation::blocks::ListMarker::Status(StatusIcon::Running))));
    interact(window, cx, |window, cx| {
        window.click("block-disclosure", cx)
    });
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert_eq!(window.find("block-disclosure").expanded(), Some(true));
        assert_eq!(spinner_count(&paths), 0);
    });
}

#[gpui_kit::test]
fn quit_confirmation_pauses_and_resumes_the_strip_spinner(cx: &mut TestAppContext) {
    let (window, _, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let strip = "turn-live-activity";
    let spinner = (ElementId::from(strip), "spinner");
    let paused = (ElementId::from(strip), "paused");
    start(&controller, TurnId::new(101), cx);
    let mut active_bounds = None;
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert_eq!(spinner_count(&paths), 1);
        assert!(window.find(spinner.clone()).visible());
        active_bounds = Some(assert_live_activity(window, strip, "Waiting for the model"));
    });

    controller.update(cx, SessionController::request_quit);
    paths.borrow_mut().clear();
    interact(window, cx, |window, cx| {
        assert_eq!(spinner_count(&paths), 0);
        assert!(window.find(paused.clone()).visible());
        assert!(window.try_find(spinner.clone()).is_none());
        assert_eq!(Some(window.find(strip).bounds()), active_bounds);
        assert!(window.find("cancel-quit").visible());
        window.click("cancel-quit", cx);
    });
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert_eq!(spinner_count(&paths), 1);
        assert!(window.find(spinner).visible());
        assert!(window.try_find(paused).is_none());
        assert_eq!(
            Some(assert_live_activity(window, strip, "Waiting for the model")),
            active_bounds
        );
    });
}

#[gpui_kit::test]
fn first_thought_retains_its_renderer_and_auto_collapses_on_prose(cx: &mut TestAppContext) {
    let (window, view, controller, _receiver) = setup(cx);
    let id = TurnId::new(100);
    start(&controller, id, cx);
    stream(&controller, id, thinking("### **Trace** the source"), cx);
    render(window, cx);
    let thought = thoughts(&view, cx).remove(0);
    assert!(thought.expanded);
    assert_eq!(thought.phase, Phase::Live);
    assert!(matches!(thought.data.kind, BlockKind::ThoughtGroup(_)));
    let identity = view.read_with(cx, |view, cx| {
        view.transcript
            .read(cx)
            .test_identity(&thought.data.key, cx)
            .unwrap()
    });
    let answer = Message::Assistant(AssistantMessage::new(vec![
        AssistantContent::Reasoning(Reasoning::new("### **Trace** the source carefully")),
        AssistantContent::text("Found the relevant code."),
    ]));
    stream(&controller, id, answer.clone(), cx);
    assert!(!thoughts(&view, cx)[0].expanded);
    event(
        &controller,
        E::Turn(TurnEvent::Completed {
            turn_id: id,
            message: answer,
            attempt_id: None,
        }),
        cx,
    );
    render(window, cx);
    let committed = thoughts(&view, cx).remove(0);
    assert!(!committed.expanded);
    assert!(committed.data.source.is_some());
    assert_ne!(committed.data.key, thought.data.key);
    assert_eq!(
        identity,
        view.read_with(cx, |view, cx| view
            .transcript
            .read(cx)
            .test_identity(&committed.data.key, cx)
            .unwrap())
    );
    interact(window, cx, |window, _| {
        assert_eq!(
            window
                .within(committed.data.key.clone())
                .find("block-disclosure")
                .label(),
            Some("Thought")
        );
    });
}

#[gpui_kit::test]
fn later_call_thought_stays_in_order_and_keeps_pinned_intent(cx: &mut TestAppContext) {
    use zevria_foundation::message::{CallId, ToolCall, ToolFunction, ToolName};
    let (window, view, controller, _receiver) = setup(cx);
    let id = TurnId::new(102);
    start(&controller, id, cx);
    let inspect = ToolCall::new(
        CallId::from_wire("inspect"),
        ToolFunction::new(
            ToolName::new("read").unwrap(),
            serde_json::json!({"file_path":"src/lib.rs"}),
        ),
    );
    event(
        &controller,
        E::Turn(TurnEvent::Intermediate {
            turn_id: id,
            attempt_id: None,
            message: Message::Assistant(AssistantMessage::new(vec![
                AssistantContent::Reasoning(Reasoning::new("Read the source")),
                AssistantContent::ToolCall(inspect),
            ])),
        }),
        cx,
    );
    event(
        &controller,
        E::Turn(TurnEvent::ToolResults {
            turn_id: id,
            metadata: vec![],
            message: Message::tool_result(
                CallId::from_wire("inspect"),
                ToolName::new("read").unwrap(),
                "contents",
            ),
        }),
        cx,
    );
    event(
        &controller,
        E::Turn(TurnEvent::ModelCallStarted {
            turn_id: id,
            call: 2,
        }),
        cx,
    );
    stream(&controller, id, thinking("Check the reported path"), cx);
    render(window, cx);
    let initial = data(&view, cx);
    let [prompt, first, step, later] = initial.as_slice() else {
        panic!("expected the live thought after the read step")
    };
    assert!(matches!(prompt.data.kind, BlockKind::Prompt { .. }));
    assert!(matches!(first.data.kind, BlockKind::ThoughtGroup(_)));
    assert!(!first.expanded);
    assert!(matches!(step.data.kind, BlockKind::Step(Step::Tool(_))));
    assert!(matches!(later.data.kind, BlockKind::ThoughtGroup(_)));
    assert_eq!(later.phase, Phase::Live);
    assert!(later.expanded);
    let identity = view.read_with(cx, |view, cx| {
        view.transcript
            .read(cx)
            .test_identity(&later.data.key, cx)
            .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window
            .within(later.data.key.clone())
            .click("block-disclosure", cx);
    })
    .unwrap();
    render(window, cx);
    assert!(!thoughts(&view, cx)[1].expanded);
    cx.update_window(window.into(), |_, window, cx| window.press("enter", cx))
        .unwrap();
    stream(
        &controller,
        id,
        thinking("Check the reported path and revision"),
        cx,
    );
    assert!(thoughts(&view, cx)[1].expanded);
    event(
        &controller,
        E::Turn(TurnEvent::Completed {
            turn_id: id,
            message: thinking("Check the reported path and revision"),
            attempt_id: None,
        }),
        cx,
    );
    render(window, cx);
    let completed = data(&view, cx);
    let [_, completed_first, completed_step, committed] = completed.as_slice() else {
        panic!("expected both thought groups to stay in order on commit")
    };
    assert_eq!(completed_first.data.key, first.data.key);
    assert_eq!(completed_first.data.primary_copy(), "Read the source");
    assert!(!completed_first.expanded);
    assert_eq!(completed_step.data.key, step.data.key);
    assert_eq!(committed.phase, Phase::Finished);
    assert_ne!(committed.data.key, later.data.key);
    assert!(committed.expanded, "the deliberate reopen survives commit");
    assert_eq!(
        committed.data.primary_copy(),
        "Check the reported path and revision"
    );
    assert_eq!(
        identity,
        view.read_with(cx, |view, cx| view
            .transcript
            .read(cx)
            .test_identity(&committed.data.key, cx)
            .unwrap())
    );
    cx.update_window(window.into(), |_, window, cx| {
        let handle = view
            .read(cx)
            .transcript
            .read(cx)
            .test_focus(&committed.data.key, cx);
        window.focus(&handle, cx);
        window.press(Shortcut::COPY_DISCLOSURE.key(), cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("Check the reported path and revision")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn blank_click_clears_block_focus_and_keeps_window_shortcuts(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup_at_size(cx, 1920., 1080.);
    controller.update(cx, |controller, cx| {
        controller
            .active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![TranscriptItem::Message(thinking("Read the source"))]);
        cx.notify();
    });
    render(window, cx);
    let thought = thoughts(&view, cx).remove(0);
    cx.update_window(window.into(), |_, window, cx| {
        let disclosure_focus = view
            .read(cx)
            .transcript
            .read(cx)
            .test_focus(&thought.data.key, cx);
        window
            .within(thought.data.key.clone())
            .click("block-disclosure", cx);
        assert!(disclosure_focus.is_focused(window));
        assert!(!view.read(cx).window_focus.is_focused(window));

        // The centered column ends at x = 1588; this is empty pane space.
        let blank = gpui_kit::point(px(1800.), px(300.));
        window.click_at("zevria-desktop", blank, cx);
        assert!(!disclosure_focus.is_focused(window));
        assert!(view.read(cx).window_focus.is_focused(window));
        window.press(Shortcut::TOGGLE_MODE.key(), cx);

        window.click_at("composer-panel", gpui_kit::point(px(4.), px(4.)), cx);
        assert_eq!(window.find("composer-panel").focused(), Some(true));
        assert!(!view.read(cx).window_focus.is_focused(window));
        window.click_at("zevria-desktop", blank, cx);
        assert_eq!(window.find("composer-panel").focused(), Some(false));
        assert!(view.read(cx).window_focus.is_focused(window));
    })
    .unwrap();
    cx.run_until_parked();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Manage(zevria_session_api::ManagementCommand::SetMode {
            mode: SessionMode::Plan,
            ..
        })
    ));
    assert!(receiver.try_recv().is_err());
}

#[gpui_kit::test]
fn opaque_only_thinking_has_no_header_and_the_strip_stays_waiting(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let id = TurnId::new(104);
    start(&controller, id, cx);
    let opaque = zevria_content::reasoning::from_blocks(
        None,
        vec![
            zevria_content::reasoning::ReasoningContent::Encrypted("ciphertext".into()),
            zevria_content::reasoning::ReasoningContent::Redacted {
                data: "secret".into(),
            },
        ],
    );
    stream(
        &controller,
        id,
        Message::Assistant(AssistantMessage::new(vec![AssistantContent::Reasoning(
            opaque,
        )])),
        cx,
    );
    let rows = data(&view, cx);
    let [prompt] = rows.as_slice() else {
        panic!("expected only the prompt; opaque thinking creates no row");
    };
    assert!(matches!(prompt.data.kind, BlockKind::Prompt { .. }));
    interact(window, cx, |window, _| {
        assert!(window.try_find("block-disclosure").is_none());
        assert_live_activity(window, "turn-live-activity", "Waiting for the model");
    });
}

#[gpui_kit::test]
fn message_only_stop_keeps_unsaved_partial_before_a_neutral_stopped_node_but_not_restore(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _receiver) = setup(cx);
    let id = TurnId::new(105);
    start(&controller, id, cx);
    stream(&controller, id, thinking("Partial provider thought"), cx);
    render(window, cx);
    event(
        &controller,
        E::Turn(TurnEvent::Cancelled { turn_id: id }),
        cx,
    );
    render(window, cx);
    let data = data(&view, cx);
    let index = data
        .iter()
        .position(|b| b.data.thought().is_some())
        .unwrap();
    assert_eq!(data[index].phase, Phase::Unsaved);
    assert!(!data[index].expanded);
    assert_eq!(data[index].data.primary_copy(), "Partial provider thought");
    assert!(matches!(
        data[index + 1].data.kind,
        BlockKind::Notice(NoticeLevel::Warning)
    ));
    assert_eq!(&*data[index + 1].data.body, "Stopped");
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![TranscriptItem::Message(Message::user(
                "Trace the source",
            ))]);
        cx.notify();
    });
    assert!(thoughts(&view, cx).is_empty());
}

#[gpui_kit::test]
fn attempt_reasoning_streams_in_place_and_interruption_is_not_marked_unsaved(
    cx: &mut TestAppContext,
) {
    use zevria_content::{
        AssistantPartIdentity, AssistantPresentationContent, AssistantPresentationPart,
        AssistantSourceAddress,
    };
    let (window, view, controller, _receiver) = setup(cx);
    let id = TurnId::new(106);
    start(&controller, id, cx);
    let mut attempt = ResponseAttempt::new(zevria_foundation::ModelProfileRef::new("p", "m"));
    attempt.presentation.push(AssistantPresentationPart {
        source: AssistantSourceAddress {
            output_index: 0,
            part: AssistantPartIdentity::Summary(0),
            item_id: None,
        },
        content: AssistantPresentationContent::Reasoning {
            text: "Readable attempt".into(),
        },
    });
    event(
        &controller,
        SessionStreamState::new(
            id,
            AssistantStreamSnapshot {
                message: None,
                attempt: Some(attempt.clone()),
            },
        ),
        cx,
    );
    render(window, cx);
    let before = thoughts(&view, cx).remove(0);
    assert!(before.expanded);
    assert_eq!(before.phase, Phase::Live);
    cx.update_window(window.into(), |_, window, cx| {
        window
            .within(before.data.key.clone())
            .click("block-disclosure", cx);
    })
    .unwrap();
    render(window, cx);
    assert!(!thoughts(&view, cx)[0].expanded);
    let AssistantPresentationContent::Reasoning { text } = &mut attempt.presentation[0].content
    else {
        unreachable!()
    };
    text.push_str("\n\nRevised in place");
    attempt.touch();
    attempt.close(ResponseAttemptOutcome::Interrupted);
    let saved = zevria_transcript::IncompleteResponse::from_attempt(&attempt)
        .unwrap()
        .unwrap();
    event(
        &controller,
        E::Turn(TurnEvent::ResponseAttemptUpdated {
            turn_id: id,
            attempt: Box::new(attempt),
        }),
        cx,
    );
    event(
        &controller,
        E::Turn(TurnEvent::Cancelled { turn_id: id }),
        cx,
    );
    render(window, cx);
    let interrupted = thoughts(&view, cx).remove(0);
    assert_eq!(before.data.key, interrupted.data.key);
    assert_eq!(interrupted.phase, Phase::Interrupted);
    assert!(!interrupted.expanded);
    assert!(interrupted.data.primary_copy().contains("Revised in place"));
    assert!(controller.read_with(cx, |c, _| {
        c.active().unwrap().model.root.unsaved_blocks().is_empty()
    }));
    assert!(
        data(&view, cx)
            .iter()
            .any(|b| &*b.data.body == "Stopped before the response finished")
    );
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![
                TranscriptItem::Message(Message::user("Trace the source")),
                TranscriptItem::IncompleteResponse(Box::new(saved)),
            ]);
        cx.notify();
    });
    let restored = thoughts(&view, cx).remove(0);
    assert_eq!(
        restored.data.primary_copy(),
        "Readable attempt\n\nRevised in place"
    );
    assert_eq!(restored.phase, Phase::Interrupted);
    assert!(!restored.expanded);
}

#[gpui_kit::test]
fn failed_message_tail_is_retained_but_a_foreign_terminal_cannot_capture_it(
    cx: &mut TestAppContext,
) {
    let (_, view, controller, _receiver) = setup(cx);
    let id = TurnId::new(109);
    start(&controller, id, cx);
    stream(&controller, id, thinking("Partial before failure"), cx);
    event(
        &controller,
        E::Turn(TurnEvent::Cancelled {
            turn_id: TurnId::new(999),
        }),
        cx,
    );
    assert!(controller.read_with(cx, |c, _| {
        c.active().unwrap().model.root.unsaved_blocks().is_empty()
    }));
    event(
        &controller,
        E::Turn(TurnEvent::Failed {
            turn_id: id,
            error: "Connection closed".into(),
        }),
        cx,
    );
    let blocks = data(&view, cx);
    let index = blocks
        .iter()
        .position(|b| b.data.thought().is_some())
        .unwrap();
    assert_eq!(blocks[index].phase, Phase::Unsaved);
    assert!(!blocks[index].expanded);
    assert!(matches!(
        blocks[index + 1].data.kind,
        BlockKind::Notice(NoticeLevel::Error)
    ));
}

#[gpui_kit::test]
fn minimum_window_question_dock_and_plan_overlay_fit_and_keyboard_decisions_preserve_draft(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, mut receiver) = setup_at_size(cx, 720., 520.);
    controller.update(cx, |c, cx| c.edit_draft("Retain my draft".into(), cx));
    let id = TurnId::new(110);
    start(&controller, id, cx);
    let request_id = QuestionRequestId::new("dock");
    event(
        &controller,
        E::Question(QuestionEvent::Asked {
            turn_id: id,
            request: QuestionRequest {
                id: request_id.clone(),
                source_label: None,
                dismissible: false,
                questions: vec![QuestionPrompt {
                    id: "a".into(),
                    header: "Choose".into(),
                    question: "What should change?".into(),
                    kind: QuestionPromptKind::Text {
                        min_length: None,
                        max_length: None,
                    },
                    options: vec![],
                    required: true,
                    default: None,
                }],
            },
        }),
        cx,
    );
    render(window, cx);
    cx.update_window(window.into(), |_, window, cx| {
        assert!(window.try_find("composer-panel").is_none());
        let dock = window.find("question-dialog").bounds();
        assert!(dock.size.height <= px(520. * 0.55 + 24.));
        let send = window.find("answer-question").bounds();
        assert!(send.origin.x >= px(0.) && send.right() <= px(720.) && send.bottom() <= px(520.));
        window.press("escape", cx);
    })
    .unwrap();
    assert!(!controller.read_with(cx, |c, _| {
        c.active()
            .unwrap()
            .model
            .controls
            .question
            .as_ref()
            .unwrap()
            .pending
    }));
    assert!(receiver.try_recv().is_err());
    #[cfg(windows)]
    cx.update_window(window.into(), |_, window, cx| {
        use gpui_kit::Focusable as _;
        let input = view.read(cx).question_ui.inputs[0].clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        window.input("Answer", cx);
        assert!(input.focus_handle(cx).is_focused(window));
    })
    .unwrap();
    #[cfg(not(windows))]
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .controls
            .question
            .as_mut()
            .unwrap()
            .answers[0]
            .text = "Answer".into();
        cx.notify();
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::CONFIRM.key(), cx)
    })
    .unwrap();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::AnswerQuestion { .. })
    ));
    event(
        &controller,
        E::Question(QuestionEvent::Closed {
            turn_id: id,
            request_id,
        }),
        cx,
    );
    event(
        &controller,
        E::Turn(TurnEvent::Completed {
            turn_id: id,
            message: Message::assistant("Done"),
            attempt_id: None,
        }),
        cx,
    );
    expect_skill_completion_query(&mut receiver);
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().draft.clone()),
        "Retain my draft"
    );
    let version = PlanVersion {
        id: PlanId::new(),
        revision: 2,
    };
    event(
        &controller,
        E::Plan(PlanEvent::StateChanged {
            state: Box::new(PlanWorkflowState::Ready {
                artifact: PlanArtifact {
                    version,
                    title: "Plan".into(),
                    markdown: "Review the source".into(),
                    source_turn_id: id,
                },
            }),
        }),
        cx,
    );
    render(window, cx);
    assert!(view.read_with(cx, |view, _| view.plan_overlay));
    cx.update_window(window.into(), |_, window, cx| {
        let panel = window.find("plan-review").bounds();
        assert!(
            panel.origin.x >= px(0.) && panel.right() <= px(720.) && panel.bottom() <= px(520.)
        );
        window.press(Shortcut::CONFIRM.key(), cx);
    })
    .unwrap();
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Turn(TurnCommand::ResolvePlan {
            expected: version,
            decision: PlanDecision::Implement
        })
    );
}

#[gpui_kit::test]
fn subtasks_panel_navigation_inspects_children_without_resetting_disclosure(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let id = zevria_foundation::SubtaskId::new("child");
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![TranscriptItem::Message(thinking(
                "Keep my disclosure while inspecting a child",
            ))]);
        c.active_mut()
            .unwrap()
            .model
            .children
            .push(crate::session::ChildPane {
                state: zevria_presentation::subtasks::SubtaskState {
                    title: "Inspect reader".into(),
                    status: Some(zevria_foundation::SubtaskStatus::Completed),
                    ..zevria_presentation::subtasks::SubtaskState::placeholder(&id)
                },
                model: zevria_presentation::SessionModel::default(),
            });
        cx.notify();
    });
    render(window, cx);
    let root_key = thoughts(&view, cx)[0].data.key.clone();
    let identity = view.read_with(cx, |view, cx| {
        view.transcript
            .read(cx)
            .test_identity(&root_key, cx)
            .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window
            .within(root_key.clone())
            .click("block-disclosure", cx);
        window.press(Shortcut::TOGGLE_SUBTASKS.key(), cx);
    })
    .unwrap();
    render(window, cx);
    cx.update_window(window.into(), |_, window, cx| {
        assert!(window.find("subtasks-panel").visible());
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .controls
            .selected_child
            .clone()),
        Some(id)
    );
    render(window, cx);
    cx.update_window(window.into(), |_, window, cx| {
        assert!(window.find("subtask-row-child").focused().unwrap_or(false));
        window.press("up", cx);
    })
    .unwrap();
    assert!(controller.read_with(cx, |c, _| {
        c.active().unwrap().model.controls.selected_child.is_none()
    }));
    render(window, cx);
    assert!(thoughts(&view, cx)[0].expanded);
    assert_eq!(
        identity,
        view.read_with(cx, |view, cx| view
            .transcript
            .read(cx)
            .test_identity(&root_key, cx)
            .unwrap())
    );
}

#[gpui_kit::test]
fn root_question_dock_keeps_ownership_while_a_child_is_inspected(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup(cx);
    let child_id = zevria_foundation::SubtaskId::new("inspected");
    controller.update(cx, |c, cx| {
        let mut model = zevria_presentation::SessionModel::default();
        model.set_scope(zevria_presentation::PaneScope::Inspect {
            role: Some(zevria_foundation::ModelRole::Explore),
        });
        c.active_mut()
            .unwrap()
            .model
            .children
            .push(crate::session::ChildPane {
                state: zevria_presentation::subtasks::SubtaskState {
                    title: "Inspect".into(),
                    status: Some(zevria_foundation::SubtaskStatus::Running),
                    ..zevria_presentation::subtasks::SubtaskState::placeholder(&child_id)
                },
                model,
            });
        c.active_mut().unwrap().model.controls.selected_child = Some(child_id.clone());
        cx.notify();
    });
    let id = TurnId::new(112);
    start(&controller, id, cx);
    let request_id = QuestionRequestId::new("root-owned");
    event(
        &controller,
        E::Question(QuestionEvent::Asked {
            turn_id: id,
            request: QuestionRequest {
                id: request_id.clone(),
                source_label: None,
                dismissible: true,
                questions: vec![QuestionPrompt {
                    id: "a".into(),
                    header: "Root question".into(),
                    question: "Continue?".into(),
                    kind: QuestionPromptKind::Text {
                        min_length: None,
                        max_length: None,
                    },
                    options: vec![],
                    required: true,
                    default: None,
                }],
            },
        }),
        cx,
    );
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .controls
            .question
            .as_mut()
            .unwrap()
            .answers[0]
            .text = "Yes".into();
        cx.notify();
    });
    render(window, cx);
    cx.update_window(window.into(), |_, window, cx| {
        assert!(window.find("question-dialog").visible());
        window.press(Shortcut::CONFIRM.key(), cx);
    })
    .unwrap();
    assert!(
        matches!(receiver.try_recv().unwrap(), SessionCommand::Control(ControlCommand::AnswerQuestion { request_id: actual, .. }) if actual == request_id)
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .controls
            .selected_child
            .clone()),
        Some(child_id)
    );
}

#[gpui_kit::test]
fn stop_shortcut_works_even_with_a_non_dismissible_question(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup(cx);
    let id = TurnId::new(111);
    start(&controller, id, cx);
    event(
        &controller,
        E::Question(QuestionEvent::Asked {
            turn_id: id,
            request: QuestionRequest {
                id: QuestionRequestId::new("must-answer"),
                source_label: None,
                dismissible: false,
                questions: vec![QuestionPrompt {
                    id: "answer".into(),
                    header: "Question".into(),
                    question: "Which file?".into(),
                    kind: QuestionPromptKind::Text {
                        min_length: None,
                        max_length: None,
                    },
                    options: vec![],
                    required: true,
                    default: None,
                }],
            },
        }),
        cx,
    );
    render(window, cx);
    cx.update_window(window.into(), |_, window, cx| window.press("escape", cx))
        .unwrap();
    assert!(receiver.try_recv().is_err());
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::STOP.key(), cx)
    })
    .unwrap();
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::CancelTurn { turn_id: Some(id) })
    );
}

#[gpui_kit::test]
fn appearance_adapter_refreshes_palette_and_highlighter_and_named_themes_stay_pinned(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::message::{AssistantContent, AssistantMessage, Reasoning};
    use zevria_transcript::transcript::TranscriptItem;
    let (window, view, controller, _receiver) = setup(cx);
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![
                TranscriptItem::Message(Message::user("Review the layout")),
                TranscriptItem::Message(Message::Assistant(AssistantMessage::new(vec![
                    AssistantContent::Reasoning(Reasoning::new(
                        "Check the native focus treatment.",
                    )),
                ]))),
            ]);
        c.edit_draft("Keep this draft".into(), cx);
    });
    cx.run_until_parked();
    interact(window, cx, |window, cx| {
        window.click("block-disclosure", cx)
    });
    cx.update(|cx| theme::select(theme::Selection::System, cx));
    // TestWindow::simulate_appearance_change is public, but the
    // TestAppContext accessor is crate-private. Exercise the exact adapter
    // called by the native observer without reaching into Kit internals.
    cx.update(|cx| theme::apply_appearance(gpui_kit::WindowAppearance::Dark, cx));
    render(window, cx);
    cx.update(|cx| {
        assert_eq!(
            theme::palette(cx),
            zevria_theme::ZEVRIA_GRAPHITE.map(theme::color)
        )
    });
    cx.update(|cx| theme::apply_appearance(gpui_kit::WindowAppearance::Light, cx));
    interact(window, cx, |window, _| {
        let disclosure = window.find("block-disclosure");
        assert_eq!(disclosure.expanded(), Some(true));
        assert_eq!(disclosure.focused(), Some(true));
    });
    assert_composer(&view, "Keep this draft", cx);
    cx.update(|cx| {
        let t = theme::palette(cx);
        let s = theme::tones(cx).syntax;
        assert_eq!(t, zevria_theme::ZEVRIA_GRAPHITE_LIGHT.map(theme::color));
        let keyword = gpui_kit::component::Theme::global(cx)
            .highlight_theme
            .style
            .syntax
            .style("keyword")
            .unwrap();
        assert_eq!(keyword.color, Some(s.keyword));
        assert_eq!(keyword.font_weight, Some(gpui_kit::FontWeight::SEMIBOLD));
        assert_ne!(s.keyword, t.text.primary);
        theme::select(theme::Selection::Named(zevria_theme::ZEVRIA_DARK), cx);
    });
    cx.update(|cx| theme::apply_appearance(gpui_kit::WindowAppearance::Dark, cx));
    render(window, cx);
    cx.update(|cx| theme::apply_appearance(gpui_kit::WindowAppearance::Light, cx));
    render(window, cx);
    cx.update(|cx| {
        let t = theme::palette(cx);
        let s = theme::tones(cx).syntax;
        assert_eq!(t, zevria_theme::ZEVRIA_DARK.map(theme::color));
        assert_eq!(
            gpui_kit::component::Theme::global(cx)
                .highlight_theme
                .style
                .syntax
                .style("keyword")
                .unwrap()
                .color,
            Some(s.keyword)
        );
        assert_ne!(s.keyword, t.text.primary);
    });
}
