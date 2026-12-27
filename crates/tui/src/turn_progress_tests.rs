//! Rebuildable, pane-local native header numbering and session-only call timing.

use super::*;
use crate::app::ConversationState;
use crate::layout::ConversationCache;
use crate::presentation::{DisplayTurn, NativeHeader, TranscriptAppearance};
use zevria_session_api::SessionStreamState;
use zevria_session_api::{EnsembleEvent, PlanEvent, SubtaskEvent, TurnEvent};

fn call(app: &mut App, turn_id: TurnId, call: usize) {
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::ModelCallStarted {
        turn_id,
        call,
    }));
}

fn start(app: &mut App, id: u64, text: &str) {
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Started {
        turn_id: TurnId::new(id),
        message: Message::user(text),
        mode: SessionMode::Build,
        file_selections: Default::default(),
        references: Vec::new(),
    }));
}

fn complete(app: &mut App, id: u64, text: &str) {
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Completed {
        turn_id: TurnId::new(id),
        message: Message::assistant(text),
        attempt_id: None,
    }));
}

fn active_header(app: &mut App) -> Option<NativeHeader> {
    app.render_parts().assistant_header
}

fn assistant(turn: usize, call: usize) -> NativeHeader {
    NativeHeader::Assistant {
        turn: DisplayTurn(turn),
        call,
    }
}

fn labels(app: &App) -> Vec<String> {
    app.history()
        .iter()
        .filter_map(|entry| match entry {
            HistoryEntry::Conversation(entry) => entry.header,
            HistoryEntry::Ensemble(entry) => entry.header,
            HistoryEntry::PlanHandoff(_, header) => *header,
            _ => None,
        })
        .map(|header| header.to_string())
        .collect()
}

fn event_at(app: &mut App, event: impl Into<zevria_session_api::SessionUpdate>, now: Instant) {
    assert!(app.apply_test_update_at(event, now).is_empty());
}

fn duration(app: &mut App, turn: usize, call: usize) -> Option<Duration> {
    app.render_parts()
        .header_timings
        .elapsed(assistant(turn, call))
}

#[test]
fn call_durations_exclude_dispatch_delay_and_freeze_independently_after_tools() {
    let mut app = App::new();
    enter_insert(&mut app);
    app.set_input_for_test("prompt", 6);
    let now = Instant::now();
    assert!(app.handle_event_at(ctrl_enter(), now).is_some());
    app.conversation.set_header_time_for_test(23, 58, 55);
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::Started {
            turn_id: TEST_TURN_ID,
            message: Message::user("prompt"),
            mode: SessionMode::Build,
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        now + Duration::from_secs(3),
    );
    app.observe_clock(now + Duration::from_secs(11));
    assert_eq!(duration(&mut app, 1, 1), None);
    let text = rendered_text(&mut app, 120, 30);
    assert!(text.contains("› You · #1 · 23:58"));
    assert!(!text.contains("● Assistant"));
    app.conversation.set_header_time_for_test(23, 59, 59);
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TEST_TURN_ID,
            call: 1,
        }),
        now + Duration::from_secs(12),
    );
    let text = rendered_text(&mut app, 120, 30);
    assert!(text.contains("● Assistant · #(1 - 1) · 23:59 · 0s"));
    assert!(text.contains("◌ Turn #1 · 12s"));
    app.conversation.set_header_time_for_test(0, 0, 1);
    event_at(
        &mut app,
        SessionStreamState::new(TEST_TURN_ID, Message::assistant("first response").into()),
        now + Duration::from_secs(14),
    );
    assert!(rendered_text(&mut app, 120, 30).contains("● Assistant · #(1 - 1) · 23:59 · 2s"));
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::Intermediate {
            turn_id: TEST_TURN_ID,
            attempt_id: None,
            message: assistant_message(vec![
                AssistantContent::text("first response"),
                tool_call("slow", None, "command", json!({"command":"slow tool"})),
            ]),
        }),
        now + Duration::from_secs(24),
    );
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::ToolResults {
            turn_id: TEST_TURN_ID,
            message: Message::tool_result(
                zevria_foundation::message::CallId::from_wire("slow"),
                zevria_foundation::message::ToolName::new("command").expect("nonempty tool name"),
                "done",
            ),
            metadata: Vec::new(),
        }),
        now + Duration::from_secs(70),
    );
    let text = rendered_text(&mut app, 120, 30);
    assert_eq!(text.matches("● Assistant").count(), 1);
    assert!(text.contains("● Assistant · #(1 - 1) · 23:59 · 58s"));
    assert!(text.contains("◌ Turn #1 · 1m 10s"));
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TEST_TURN_ID,
            call: 2,
        }),
        now + Duration::from_secs(80),
    );
    assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(58)));
    assert_eq!(duration(&mut app, 1, 2), Some(Duration::ZERO));
    assert!(rendered_text(&mut app, 120, 30).contains("● Assistant · #(1 - 2) · 00:00 · 0s"));
    app.conversation.set_header_time_for_test(0, 1, 6);
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::Completed {
            turn_id: TEST_TURN_ID,
            message: Message::assistant("second response"),
            attempt_id: None,
        }),
        now + Duration::from_secs(145),
    );
    app.observe_clock(now + Duration::from_secs(3723));
    let text = rendered_text(&mut app, 120, 30);
    assert!(text.contains("● Assistant · #(1 - 1) · 23:59 · 58s"));
    assert!(text.contains("● Assistant · #(1 - 2) · 00:00 · 1m 05s"));
    assert!(text.contains("› You · #1 · 23:58"));
    assert!(!text.contains("Turn #1 ·"));
    assert_eq!(duration(&mut app, 1, 2), Some(Duration::from_secs(65)));
    app.select_for_test(cursor(1, 0));
    assert_eq!(
        app.handle_event(key(KeyCode::Char('y'))),
        Some(UiAction::Copy {
            text: "first response".into(),
        })
    );
}

#[test]
fn long_command_headers_tick_without_events_until_all_their_tools_finish() {
    for mut app in [App::new(), App::subtask_inspect("slow child command")] {
        app.conversation.set_header_time_for_test(9, 5, 59);
        let now = Instant::now();
        for event in [
            SessionEvent::Turn(TurnEvent::Started {
                turn_id: TEST_TURN_ID,
                message: Message::user("prompt"),
                mode: SessionMode::Build,
                file_selections: Default::default(),
                references: Vec::new(),
            }),
            SessionEvent::Turn(TurnEvent::ModelCallStarted {
                turn_id: TEST_TURN_ID,
                call: 1,
            }),
        ] {
            event_at(&mut app, event, now);
        }
        event_at(
            &mut app,
            SessionEvent::Turn(TurnEvent::Intermediate {
                turn_id: TEST_TURN_ID,
                attempt_id: None,
                message: assistant_message(vec![
                    tool_call(
                        "slow-a",
                        None,
                        "command",
                        json!({"command":"first slow command"}),
                    ),
                    tool_call(
                        "slow-b",
                        None,
                        "command",
                        json!({"command":"second slow command"}),
                    ),
                ]),
            }),
            now + Duration::from_secs(2),
        );
        rendered_text(&mut app, 120, 30);
        let body = app.view_cache().entries()[1].lines[1..].to_vec();
        let rebuilt = app.view_cache().block_rebuilds;
        for seconds in [12, 59, 60, 120] {
            app.observe_clock(now + Duration::from_secs(seconds));
            let text = rendered_text(&mut app, 120, 30);
            assert!(text.contains(&format!(
                "● Assistant · #(1 - 1) · 09:05 · {}",
                crate::text::format_elapsed(Duration::from_secs(seconds))
            )));
            assert_eq!(text.matches("● Assistant").count(), 1);
            assert!(app.is_busy());
            assert!(!app.render_parts().pending_header);
            assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(seconds)));
            assert_eq!(app.view_cache().entries()[1].lines[1..], body);
            assert_eq!(app.view_cache().block_rebuilds, rebuilt);
        }
        for (turn_id, call, seconds) in [
            (TEST_TURN_ID, "slow-a", 150),
            (TEST_TURN_ID, "slow-a", 155), // Duplicate result.
            (TEST_TURN_ID, "unknown", 160),
            (TurnId::new(99), "slow-b", 165), // Stale turn.
        ] {
            event_at(
                &mut app,
                SessionEvent::Turn(TurnEvent::ToolResults {
                    turn_id,
                    message: Message::tool_result(
                        zevria_foundation::message::CallId::from_wire(call),
                        zevria_foundation::message::ToolName::new("command")
                            .expect("nonempty tool name"),
                        "done",
                    ),
                    metadata: Vec::new(),
                }),
                now + Duration::from_secs(seconds),
            );
        }
        app.observe_clock(now + Duration::from_secs(170));
        assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(170)));
        assert_eq!(tool_status(&app, 1, 0), ToolCallStatus::Finished);
        assert_eq!(tool_status(&app, 1, 1), ToolCallStatus::Executing);
        event_at(
            &mut app,
            SessionEvent::Turn(TurnEvent::ToolResults {
                turn_id: TEST_TURN_ID,
                message: Message::tool_result(
                    zevria_foundation::message::CallId::from_wire("slow-b"),
                    zevria_foundation::message::ToolName::new("command")
                        .expect("nonempty tool name"),
                    "done",
                ),
                metadata: Vec::new(),
            }),
            now + Duration::from_secs(180),
        );
        app.observe_clock(now + Duration::from_secs(240));
        let text = rendered_text(&mut app, 120, 30);
        assert!(text.contains("● Assistant · #(1 - 1) · 09:05 · 3m 00s"));
        assert!(text.contains("◌ Turn #1 · 4m 00s"));
        assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(180)));
    }
}

#[test]
fn late_tool_results_only_finish_their_own_header_not_a_new_model_call() {
    let mut app = App::new();
    app.conversation.set_header_time_for_test(13, 7, 0);
    let now = Instant::now();
    for event in [
        SessionEvent::Turn(TurnEvent::Started {
            turn_id: TEST_TURN_ID,
            message: Message::user("prompt"),
            mode: SessionMode::Build,
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TEST_TURN_ID,
            call: 1,
        }),
    ] {
        event_at(&mut app, event, now);
    }
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::Intermediate {
            turn_id: TEST_TURN_ID,
            attempt_id: None,
            message: assistant_message(vec![tool_call(
                "slow",
                None,
                "command",
                json!({"command":"slow command"}),
            )]),
        }),
        now + Duration::from_secs(2),
    );
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TEST_TURN_ID,
            call: 2,
        }),
        now + Duration::from_secs(20),
    );
    for seconds in [30, 40] {
        event_at(
            &mut app,
            SessionEvent::Turn(TurnEvent::ToolResults {
                turn_id: TEST_TURN_ID,
                message: Message::tool_result(
                    zevria_foundation::message::CallId::from_wire("slow"),
                    zevria_foundation::message::ToolName::new("command")
                        .expect("nonempty tool name"),
                    "late result",
                ),
                metadata: Vec::new(),
            }),
            now + Duration::from_secs(seconds),
        );
        assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(20)));
        assert_eq!(
            duration(&mut app, 1, 2),
            Some(Duration::from_secs(seconds - 20))
        );
    }
    app.observe_clock(now + Duration::from_secs(50));
    assert!(rendered_text(&mut app, 120, 30).contains("● Assistant · #(1 - 2) · 13:07 · 30s"));
}

#[test]
fn terminal_events_stop_headers_with_pending_commands() {
    for terminal in [
        SessionEvent::Turn(TurnEvent::Completed {
            turn_id: TEST_TURN_ID,
            message: Message::assistant("done"),
            attempt_id: None,
        }),
        SessionEvent::Turn(TurnEvent::Recovered {
            turn_id: TEST_TURN_ID,
        }),
        SessionEvent::Turn(TurnEvent::Failed {
            turn_id: TEST_TURN_ID,
            error: "failed".into(),
        }),
        SessionEvent::Turn(TurnEvent::Rejected {
            turn_id: TEST_TURN_ID,
            error: "rejected".into(),
        }),
        SessionEvent::Turn(TurnEvent::Cancelled {
            turn_id: TEST_TURN_ID,
        }),
    ] {
        let mut app = App::new();
        let now = Instant::now();
        for event in [
            SessionEvent::Turn(TurnEvent::Started {
                turn_id: TEST_TURN_ID,
                message: Message::user("prompt"),
                mode: SessionMode::Build,
                file_selections: Default::default(),
                references: Vec::new(),
            }),
            SessionEvent::Turn(TurnEvent::ModelCallStarted {
                turn_id: TEST_TURN_ID,
                call: 1,
            }),
        ] {
            event_at(&mut app, event, now);
        }
        event_at(
            &mut app,
            SessionEvent::Turn(TurnEvent::Intermediate {
                turn_id: TEST_TURN_ID,
                attempt_id: None,
                message: assistant_message(vec![tool_call(
                    "slow",
                    None,
                    "command",
                    json!({"command":"slow command"}),
                )]),
            }),
            now + Duration::from_secs(2),
        );
        event_at(&mut app, terminal, now + Duration::from_secs(120));
        event_at(
            &mut app,
            SessionEvent::Turn(TurnEvent::ToolResults {
                turn_id: TEST_TURN_ID,
                message: Message::tool_result(
                    zevria_foundation::message::CallId::from_wire("slow"),
                    zevria_foundation::message::ToolName::new("command")
                        .expect("nonempty tool name"),
                    "late result",
                ),
                metadata: Vec::new(),
            }),
            now + Duration::from_secs(180),
        );
        app.observe_clock(now + Duration::from_secs(300));
        assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(120)));
        assert!(!app.is_busy());
    }
}

#[test]
fn retries_backward_clocks_and_rejected_events_cannot_restart_or_rewind_a_call() {
    let mut app = App::new();
    app.conversation.set_header_time_for_test(13, 7, 59);
    let now = Instant::now();
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::Started {
            turn_id: TEST_TURN_ID,
            message: Message::user("prompt"),
            mode: SessionMode::Build,
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        now,
    );
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TEST_TURN_ID,
            call: 1,
        }),
        now + Duration::from_secs(5),
    );
    app.conversation.set_header_time_for_test(9, 5, 1);
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::Retrying {
            call: 1,
            turn_id: TEST_TURN_ID,
            attempt: 1,
            retrying_for: std::time::Duration::from_secs(280),
            retry_after: Duration::from_secs(20),
            error: "offline".into(),
        }),
        now + Duration::from_secs(6),
    );
    app.observe_clock(now + Duration::from_secs(17));
    for (turn_id, call) in [(TEST_TURN_ID, 0), (TEST_TURN_ID, 1), (TurnId::new(99), 2)] {
        event_at(
            &mut app,
            SessionEvent::Turn(TurnEvent::ModelCallStarted { turn_id, call }),
            now + Duration::from_secs(17),
        );
        assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(12)));
        assert_eq!(active_header(&mut app), Some(assistant(1, 1)));
    }
    for stale in [
        SessionEvent::Turn(TurnEvent::Completed {
            turn_id: TurnId::new(99),
            message: Message::assistant("stale"),
            attempt_id: None,
        }),
        SessionEvent::Turn(TurnEvent::Cancelled {
            turn_id: TurnId::new(99),
        }),
        SessionEvent::Turn(TurnEvent::Intermediate {
            turn_id: TurnId::new(99),
            message: Message::assistant("stale"),
            attempt_id: None,
        }),
    ] {
        event_at(&mut app, stale, now + Duration::from_secs(18));
    }
    app.observe_clock(now + Duration::from_secs(7));
    assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(13)));
    event_at(
        &mut app,
        SessionStreamState::clear(TEST_TURN_ID),
        now + Duration::from_secs(20),
    );
    assert!(rendered_text(&mut app, 120, 20).contains("● Assistant · #(1 - 1) · 13:07 · 15s"));
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TEST_TURN_ID,
            call: 2,
        }),
        now + Duration::from_secs(25),
    );
    assert_eq!(
        duration(&mut app, 1, 1),
        Some(Duration::from_secs(20)),
        "superseded calls stop"
    );
    assert_eq!(duration(&mut app, 1, 2), Some(Duration::ZERO));
    for call in [0, 1, 2] {
        event_at(
            &mut app,
            SessionEvent::Turn(TurnEvent::ModelCallStarted {
                turn_id: TEST_TURN_ID,
                call,
            }),
            now + Duration::from_secs(32),
        );
        assert_eq!(duration(&mut app, 1, 2), Some(Duration::from_secs(7)));
    }
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::Completed {
            turn_id: TEST_TURN_ID,
            message: Message::assistant("done"),
            attempt_id: None,
        }),
        now + Duration::from_secs(35),
    );
    event_at(
        &mut app,
        SessionEvent::Turn(TurnEvent::Cancelled {
            turn_id: TEST_TURN_ID,
        }),
        now + Duration::from_secs(100),
    );
    assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(20)));
    assert_eq!(duration(&mut app, 1, 2), Some(Duration::from_secs(10)));
    assert!(rendered_text(&mut app, 120, 20).contains("● Assistant · #(1 - 2) · 09:05 · 10s"));
    assert_eq!(
        labels(&app),
        ["#1", "#(1 - 2)"],
        "no message created just to retain a timer"
    );
}

#[test]
fn accepted_edits_prune_timing_before_ordinal_reuse_and_restore_discards_it() {
    for accepted in [false, true] {
        let mut app = App::new();
        app.conversation.set_header_time_for_test(9, 5, 0);
        let now = Instant::now();
        for (id, offset, seconds) in [(1, 0, 5), (2, 10, 11)] {
            let turn_id = TurnId::new(id);
            let at = now + Duration::from_secs(offset);
            event_at(
                &mut app,
                SessionEvent::Turn(TurnEvent::Started {
                    file_selections: Default::default(),
                    turn_id,
                    message: Message::user(format!("prompt {id}")),
                    mode: SessionMode::Build,
                    references: Vec::new(),
                }),
                at,
            );
            event_at(
                &mut app,
                SessionEvent::Turn(TurnEvent::ModelCallStarted { turn_id, call: 1 }),
                at,
            );
            event_at(
                &mut app,
                SessionEvent::Turn(TurnEvent::Completed {
                    turn_id,
                    message: Message::assistant(format!("answer {id}")),
                    attempt_id: None,
                }),
                at + Duration::from_secs(seconds),
            );
        }
        assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(5)));
        assert_eq!(duration(&mut app, 2, 1), Some(Duration::from_secs(11)));
        let text = rendered_text(&mut app, 120, 30);
        assert!(text.contains("› You · #2 · 09:05"));
        assert!(text.contains("● Assistant · #(2 - 1) · 09:05 · 11s"));
        app.conversation.set_header_time_for_test(13, 7, 0);
        app.select_for_test(cursor(2, 0));
        ctrl_e(&mut app);
        assert_eq!(app.input(), "prompt 2", "recall excludes decoration");
        app.set_input_for_test("replacement", 11);
        assert!(matches!(
            app.handle_event_at(ctrl_enter(), now + Duration::from_secs(30)),
            Some(UiAction::Session(zevria_session_api::SessionCommand::Turn(
                zevria_session_api::TurnCommand::EditTranscript(_)
            )))
        ));
        assert_eq!(duration(&mut app, 2, 1), Some(Duration::from_secs(11)));
        if accepted {
            event_at(
                &mut app,
                SessionEvent::Turn(TurnEvent::Started {
                    turn_id: TurnId::new(3),
                    message: Message::user("replacement"),
                    mode: SessionMode::Build,
                    file_selections: Default::default(),
                    references: Vec::new(),
                }),
                now + Duration::from_secs(32),
            );
            assert_eq!(duration(&mut app, 2, 1), None);
            let text = rendered_text(&mut app, 120, 30);
            assert!(text.contains("› You · #2 · 13:07"));
            assert!(!text.contains("#(2 - 1)"));
            app.conversation.set_header_time_for_test(13, 8, 0);
            event_at(
                &mut app,
                SessionEvent::Turn(TurnEvent::ModelCallStarted {
                    turn_id: TurnId::new(3),
                    call: 1,
                }),
                now + Duration::from_secs(40),
            );
            assert_eq!(duration(&mut app, 2, 1), Some(Duration::ZERO));
            event_at(
                &mut app,
                SessionEvent::Turn(TurnEvent::Completed {
                    turn_id: TurnId::new(3),
                    message: Message::assistant("new answer"),
                    attempt_id: None,
                }),
                now + Duration::from_secs(42),
            );
            assert_eq!(duration(&mut app, 2, 1), Some(Duration::from_secs(2)));
        } else {
            event_at(
                &mut app,
                SessionEvent::Turn(TurnEvent::Rejected {
                    turn_id: TurnId::new(3),
                    error: "rejected".into(),
                }),
                now + Duration::from_secs(32),
            );
            assert_eq!(duration(&mut app, 2, 1), Some(Duration::from_secs(11)));
        }
        assert_eq!(duration(&mut app, 1, 1), Some(Duration::from_secs(5)));
        let text = rendered_text(&mut app, 120, 30);
        assert!(text.contains("› You · #1 · 09:05"));
        assert!(text.contains(if accepted {
            "● Assistant · #(2 - 1) · 13:08 · 2s"
        } else {
            "● Assistant · #(2 - 1) · 09:05 · 11s"
        }));
        app.restore(vec![
            TranscriptItem::Message(Message::user("restored prompt")),
            TranscriptItem::Message(Message::assistant("restored answer")),
        ]);
        app.observe_clock(now + Duration::from_secs(100));
        assert_eq!(duration(&mut app, 1, 1), None);
        assert_eq!(duration(&mut app, 2, 1), None);
        app.conversation.set_header_time_for_test(0, 0, 59);
        start(&mut app, 4, "next");
        call(&mut app, TurnId::new(4), 1);
        let text = rendered_text(&mut app, 120, 20);
        assert_eq!(
            role_label_text(&app.view_cache().entries()[0].lines[0]),
            "› You · #1"
        );
        assert_eq!(
            role_label_text(&app.view_cache().entries()[1].lines[0]),
            "● Assistant · #(1 - 1)"
        );
        assert!(text.contains("› You · #2 · 00:00"));
        assert!(text.contains("● Assistant · #(2 - 1) · 00:00 · 0s"));
    }
}

#[test]
fn call_start_stream_tools_and_completion_share_headers_not_status_indices() {
    let mut app = App::new();
    enter_insert(&mut app);
    app.set_input_for_test("prompt", 6);
    let now = Instant::now();
    assert!(app.handle_event_at(ctrl_enter(), now).is_some());
    call(&mut app, TEST_TURN_ID, 9);
    assert_eq!(active_header(&mut app), None);
    assert!(!rendered_text(&mut app, 160, 35).contains("● Assistant"));
    start(&mut app, 1, "prompt");
    assert_eq!(app.status_for_test().primary, "Build · Waiting");
    let text = rendered_text(&mut app, 160, 35);
    assert!(text.contains("› You · #1"));
    assert!(!text.contains("● Assistant"));
    app.observe_clock(now + Duration::from_secs(12));
    let frame = rendered_buffer(&mut app, 160, 35);
    let y = (0..frame.area.height)
        .find(|&y| buffer_row_text(&frame, y).trim() == "◌ Turn #1 · 12s")
        .expect("numbered running summary before the first model call");
    let body = conversation_content_area(&frame, false);
    assert_eq!(frame[(body.x, y)].fg, crate::theme::rgb(0xf0, 0xc2, 0x5f));
    assert_eq!(
        frame[(body.x + 2, y)].fg,
        crate::theme::rgb(0x9c, 0xa5, 0xb3)
    );
    assert_eq!(frame[(body.x, y)].symbol(), "◌");
    call(&mut app, TEST_TURN_ID, 1);
    assert!(rendered_text(&mut app, 160, 35).contains("● Assistant · #(1 - 1)"));
    assert_eq!(app.history().len(), 1, "pending header is render-only");
    app.reduce_without_effects(SessionStreamState::new(
        TEST_TURN_ID,
        (Message::assistant("preview")).into(),
    ));
    let text = rendered_text(&mut app, 160, 35);
    assert_eq!(text.matches("● Assistant · #(1 - 1)").count(), 1);
    assert!(text.contains("◌ Turn #1 · 12s"));
    assert_eq!(app.status_for_test().primary, "Build · Streaming");
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Intermediate {
        turn_id: TEST_TURN_ID,
        attempt_id: None,
        message: assistant_message(vec![
            AssistantContent::text("preview"),
            tool_call("a", None, "command", json!({"command":"first"})),
            tool_call("b", None, "command", json!({"command":"second"})),
        ]),
    }));
    let text = rendered_text(&mut app, 160, 35);
    assert_eq!(
        text.matches("● Assistant").count(),
        1,
        "no empty tool-phase header"
    );
    assert!(!app.render_parts().pending_header);
    assert_eq!(labels(&app), ["#1", "#(1 - 1)"]);
    for attempt in [1, 2] {
        app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Retrying {
            call: 1,
            turn_id: TEST_TURN_ID,
            attempt,
            retrying_for: std::time::Duration::from_secs(280),
            retry_after: Duration::from_secs(4),
            error: "offline".into(),
        }));
        assert_eq!(
            app.status_for_test().primary,
            format!("Build · Reconnecting · attempt {attempt}")
        );
        let text = rendered_text(&mut app, 160, 35);
        assert!(text.contains(&format!("attempt {attempt}")));
        assert!(text.contains("request interrupted: offline"));
        assert_eq!(text.matches("● Assistant · #(1 - 1)").count(), 1);
    }
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::CompactionStarted {
        turn_id: TEST_TURN_ID,
        trigger: CompactionTrigger::AutomaticMidTurn,
    }));
    assert_eq!(app.status_for_test().primary, "Build · Compacting");
    assert!(rendered_text(&mut app, 160, 35).contains("Compacting context… · 12s"));
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::CompactionCompleted {
        turn_id: TEST_TURN_ID,
        trigger: CompactionTrigger::AutomaticMidTurn,
        backend: CompactionBackend::LocalSummary,
    }));
    for id in ["a", "b"] {
        app.reduce_without_effects(SessionEvent::Turn(TurnEvent::ToolResults {
            turn_id: TEST_TURN_ID,
            message: Message::tool_result(
                zevria_foundation::message::CallId::from_wire(id),
                zevria_foundation::message::ToolName::new("command").expect("nonempty tool name"),
                "done",
            ),
            metadata: Vec::new(),
        }));
    }
    call(&mut app, TEST_TURN_ID, 2);
    assert_eq!(active_header(&mut app), Some(assistant(1, 2)));
    app.reduce_without_effects(SessionEvent::PersistenceChanged {
        path: PathBuf::from("transcript.jsonl"),
        error: Some("disk full".into()),
    });
    assert_eq!(
        app.status_for_test().detail.as_deref(),
        Some("Build · Waiting")
    );
    let text = rendered_text(&mut app, 160, 35);
    assert!(text.contains("◌ Turn #1 · 12s"));
    assert!(!text.contains("turn 1"));
    assert!(!text.contains("call 2"));
    complete(&mut app, 1, "done");
    assert_eq!(active_header(&mut app), None);
    assert_eq!(labels(&app), ["#1", "#(1 - 1)", "#(1 - 2)"]);
    assert_eq!(
        rendered_text(&mut app, 160, 35)
            .matches("● Assistant · #(1 - 2)")
            .count(),
        1
    );
    start(&mut app, 90, "second prompt");
    call(&mut app, TurnId::new(90), 1);
    complete(&mut app, 90, "second answer");
    assert_eq!(
        labels(&app),
        ["#1", "#(1 - 1)", "#(1 - 2)", "#2", "#(2 - 1)"]
    );
}

#[test]
fn standalone_compaction_and_pre_turn_phases_never_create_header_or_consume_turn() {
    for trigger in [
        CompactionTrigger::Manual,
        CompactionTrigger::AutomaticPreTurn,
    ] {
        let mut app = App::new();
        app.reduce_without_effects(SessionEvent::Turn(TurnEvent::CompactionStarted {
            turn_id: TurnId::new(4),
            trigger,
        }));
        call(&mut app, TurnId::new(4), 1);
        assert_eq!(active_header(&mut app), None);
        assert_eq!(app.status_for_test().primary, "Build · Compacting");
        let text = rendered_text(&mut app, 120, 15);
        assert!(text.contains("Compacting context… · 0s"));
        assert!(!text.contains("● Assistant"));
        app.reduce_without_effects(SessionEvent::Turn(TurnEvent::CompactionCompleted {
            turn_id: TurnId::new(4),
            trigger,
            backend: CompactionBackend::LocalSummary,
        }));
        call(&mut app, TurnId::new(4), 1);
        assert_eq!(active_header(&mut app), None);
        start(&mut app, 4, "accepted");
        call(&mut app, TurnId::new(4), 1);
        assert_eq!(active_header(&mut app), Some(assistant(1, 1)));
    }
}

#[test]
fn stale_duplicate_pending_and_terminal_call_markers_are_inert() {
    for terminal in [
        SessionEvent::Turn(TurnEvent::Completed {
            turn_id: TEST_TURN_ID,
            message: Message::assistant("done"),
            attempt_id: None,
        }),
        SessionEvent::Turn(TurnEvent::Recovered {
            turn_id: TEST_TURN_ID,
        }),
        SessionEvent::Turn(TurnEvent::Failed {
            turn_id: TEST_TURN_ID,
            error: "failed".into(),
        }),
        SessionEvent::Turn(TurnEvent::Rejected {
            turn_id: TEST_TURN_ID,
            error: "rejected".into(),
        }),
        SessionEvent::Turn(TurnEvent::Cancelled {
            turn_id: TEST_TURN_ID,
        }),
    ] {
        let mut app = App::new();
        call(&mut app, TEST_TURN_ID, 9);
        assert_eq!(active_header(&mut app), None);
        start(&mut app, 1, "kept prompt");
        call(&mut app, TEST_TURN_ID, 1);
        call(&mut app, TEST_TURN_ID, 2);
        for (id, raw) in [
            (TEST_TURN_ID, 2),
            (TEST_TURN_ID, 1),
            (TEST_TURN_ID, 0),
            (TurnId::new(99), 9),
        ] {
            call(&mut app, id, raw);
            assert_eq!(active_header(&mut app), Some(assistant(1, 2)));
        }
        app.reduce_without_effects(terminal);
        call(&mut app, TEST_TURN_ID, 3);
        assert_eq!(active_header(&mut app), None);
        assert!(!app.render_parts().pending_header);
        start(&mut app, 8, "next");
        call(&mut app, TurnId::new(8), 1);
        assert_eq!(active_header(&mut app), Some(assistant(2, 1)));
        app.restore(vec![TranscriptItem::Message(Message::user("restored"))]);
        call(&mut app, TurnId::new(8), 2);
        assert_eq!(active_header(&mut app), None);
        start(&mut app, 1, "engine restarted");
        call(&mut app, TEST_TURN_ID, 1);
        assert_eq!(active_header(&mut app), Some(assistant(2, 1)));
    }
}

#[test]
fn native_child_headers_and_status_titles_are_independent_of_root() {
    let mut root = App::new();
    start(&mut root, 8, "root prompt");
    call(&mut root, TurnId::new(8), 1);
    call(&mut root, TurnId::new(8), 2);
    let mut views = test_session_views(root);
    let child = SubtaskId::new("indexed-child");
    views.apply(SessionEvent::Subtask(SubtaskEvent::Launched {
        turn_id: TurnId::new(8),
        call_id: "launch".into(),
        entry_index: 0,
        descriptor: Box::new(child_descriptor("indexed-child", "indexed child")),
    }));
    for event in [
        SessionEvent::Turn(TurnEvent::Started {
            turn_id: TurnId::new(42),
            message: Message::user("child prompt"),
            mode: SessionMode::Build,
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TurnId::new(42),
            call: 1,
        }),
    ] {
        views.apply(SessionEvent::Subtask(SubtaskEvent::Session {
            id: child.clone(),
            event: Box::new(event),
        }));
    }
    views.handle_event(ctrl('i'));
    let text = rendered_views_text(&mut views, 180, 20);
    assert!(text.contains("› You · #1"));
    assert!(text.contains("indexed child"));
    assert_eq!(text.matches("#(1 - 1)").count(), 1);
    assert!(!text.contains("#(1 - 2)"));
    assert!(!text.contains("turn 42"));
    views.handle_event(ctrl('o'));
    let text = rendered_views_text(&mut views, 180, 20);
    assert_eq!(text.matches("#(1 - 2)").count(), 1);
}

#[test]
fn prompt_metadata_only_rebuilds_native_header_and_never_changes_copy_recall_or_acp() {
    let image = zevria_content::PromptImage::from_rgba(1, 1, &[1, 2, 3, 255]).unwrap();
    let prompt = zevria_content::UserPrompt::new(vec![
        zevria_content::PromptBlock::Text("first".into()),
        zevria_content::PromptBlock::Image(image.clone()),
        zevria_content::PromptBlock::Text("last".into()),
    ])
    .unwrap();
    let mut conversation = ConversationState::default();
    let turn = conversation.allocate_turn();
    conversation.push_user_turn(prompt.to_message(), turn);
    let selected = Selection {
        history_index: 0,
        content_index: 0,
    };
    assert_eq!(
        conversation.recallable_selection(selected).unwrap(),
        (prompt.clone(), TranscriptEditTarget::PromptOrdinal(0))
    );
    let HistoryEntry::Conversation(entry) = &conversation.history()[0] else {
        panic!("prompt")
    };
    assert_eq!(
        entry
            .blocks
            .iter()
            .map(|block| block.primary_copy())
            .collect::<Vec<_>>(),
        ["first".to_string(), image.label(1), "last".to_string()]
    );
    let mut cache = ConversationCache::default();
    cache.refresh(
        conversation.history(),
        Some(ActiveSelection {
            selection: selected,
            scope: SelectionScope::Block,
        }),
        8,
        false,
        &crate::app::FoldState::default(),
    );
    assert_eq!(role_label_text(&cache.entries()[0].lines[0]), "› You ·…");
    let header_height = crate::layout::prepare::wrapped_height(&cache.entries()[0].lines[..1], 8);
    assert_eq!(header_height, 1);
    assert_eq!(cache.entries()[0].items[0].1.start(), header_height);
    let rebuilt = cache.block_rebuilds;
    cache.refresh(
        conversation.history(),
        Some(ActiveSelection {
            selection: selected,
            scope: SelectionScope::Block,
        }),
        8,
        false,
        &crate::app::FoldState::default(),
    );
    assert_eq!(cache.block_rebuilds, rebuilt);
    let Some(HistoryEntry::Conversation(entry)) = conversation.entry_mut(0) else {
        panic!("prompt")
    };
    entry.header = Some(NativeHeader::Prompt(DisplayTurn(987654)));
    cache.refresh(
        conversation.history(),
        Some(ActiveSelection {
            selection: selected,
            scope: SelectionScope::Block,
        }),
        8,
        false,
        &crate::app::FoldState::default(),
    );
    assert_eq!(cache.block_rebuilds, rebuilt + 1);
    assert_eq!(role_label_text(&cache.entries()[0].lines[0]), "› You ·…");
    assert_eq!(
        conversation.recallable_selection(selected).unwrap().0,
        prompt
    );
    cache.set_appearance(TranscriptAppearance::Acp);
    cache.refresh(
        conversation.history(),
        None,
        100,
        false,
        &crate::app::FoldState::default(),
    );
    assert_eq!(role_label_text(&cache.entries()[0].lines[0]), "› You");
    let mut acp = App::acp_inspect("ACP worker title");
    start(&mut acp, 1, "ACP prompt");
    call(&mut acp, TEST_TURN_ID, 1);
    assert_eq!(active_header(&mut acp), None);
    assert_eq!(acp.status_for_test().primary, "ACP · Waiting");
    assert_eq!(
        acp.pane_header_for_test().unwrap().title,
        "ACP worker title"
    );
    assert!(!rendered_text(&mut acp, 120, 15).contains('#'));
    acp.reduce_without_effects(SessionStreamState::new(
        TEST_TURN_ID,
        Message::assistant("ACP output").into(),
    ));
    acp.observe_clock(Instant::now() + Duration::from_secs(65));
    rendered_text(&mut acp, 120, 15);
    assert_eq!(
        line_text(&acp.view_cache().streaming().unwrap().0[0]),
        "● Assistant"
    );
    complete(&mut acp, 1, "ACP output");
    rendered_text(&mut acp, 120, 15);
    assert_eq!(
        line_text(&acp.view_cache().entries()[1].lines[0]),
        "● Assistant"
    );
}

#[test]
fn ensemble_resume_reuses_turn_and_rebases_restarted_raw_calls() {
    for restored in [false, true] {
        let ensemble = editable_ensemble_start(
            "indexed-ensemble",
            EnsembleWorkflow::Review,
            "review prompt",
        );
        let mut app = App::new();
        if restored {
            app.restore(vec![
                TranscriptItem::Ensemble(Box::new(EnsembleRecord::Started {
                    start: ensemble.clone(),
                })),
                TranscriptItem::Message(Message::assistant("saved response")),
                TranscriptItem::Compaction(Box::new(checkpoint())),
                TranscriptItem::Error {
                    error: "interrupted".into(),
                },
            ]);
        } else {
            app.conversation.set_header_time_for_test(9, 5, 0);
            app.reduce_without_effects(SessionEvent::Ensemble(EnsembleEvent::Started {
                turn_id: TurnId::new(4),
                start: Box::new(ensemble.clone()),
                resumed: false,
            }));
            assert_eq!(
                active_header(&mut app),
                None,
                "workers are not model-loop calls"
            );
            call(&mut app, TurnId::new(4), 1);
            complete(&mut app, 4, "saved response");
        }
        let before = app.history().len();
        app.conversation.set_header_time_for_test(13, 7, 0);
        app.reduce_without_effects(SessionEvent::Ensemble(EnsembleEvent::Started {
            turn_id: TurnId::new(7),
            start: Box::new(ensemble),
            resumed: true,
        }));
        assert_eq!(app.history().len(), before);
        call(&mut app, TurnId::new(7), 1);
        assert_eq!(active_header(&mut app), Some(assistant(1, 2)));
        complete(&mut app, 7, "resumed response");
        let text = rendered_text(&mut app, 160, 40);
        assert_eq!(
            role_label_text(&app.view_cache().entries()[0].lines[0]),
            if restored {
                "● Ensemble Review · #1"
            } else {
                "● Ensemble Review · #1 · 09:05"
            }
        );
        assert_eq!(text.matches("● Assistant · #(1 - 2) · 13:07").count(), 1);
        start(&mut app, 20, "next prompt");
        assert_eq!(labels(&app).last().unwrap(), "#2");
    }
}

#[test]
fn restore_counts_typed_anchors_and_canonical_responses_not_metadata_or_projections() {
    let mut app = App::new();
    let skill = SkillInvocation::new(
        SkillName::parse("commit").unwrap(),
        "ship it",
        SkillApplication::Activate(
            SkillSnapshot::new("commit".parse().unwrap(), "Commit", "Instructions").unwrap(),
        ),
    );
    app.conversation.set_header_time_for_test(13, 7, 59);
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Started {
        turn_id: TEST_TURN_ID,
        message: skill.display_message(),
        mode: SessionMode::Build,
        file_selections: Default::default(),
        references: Vec::new(),
    }));
    assert!(rendered_text(&mut app, 120, 20).contains("› You · #1 · 13:07"));
    let handoff = PlanHandoff::new(
        zevria_workflow::PlanImplementationId::new(),
        test_plan_artifact(),
        "source",
    );
    app.restore(vec![
        TranscriptItem::Message(Message::assistant("orphan stays unnumbered")),
        TranscriptItem::Message(Message::user("first")),
        TranscriptItem::Message(opaque_reasoning_message()),
        TranscriptItem::Message(assistant_message(vec![tool_call(
            "a",
            None,
            "command",
            json!({}),
        )])),
        TranscriptItem::Message(Message::tool_result(
            zevria_foundation::message::CallId::from_wire("a"),
            zevria_foundation::message::ToolName::new("command").expect("nonempty tool name"),
            "result",
        )),
        TranscriptItem::Message(Message::tool_result(
            zevria_foundation::message::CallId::from_wire("b"),
            zevria_foundation::message::ToolName::new("command").expect("nonempty tool name"),
            "legacy result",
        )),
        TranscriptItem::Compaction(Box::new(checkpoint())),
        TranscriptItem::SessionMode(SessionMode::Plan),
        TranscriptItem::Error {
            error: "diagnostic".into(),
        },
        TranscriptItem::Plan(Box::new(PlanRecord::Published {
            artifact: test_plan_artifact(),
            provenance: zevria_workflow::PlanPublicationProvenance::Synthesized,
        })),
        TranscriptItem::Message(Message::assistant("third response")),
        TranscriptItem::SkillInvocation(Box::new(skill)),
        TranscriptItem::Message(Message::assistant("skill response")),
        TranscriptItem::Plan(Box::new(PlanRecord::Handoff {
            handoff: handoff.clone(),
        })),
        TranscriptItem::Message(Message::assistant("implemented")),
    ]);
    assert_eq!(
        labels(&app),
        [
            "#1", "#(1 - 2)", "#(1 - 3)", "#2", "#(2 - 1)", "#3", "#(3 - 1)"
        ]
    );
    let HistoryEntry::Conversation(orphan) = &app.history()[0] else {
        panic!("orphan")
    };
    assert_eq!(orphan.header, None);
    assert_eq!(app.conversation.header_timings(Instant::now()).count(), 0);
    start(&mut app, 1, "after restore");
    call(&mut app, TEST_TURN_ID, 1);
    assert_eq!(active_header(&mut app), Some(assistant(4, 1)));
    let mut live = App::new();
    live.conversation.set_header_time_for_test(9, 5, 59);
    live.reduce_without_effects(SessionEvent::Plan(PlanEvent::HandoffStarted {
        turn_id: TurnId::new(55),
        handoff: Box::new(handoff),
    }));
    call(&mut live, TurnId::new(55), 1);
    live.set_view_for_test(0, false);
    let text = rendered_text(&mut live, 180, 100);
    assert!(text.contains("● Approved Plan handoff · #1 · 09:05"));
    assert!(text.contains("● Assistant · #(1 - 1)"));
    assert!(!text.contains("› You"));
}

#[test]
fn accepted_edit_truncates_numbering_but_pending_and_rejected_edits_do_not() {
    for accepted in [false, true] {
        let mut app = App::new();
        app.restore(vec![
            TranscriptItem::Message(Message::user("first")),
            TranscriptItem::Message(Message::assistant("first answer")),
            TranscriptItem::Plan(Box::new(PlanRecord::Handoff {
                handoff: PlanHandoff::new(
                    zevria_workflow::PlanImplementationId::new(),
                    test_plan_artifact(),
                    "source",
                ),
            })),
            TranscriptItem::Message(Message::user("second editable prompt")),
            TranscriptItem::Message(Message::assistant("old branch")),
            TranscriptItem::Message(Message::user("removed tail")),
        ]);
        let before = labels(&app);
        app.select_for_test(cursor(3, 0));
        ctrl_e(&mut app);
        app.set_input_for_test("replacement", 11);
        assert!(matches!(
            app.handle_event(ctrl_enter()),
            Some(UiAction::Session(zevria_session_api::SessionCommand::Turn(
                zevria_session_api::TurnCommand::EditTranscript(TranscriptEdit {
                    target: TranscriptEditTarget::PromptOrdinal(1),
                    ..
                })
            )))
        ));
        assert_eq!(labels(&app), before);
        call(&mut app, TurnId::new(80), 5);
        assert_eq!(labels(&app), before);
        if accepted {
            start(&mut app, 80, "replacement");
            assert_eq!(labels(&app), ["#1", "#(1 - 1)", "#2", "#3"]);
            call(&mut app, TurnId::new(80), 1);
            complete(&mut app, 80, "new branch");
            assert_eq!(labels(&app).last().unwrap(), "#(3 - 1)");
            start(&mut app, 91, "new tail");
            assert_eq!(labels(&app).last().unwrap(), "#4");
        } else {
            app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Rejected {
                turn_id: TurnId::new(80),
                error: "rejected".into(),
            }));
            assert_eq!(labels(&app), before);
        }
    }
}

#[test]
fn runtime_only_calls_survive_live_resume_but_are_not_invented_on_restore() {
    let ensemble = editable_ensemble_start("failed-call", EnsembleWorkflow::Review, "review");
    let mut live = App::new();
    live.reduce_without_effects(SessionEvent::Ensemble(EnsembleEvent::Started {
        turn_id: TEST_TURN_ID,
        start: Box::new(ensemble.clone()),
        resumed: false,
    }));
    call(&mut live, TEST_TURN_ID, 1);
    live.reduce_without_effects(SessionEvent::Turn(TurnEvent::Intermediate {
        turn_id: TEST_TURN_ID,
        message: Message::assistant("saved response"),
        attempt_id: None,
    }));
    call(&mut live, TEST_TURN_ID, 2);
    live.reduce_without_effects(SessionEvent::Turn(TurnEvent::Failed {
        turn_id: TEST_TURN_ID,
        error: "unsaved dispatch".into(),
    }));
    let mut restored = App::new();
    restored.restore(vec![
        TranscriptItem::Ensemble(Box::new(EnsembleRecord::Started {
            start: ensemble.clone(),
        })),
        TranscriptItem::Message(Message::assistant("saved response")),
        TranscriptItem::Error {
            error: "unsaved dispatch".into(),
        },
    ]);
    for (app, expected) in [(&mut live, 3), (&mut restored, 2)] {
        app.reduce_without_effects(SessionEvent::Ensemble(EnsembleEvent::Started {
            turn_id: TurnId::new(9),
            start: Box::new(ensemble.clone()),
            resumed: true,
        }));
        call(app, TurnId::new(9), 1);
        assert_eq!(active_header(app), Some(assistant(1, expected)));
    }
}

#[test]
fn editing_away_a_resumed_ensemble_call_reconciles_the_retained_turns_call_ledger() {
    let ensemble = editable_ensemble_start("retained-ensemble", EnsembleWorkflow::Review, "review");
    let mut app = App::new();
    app.restore(vec![
        TranscriptItem::Ensemble(Box::new(EnsembleRecord::Started {
            start: ensemble.clone(),
        })),
        TranscriptItem::Message(Message::assistant("retained call")),
        TranscriptItem::Message(Message::user("editable prompt")),
        TranscriptItem::Message(Message::assistant("removed call")),
    ]);
    app.reduce_without_effects(SessionEvent::Ensemble(EnsembleEvent::Started {
        turn_id: TurnId::new(9),
        start: Box::new(ensemble.clone()),
        resumed: true,
    }));
    call(&mut app, TurnId::new(9), 1);
    complete(&mut app, 9, "removed ensemble continuation");
    assert_eq!(labels(&app).last().unwrap(), "#(1 - 2)");
    app.select_for_test(cursor(2, 0));
    ctrl_e(&mut app);
    app.set_input_for_test("replacement", 11);
    assert!(matches!(
        app.handle_event(ctrl_enter()),
        Some(UiAction::Session(zevria_session_api::SessionCommand::Turn(
            zevria_session_api::TurnCommand::EditTranscript(_)
        )))
    ));
    start(&mut app, 10, "replacement");
    call(&mut app, TurnId::new(10), 1);
    complete(&mut app, 10, "new call");
    assert_eq!(labels(&app), ["#1", "#(1 - 1)", "#2", "#(2 - 1)"]);
    app.reduce_without_effects(SessionEvent::Ensemble(EnsembleEvent::Started {
        turn_id: TurnId::new(11),
        start: Box::new(ensemble),
        resumed: true,
    }));
    call(&mut app, TurnId::new(11), 1);
    assert_eq!(
        active_header(&mut app),
        Some(assistant(1, 2)),
        "removed continuation cannot leak call 3"
    );
}

#[test]
fn missing_authoritative_call_metadata_leaves_assistant_unnumbered() {
    let mut app = App::new();
    start(&mut app, 9, "prompt");
    complete(&mut app, 9, "answer without a marker");
    let text = rendered_text(&mut app, 100, 20);
    assert!(text.contains("› You · #1"));
    assert!(text.contains("● Assistant"));
    assert!(!text.contains("#("));
    assert_eq!(
        role_label_text(&app.view_cache().entries()[1].lines[0]),
        "● Assistant"
    );
    app.observe_clock(Instant::now() + Duration::from_secs(65));
    rendered_text(&mut app, 100, 20);
    assert_eq!(
        role_label_text(&app.view_cache().entries()[1].lines[0]),
        "● Assistant"
    );
}

#[test]
fn clock_suffix_is_atomic_and_cached_titles_follow_reused_ordinals() {
    let mut conversation = ConversationState::default();
    let mut cache = ConversationCache::default();
    let now = Instant::now();
    let folds = crate::app::FoldState::default();
    cache.observe_header_timings(&conversation, now);
    for (hour, clock) in [(9, "09:05"), (13, "13:05")] {
        conversation.set_header_time_for_test(hour, 5, 59);
        let turn = conversation.allocate_live_turn();
        conversation.push_user_turn(Message::user("body"), turn);
        cache.observe_header_timings(&conversation, now);
        for width in 10..=18 {
            cache.refresh(conversation.history(), None, width, false, &folds);
            let entry = &cache.entries()[0];
            let expected = if width == 18 {
                format!("› You · #1 · {clock}")
            } else {
                "› You · #1".into()
            };
            assert_eq!(role_label_text(&entry.lines[0]), expected);
            assert_eq!(entry.items[0].1.start(), 1);
        }
        let call = conversation.allocate_call(turn);
        conversation.start_header(call, now);
        cache.observe_header_timings(&conversation, now);
        // Same pane, number, width, body and elapsed seconds, but a new branch.
        cache.refresh_streaming(None, Some(call), 40, crate::app::EntryFolds::none());
        let (lines, height) = cache.streaming().unwrap();
        assert_eq!(height, 1);
        assert_eq!(
            role_label_text(&lines[0]),
            format!("● Assistant · #(1 - 1) · {clock} · 0s")
        );
        conversation.commit_edit(0, None);
    }
}

#[test]
fn pending_geometry_and_identical_stream_content_cache_include_header_identity() {
    let mut cache = ConversationCache::default();
    for width in [1, 2, 8, 20, 40] {
        cache.refresh_streaming(
            None,
            Some(assistant(123456, 987654)),
            width,
            crate::app::EntryFolds::none(),
        );
        let (lines, height) = cache.streaming().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(
            role_label_text(&lines[0]),
            crate::text::truncate_display_width(
                "● Assistant · #(123456 - 987654)",
                usize::from(width)
            )
        );
        assert_eq!(height, crate::layout::prepare::wrapped_height(lines, width));
        for row in 0..height {
            assert_eq!(cache.semantic_anchor(row), None);
        }
    }
    let message = assistant_message(vec![
        AssistantContent::text("same"),
        AssistantContent::text("other block"),
    ]);
    cache.refresh_streaming(
        Some(&message),
        Some(assistant(1, 1)),
        40,
        crate::app::EntryFolds::none(),
    );
    let rebuilt = cache.block_rebuilds;
    cache.refresh_streaming(
        Some(&message),
        Some(assistant(1, 1)),
        40,
        crate::app::EntryFolds::none(),
    );
    assert_eq!(cache.block_rebuilds, rebuilt);
    cache.refresh_streaming(
        Some(&message),
        Some(assistant(1, 2)),
        40,
        crate::app::EntryFolds::none(),
    );
    assert_eq!(
        cache.block_rebuilds,
        rebuilt + 1,
        "only the role-header block changes"
    );
    assert_eq!(
        line_text(&cache.streaming().unwrap().0[0]),
        "● Assistant · #(1 - 2)"
    );
    cache.refresh_streaming(None, None, 40, crate::app::EntryFolds::none());
    assert!(cache.streaming().is_none());

    let mut app = App::new();
    start(&mut app, 1, "prompt");
    call(&mut app, TEST_TURN_ID, 1);
    for width in [1, 2, 8, 20, 40] {
        let buffer = rendered_buffer(&mut app, width, 15);
        assert_eq!(buffer.area.width, width);
        assert!(app.view_follow());
    }
}
