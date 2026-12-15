use super::*;
use crate::controller::{Phase, SessionActivityBadge, SessionRequest, SlotId};
use gpui_kit::Focusable as _;
use zevria_content::AssistantStreamSnapshot;
use zevria_host::SessionStart;
use zevria_session_api::{SessionStreamState, SideChatEvent};

fn started(turn_id: TurnId, title: &str) -> E {
    E::Turn(TurnEvent::Started {
        turn_id,
        mode: SessionMode::Build,
        message: Message::user(title),
        file_selections: Default::default(),
        references: Vec::new(),
    })
}

fn question(turn_id: TurnId) -> E {
    E::Question(QuestionEvent::Asked {
        turn_id,
        request: QuestionRequest {
            id: QuestionRequestId::new("same-request"),
            source_label: None,
            dismissible: true,
            questions: vec![QuestionPrompt {
                id: "answer".into(),
                header: "Question".into(),
                question: "What should this session use?".into(),
                kind: QuestionPromptKind::Text {
                    min_length: None,
                    max_length: None,
                },
                options: vec![],
                required: true,
                default: None,
            }],
        },
    })
}

fn add_slot(
    controller: &mut SessionController,
    path: &str,
    cx: &mut Context<SessionController>,
) -> (SlotId, Receiver) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    (
        controller.fixture_add_slot(path.into(), sender, cx),
        receiver,
    )
}

#[gpui_kit::test]
fn sidebar_reports_background_activity_without_spinners_and_dismisses_finished_slots(
    cx: &mut TestAppContext,
) {
    let (window, _, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let turn = TurnId::new(1);
    let (running, waiting, completed, failed, _receivers) = controller.update(cx, |c, cx| {
        let (running, r1) = add_slot(c, "/tmp/another-project", cx);
        let (waiting, r2) = add_slot(c, "/tmp", cx);
        let (completed, r3) = add_slot(c, "/tmp", cx);
        let (failed, r4) = add_slot(c, "/tmp", cx);
        for (slot, title) in [
            (running, "Ongoing work"),
            (waiting, "Waiting for a decision"),
            (completed, "Work finished"),
            (failed, "Failed work"),
        ] {
            c.fixture_event_for(slot, started(turn, title), cx);
        }
        c.fixture_event_for(waiting, question(turn), cx);
        c.fixture_event_for(
            completed,
            E::Turn(TurnEvent::Completed {
                turn_id: turn,
                message: Message::assistant("Done"),
                attempt_id: None,
            }),
            cx,
        );
        c.fixture_event_for(
            failed,
            E::Turn(TurnEvent::Failed {
                turn_id: turn,
                error: "Test failure".into(),
            }),
            cx,
        );
        assert_eq!(
            c.slot(waiting).unwrap().badge(),
            SessionActivityBadge::NeedsInput
        );
        assert_eq!(
            c.slot(completed).unwrap().badge(),
            SessionActivityBadge::Completed
        );
        assert_eq!(
            c.slot(failed).unwrap().badge(),
            SessionActivityBadge::Failed
        );
        (running, waiting, completed, failed, [r1, r2, r3, r4])
    });
    let current = controller.read_with(cx, |c, _| c.active_slot_id());
    paths.borrow_mut().clear();
    interact(window, cx, |window, cx| {
        assert!(window.find("active-sessions-heading").visible());
        assert!(
            window
                .find(("active-session-workspace", running.0))
                .visible()
        );
        assert!(window.find(("active-session-active", running.0)).visible());
        for slot in [waiting, completed, failed] {
            assert!(window.find(("active-session-status", slot.0)).visible());
        }
        assert!(
            window
                .try_find(("close-active-session", waiting.0))
                .is_none()
        );
        assert!(
            !paths
                .borrow()
                .iter()
                .any(|path| path == gpui_kit::assets::IconName::LoaderCircle.path().as_ref())
        );
        window.click(("close-active-session", completed.0), cx);
    });
    assert!(
        controller.read_with(cx, |c, _| c.active_slot_id() == current
            && c.slot(completed).is_none())
    );
    interact(window, cx, |window, cx| window.click("toggle-sidebar", cx));
    interact(window, cx, |window, _| {
        assert!(window.find("background-sessions-indicator").visible());
        assert!(window.try_find("sidebar").is_none());
    });
}

#[gpui_kit::test]
fn background_streaming_does_not_notify_the_window_and_catches_up_on_return(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let turn = TurnId::new(1);
    let (first, second, _rx) = controller.update(cx, |c, cx| {
        let first = c.active_slot_id().unwrap();
        let (second, rx) = add_slot(c, "/tmp", cx);
        c.fixture_event_for(first, started(turn, "First session"), cx);
        c.fixture_event_for(second, started(turn, "Second session"), cx);
        c.edit_draft("First draft".into(), cx);
        assert!(c.activate_slot(second, cx));
        c.edit_draft("Second draft".into(), cx);
        (first, second, rx)
    });
    cx.run_until_parked();
    assert_composer(&view, "Second draft", cx);
    let notifications = Rc::new(std::cell::Cell::new(0));
    let _watcher = cx.update(|cx| {
        let notifications = notifications.clone();
        cx.new(|cx: &mut Context<gpui_kit::Subscription>| {
            cx.observe(&controller, move |_, _, _| {
                notifications.set(notifications.get() + 1)
            })
        })
    });
    controller.update(cx, |c, cx| {
        c.fixture_event_for(
            first,
            SessionStreamState::new(
                turn,
                AssistantStreamSnapshot {
                    message: Some(Message::assistant("Background response")),
                    attempt: None,
                },
            ),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        notifications.get(),
        0,
        "stream-only updates must not wake the window"
    );
    interact(window, cx, |window, cx| {
        assert!(view.read(cx).composer.focus_handle(cx).is_focused(window));
        window.click(("active-session", first.0), cx);
    });
    assert_composer(&view, "First draft", cx);
    assert!(view.read_with(cx, |view, cx| {
        view.transcript
            .read(cx)
            .test_data(cx)
            .iter()
            .any(|row| row.data.body.as_ref() == "Background response")
    }));
    interact(window, cx, |window, cx| {
        window.click(("active-session", second.0), cx)
    });
    assert_composer(&view, "Second draft", cx);
}

#[gpui_kit::test]
fn switching_preserves_question_answers_with_identical_request_ids(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let turn = TurnId::new(1);
    let (first, second, _rx) = controller.update(cx, |c, cx| {
        let first = c.active_slot_id().unwrap();
        let (second, rx) = add_slot(c, "/tmp", cx);
        for slot in [first, second] {
            c.fixture_event_for(slot, started(turn, "Question session"), cx);
            c.fixture_event_for(slot, question(turn), cx);
        }
        (first, second, rx)
    });
    let answer = |text, cx: &mut TestAppContext| {
        interact(window, cx, |window, cx| {
            view.read(cx).question_ui.inputs[0]
                .clone()
                .update(cx, |input, cx| input.focus(window, cx));
            window.input(text, cx);
        });
    };
    answer("First answer", cx);
    interact(window, cx, |window, cx| {
        window.click(("active-session", second.0), cx)
    });
    assert!(view.read_with(cx, |view, cx| {
        view.question_ui.inputs[0].read(cx).value().is_empty()
    }));
    answer("Second answer", cx);
    interact(window, cx, |window, cx| {
        window.click(("active-session", first.0), cx)
    });
    assert_eq!(
        view.read_with(cx, |view, cx| view.question_ui.inputs[0]
            .read(cx)
            .value()
            .to_string()),
        "First answer"
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .slot(second)
            .unwrap()
            .model
            .controls
            .question
            .as_ref()
            .unwrap()
            .answers[0]
            .text
            .clone()),
        "Second answer"
    );
}

#[gpui_kit::test]
fn switching_keeps_the_side_chat_draft_and_panel_with_its_own_slot(cx: &mut TestAppContext) {
    use zevria_foundation::{
        ModelProfileRef, ReasoningLevel, SideChatDescriptor, SideChatId, SideChatStatus,
    };
    let (window, _, controller, _) = setup(cx);
    let id = SideChatId::random();
    let (first, second, _rx) = controller.update(cx, |c, cx| {
        let first = c.active_slot_id().unwrap();
        let (second, rx) = add_slot(c, "/tmp", cx);
        for (slot, text) in [(first, "Original follow-up"), (second, "Other follow-up")] {
            c.fixture_event_for(slot, started(TurnId::new(1), "Keep both slots live"), cx);
            c.fixture_event_for(
                slot,
                E::SideChat(SideChatEvent::Created {
                    request_id: "same-side-request".into(),
                    descriptor: Box::new(SideChatDescriptor {
                        id,
                        short_id: id.short(),
                        title: "A follow-up".into(),
                        forked_mode: SessionMode::Build,
                        forked_profile: ModelProfileRef::new("fixture", "model"),
                        forked_reasoning: ReasoningLevel::Medium,
                        forked_service_tier: None,
                        inherited_turn_count: 0,
                        turn_count: 0,
                        status: SideChatStatus::Idle,
                    }),
                    quoted_excerpt: None,
                    awaiting_initial_turn: false,
                }),
                cx,
            );
            c.slot_mut(slot).unwrap().model.side_chats[0].draft = text.into();
        }
        (first, second, rx)
    });
    for (active, outgoing) in [(second, first), (first, second)] {
        interact(window, cx, |window, cx| {
            window.click(("active-session", active.0), cx)
        });
        controller.read_with(cx, |c, _| {
            assert_eq!(c.active_slot_id(), Some(active));
            assert!(c.model().controls.side_chat_open);
            assert_eq!(c.model().controls.selected_side_chat, Some(id));
            assert_ne!(
                c.model().side_chats[0].draft,
                c.slot(outgoing).unwrap().model.side_chats[0].draft
            );
        });
    }
}

#[gpui_kit::test]
fn slash_switching_while_working_and_failed_resume_keep_sidebar_available(cx: &mut TestAppContext) {
    use crate::{
        controller::tests::{config, until},
        engine::EngineRuntime,
    };
    cx.executor().allow_parking();
    let (window, _, controller, mut receiver) = setup(cx);
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().canonicalize().unwrap();
    cx.update(|cx| cx.set_global(EngineRuntime::new().unwrap()));
    let first = controller.update(cx, |c, cx| {
        c.config = Some(config(&workspace, "127.0.0.1:9").into());
        c.active_mut().unwrap().workspace = workspace.clone();
        c.fixture_event(started(TurnId::new(1), "Running during a switch"), cx);
        c.active_slot_id().unwrap()
    });
    for input in ["/resume", "/new"] {
        interact(window, cx, |window, cx| window.input(input, cx));
        interact(window, cx, |window, cx| window.press("enter", cx));
        assert!(
            receiver.try_recv().is_err(),
            "switching must not send cancellation"
        );
        assert!(
            controller.read_with(cx, |c, _| c.slot(first).unwrap().has_active_work()
                && !c.pending_quit())
        );
        if input == "/resume" {
            assert!(controller.read_with(cx, |c, _| c.show_sessions
                && c.active_slot_id() == Some(first)));
        }
    }
    assert_ne!(
        controller.read_with(cx, |c, _| c.active_slot_id()),
        Some(first)
    );
    controller.update(cx, |c, cx| {
        c.open_session(
            SessionRequest {
                workspace: workspace.clone(),
                start: SessionStart::Resume(workspace.join("missing.jsonl")),
            },
            Some("Missing session".into()),
            true,
            cx,
        )
        .unwrap();
    });
    until(cx, |cx| {
        controller.read_with(cx, |c, _| matches!(c.phase(), Phase::Failed(_)))
    });
    interact(window, cx, |window, cx| {
        assert!(window.find("sidebar").visible());
        assert!(window.find("restart-session").visible());
        window.click(("active-session", first.0), cx);
    });
    assert!(
        controller.read_with(cx, |c, _| c.active_slot_id() == Some(first)
            && *c.phase() == Phase::Live)
    );
}

#[gpui_kit::test]
fn switching_back_restores_the_scroll_anchor_and_a_manual_fold(cx: &mut TestAppContext) {
    use crate::timeline::BlockKind;
    use rig_core::message::{AssistantContent, AssistantMessage, Reasoning};
    use zevria_transcript::transcript::TranscriptItem;
    let (window, view, controller, _) = setup(cx);
    let (first, second, _rx) = controller.update(cx, |c, cx| {
        let first = c.active_slot_id().unwrap();
        let mut items = vec![
            TranscriptItem::Message(Message::user("Earlier prompt")),
            TranscriptItem::Message(Message::Assistant(AssistantMessage::new(vec![
                AssistantContent::Reasoning(Reasoning::new("This thought stays expanded.")),
            ]))),
            TranscriptItem::Message(Message::assistant("Earlier answer")),
        ];
        for index in 0..30 {
            items.push(TranscriptItem::Message(Message::user(format!(
                "Prompt {index}"
            ))));
            items.push(TranscriptItem::Message(Message::assistant(format!(
                "Answer {index}"
            ))));
        }
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(items);
        let (second, rx) = add_slot(c, "/tmp", cx);
        c.fixture_event_for(first, started(TurnId::new(1), "Keep first slot live"), cx);
        c.fixture_event_for(second, started(TurnId::new(1), "Keep second slot live"), cx);
        (first, second, rx)
    });
    interact(window, cx, |_, _| {});
    let transcript = view.read_with(cx, |v, _| v.transcript.clone());
    let (index, thought) = transcript.read_with(cx, |view, cx| {
        view.test_data(cx)
            .into_iter()
            .enumerate()
            .find(|(_, row)| matches!(row.data.kind, BlockKind::ThoughtGroup(_)))
            .map(|(index, row)| (index, row.data.key.clone()))
            .unwrap()
    });
    transcript.update(cx, |view, cx| {
        view.scroller()
            .update(cx, |list, cx| list.scroll_to_item(index, cx))
    });
    interact(window, cx, |window, cx| {
        window.click("block-disclosure", cx)
    });
    let top = |cx: &TestAppContext| {
        transcript.read_with(cx, |view, cx| {
            view.scroller().read(cx).logical_scroll_top().item_ix
        })
    };
    assert_eq!(top(cx), index);
    let identity = transcript
        .read_with(cx, |view, cx| view.test_identity(&thought, cx))
        .unwrap();
    interact(window, cx, |window, cx| {
        window.click(("active-session", second.0), cx)
    });
    interact(window, cx, |window, cx| {
        window.click(("active-session", first.0), cx)
    });
    interact(window, cx, |window, _| {
        assert_eq!(window.find("block-disclosure").expanded(), Some(true))
    });
    assert_eq!(top(cx), index);
    assert_eq!(
        transcript.read_with(cx, |view, cx| view.test_identity(&thought, cx)),
        Some(identity)
    );
}

#[gpui_kit::test]
fn switching_from_question_to_panel_keeps_panel_focus_and_toggle_shortcuts_respects_quit_modal(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let turn = TurnId::new(1);
    let (first, second, _rx) = controller.update(cx, |c, cx| {
        let first = c.active_slot_id().unwrap();
        let (second, rx) = add_slot(c, "/tmp", cx);
        c.fixture_event_for(first, started(turn, "Question session"), cx);
        c.fixture_event_for(first, question(turn), cx);
        c.fixture_event_for(second, started(turn, "Jobs session"), cx);
        c.slot_mut(second)
            .unwrap()
            .model
            .root
            .jobs_inspector_mut()
            .show();
        (first, second, rx)
    });
    interact(window, cx, |window, cx| {
        assert!(view.read(cx).question_focus.contains_focused(window, cx));
        window.click(("active-session", second.0), cx);
    });
    interact(window, cx, |window, cx| {
        let view = view.read(cx);
        assert!(
            view.jobs_ui.list_focus.is_focused(window),
            "clearing the outgoing slot's question must not steal focus from the incoming Jobs panel"
        );
        assert!(!view.composer.focus_handle(cx).contains_focused(window, cx));
        window.click("open-shortcuts", cx);
    });
    assert!(view.read_with(cx, |view, _| view.shortcuts_open()));
    controller.update(cx, SessionController::request_quit);
    interact(window, cx, |window, cx| {
        assert!(window.find("confirm-quit").visible());
        assert!(view.read(cx).quit_focus.contains_focused(window, cx));
        window.press(Shortcut::TOGGLE_SHORTCUTS.key(), cx);
    });
    interact(window, cx, |window, cx| {
        let view = view.read(cx);
        assert!(
            view.shortcuts_open(),
            "ToggleShortcuts must not dismiss shortcuts behind the quit confirmation modal"
        );
        assert!(view.quit_focus.contains_focused(window, cx));
        window.click("cancel-quit", cx);
    });
    assert!(controller.read_with(cx, |c, _| c.slot(first).is_some()));
}

#[gpui_kit::test]
fn non_live_slot_hides_live_title_controls_and_earlier_sessions_excludes_live_slots(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::{SubtaskDescriptor, SubtaskId, SubtaskKind, SubtaskStatus};
    use zevria_session_api::{PlanEvent, SubtaskEvent};
    use zevria_transcript::transcript::{TranscriptItem, TranscriptWriter, sessions_dir};
    use zevria_workflow::{PlanArtifact, PlanId, PlanVersion, PlanWorkflowState};

    cx.executor().allow_parking();
    let (window, _, controller, _) = setup(cx);
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().canonicalize().unwrap();
    let dir = sessions_dir(&workspace);
    let write_transcript = |title: &str| {
        let mut writer = TranscriptWriter::create(&dir).unwrap();
        writer
            .append(&TranscriptItem::Message(Message::user(title)))
            .unwrap();
        writer
            .append(&TranscriptItem::Message(Message::assistant("Saved reply")))
            .unwrap();
        writer.path().to_owned()
    };
    let live_path = write_transcript("Live session");
    let earlier_path = write_transcript("Earlier session");
    let child_id = SubtaskId::new("subtask-1");
    controller.update(cx, |c, cx| {
        let active = c.active_mut().unwrap();
        active.workspace = workspace.clone();
        active.model.session_id = live_path
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        active.model.transcript_path = live_path.clone();
        c.fixture_event(
            E::Plan(PlanEvent::StateChanged {
                state: Box::new(PlanWorkflowState::Ready {
                    artifact: PlanArtifact {
                        version: PlanVersion {
                            id: PlanId::new(),
                            revision: 1,
                        },
                        title: "Plan".into(),
                        markdown: "# Plan".into(),
                        source_turn_id: TurnId::new(1),
                    },
                }),
            }),
            cx,
        );
        c.active_mut().unwrap().model.root.workflow.hide();
        c.fixture_event(
            E::Subtask(SubtaskEvent::Launched {
                turn_id: TurnId::new(1),
                call_id: "call-1".into(),
                entry_index: 0,
                descriptor: Box::new(SubtaskDescriptor {
                    id: child_id.clone(),
                    parent_session_id: "session".into(),
                    title: "Inspect files".into(),
                    kind: SubtaskKind::Explore,
                    workspace: None,
                    status: SubtaskStatus::Running,
                }),
            }),
            cx,
        );
        c.select_pane(Some(child_id), cx);
        c.refresh_sessions(cx);
    });
    crate::controller::tests::until(cx, |cx| {
        controller.read_with(cx, |c, _| {
            c.sessions.len() == 1 && c.sessions[0].path == earlier_path
        })
    });
    interact(window, cx, |window, _| {
        assert!(window.find(("resume", 0usize)).visible());
        assert!(window.try_find(("resume", 1usize)).is_none());
        assert!(window.find("back-to-root").visible());
        assert!(window.find("review-plan").visible());
    });
    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().phase = Phase::Failed("Disconnected".into());
        cx.notify();
    });
    interact(window, cx, |window, _| {
        assert!(window.try_find("back-to-root").is_none());
        assert!(window.try_find("review-plan").is_none());
        assert!(window.find("restart-session").visible());
    });
}

#[gpui_kit::test]
fn os_window_title_tracks_active_workspace_across_switches_and_empty_state(
    cx: &mut TestAppContext,
) {
    let (window, _, controller, _) = setup(cx);
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    assert_eq!(visual.window_title().as_deref(), Some("Zevria — tmp"));

    let (tx_alpha, _rx_alpha) = tokio::sync::mpsc::unbounded_channel();
    let (tx_beta, _rx_beta) = tokio::sync::mpsc::unbounded_channel();
    let (alpha, beta) = controller.update(cx, |c, cx| {
        let alpha = c.fixture_add_slot(std::path::PathBuf::from("/work/alpha"), tx_alpha, cx);
        let beta = c.fixture_add_slot(std::path::PathBuf::from("/work/beta"), tx_beta, cx);
        // Keep alpha retained in the background when switching away.
        c.fixture_event_for(alpha, started(TurnId::new(1), "Alpha work"), cx);
        assert!(c.activate_slot(alpha, cx));
        (alpha, beta)
    });
    assert_eq!(visual.window_title().as_deref(), Some("Zevria — alpha"));

    controller.update(cx, |c, cx| {
        assert!(c.activate_slot(beta, cx));
    });
    assert_eq!(visual.window_title().as_deref(), Some("Zevria — beta"));

    controller.update(cx, |c, cx| {
        assert!(c.activate_slot(alpha, cx));
    });
    assert_eq!(visual.window_title().as_deref(), Some("Zevria — alpha"));

    controller.update(cx, |c, cx| {
        c.fixture_clear_workspace();
        cx.notify();
    });
    assert_eq!(visual.window_title().as_deref(), Some("Zevria"));
}

#[gpui_kit::test]
fn os_window_title_starts_with_app_name_when_no_workspace_and_updates_on_open(
    cx: &mut TestAppContext,
) {
    let (window, controller) = cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(zevria_theme::ZEVRIA_GRAPHITE, cx);
        actions::install(cx);
        let controller = cx.new(|cx| {
            let mut controller = SessionController::new(Err("fixture".into()), None, cx);
            controller.config_error = None;
            controller
        });
        let (window, _) = gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1240.), px(840.)),
                })),
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| DesktopWindow::new(controller.clone(), window, cx)),
        )
        .unwrap();
        (window, controller)
    });
    let mut visual = gpui_kit::VisualTestContext::from_window(window, cx);
    assert_eq!(visual.window_title().as_deref(), Some("Zevria"));

    let (tx_gamma, _rx_gamma) = tokio::sync::mpsc::unbounded_channel();
    controller.update(cx, |c, cx| {
        let gamma = c.fixture_add_slot(std::path::PathBuf::from("/work/gamma"), tx_gamma, cx);
        assert!(c.activate_slot(gamma, cx));
    });
    assert_eq!(visual.window_title().as_deref(), Some("Zevria — gamma"));
}
