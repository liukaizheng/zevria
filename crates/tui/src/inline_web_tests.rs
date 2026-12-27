use super::*;
use zevria_session_api::SessionStreamState;
use zevria_session_api::TurnEvent;

#[path = "inline_web_interaction_tests.rs"]
mod interaction;
use crate::app::ConversationState;
use zevria_content::AssistantPartIdentity;
use zevria_content::AssistantPresentationContent;
use zevria_content::AssistantPresentationPart;
use zevria_content::AssistantSourceAddress;
use zevria_content::AssistantStreamSnapshot;
use zevria_content::HostedActivity;
use zevria_content::HostedActivityStatus as Status;
use zevria_content::ResponseAttempt;
use zevria_content::ResponseAttemptOutcome as Outcome;
use zevria_content::response::DisplayProjectionBinding as Binding;
use zevria_content::response::DisplayProjectionKind as Kind;
use zevria_content::response::ResponseDisplay;

fn part(
    output: u64,
    identity: AssistantPartIdentity,
    content: AssistantPresentationContent,
) -> AssistantPresentationPart {
    AssistantPresentationPart {
        source: AssistantSourceAddress {
            output_index: output,
            part: identity,
            item_id: Some(format!("item-{output}")),
        },
        content,
    }
}
fn reasoning(output: u64, text: &str) -> AssistantPresentationPart {
    part(
        output,
        AssistantPartIdentity::Summary(0),
        AssistantPresentationContent::Reasoning { text: text.into() },
    )
}
fn action(output: u64, action: Option<serde_json::Value>) -> HostedActivity {
    HostedActivity {
        kind: zevria_content::HostedActivityKind::WebSearch,
        item_id: Some(format!("web-{output}")),
        output_index: output,
        status: Status::Searching,
        action,
    }
}
fn ordered_attempt() -> ResponseAttempt {
    let mut attempt = ResponseAttempt::new(ModelProfileRef::new("provider", "model"));
    attempt.presentation = vec![
        reasoning(0, "first thought"),
        reasoning(2, "second thought"),
        part(
            4,
            AssistantPartIdentity::Content(0),
            AssistantPresentationContent::answer("cited answer [source](https://example.com)"),
        ),
    ];
    attempt.hosted_activity = vec![
        action(1, Some(json!({"type":"search","query":"readable query"}))),
        action(
            3,
            Some(json!({"type":"open_page","url":"https://example.com/full/path"})),
        ),
    ];
    attempt.touch();
    attempt
}
fn visible(conversation: &ConversationState) -> Vec<String> {
    conversation
        .history()
        .iter()
        .filter_map(|entry| match entry {
            HistoryEntry::Conversation(entry) => Some(
                entry
                    .blocks
                    .iter()
                    .filter(|block| block.visible(false))
                    .map(|block| block.primary_copy()),
            ),
            _ => None,
        })
        .flatten()
        .collect()
}
fn publish(app: &mut App, attempt: ResponseAttempt) {
    apply_turn_event(
        app,
        SessionStreamState::new(
            TEST_TURN_ID,
            AssistantStreamSnapshot {
                message: Some(Message::assistant("must not duplicate the generic tail")),
                attempt: Some(attempt),
            },
        ),
    );
}

#[test]
fn hosted_header_stays_live_while_its_native_command_executes() {
    let mut app = App::new();
    app.conversation.set_header_time_for_test(9, 5, 0);
    let now = Instant::now();
    for event in [
        SessionEvent::Turn(TurnEvent::Started {
            turn_id: TEST_TURN_ID,
            message: Message::user("search then run"),
            mode: SessionMode::Build,
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TEST_TURN_ID,
            call: 1,
        }),
    ] {
        assert!(app.reduce_at(event, now).is_empty());
    }
    let mut attempt = ordered_attempt();
    attempt.presentation.push(part(
        5,
        AssistantPartIdentity::Tool,
        AssistantPresentationContent::NativeTool {
            call_id: "slow".into(),
        },
    ));
    attempt.close(Outcome::Completed);
    assert!(
        app.apply_stream_at(
            SessionStreamState::new(
                TEST_TURN_ID,
                AssistantStreamSnapshot {
                    message: None,
                    attempt: Some(attempt.clone())
                }
            ),
            now + Duration::from_secs(1)
        )
        .is_empty()
    );
    assert!(
        app.reduce_at(
            SessionEvent::Turn(TurnEvent::Intermediate {
                turn_id: TEST_TURN_ID,
                attempt_id: Some(attempt.id.clone()),
                message: assistant_message(vec![tool_call(
                    "slow",
                    None,
                    "command",
                    json!({"command":"slow command"})
                )]),
            }),
            now + Duration::from_secs(2)
        )
        .is_empty()
    );
    rendered_text(&mut app, 120, 40);
    let rebuilt = app.view_cache().block_rebuilds;
    for seconds in [12, 61] {
        app.observe_clock(now + Duration::from_secs(seconds));
        let text = rendered_text(&mut app, 120, 40);
        assert_eq!(text.matches("● Assistant").count(), 1);
        assert!(text.contains(&format!(
            "● Assistant · #(1 - 1) · 09:05 · {}",
            crate::text::format_elapsed(Duration::from_secs(seconds))
        )));
        assert!(text.contains("slow command ◌"));
        assert!(!app.render_parts().pending_header);
        assert_eq!(app.view_cache().block_rebuilds, rebuilt);
    }
    assert!(
        app.reduce_at(
            SessionEvent::Turn(TurnEvent::ToolResults {
                turn_id: TEST_TURN_ID,
                message: Message::tool_result(
                    zevria_foundation::message::CallId::from_wire("slow"),
                    zevria_foundation::message::ToolName::new("command")
                        .expect("nonempty tool name"),
                    "done"
                ),
                metadata: vec![file_metadata(
                    "slow",
                    None,
                    "command",
                    ToolCallOutcome::Success,
                    Vec::new()
                )],
            }),
            now + Duration::from_secs(70)
        )
        .is_empty()
    );
    attempt.touch();
    assert!(
        app.reduce_at(
            SessionEvent::Turn(TurnEvent::ResponseAttemptUpdated {
                turn_id: TEST_TURN_ID,
                attempt: Box::new(attempt)
            }),
            now + Duration::from_secs(90)
        )
        .is_empty()
    );
    app.observe_clock(now + Duration::from_secs(100));
    let text = rendered_text(&mut app, 120, 40);
    assert_eq!(text.matches("● Assistant").count(), 1);
    assert!(text.contains("● Assistant · #(1 - 1) · 09:05 · 1m 10s"));
    assert!(text.contains("slow command ✓"));
}

#[test]
fn native_web_content_replaces_pending_header_and_keeps_its_call_on_revisions() {
    let mut app = App::new();
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Started {
        turn_id: TEST_TURN_ID,
        message: Message::user("search"),
        mode: SessionMode::Build,
        file_selections: Default::default(),
        references: Vec::new(),
    }));
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::ModelCallStarted {
        turn_id: TEST_TURN_ID,
        call: 1,
    }));
    assert!(app.render_parts().pending_header);
    let mut attempt = ordered_attempt();
    attempt.presentation.clear(); // Web activity alone owns the current header.
    publish(&mut app, attempt.clone());
    assert!(!app.render_parts().pending_header);
    assert_eq!(
        rendered_text(&mut app, 120, 40)
            .matches("● Assistant · #(1 - 1)")
            .count(),
        1
    );
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Intermediate {
        turn_id: TEST_TURN_ID,
        message: Message::assistant("canonical"),
        attempt_id: Some(attempt.id.clone()),
    }));
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::ModelCallStarted {
        turn_id: TEST_TURN_ID,
        call: 2,
    }));
    attempt.close(Outcome::Completed);
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::ResponseAttemptUpdated {
        turn_id: TEST_TURN_ID,
        attempt: Box::new(attempt),
    }));
    let text = rendered_text(&mut app, 120, 40);
    assert_eq!(
        text.matches("● Assistant · #(1 - 1)").count(),
        1,
        "old activity cannot be relabeled"
    );
    assert_eq!(text.matches("● Assistant · #(1 - 2)").count(), 1);
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Completed {
        turn_id: TEST_TURN_ID,
        message: Message::assistant("final"),
        attempt_id: None,
    }));
    assert_eq!(
        rendered_text(&mut app, 120, 40)
            .matches("● Assistant · #(1 - 2)")
            .count(),
        1
    );
}

#[test]
fn hosted_headers_keep_ticking_in_history_without_rebuilding_bodies_and_freeze_on_handoff() {
    for activity_only in [false, true] {
        for intermediate in [false, true] {
            let mut app = App::new();
            app.conversation.set_header_time_for_test(9, 5, 0);
            let now = Instant::now();
            for event in [
                SessionEvent::Turn(TurnEvent::Started {
                    turn_id: TEST_TURN_ID,
                    message: Message::user("search"),
                    mode: SessionMode::Build,
                    file_selections: Default::default(),
                    references: Vec::new(),
                }),
                SessionEvent::Turn(TurnEvent::ModelCallStarted {
                    turn_id: TEST_TURN_ID,
                    call: 1,
                }),
            ] {
                assert!(app.reduce_at(event, now).is_empty());
            }
            let mut attempt = ordered_attempt();
            if activity_only {
                attempt.presentation.clear();
            }
            assert!(
                app.apply_stream_at(
                    SessionStreamState::new(
                        TEST_TURN_ID,
                        AssistantStreamSnapshot {
                            message: None,
                            attempt: Some(attempt.clone())
                        }
                    ),
                    now + Duration::from_secs(1)
                )
                .is_empty()
            );
            rendered_text(&mut app, 120, 40);
            let bodies = app.view_cache().entries()[1].lines[1..].to_vec();
            let rebuilds = app.view_cache().block_rebuilds;
            for seconds in [9, 10, 59, 60, 65] {
                app.observe_clock(now + Duration::from_secs(seconds));
                let text = rendered_text(&mut app, 120, 40);
                assert_eq!(text.matches("● Assistant").count(), 1);
                assert!(text.contains(&format!(
                    "● Assistant · #(1 - 1) · 09:05 · {}",
                    crate::text::format_elapsed(Duration::from_secs(seconds))
                )));
                assert!(!app.render_parts().pending_header);
                assert!(app.view_cache().streaming().is_none());
                assert_eq!(app.view_cache().entries()[1].lines[1..], bodies);
                assert_eq!(app.view_cache().block_rebuilds, rebuilds);
            }
            if intermediate {
                assert!(
                    app.reduce_at(
                        SessionEvent::Turn(TurnEvent::Intermediate {
                            turn_id: TEST_TURN_ID,
                            message: Message::assistant("canonical"),
                            attempt_id: Some(attempt.id.clone()),
                        }),
                        now + Duration::from_secs(70)
                    )
                    .is_empty()
                );
            }
            assert!(
                app.reduce_at(
                    SessionEvent::Turn(TurnEvent::ModelCallStarted {
                        turn_id: TEST_TURN_ID,
                        call: 2
                    }),
                    now + Duration::from_secs(80)
                )
                .is_empty()
            );
            attempt.close(Outcome::Completed);
            assert!(
                app.reduce_at(
                    SessionEvent::Turn(TurnEvent::ResponseAttemptUpdated {
                        turn_id: TEST_TURN_ID,
                        attempt: Box::new(attempt)
                    }),
                    now + Duration::from_secs(82)
                )
                .is_empty()
            );
            let text = rendered_text(&mut app, 120, 40);
            let frozen = if intermediate { "1m 10s" } else { "1m 20s" };
            assert!(text.contains(&format!("● Assistant · #(1 - 1) · 09:05 · {frozen}")));
            assert!(text.contains("● Assistant · #(1 - 2) · 09:05 · 2s"));
            assert!(
                app.reduce_at(
                    SessionEvent::Turn(TurnEvent::Completed {
                        turn_id: TEST_TURN_ID,
                        message: Message::assistant("final"),
                        attempt_id: None,
                    }),
                    now + Duration::from_secs(85)
                )
                .is_empty()
            );
            app.observe_clock(now + Duration::from_secs(200));
            let text = rendered_text(&mut app, 120, 40);
            assert_eq!(text.matches("● Assistant").count(), 2);
            assert!(text.contains(&format!("● Assistant · #(1 - 1) · 09:05 · {frozen}")));
            assert!(text.contains("● Assistant · #(1 - 2) · 09:05 · 5s"));
        }
    }
}

#[test]
fn every_accepted_terminal_freezes_retained_hosted_output_and_stale_terminals_do_not() {
    for terminal in 0..5 {
        let mut app = App::new();
        app.conversation.set_header_time_for_test(9, 5, 0);
        let now = Instant::now();
        for event in [
            SessionEvent::Turn(TurnEvent::Started {
                turn_id: TEST_TURN_ID,
                message: Message::user("search"),
                mode: SessionMode::Build,
                file_selections: Default::default(),
                references: Vec::new(),
            }),
            SessionEvent::Turn(TurnEvent::ModelCallStarted {
                turn_id: TEST_TURN_ID,
                call: 1,
            }),
        ] {
            assert!(app.reduce_at(event, now).is_empty());
        }
        let header = app.render_parts().assistant_header.unwrap();
        let attempt = ordered_attempt();
        assert!(
            app.apply_stream_at(
                SessionStreamState::new(
                    TEST_TURN_ID,
                    AssistantStreamSnapshot {
                        message: None,
                        attempt: Some(attempt.clone())
                    }
                ),
                now + Duration::from_secs(2)
            )
            .is_empty()
        );
        assert!(
            app.reduce_at(
                SessionEvent::Turn(TurnEvent::Failed {
                    turn_id: TurnId::new(99),
                    error: "stale failure".into()
                }),
                now + Duration::from_secs(4)
            )
            .is_empty()
        );
        app.observe_clock(now + Duration::from_secs(6));
        assert!(rendered_text(&mut app, 120, 40).contains("● Assistant · #(1 - 1) · 09:05 · 6s"));
        let event = match terminal {
            0 => SessionEvent::Turn(TurnEvent::Completed {
                turn_id: TEST_TURN_ID,
                message: Message::assistant("canonical"),
                attempt_id: Some(attempt.id),
            }),
            1 => SessionEvent::Turn(TurnEvent::Recovered {
                turn_id: TEST_TURN_ID,
            }),
            2 => SessionEvent::Turn(TurnEvent::Failed {
                turn_id: TEST_TURN_ID,
                error: "failed".into(),
            }),
            3 => SessionEvent::Turn(TurnEvent::Rejected {
                turn_id: TEST_TURN_ID,
                error: "rejected".into(),
            }),
            _ => SessionEvent::Turn(TurnEvent::Cancelled {
                turn_id: TEST_TURN_ID,
            }),
        };
        assert!(
            app.reduce_at(event, now + Duration::from_secs(7))
                .is_empty()
        );
        rendered_text(&mut app, 120, 40);
        let cached = app.view_cache().entries()[1].lines.clone();
        let rebuilt = app.view_cache().block_rebuilds;
        app.observe_clock(now + Duration::from_secs(100));
        let text = rendered_text(&mut app, 120, 40);
        assert_eq!(text.matches("● Assistant").count(), 1);
        assert!(text.contains("● Assistant · #(1 - 1) · 09:05 · 7s"));
        assert_eq!(
            app.render_parts().header_timings.elapsed(header),
            Some(Duration::from_secs(7))
        );
        assert_eq!(app.view_cache().entries()[1].lines, cached);
        assert_eq!(app.view_cache().block_rebuilds, rebuilt);
        assert!(app.view_cache().streaming().is_none());
    }
}

#[test]
fn restore_numbers_each_committed_response_once_and_keeps_incomplete_rows_headerless() {
    for provider in [false, true] {
        let mut abandoned = ordered_attempt();
        abandoned.close(Outcome::Interrupted);
        let response = if provider {
            TranscriptItem::provider_message(ProviderReplay::openai_responses(
                abandoned.profile.clone(),
                vec![json!({
                    "type":"message", "id":"answer", "role":"assistant", "status":"completed",
                    "content":[{"type":"output_text", "text":"canonical answer", "annotations":[]}]
                })],
            ))
            .unwrap()
        } else {
            TranscriptItem::Message(Message::assistant("canonical answer"))
        };
        let mut restored = App::new();
        restored.restore(vec![
            TranscriptItem::Message(Message::user("prompt")),
            TranscriptItem::IncompleteResponse(Box::new(
                zevria_transcript::IncompleteResponse::from_attempt(&abandoned)
                    .unwrap()
                    .unwrap(),
            )),
            response,
            TranscriptItem::Message(Message::assistant("next response")),
        ]);
        let labels = restored
            .history()
            .iter()
            .filter_map(|entry| match entry {
                HistoryEntry::Conversation(entry) => {
                    Some(entry.header.map(|header| header.to_string()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                Some("#1".into()),
                None,
                Some("#(1 - 1)".into()),
                Some("#(1 - 2)".into())
            ]
        );
        assert!(!rendered_text(&mut restored, 120, 50).contains("#(1 - 3)"));
    }
}

#[test]
fn unknown_actions_split_and_refresh_only_changed_layouts() {
    let mut attempt = ordered_attempt();
    attempt.hosted_activity = vec![action(1, None), action(2, None)];
    attempt
        .presentation
        .retain(|part| part.source.output_index != 2);
    let mut app = App::new();
    publish(&mut app, attempt.clone());
    let initial = rendered_text(&mut app, 80, 24);
    assert!(initial.contains("Web actions · 2"));
    assert!(!initial.contains("Provider web activity"));
    assert!(!initial.contains("provider/model"));
    assert!(app.streaming().is_none());
    let rebuilds = app.view_cache().block_rebuilds;
    app.select_for_test(cursor(0, 1));
    rendered_text(&mut app, 80, 24);
    let selected_rebuilds = app.view_cache().block_rebuilds;
    assert!(selected_rebuilds >= rebuilds);
    let full = format!("日本語 {}", "copy all these query words ".repeat(20));
    attempt.hosted_activity[0].action = Some(json!({"type":"search","query":full}));
    attempt.hosted_activity[0].status = Status::Completed;
    attempt.touch();
    publish(&mut app, attempt.clone());
    rendered_text(&mut app, 80, 24);
    assert_eq!(
        app.view_cache().block_rebuilds - selected_rebuilds,
        2,
        "unchanged reasoning and answer layouts remain cached"
    );
    assert_eq!(
        app.handle_event(key(KeyCode::Char('y'))),
        Some(UiAction::Copy {
            text: format!("Web search: {full} ✓")
        })
    );
    let text = rendered_text(&mut app, 24, 60);
    assert!(!text.contains("Provider web activity"));
    assert!(!text.contains("must not duplicate"));
    let mut stale = attempt.clone();
    stale.revision -= 1;
    stale.hosted_activity[0].action = None;
    publish(&mut app, stale);
    assert!(
        visible(app.conversation_projection_mut())
            .iter()
            .any(|text| text.contains(&full))
    );
}

#[test]
fn web_action_icons_follow_terminal_evidence_instead_of_attempt_outcome() {
    for (status, confirmed, outcome, glyph) in [
        (Status::InProgress, None, Outcome::InProgress, "◌"),
        (Status::Searching, None, Outcome::InProgress, "◌"),
        (
            Status::Completed,
            Some(Status::Completed),
            Outcome::Failed,
            "✓",
        ),
        (
            Status::Failed,
            Some(Status::Failed),
            Outcome::Completed,
            "✗",
        ),
        (
            Status::Interrupted,
            Some(Status::Interrupted),
            Outcome::Interrupted,
            "◼",
        ),
        (Status::Completed, None, Outcome::Completed, "✓"),
        (Status::Searching, None, Outcome::Interrupted, "•"),
    ] {
        let mut attempt = ResponseAttempt::new(ModelProfileRef::new("provider", "model"));
        let mut action = action(
            0,
            Some(json!({"type": "search", "query": "readable query"})),
        );
        action.status = status;
        if let Some(confirmed) = confirmed {
            action.status = confirmed;
        }
        attempt.close(outcome);
        let activity =
            crate::presentation::WebActivityPresentation::from_actions(&attempt, &[&action]);
        assert_eq!(
            activity.copy_text(),
            format!("Web search: readable query {glyph}")
        );
    }
}

#[test]
fn metadata_free_acp_hosted_search_uses_the_shared_status_icons() {
    for (status, glyph) in [
        ("pending", "○"),
        ("in_progress", "◌"),
        ("running", "◌"),
        ("completed", "✓"),
        ("finished", "✓"),
        ("failed", "✗"),
        ("error", "✗"),
        ("denied", "⊘"),
        ("interrupted", "◼"),
        ("cancelled", "◼"),
        ("unknown", "?"),
    ] {
        let tool = crate::presentation::AcpToolPresentation {
            metadata: None,
            id: "hosted-search:test:0".into(),
            title: "Search".into(),
            kind: "search".into(),
            status: status.into(),
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: Some(json!({
                "origin": "provider_hosted_web_search",
                "action": {"type": "search", "query": "readable query"},
            })),
            raw_output: None,
        };
        assert_eq!(
            tool.input_text(),
            format!("Web search: readable query {glyph}")
        );
    }
}

#[test]
fn terminal_unknown_groups_retain_mixed_evidence_and_one_incomplete_marker() {
    let mut attempt = ordered_attempt();
    attempt.presentation.clear();
    attempt.hosted_activity = vec![action(0, None), action(1, None), action(2, None)];
    attempt.hosted_activity[0].status = Status::Completed;
    attempt.hosted_activity[1].status = Status::Failed;
    attempt.close(Outcome::Interrupted);
    let mut conversation = ConversationState::default();
    conversation.update_response_attempt(attempt.clone());
    conversation.update_response_attempt(attempt);
    let rows = visible(&conversation);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], "Web actions · 3 · 1 ✓ · 1 ✗ · 1 •");
    assert_eq!(rows[1], "Incomplete response · interrupted");
}

#[test]
fn live_committed_and_restored_responses_have_identical_order_without_sidecars() {
    let replay = ProviderReplay::openai_responses(
        ModelProfileRef::new("provider", "model"),
        vec![
            json!({"type":"reasoning", "id":"item-0", "summary":[{"type":"summary_text", "text":"first thought"}]}),
            json!({"type":"web_search_call", "id":"web-1", "status":"completed", "action":{"type":"search", "query":"readable query"}}),
            json!({"type":"reasoning", "id":"item-2", "summary":[{"type":"summary_text", "text":"second thought"}]}),
            json!({"type":"web_search_call", "id":"web-3", "status":"completed", "action":{"type":"open_page", "url":"https://example.com/full/path"}}),
            json!({"type":"message", "id":"item-4", "role":"assistant", "status":"completed", "content":[{"type":"output_text", "text":"cited answer [source](https://example.com)", "annotations":[]}]}),
        ],
    );
    let mut attempt = ordered_attempt();
    let (presentation, hosted) = zevria_content::response::responses_native_display(&replay.items);
    attempt.complete_with(presentation, hosted);
    let record = TranscriptItem::provider_message(replay).unwrap();
    let mut app = App::new();
    publish(&mut app, attempt.clone());
    let before = visible(app.conversation_projection_mut());
    apply_turn_event(
        &mut app,
        SessionEvent::Turn(TurnEvent::Completed {
            turn_id: TEST_TURN_ID,
            message: record.message().unwrap().clone(),
            attempt_id: Some(attempt.id),
        }),
    );
    assert_eq!(visible(app.conversation_projection_mut()), before);
    let mut restored = App::new();
    restored.restore(vec![record]);
    assert_eq!(visible(restored.conversation_projection_mut()), before);
    let rendered = rendered_text(&mut restored, 80, 30);
    assert!(rendered.contains("• first thought"));
    assert!(rendered.contains("• second thought"));
    assert!(!rendered.contains("reasoning"));
    assert_eq!(rendered.matches("cited answer").count(), 1);
}

#[test]
fn summary_items_keep_markers_across_committed_and_streamed_messages() {
    let message = |text: &str| {
        Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
            AssistantContent::Reasoning(zevria_content::reasoning::summaries(vec![text.into()])),
        ]))
    };
    let mut app = App::new();
    app.seed_history_entry(history_message(message("one")));
    app.seed_history_entry(history_message(message("two")));
    apply_turn_event(
        &mut app,
        SessionStreamState::new(TEST_TURN_ID, (message("three")).into()),
    );
    let rendered = rendered_text(&mut app, 80, 20);
    for item in ["• one", "• two", "• three"] {
        assert_eq!(rendered.matches(item).count(), 1);
    }
    assert!(!rendered.contains("reasoning"));
    for content in [
        vec![ReasoningContent::Summary("   \n\t".into())],
        vec![ReasoningContent::Encrypted("opaque".into())],
        vec![],
    ] {
        let reasoning = zevria_content::reasoning::from_blocks(None, content);
        assert!(
            HistoryEntry::from_message(
                Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
                    AssistantContent::Reasoning(reasoning)
                ])),
                ToolCallStatus::Finished
            )
            .is_none()
        );
    }
}

fn metadata(attempt: ResponseAttempt) -> ResponseDisplay {
    let mut bindings = Vec::new();
    for kind in [Kind::Message, Kind::Thought] {
        let parts = attempt
            .presentation
            .iter()
            .filter(|part| {
                matches!(
                    (&part.content, kind),
                    (AssistantPresentationContent::Answer { .. }, Kind::Message)
                        | (
                            AssistantPresentationContent::Reasoning { .. },
                            Kind::Thought
                        )
                )
            })
            .collect::<Vec<_>>();
        let text = parts
            .iter()
            .map(|part| match &part.content {
                AssistantPresentationContent::Answer { text, .. }
                | AssistantPresentationContent::Reasoning { text } => text.as_str(),
                _ => unreachable!(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        bindings.push(Binding::Text {
            kind,
            message_id: format!("{kind:?}"),
            start: 0,
            end: text.len(),
            sources: parts.into_iter().map(|part| part.source.clone()).collect(),
        });
    }
    bindings.extend(attempt.hosted_activity.iter().map(|action| Binding::Tool {
        tool_call_id: action.client_id(&attempt.id),
        output_index: action.output_index,
        native: false,
    }));
    ResponseDisplay {
        version: 2,
        attempt,
        bindings,
    }
}
fn standard_events(attempt: &ResponseAttempt) -> Vec<AgentRunEvent> {
    let mut events = vec![AgentRunEvent::Thought {
        message_id: Some("Thought".into()),
        text: "first thought\nsecond thought".into(),
    }];
    events.extend(
        attempt
            .hosted_activity
            .iter()
            .map(|action| AgentRunEvent::ToolCall {
                id: action.client_id(&attempt.id),
                title: action.label(),
                kind: "search".into(),
                status: "in_progress".into(),
                content: vec![],
                locations: vec![],
                raw_input: Some(
                    json!({"origin":"provider_hosted_web_search", "action":action.action}),
                ),
                raw_output: None,
            }),
    );
    events.push(AgentRunEvent::AgentMessage {
        message_id: Some("Message".into()),
        text: "cited answer [source](https://example.com)".into(),
    });
    events
}

#[test]
fn delayed_acp_metadata_reorders_shared_ids_and_never_discards_unrelated_text() {
    let mut attempt = ordered_attempt();
    attempt.close(Outcome::Completed);
    let mut reducer = AgentTranscriptReducer::default();
    let mut conversation = ConversationState::default();
    for event in standard_events(&attempt) {
        reducer.apply_event(&mut conversation, event);
    }
    reducer.apply_event(
        &mut conversation,
        AgentRunEvent::AgentMessage {
            message_id: Some("unrelated".into()),
            text: "unrelated text stays".into(),
        },
    );
    let display = metadata(attempt.clone());
    display.validate().unwrap();
    reducer.apply_event(
        &mut conversation,
        AgentRunEvent::ResponseDisplay {
            display: Box::new(display.clone()),
        },
    );
    let rows = visible(&conversation);
    assert_eq!(
        rows,
        vec![
            "first thought",
            "Web search: readable query •",
            "second thought",
            "Open page: https://example.com/full/path •",
            "cited answer [source](https://example.com)",
            "unrelated text stays"
        ]
    );
    reducer.apply_event(
        &mut conversation,
        AgentRunEvent::ResponseDisplay {
            display: Box::new(display.clone()),
        },
    );
    assert_eq!(visible(&conversation), rows);
    reducer.reconcile_report(
        &mut conversation,
        "cited answer [source](https://example.com)\nunrelated text stays",
    );
    assert_eq!(
        visible(&conversation),
        rows,
        "terminal flattened reports must not replace indexed displays"
    );
    let mut stale = display;
    stale.attempt.revision = 0;
    stale.attempt.outcome = Outcome::Failed;
    reducer.apply_event(
        &mut conversation,
        AgentRunEvent::ResponseDisplay {
            display: Box::new(stale),
        },
    );
    assert_eq!(visible(&conversation), rows);
}

#[test]
fn invalid_or_delayed_bindings_fall_back_and_suffixes_outside_coverage_survive() {
    let attempt = ordered_attempt();
    let mut reducer = AgentTranscriptReducer::default();
    let mut conversation = ConversationState::default();
    let display = metadata(attempt.clone());
    reducer.apply_event(
        &mut conversation,
        AgentRunEvent::ResponseDisplay {
            display: Box::new(display.clone()),
        },
    );
    assert!(visible(&conversation).is_empty());
    for event in standard_events(&attempt) {
        reducer.apply_event(&mut conversation, event);
    }
    let before = visible(&conversation);
    assert_eq!(before.len(), 5);
    reducer.apply_event(
        &mut conversation,
        AgentRunEvent::AgentMessage {
            message_id: Some("Message".into()),
            text: " additional unrelated suffix".into(),
        },
    );
    assert!(
        visible(&conversation)
            .iter()
            .any(|text| text == " additional unrelated suffix")
    );
    let mut malformed = display;
    malformed.attempt.revision += 1;
    if let Binding::Text { end, .. } = &mut malformed.bindings[0] {
        *end += 1;
    }
    assert!(malformed.validate().is_err());
    let before = visible(&conversation);
    reducer.apply_event(
        &mut conversation,
        AgentRunEvent::ResponseDisplay {
            display: Box::new(malformed),
        },
    );
    assert_eq!(visible(&conversation), before);
}
