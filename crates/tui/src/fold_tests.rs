//! Folding stays in pane-local presentation, never in copy/edit/model content.

use super::selection_tests::{numbered_lines, plain_block};
use super::*;
use crate::app::{FoldKey, FoldState};
use crate::fold::TerminalFolds;
use crate::layout::ConversationCache;
use crate::presentation::{
    AcpToolPresentation, ConversationEntry, PresentationBlockId, PresentedTool,
};
use zevria_session_api::SessionStreamState;
use zevria_session_api::{SubtaskEvent, TurnEvent};

fn chord(app: &mut App, suffix: char) {
    chord_with_modifiers(app, suffix, KeyModifiers::NONE);
}

fn chord_with_modifiers(app: &mut App, suffix: char, modifiers: KeyModifiers) {
    assert_eq!(app.handle_event(key(KeyCode::Char('z'))), None);
    assert!(app.interaction().pending_z());
    assert_eq!(
        app.handle_event(modified_key(KeyCode::Char(suffix), modifiers)),
        None
    );
    assert!(!app.interaction().pending_z());
}

fn fold_messages(app: &mut App, indices: impl IntoIterator<Item = usize>) {
    for history_index in indices {
        app.select_message_for_test(cursor(history_index, 0));
        chord(app, 'c');
    }
    app.select_for_test(None);
}

fn select_scope(app: &mut App, scope: Option<SelectionScope>, selection: Option<Selection>) {
    match scope {
        None => app.select_for_test(None),
        Some(SelectionScope::Message) => app.select_message_for_test(selection),
        Some(SelectionScope::Block) => app.select_for_test(selection),
    }
}

fn fold_keys(app: &App) -> std::collections::HashSet<FoldKey> {
    let mut keys = std::collections::HashSet::new();
    for (history_index, entry) in app.history().iter().enumerate() {
        if let Some((start, end)) = app.folds().span_containing(history_index) {
            keys.insert(FoldKey::Span { start, end });
        }
        if message_folded(app, history_index) {
            keys.insert(FoldKey::Message { history_index });
        }
        for content_index in 0..entry.selectable_upper_bound() {
            if folded(app, history_index, content_index) {
                keys.insert(match entry {
                    HistoryEntry::Conversation(entry) => FoldKey::Block {
                        history_index,
                        id: entry.blocks[content_index].id,
                    },
                    _ => FoldKey::Item {
                        history_index,
                        content_index,
                    },
                });
            }
        }
    }
    keys
}

fn folded(app: &App, history: usize, content: usize) -> bool {
    match &app.history()[history] {
        HistoryEntry::Conversation(entry) => app
            .folds()
            .entry(history)
            .is_block_folded(entry.blocks[content].id),
        _ => app.folds().entry(history).is_item_folded(content),
    }
}

fn semantic_id(app: &App, history: usize, content: usize) -> PresentationBlockId {
    let HistoryEntry::Conversation(entry) = &app.history()[history] else {
        panic!("semantic entry")
    };
    entry.blocks[content].id
}

fn message_folded(app: &App, history: usize) -> bool {
    app.folds().entry(history).is_message_folded()
}

fn executing_edit() -> App {
    let mut app = App::new();
    apply_turn_event(
        &mut app,
        SessionEvent::Turn(TurnEvent::Intermediate {
            turn_id: TEST_TURN_ID,
            attempt_id: None,
            message: assistant_message(vec![tool_call(
                "edit",
                None,
                "edit",
                json!({"file_path":"src/main.rs"}),
            )]),
        }),
    );
    app
}

fn finish_edit(app: &mut App, output: &str) {
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::ToolResults {
        turn_id: TEST_TURN_ID,
        message: tool_result_message("edit", None, "edit", output),
        metadata: vec![
            file_metadata("edit", None, "edit", ToolCallOutcome::Error, Vec::new())
                .with_diagnostic(output),
        ],
    }));
}

fn start_span_turn(app: &mut App, id: u64, prompt: &str) {
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Started {
        turn_id: TurnId::new(id),
        message: Message::user(prompt),
        mode: SessionMode::Build,
        file_selections: Default::default(),
        references: Vec::new(),
    }));
}

fn span_call(app: &mut App, id: u64, call: usize, message: Message, complete: bool) {
    let turn_id = TurnId::new(id);
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::ModelCallStarted {
        turn_id,
        call,
    }));
    app.reduce_without_effects(if complete {
        SessionEvent::Turn(TurnEvent::Completed {
            turn_id,
            message,
            attempt_id: None,
        })
    } else {
        SessionEvent::Turn(TurnEvent::Intermediate {
            turn_id,
            message,
            attempt_id: None,
        })
    });
}

fn span_turn(app: &mut App, id: u64, calls: usize) {
    start_span_turn(app, id, &format!("turn {id} prompt\n{}", numbered_lines(6)));
    for call in 1..=calls {
        span_call(
            app,
            id,
            call,
            assistant_message(vec![
                AssistantContent::text(format!("call {id}-{call}\n\n{}", numbered_lines(6))),
                AssistantContent::text("second block"),
            ]),
            call == calls,
        );
    }
}

/// Long intermediate calls make manual scrolling possible, while short final
/// answers let the folded transcript fit in the pane.
fn scrolled_turns_with_short_finals(turns: u64, width: u16, height: u16) -> App {
    let mut app = App::new();
    for turn in 1..=turns {
        start_span_turn(
            &mut app,
            turn,
            &format!("turn {turn} prompt\n{}", numbered_lines(6)),
        );
        for call in 1..=2 {
            span_call(
                &mut app,
                turn,
                call,
                Message::assistant(format!(
                    "intermediate {turn}-{call}\n\n{}",
                    numbered_lines(60)
                )),
                false,
            );
        }
        span_call(
            &mut app,
            turn,
            3,
            Message::assistant(format!("final {turn}\n\nfinished {turn}")),
            true,
        );
    }
    rendered_buffer(&mut app, width, height);
    let intermediate = app.history().len() - 2;
    let top = app.view_cache().entries()[..intermediate]
        .iter()
        .map(|entry| entry.extent())
        .sum::<usize>()
        + app.view_cache().entries()[intermediate].items[0].1.start()
        + 5;
    assert!(app.view_scroll() > top);
    for _ in top..app.view_scroll() {
        app.handle_event(key(KeyCode::Char('k')));
    }
    rendered_buffer(&mut app, width, height);
    assert_eq!(app.view_scroll(), top);
    assert!(!app.view_follow());
    app
}

fn first_fold_frame(
    app: &mut App,
    suffix: char,
    width: u16,
    height: u16,
) -> ratatui::buffer::Buffer {
    assert_eq!(app.handle_event(key(KeyCode::Char('z'))), None);
    assert!(app.interaction().pending_z());
    rendered_buffer(app, width, height);
    let modifiers = if suffix.is_uppercase() {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    assert_eq!(
        app.handle_event(modified_key(KeyCode::Char(suffix), modifiers)),
        None
    );
    assert!(!app.interaction().pending_z());
    // This must be the very first render after the fold, not a cache-only check.
    rendered_buffer(app, width, height)
}

fn conversation_frame_text(buffer: &ratatui::buffer::Buffer) -> String {
    let content = conversation_content_area(buffer, false);
    (content.y..content.bottom())
        .map(|y| {
            (content.x..content.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn turn_folds_show_prompt_on_first_frame_when_content_fits() {
    for suffix in ['M', 'm'] {
        for (width, height) in [(40, 20), (80, 30), (120, 40)] {
            let mut app = scrolled_turns_with_short_finals(1, width, height);
            let first = conversation_frame_text(&first_fold_frame(&mut app, suffix, width, height));
            let summary = "▸ turn 1 prompt";
            assert!(laid_out_transcript_text(&app).contains(summary));
            assert!(
                first.contains(summary),
                "z{suffix} at {width}x{height}: {first}"
            );
            let viewport = app.render_parts().view.conversation_viewport().clone();
            assert_eq!(viewport.max_top(), 0, "the folded transcript fits");
            assert!(viewport.top() <= viewport.max_top());
            assert_eq!(viewport.top(), viewport.visible_range().start());
            assert!(!app.view_follow(), "clamping must not enable follow");
            let second = conversation_frame_text(&rendered_buffer(&mut app, width, height));
            assert_eq!(first, second, "another render must not repair missing rows");
        }
    }
}

#[test]
fn turn_folds_keep_overflowing_first_frame_consistent() {
    for suffix in ['M', 'm'] {
        for (width, height) in [(80, 8), (80, 17)] {
            let mut app = scrolled_turns_with_short_finals(2, width, height);
            let anchor = app.view_cache().semantic_anchor(app.view_scroll()).unwrap();
            let first = conversation_frame_text(&first_fold_frame(&mut app, suffix, width, height));
            let row = app.view_cache().anchor_row(anchor).unwrap();
            let viewport = app.render_parts().view.conversation_viewport().clone();
            assert!(
                viewport.max_top() > 0,
                "the folded transcript still overflows"
            );
            assert_eq!(
                row > viewport.max_top(),
                height == 17,
                "z{suffix} at {width}x{height}: row={row}, max_top={}",
                viewport.max_top()
            );
            assert_eq!(viewport.top(), row.min(viewport.max_top()));
            assert_eq!(viewport.top(), viewport.visible_range().start());
            assert!(!app.view_follow());
            assert!(
                !first.contains("turn 1 prompt"),
                "offscreen prompts need not be visible"
            );
            let second = conversation_frame_text(&rendered_buffer(&mut app, width, height));
            assert_eq!(first, second, "another render must not repair missing rows");
        }
    }
}

#[test]
fn z_m_shows_multi_turn_prompts_on_first_frame_and_keeps_latest_final_expanded() {
    for (width, height) in [(60, 32), (100, 40), (140, 50)] {
        let mut app = scrolled_turns_with_short_finals(2, width, height);
        let first = conversation_frame_text(&first_fold_frame(&mut app, 'M', width, height));
        let cached = laid_out_transcript_text(&app);
        for turn in 1..=2 {
            let header = format!("You · #{turn}");
            assert!(cached.contains(&header));
            assert!(first.contains(&header), "{width}x{height}: {first}");
        }
        assert_eq!(app.folds().span_containing(3), Some((1, 3)));
        assert!(app.folds().span_containing(7).is_none());
        assert!(first.contains("▸ final 1"));
        assert!(!first.contains("finished 1"));
        assert!(first.contains("final 2") && first.contains("finished 2"));
        assert!(!first.contains("▸ final 2"));
        let viewport = app.render_parts().view.conversation_viewport().clone();
        assert_eq!(viewport.max_top(), 0, "the folded transcript fits");
        assert!(viewport.top() <= viewport.max_top());
        assert_eq!(viewport.top(), viewport.visible_range().start());
        assert!(!app.view_follow());
        let second = conversation_frame_text(&rendered_buffer(&mut app, width, height));
        assert_eq!(first, second, "another render must not repair missing rows");
    }
}

#[test]
fn z_m_preserves_follow_and_selection_navigation_at_different_sizes() {
    for (width, height) in [(40, 12), (80, 24), (120, 40)] {
        let mut app = scrolled_turns_with_short_finals(2, width, height);
        app.handle_event(modified_key(KeyCode::Char('G'), KeyModifiers::SHIFT));
        rendered_buffer(&mut app, width, height);
        first_fold_frame(&mut app, 'M', width, height);
        assert!(app.view_follow());
        let viewport = app.render_parts().view.conversation_viewport().clone();
        assert_eq!(viewport.top(), viewport.max_top());

        app.handle_event(key(KeyCode::Char('k')));
        rendered_buffer(&mut app, width, height);
        assert!(!app.view_follow());
        app.handle_event(key(KeyCode::Char('j')));
        assert!(!app.view_follow(), "re-pinning waits for the next render");
        rendered_buffer(&mut app, width, height);
        assert!(app.view_follow());

        double_escape(&mut app);
        assert_eq!(app.selection(), cursor(7, 0));
        assert!(!app.view_follow());
        for (event, selected, visible) in [
            (key(KeyCode::Char('k')), cursor(5, 0), "▸ 2 notes"),
            (key(KeyCode::Char('k')), cursor(4, 0), "▸ turn 2 prompt"),
            (ctrl('u'), cursor(0, 0), "▸ turn 1 prompt"),
        ] {
            app.handle_event(event);
            assert_eq!(app.selection(), selected);
            assert_eq!(app.selection_scope(), Some(SelectionScope::Message));
            let frame = conversation_frame_text(&rendered_buffer(&mut app, width, height));
            assert!(frame.contains(visible), "{width}x{height}: {frame}");
            assert!(!app.view_follow());
        }
        app.handle_event(key(KeyCode::Esc));
        app.handle_event(modified_key(KeyCode::Char('G'), KeyModifiers::SHIFT));
        rendered_buffer(&mut app, width, height);
        assert!(app.view_follow());
        let viewport = app.render_parts().view.conversation_viewport().clone();
        assert_eq!(viewport.top(), viewport.max_top());
    }
}

#[test]
fn zm_keeps_prompt_rows_and_collapses_earlier_calls_leaving_the_last_expanded() {
    for inner_fold in [false, true] {
        let mut app = App::new();
        span_turn(&mut app, 1, 3);
        span_turn(&mut app, 2, 1);
        rendered_text(&mut app, 100, 35);
        let unfolded_rows = app.view_cache().entries()[1..=2]
            .iter()
            .map(|e| e.height)
            .sum::<usize>();
        if inner_fold {
            app.select_for_test(cursor(1, 0));
            chord(&mut app, 'c');
            app.select_for_test(None);
        }
        rendered_text(&mut app, 100, 35);
        let rows = app.view_cache().entries()[1..=2]
            .iter()
            .map(|e| e.height)
            .sum::<usize>();
        assert_eq!(rows < unfolded_rows, inner_fold);
        let rebuilt = app.view_cache().block_rebuilds;
        chord(&mut app, 'm');
        let text = rendered_text(&mut app, 100, 50);
        assert_eq!(text.matches("▸ 4 notes").count(), 1, "{text}");
        assert!(text.contains("Assistant · #(1 - 3)"));
        assert!(text.contains("Assistant · #(2 - 1)"));
        for turn in [1, 2] {
            assert!(text.contains(&format!("You · #{turn}")));
            assert!(text.contains(&format!("turn {turn} prompt")));
        }
        for hidden in ["#(1 - 1)", "#(1 - 2)"] {
            assert!(!text.contains(hidden), "{hidden}");
        }
        for index in [0, 4] {
            assert!(message_folded(&app, index));
            assert_eq!(app.folds().span_containing(index), None);
        }
        let entries = app.view_cache().entries();
        assert!(entries[0].height > 1);
        assert_eq!(entries[1].height, 1);
        assert!(
            entries[1]
                .items
                .iter()
                .all(|(_, rows)| *rows == RowRange::new(0, 1))
        );
        let hidden = &entries[2];
        assert_eq!(hidden.height, 0);
        assert_eq!(hidden.extent(), 0);
        assert!(hidden.lines.is_empty() && hidden.items.is_empty());
        assert!(hidden.selection.is_none());
        assert_eq!(
            app.view_cache().block_rebuilds,
            rebuilt,
            "covered blocks are reused"
        );
        let rebuilds = app.view_cache().rebuilds;
        let text = laid_out_transcript_text(&app);
        chord(&mut app, 'm');
        rendered_text(&mut app, 100, 35);
        assert_eq!(laid_out_transcript_text(&app), text);
        assert_eq!(
            app.view_cache().rebuilds,
            rebuilds,
            "summaries are cached too"
        );
        chord(&mut app, 'R');
        rendered_text(&mut app, 100, 35);
        assert!(laid_out_transcript_text(&app).contains("You · #1"));
        if !inner_fold {
            assert_eq!(
                app.view_cache().block_rebuilds,
                rebuilt,
                "expansion reuses covered layouts"
            );
        }
    }
}

#[test]
fn both_turn_chords_fold_latest_thoughts_but_not_the_answer_or_later_output() {
    fn response() -> Message {
        let thought = |opening: &str, detail: &str| {
            AssistantContent::Reasoning(zevria_content::reasoning::from_blocks(
                None,
                vec![ReasoningContent::Summary(format!("{opening}\n\n{detail}"))],
            ))
        };
        assistant_message(vec![
            thought("Checked the logs", "First thought detail"),
            thought("Checked the tests", "Second thought detail"),
            AssistantContent::text("Final answer\n\nFull answer detail"),
        ])
    }

    for suffix in ['m', 'M'] {
        for scope in [
            None,
            Some(SelectionScope::Message),
            Some(SelectionScope::Block),
        ] {
            let mut app = App::new();
            span_turn(&mut app, 1, 1);
            start_span_turn(&mut app, 2, "Latest prompt");
            span_call(&mut app, 2, 1, response(), true);
            select_scope(&mut app, scope, cursor(3, 2));
            chord(&mut app, suffix);
            assert!(folded(&app, 3, 0));
            assert!(folded(&app, 3, 1));
            assert!(!folded(&app, 3, 2));
            assert!(!message_folded(&app, 3));
            rendered_text(&mut app, 100, 50);
            let text = laid_out_transcript_text(&app);
            assert_eq!(text.matches("▸ 2 thoughts").count(), 1, "{text}");
            assert!(text.contains("Full answer detail"));
            assert!(
                !text.contains("First thought detail") && !text.contains("Second thought detail")
            );

            app.select_for_test(cursor(3, 0));
            chord(&mut app, 'o');
            assert!(!folded(&app, 3, 0));
            assert!(!folded(&app, 3, 1));
            start_span_turn(&mut app, 3, "New prompt");
            span_call(&mut app, 3, 1, response(), true);
            assert!(!(0..3).any(|content| folded(&app, 5, content)));
            assert!(!message_folded(&app, 5));
            chord(&mut app, 'R');
            assert!(fold_keys(&app).is_empty());
            rendered_text(&mut app, 100, 50);
            let text = laid_out_transcript_text(&app);
            assert!(
                text.contains("First thought detail") && text.contains("Second thought detail")
            );
        }
    }
}

#[test]
fn turn_folds_preserve_final_entry_policy_in_normal_and_both_select_scopes() {
    for suffix in ['m', 'M'] {
        for scope in [
            None,
            Some(SelectionScope::Message),
            Some(SelectionScope::Block),
        ] {
            let mut app = App::new();
            for turn in 1..=3 {
                span_turn(&mut app, turn, 3);
            }
            rendered_text(&mut app, 100, 50);
            let expanded = laid_out_transcript_text(&app);
            select_scope(&mut app, scope, cursor(2, 1));
            let modifiers = if suffix == 'M' {
                KeyModifiers::SHIFT
            } else {
                KeyModifiers::NONE
            };
            chord_with_modifiers(&mut app, suffix, modifiers);
            if scope.is_some() {
                assert_eq!(app.selection_scope(), Some(SelectionScope::Message));
                assert_eq!(app.selection(), cursor(1, 0));
            }
            rendered_text(&mut app, 100, 50);
            let text = laid_out_transcript_text(&app);
            let older_hidden = suffix == 'M';
            assert_eq!(
                text.matches("▸ 4 notes").count(),
                if older_hidden { 1 } else { 3 }
            );
            for (turn, prompt) in [(1, 0), (2, 4), (3, 8)] {
                assert!(text.contains(&format!("You · #{turn}")));
                assert!(text.contains(&format!("turn {turn} prompt")));
                assert!(message_folded(&app, prompt));
                assert_eq!(app.folds().span_containing(prompt), None);
                let hidden = older_hidden && turn < 3;
                assert_eq!(text.contains(&format!("▸ call {turn}-3")), hidden);
                assert_eq!(
                    app.folds().span_containing(prompt + 1),
                    Some((prompt + 1, prompt + if hidden { 3 } else { 2 }))
                );
                assert_eq!(app.view_cache().entries()[prompt + 1].height, 1);
                assert_eq!(app.view_cache().entries()[prompt + 2].height, 0);
                assert_eq!(
                    text.contains(&format!("Assistant · #({turn} - 3)")),
                    !hidden
                );
            }
            let rebuilds = (app.view_cache().rebuilds, app.view_cache().block_rebuilds);
            let intent = fold_keys(&app);
            assert_eq!(intent.len(), 6);
            chord(&mut app, suffix);
            assert_eq!(fold_keys(&app), intent);
            rendered_text(&mut app, 100, 50);
            assert_eq!(laid_out_transcript_text(&app), text);
            assert_eq!(
                (app.view_cache().rebuilds, app.view_cache().block_rebuilds),
                rebuilds
            );
            chord(&mut app, 'm');
            rendered_text(&mut app, 100, 50);
            let restored = laid_out_transcript_text(&app);
            for index in [3, 7, 11] {
                assert!(app.folds().span_containing(index).is_none());
            }
            assert!(restored.contains("call 1-3") && restored.contains("call 2-3"));
            assert!(!restored.contains("call 1-2"));
            chord(&mut app, 'R');
            rendered_text(&mut app, 100, 50);
            assert_eq!(laid_out_transcript_text(&app), expanded);
            for index in 0..app.history().len() {
                assert!(!message_folded(&app, index));
                assert_eq!(app.folds().span_containing(index), None);
            }

            app.select_for_test(None);
            chord(&mut app, suffix);
            span_turn(&mut app, 4, 3);
            rendered_text(&mut app, 100, 50);
            assert!(
                !message_folded(&app, 11),
                "the previously latest final stays open"
            );
            for index in 12..16 {
                assert!(!message_folded(&app, index));
                assert_eq!(app.folds().span_containing(index), None);
                assert!(app.view_cache().entries()[index].height > 1);
            }
            chord(&mut app, suffix);
            rendered_text(&mut app, 100, 50);
            assert_eq!(
                app.folds().span_containing(11),
                (suffix == 'M').then_some((9, 11)),
                "only another zM folds the older final"
            );
            assert!(message_folded(&app, 12));
            assert_eq!(app.folds().span_containing(13), Some((13, 14)));
            assert!(!message_folded(&app, 15));
            let text = laid_out_transcript_text(&app);
            assert!(text.contains("call 3-3"));
            assert_eq!(text.contains("▸ call 3-3"), suffix == 'M');
            assert!(text.contains("Assistant · #(4 - 3)"));
            assert!(!text.contains("▸ call 4-3"));
        }
    }
}

#[test]
fn implementation_tasks_fold_by_default_and_yank_exact_prompts_live_and_restored() {
    use zevria_session_api::PlanEvent;
    use zevria_transcript::TranscriptItem;
    use zevria_workflow::{
        IMPLEMENTATION_REVIEW_PROMPT, PlanFixId, PlanImplementationId, PlanRecord, PlanReviewId,
    };

    let fix_body = "
# Fix notes

First **line**
Second line

- Item
  continuation

```rust
let check = true;
```
  ";
    for (fix, prompt) in [(false, IMPLEMENTATION_REVIEW_PROMPT), (true, fix_body)] {
        for restored in [false, true] {
            let mut app = App::new();
            let turn_id = TurnId::new(1);
            let review_id = PlanReviewId::new();
            let implementation_id = PlanImplementationId::new();
            let fix_id = PlanFixId::new();
            let build_session_id = "build".to_owned();
            if restored {
                let record = if fix {
                    PlanRecord::ImplementationFixStarted {
                        fix_id,
                        review_id,
                        implementation_id,
                        build_session_id,
                        prompt: Message::user(prompt),
                    }
                } else {
                    PlanRecord::ImplementationReviewStarted {
                        review_id,
                        implementation_id,
                        build_session_id,
                        prompt: Message::user(prompt),
                        review_context: None,
                    }
                };
                app.restore(vec![TranscriptItem::Plan(Box::new(record))]);
            } else {
                app.conversation.set_header_time_for_test(13, 7, 59);
                let event = if fix {
                    PlanEvent::ImplementationFixStarted {
                        turn_id,
                        fix_id,
                        review_id,
                        implementation_id,
                        build_session_id,
                        prompt: prompt.into(),
                    }
                } else {
                    PlanEvent::ImplementationReviewStarted {
                        turn_id,
                        review_id,
                        implementation_id,
                        build_session_id,
                        prompt: prompt.into(),
                    }
                };
                app.reduce_without_effects(SessionEvent::Plan(event));
            }
            let history = app.history();
            assert_eq!(history.len(), 1);
            assert_eq!(history[0].implementation_prompt().unwrap().1, prompt);
            let fold_key = FoldKey::ImplementationPrompt { history_index: 0 };
            let mut bulk = FoldState::default();
            bulk.unfold_all(history);
            assert!(!bulk.contains(fold_key));
            assert!(bulk.contains(FoldKey::ImplementationPrompt { history_index: 1 }));
            bulk.reconcile(&zevria_presentation::conversation::ConversationState::default());
            assert!(bulk.contains(fold_key));
            let copy = Some(UiAction::Copy {
                text: prompt.to_owned(),
            });
            for scope in [SelectionScope::Message, SelectionScope::Block] {
                select_scope(&mut app, Some(scope), cursor(0, 0));
                assert!(app.folds().contains(fold_key));
                rendered_text(&mut app, 100, 40);
                let collapsed = laid_out_transcript_text(&app);
                let title = role_label_text(&app.view_cache().entries()[0].lines[0]);
                assert!(
                    title.ends_with(if restored {
                        " · #1"
                    } else {
                        " · #1 · 13:07"
                    }),
                    "{title}"
                );
                let preview = if fix {
                    "▸ Fix notes"
                } else {
                    "▸ Review the current implementation against your plan"
                };
                assert!(collapsed.contains(preview), "{collapsed}");
                assert!(!collapsed.contains("Second line"));
                assert_eq!(app.handle_event(key(KeyCode::Char('y'))), copy);
                assert_eq!(app.handle_event(key(KeyCode::Char('z'))), None);
                assert!(!app.interaction().pending_z());
                assert!(!app.folds().contains(fold_key));
                rendered_text(&mut app, 100, 40);
                let expanded = laid_out_transcript_text(&app);
                assert_eq!(
                    role_label_text(&app.view_cache().entries()[0].lines[0]),
                    title
                );
                assert!(!expanded.contains(preview));
                if fix {
                    for text in [
                        "First line",
                        "Second line",
                        "continuation",
                        "let check = true;",
                    ] {
                        assert!(expanded.contains(text), "{expanded}");
                    }
                }
                assert_eq!(app.handle_event(key(KeyCode::Char('y'))), copy);
                app.handle_event(key(KeyCode::Char('z')));
                assert!(!app.interaction().pending_z());
                assert!(app.folds().contains(fold_key));
                app.handle_event(key(KeyCode::Enter));
                assert!(!app.folds().contains(fold_key));
                app.handle_event(key(KeyCode::Enter));
                assert!(app.folds().contains(fold_key));
            }
        }
    }
}

#[test]
fn turn_folds_respect_leading_headerless_run_dividers_and_acp_panes() {
    for suffix in ['m', 'M'] {
        let mut app = App::new();
        for text in ["leading first", "leading middle", "leading last"] {
            app.seed_history_entry(history_message(Message::assistant(text)));
        }
        start_span_turn(&mut app, 1, "numbered prompt");
        span_call(&mut app, 1, 1, Message::assistant("first call"), false);
        app.seed_history_entry(HistoryEntry::Compaction(
            zevria_presentation::compaction::TEST_CHECKPOINT,
        ));
        app.seed_history_entry(HistoryEntry::PlanArtifact(test_plan_artifact()));
        app.seed_history_entry(HistoryEntry::Error("turn error".into()));
        span_call(&mut app, 1, 2, Message::assistant("last call"), true);
        chord(&mut app, suffix);
        rendered_text(&mut app, 100, 35);
        for (start, end) in [(0, if suffix == 'M' { 2 } else { 1 }), (4, 4), (7, 8)] {
            assert_eq!(app.folds().span_containing(start), Some((start, end)));
            assert_eq!(app.view_cache().entries()[start].height, 1);
        }
        assert!(message_folded(&app, 3));
        assert_eq!(app.folds().span_containing(3), None);
        assert_eq!(app.folds().span_containing(5), None);
        assert!(
            app.view_cache().entries()[5].height > 0,
            "divider never folds"
        );
        let text = laid_out_transcript_text(&app);
        assert!(text.contains("You · #1") && text.contains("numbered prompt"));
        assert!(text.contains("leading last"));
        assert_eq!(text.contains("▸ leading last"), suffix == 'M');
        assert!(!text.contains("last call"));
        assert!(text.contains("Plan artifact"));
        let special_offset = app.view_cache().entries()[..6]
            .iter()
            .map(|e| e.extent())
            .sum();
        assert_eq!(app.view_cache().semantic_anchor(special_offset), None);

        for scope in [
            None,
            Some(SelectionScope::Message),
            Some(SelectionScope::Block),
        ] {
            let (mut app, mut reducer) = acp_transcript_app();
            for cycle in 0..3 {
                for event in [
                    AgentRunEvent::Prompt {
                        text: format!("cycle {cycle}"),
                        continuation: cycle > 0,
                        repair: None,
                    },
                    AgentRunEvent::AgentMessage {
                        text: format!("answer {cycle}"),
                        message_id: Some(format!("answer-{cycle}")),
                    },
                ] {
                    apply_agent_event(&mut app, &mut reducer, event);
                }
            }
            assert_eq!(app.history().len(), 3);
            select_scope(&mut app, scope, cursor(1, 1));
            chord(&mut app, suffix);
            if scope.is_some() {
                assert_eq!(app.selection(), cursor(0, 0));
                assert_eq!(app.selection_scope(), Some(SelectionScope::Message));
            }
            rendered_text(&mut app, 100, 25);
            assert_eq!(app.folds().span_containing(0), Some((0, 1)));
            let text = laid_out_transcript_text(&app);
            assert!(text.contains("▸ 4 notes"));
            assert!(!text.contains("cycle 0") && !text.contains("cycle 1"));
            assert!(text.contains("cycle 2") && text.contains("answer 2"));
            assert!(app.view_cache().entries()[0].decorations.is_empty());
            assert!(
                app.view_cache().entries()[0]
                    .items
                    .iter()
                    .all(|(_, rows)| *rows == RowRange::new(0, 1))
            );
            let intent = fold_keys(&app);
            assert_eq!(
                intent,
                std::collections::HashSet::from([
                    FoldKey::Span { start: 0, end: 1 },
                    FoldKey::Block {
                        history_index: 2,
                        id: semantic_id(&app, 2, 0)
                    },
                ])
            );
            chord(&mut app, suffix);
            assert_eq!(fold_keys(&app), intent);
            app.select_message_for_test(cursor(0, 0));
            for _ in 0..2 {
                app.handle_event(ctrl('d'));
                assert_eq!(app.selection(), cursor(2, 0));
            }
            for _ in 0..2 {
                app.handle_event(ctrl('u'));
                assert_eq!(
                    app.selection(),
                    cursor(0, 0),
                    "hidden prompts are not extra stops"
                );
            }
            chord(&mut app, 'R');
            assert!(fold_keys(&app).is_empty());
        }
    }
}

#[test]
fn span_summary_selection_navigation_enter_and_yank() {
    let mut app = App::new();
    span_turn(&mut app, 1, 3);
    span_turn(&mut app, 2, 1);
    let expected = (1..=2)
        .filter_map(|index| {
            app.conversation_projection_mut()
                .selected_message_text(index, false)
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    app.select_message_for_test(cursor(1, 0));
    chord(&mut app, 'c');
    app.select_for_test(cursor(2, 1));
    chord(&mut app, 'm');
    assert_eq!(app.selection(), cursor(1, 0));
    assert_eq!(app.selection_scope(), Some(SelectionScope::Message));
    let buffer = rendered_buffer(&mut app, 100, 35);
    let summary_y = (0..buffer.area.height)
        .find(|&y| buffer_row_text(&buffer, y).contains("▸ 4 notes"))
        .unwrap();
    let selection_bg = SELECTION_BG;
    for y in 0..buffer.area.height {
        assert_eq!(
            (0..buffer.area.width).any(|x| buffer[(x, y)].bg == selection_bg),
            y == summary_y
        );
    }
    assert_eq!(
        app.handle_event(key(KeyCode::Char('y'))),
        Some(UiAction::Copy { text: expected })
    );
    for (code, target) in [
        (KeyCode::Char('j'), 3),
        (KeyCode::Char('k'), 1),
        (KeyCode::Char('k'), 0),
        (KeyCode::Char('j'), 1),
        (KeyCode::Down, 3),
        (KeyCode::Down, 4),
        (KeyCode::Down, 5),
        (KeyCode::Down, 5),
        (KeyCode::Up, 4),
        (KeyCode::Up, 3),
        (KeyCode::Up, 1),
        (KeyCode::Up, 0),
        (KeyCode::Up, 0),
    ] {
        app.handle_event(key(code));
        assert_eq!(app.selection(), cursor(target, 0));
    }
    for (code, target) in [('d', 4), ('d', 4), ('u', 0), ('u', 0)] {
        app.handle_event(ctrl(code));
        assert_eq!(app.selection(), cursor(target, 0));
    }
    // Block-scope user jumps also return to a visible Message representative.
    app.select_for_test(cursor(3, 1));
    app.handle_event(ctrl('u'));
    assert_eq!(app.selection(), cursor(0, 0));
    assert_eq!(app.selection_scope(), Some(SelectionScope::Message));
    app.handle_event(key(KeyCode::Char('j')));
    assert_eq!(app.selection(), cursor(1, 0));
    chord(&mut app, 'c');
    assert_eq!(
        app.folds().span_containing(1),
        Some((1, 2)),
        "zc is a no-op on a summary"
    );
    for expand in [None, Some('a'), Some('o')] {
        if let Some(suffix) = expand {
            chord(&mut app, suffix);
        } else {
            app.handle_event(key(KeyCode::Enter));
        }
        assert_eq!(app.folds().span_containing(1), None);
        assert_eq!(app.folds().span_containing(4), None);
        for index in [0, 1, 4] {
            assert!(
                message_folded(&app, index),
                "expanding a span preserves Message keys"
            );
        }
        assert_eq!(app.selection(), cursor(1, 0));
        assert_eq!(app.selection_scope(), Some(SelectionScope::Message));
        chord(&mut app, 'm');
    }
    chord(&mut app, 'R');
    for index in [0, 1, 4] {
        assert!(!message_folded(&app, index));
    }
    assert_eq!(app.folds().span_containing(1), None);
    chord(&mut app, 'm');
    app.handle_event(key(KeyCode::Char('k')));
    assert_eq!(app.selection(), cursor(0, 0));
    ctrl_e(&mut app);
    assert_eq!(app.input(), format!("turn 1 prompt\n{}", numbered_lines(6)));
    assert_eq!(
        app.recalled_edit_target(),
        Some(&TranscriptEditTarget::PromptOrdinal(0))
    );
}

#[test]
fn zm_keeps_new_entries_expanded_and_survives_edits() {
    let mut app = App::new();
    start_span_turn(
        &mut app,
        1,
        &"a long prompt with words to wrap at different widths ".repeat(8),
    );
    for call in 1..=2 {
        span_call(
            &mut app,
            1,
            call,
            Message::assistant(format!(
                "call {call}: {}",
                "a long assistant message with words to wrap at different widths ".repeat(8)
            )),
            false,
        );
    }
    chord(&mut app, 'm');
    rendered_text(&mut app, 100, 25);
    assert!(message_folded(&app, 0));
    assert_eq!(app.folds().span_containing(1), Some((1, 2)));
    span_call(&mut app, 1, 3, Message::assistant("new call"), true);
    span_turn(&mut app, 2, 1);
    rendered_text(&mut app, 100, 25);
    let before = line_text(&app.view_cache().entries()[1].lines[0]);
    assert_eq!(app.folds().span_containing(1), Some((1, 2)));
    for index in 3..6 {
        assert!(app.view_cache().entries()[index].height > 1);
        assert_eq!(app.folds().span_containing(index), None);
    }
    rendered_text(&mut app, 60, 25);
    let after = line_text(&app.view_cache().entries()[1].lines[0]);
    assert_eq!(before, after, "digests count blocks, not wrapped rows");
    assert_eq!(app.folds().span_containing(1), Some((1, 2)));
    app.select_message_for_test(cursor(1, 0));
    chord(&mut app, 'o');
    rendered_text(&mut app, 60, 25);
    assert_eq!(after, "▸ 2 notes");
    chord(&mut app, 'm');
    assert_eq!(
        app.folds().span_containing(1),
        Some((1, 2)),
        "the new final stays outside the recomputed span"
    );
    rendered_text(&mut app, 60, 25);
    let change = app.conversation_projection_mut().commit_edit(2, None);
    assert!(app.apply_conversation_change(change).is_empty());
    rendered_text(&mut app, 60, 25);
    assert_eq!(app.history().len(), 2);
    assert!(message_folded(&app, 0));
    assert!(!message_folded(&app, 1));
    for index in 0..2 {
        assert_eq!(app.folds().span_containing(index), None);
    }
    assert!(app.view_cache().entries().iter().all(|e| e.height > 1));
}

#[test]
fn zm_keeps_the_top_row_anchored() {
    for content in 0..3 {
        let mut app = App::new();
        app.seed_history_entry(history_message(Message::user("leading entry")));
        start_span_turn(&mut app, 1, "prompt");
        for call in 1..=3 {
            span_call(
                &mut app,
                1,
                call,
                assistant_message(
                    (0..3)
                        .map(|_| AssistantContent::text(numbered_lines(10)))
                        .collect(),
                ),
                call == 3,
            );
        }
        rendered_text(&mut app, 80, 10);
        let expanded_offset = app.view_cache().entries()[..2]
            .iter()
            .map(|e| e.extent())
            .sum::<usize>();
        let top = app.view_cache().entries()[..3]
            .iter()
            .map(|e| e.extent())
            .sum::<usize>()
            + app.view_cache().entries()[3].items[content].1.start()
            + 4;
        app.set_view_for_test(top, false);
        rendered_text(&mut app, 80, 10);
        assert_eq!(app.view_scroll(), top);
        chord(&mut app, 'm');
        rendered_text(&mut app, 80, 10);
        let offset = app.view_cache().entries()[..2]
            .iter()
            .map(|entry| entry.extent())
            .sum::<usize>();
        assert_eq!(app.view_scroll(), offset);
        assert!(!app.view_follow());
        assert!(message_folded(&app, 1));
        assert_eq!(app.folds().span_containing(2), Some((2, 3)));
        assert_eq!(
            app.view_cache()
                .anchor_row((3, semantic_id(&app, 3, content), 4)),
            Some(offset)
        );
        assert_eq!(
            app.view_cache().semantic_anchor(offset),
            Some((2, semantic_id(&app, 2, 0), 0))
        );
        assert_eq!(
            app.view_cache().semantic_anchor(offset + 1),
            None,
            "summary gap has no anchor"
        );
        chord(&mut app, 'R');
        rendered_text(&mut app, 80, 10);
        assert_eq!(app.view_scroll(), expanded_offset);
        app.handle_event(key(KeyCode::Char('G')));
        for suffix in ['m', 'R'] {
            chord(&mut app, suffix);
            rendered_text(&mut app, 80, 10);
            assert!(app.view_follow());
            assert_eq!(
                app.view_scroll(),
                app.render_parts().view.conversation_viewport().max_top()
            );
        }
    }
}

#[test]
fn za_folds_selected_message_to_one_row_with_marker_and_count() {
    let mut app = App::new();
    app.seed_history_entry(history_message(Message::user(numbered_lines(6))));
    rendered_text(&mut app, 80, 20);
    double_escape(&mut app);
    assert_eq!(app.selection(), cursor(0, 0));
    assert_eq!(app.selection_scope(), Some(SelectionScope::Message));
    assert!(!app.interaction().selection_reveal());
    chord(&mut app, 'a');
    assert!(app.interaction().selection_reveal());
    assert!(app.rendered_selection_window().is_none());
    let buffer = rendered_buffer(&mut app, 80, 20);
    let text = (0..buffer.area.height)
        .map(|y| buffer_row_text(&buffer, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("› You"));
    assert!(text.contains("▸ row 0 · 5 more rows"));
    assert!(!text.contains("row 3"));
    let entry = &app.view_cache().entries()[0];
    assert_eq!(entry.items[0].1.len(), 1);
    assert_eq!(entry.selection, Some(entry.items[0].1));
    let row = entry
        .lines
        .iter()
        .find(|line| line_text(line).contains('▸'))
        .unwrap();
    assert_eq!(row.style.bg, None, "selection is painted, not cached");
    let summary_y = (0..buffer.area.height)
        .find(|&y| buffer_row_text(&buffer, y).contains('▸'))
        .unwrap();
    let selection_bg = SELECTION_BG;
    assert!(buffer.content().iter().any(|cell| cell.bg == selection_bg));
    for y in 0..buffer.area.height {
        let selected_cells = (0..buffer.area.width).any(|x| buffer[(x, y)].bg == selection_bg);
        assert_eq!(
            selected_cells,
            y == summary_y,
            "only the folded body is selected"
        );
    }
    chord(&mut app, 'a');
    let text = rendered_text(&mut app, 80, 20);
    assert!(text.contains("row 3"));
    assert!(!text.contains('▸'));
    assert_eq!(app.view_cache().entries()[0].items[0].1.len(), 6);
}

#[test]
fn zc_and_zo_are_idempotent_and_single_row_items_never_fold() {
    let mut app = App::new();
    app.seed_history_entry(history_message(Message::user(numbered_lines(6))));
    app.seed_history_entry(history_message(Message::user("short")));
    app.select_for_test(cursor(0, 0));
    for _ in 0..2 {
        chord(&mut app, 'c');
        rendered_text(&mut app, 80, 20);
        assert_eq!(app.view_cache().entries()[0].items[0].1.len(), 1);
    }
    for _ in 0..2 {
        chord(&mut app, 'o');
        rendered_text(&mut app, 80, 20);
        assert_eq!(app.view_cache().entries()[0].items[0].1.len(), 6);
    }
    app.select_for_test(cursor(1, 0));
    for suffix in ['a', 'a', 'c', 'c', 'o', 'o'] {
        chord(&mut app, suffix);
        rendered_text(&mut app, 80, 20);
        assert_eq!(app.view_cache().entries()[1].items[0].1.len(), 1);
        assert!(!laid_out_transcript_text(&app).contains('▸'));
    }
}

#[test]
fn fold_intent_survives_width_changes_without_collapsing_single_row_bodies() {
    let text = "a long line of words that is one row wide but wraps on a narrow terminal";
    let mut app = App::new();
    app.seed_history_entry(history_message(Message::user(text)));
    app.select_for_test(cursor(0, 0));
    chord(&mut app, 'c');
    rendered_text(&mut app, 120, 20);
    assert!(folded(&app, 0, 0));
    assert!(!laid_out_transcript_text(&app).contains('▸'));
    rendered_text(&mut app, 40, 20);
    assert!(laid_out_transcript_text(&app).contains('▸'));
    assert_eq!(app.view_cache().entries()[0].items[0].1.len(), 1);
    rendered_text(&mut app, 120, 20);
    assert!(!laid_out_transcript_text(&app).contains('▸'));
    assert!(folded(&app, 0, 0));
}

#[test]
fn copy_while_folded_returns_full_content() {
    let text = numbered_lines(6);
    let mut app = App::new();
    app.seed_history_entry(history_message(Message::user(text.clone())));
    app.select_for_test(cursor(0, 0));
    chord(&mut app, 'a');
    assert_eq!(
        app.handle_event(key(KeyCode::Char('y'))),
        Some(UiAction::Copy { text: text.clone() })
    );
    ctrl_e(&mut app);
    assert_eq!(
        app.input(),
        text,
        "recall still sees the full model content"
    );

    let mut tool = executing_edit();
    finish_edit(&mut tool, &text);
    tool.select_for_test(cursor(0, 0));
    chord(&mut tool, 'a');
    rendered_text(&mut tool, 80, 20);
    assert_eq!(tool.view_cache().entries()[0].items[0].1.len(), 1);
    assert_eq!(
        tool.handle_event(key(KeyCode::Char('y'))),
        Some(UiAction::Copy {
            text: json!({"file_path":"src/main.rs"}).to_string()
        })
    );
    assert_eq!(
        tool.handle_event(key(KeyCode::Char('y'))),
        Some(UiAction::Copy { text })
    );
}

#[test]
fn removed_fold_commands_are_inert_in_normal_and_both_select_scopes() {
    // zr, zt, zl, and zL are unsupported, not aliases or kind toggles.
    for scope in [
        None,
        Some(SelectionScope::Message),
        Some(SelectionScope::Block),
    ] {
        for pre_folded in [false, true] {
            let mut app = App::new();
            span_turn(&mut app, 1, 3);
            app.seed_history_entry(history_message(assistant_message(vec![
                AssistantContent::Reasoning(zevria_content::reasoning::summaries(vec![
                    "first\n\nsecond".into(),
                ])),
                AssistantContent::text("answer\n\nmore"),
                tool_call(
                    "native",
                    None,
                    "command",
                    json!({"command":"first\nsecond"}),
                ),
            ])));
            let mut tool = plain_block(40, PresentationRole::Assistant, "");
            tool.kind =
                PresentationBlockKind::Tool(PresentedTool::Acp(Box::new(AcpToolPresentation {
                    metadata: None,
                    id: "acp".into(),
                    title: "ACP tool".into(),
                    kind: "execute".into(),
                    status: "failed".into(),
                    content: vec![numbered_lines(4)],
                    locations: vec![],
                    raw_input: None,
                    raw_output: None,
                })));
            app.seed_history_entry(HistoryEntry::Conversation(ConversationEntry {
                file_selections: Default::default(),
                references: Vec::new(),
                header: None,
                blocks: vec![tool],
            }));
            app.seed_history_entry(HistoryEntry::Error(numbered_lines(4)));
            if pre_folded {
                app.select_for_test(cursor(4, 0));
                chord(&mut app, 'c');
                app.select_for_test(cursor(6, 0));
                chord(&mut app, 'c');
                fold_messages(&mut app, [4]);
                chord(&mut app, 'm');
            }
            select_scope(&mut app, scope, cursor(6, 0));
            rendered_text(&mut app, 100, 35);
            let before = fold_keys(&app);
            let selection = app.selection();
            let text = laid_out_transcript_text(&app);
            assert_eq!(before.is_empty(), !pre_folded);
            for (suffix, modifiers) in [
                ('r', KeyModifiers::NONE),
                ('t', KeyModifiers::NONE),
                ('l', KeyModifiers::NONE),
                ('L', KeyModifiers::NONE),
                ('L', KeyModifiers::SHIFT),
            ] {
                chord_with_modifiers(&mut app, suffix, modifiers);
                assert_eq!(fold_keys(&app), before, "z{suffix}, {scope:?}");
                assert_eq!(app.selection(), selection);
                assert_eq!(app.selection_scope(), scope);
                // Consuming the unsupported suffix must also disarm the prefix.
                assert_eq!(app.handle_event(key(KeyCode::Char('M'))), None);
                assert_eq!(fold_keys(&app), before);
                rendered_text(&mut app, 100, 35);
                assert_eq!(laid_out_transcript_text(&app), text);
            }
        }
    }
}

#[test]
fn folds_survive_tool_revision_bumps_and_diagnostics_toggle() {
    let mut app = executing_edit();
    app.select_for_test(cursor(0, 0));
    chord(&mut app, 'c');
    rendered_text(&mut app, 80, 20);
    assert!(folded(&app, 0, 0));
    assert!(
        !laid_out_transcript_text(&app).contains('▸'),
        "executing file tool has one row"
    );
    finish_edit(&mut app, &numbered_lines(6));
    let text = rendered_text(&mut app, 80, 20);
    assert!(folded(&app, 0, 0));
    assert!(text.contains("▸ ◆ edit · src/main.rs ✗ · 6 more rows"));
    assert!(!text.contains("row 3"));
    chord(&mut app, 'o');
    let expanded = rendered_text(&mut app, 80, 20);
    assert!(expanded.contains("row 3"));
    assert!(expanded.contains("◆ edit · src/main.rs ✗"));

    let (mut inspect, mut reducer) = acp_transcript_app();
    apply_agent_event(
        &mut inspect,
        &mut reducer,
        AgentRunEvent::Prompt {
            text: numbered_lines(6),
            continuation: false,
            repair: None,
        },
    );
    apply_agent_event(
        &mut inspect,
        &mut reducer,
        AgentRunEvent::Stderr {
            text: "diagnostic\nsecond row".into(),
        },
    );
    fold_messages(&mut inspect, [0]);
    assert!(message_folded(&inspect, 0));
    assert!(
        !folded(&inspect, 0, 1),
        "message folding does not add hidden diagnostic Block keys"
    );
    for _ in 0..2 {
        inspect.handle_event(key(KeyCode::Char('d')));
        rendered_text(&mut inspect, 80, 20);
        assert!(message_folded(&inspect, 0));
        assert_eq!(inspect.view_cache().entries()[0].items[0].1.len(), 1);
    }
}

#[test]
fn message_folds_keep_the_top_item_anchored_and_follow_stays_at_bottom() {
    let mut app = App::new();
    for _ in 0..3 {
        app.seed_history_entry(history_message(Message::user(numbered_lines(30))));
    }
    for within in [0, 17] {
        rendered_text(&mut app, 80, 9);
        let top = app.view_cache().entries()[0].extent() + within;
        app.set_view_for_test(top, false);
        rendered_text(&mut app, 80, 9);
        assert_eq!(app.view_scroll(), top);
        fold_messages(&mut app, 0..3);
        rendered_text(&mut app, 80, 9);
        let folded_start = app.view_cache().entries()[0].extent();
        assert_eq!(app.view_scroll(), folded_start + usize::from(within > 0));
        assert!(!app.view_follow());
        chord(&mut app, 'R');
    }
    app.handle_event(key(KeyCode::Char('G')));
    rendered_text(&mut app, 80, 9);
    for close in [true, false] {
        if close {
            fold_messages(&mut app, 0..3);
        } else {
            chord(&mut app, 'R');
        }
        rendered_text(&mut app, 80, 9);
        assert!(app.view_follow());
        let bottom = app.render_parts().view.conversation_viewport().max_top();
        assert_eq!(app.view_scroll(), bottom);
    }
}

#[test]
fn fold_toggle_rebuilds_only_the_toggled_block() {
    let mut app = App::new();
    app.seed_history_entry(HistoryEntry::Conversation(ConversationEntry {
        file_selections: Default::default(),
        references: Vec::new(),
        header: None,
        blocks: (0..3)
            .map(|id| plain_block(id, PresentationRole::Assistant, &numbered_lines(6)))
            .collect(),
    }));
    app.select_for_test(cursor(0, 1));
    rendered_text(&mut app, 80, 24);
    let rebuilt = app.view_cache().block_rebuilds;
    let entries = app.view_cache().rebuilds;
    chord(&mut app, 'a');
    rendered_text(&mut app, 80, 24);
    assert_eq!(app.view_cache().block_rebuilds, rebuilt + 1);
    assert_eq!(app.view_cache().rebuilds, entries + 1);
    rendered_text(&mut app, 80, 24);
    assert_eq!(app.view_cache().block_rebuilds, rebuilt + 1);
    assert_eq!(app.view_cache().rebuilds, entries + 1);
}

#[test]
fn acp_card_blocks_fold_inside_their_card() {
    let (mut app, mut reducer) = acp_transcript_app();
    apply_agent_event(
        &mut app,
        &mut reducer,
        AgentRunEvent::Prompt {
            text: numbered_lines(6),
            continuation: false,
            repair: None,
        },
    );
    apply_agent_event(
        &mut app,
        &mut reducer,
        AgentRunEvent::ToolCall {
            id: "tool".into(),
            title: "inspect".into(),
            kind: "execute".into(),
            status: "failed".into(),
            content: vec![numbered_lines(4)],
            locations: vec![],
            raw_input: None,
            raw_output: None,
        },
    );
    rendered_text(&mut app, 80, 24);
    let full = app.view_cache().entries()[0].items[0].1.len();
    app.select_for_test(cursor(0, 0));
    chord(&mut app, 'a');
    rendered_text(&mut app, 80, 24);
    let entry = &app.view_cache().entries()[0];
    assert_eq!(
        line_text(&entry.lines[1]),
        format!(" ▸ row 0 · {} more rows", full - 1)
    );
    assert_eq!(entry.items[0].1.len(), 1);
    assert!(entry.decorations[0].card);
    assert_eq!(entry.decorations[0].rows.end(), entry.items[0].1.end());
    app.select_for_test(cursor(0, 1));
    chord(&mut app, 'c');
    app.select_for_test(None);
    rendered_text(&mut app, 80, 24);
    let line = app.view_cache().entries()[0]
        .lines
        .iter()
        .find(|line| line_text(line).contains("▸ ◆"))
        .unwrap();
    assert_eq!(line_text(line), "▸ ◆ execute · inspect ✗ · 4 more rows");
    assert!(
        !app.view_cache().entries()[0].decorations[1].card,
        "ACP tools retain their non-card appearance"
    );
    let status = line
        .spans
        .iter()
        .find(|span| span.content.contains('✗'))
        .unwrap();
    assert_eq!(status.style.fg, Some(crate::theme::theme().feedback.error));
    let marker = line
        .spans
        .iter()
        .find(|span| span.content.contains('▸'))
        .unwrap();
    assert_eq!(marker.style.fg, Some(crate::theme::theme().text.muted));

    app.select_message_for_test(cursor(0, 1));
    chord(&mut app, 'c');
    rendered_text(&mut app, 80, 24);
    let entry = &app.view_cache().entries()[0];
    assert_eq!(entry.height, 2);
    assert!(line_text(&entry.lines[1]).starts_with(" ▸ "));
    assert!(line_text(&entry.lines[1]).contains("2 blocks"));
    assert_eq!(entry.decorations.len(), 1);
    assert!(entry.decorations[0].card);
    assert_eq!(entry.decorations[0].rows.end(), entry.height);
    assert_eq!(entry.items[0].1, entry.items[1].1);
}

#[test]
fn plan_artifact_handoff_error_and_ensemble_items_fold_and_unfold() {
    let start = editable_ensemble_start(
        "fold-ensemble",
        EnsembleWorkflow::Plan,
        "first\nsecond\nthird",
    );
    let mut app = idle_app_with_ensemble(start);
    let Some(HistoryEntry::Ensemble(ensemble)) = app.conversation_projection_mut().entry_mut(0)
    else {
        panic!("ensemble")
    };
    ensemble.workers[0].failure = Some("worker failure".into());
    let artifact = test_plan_artifact();
    app.seed_history_entry(HistoryEntry::PlanArtifact(artifact.clone()));
    app.seed_history_entry(HistoryEntry::PlanHandoff(
        PlanHandoff::new(
            zevria_workflow::PlanImplementationId::new(),
            artifact,
            "source",
        ),
        None,
    ));
    app.seed_history_entry(HistoryEntry::Error(numbered_lines(6)));
    app.seed_history_entry(HistoryEntry::Compaction(
        zevria_presentation::compaction::TEST_CHECKPOINT,
    ));
    rendered_text(&mut app, 120, 30);
    let heights = app
        .view_cache()
        .entries()
        .iter()
        .map(|entry| entry.height)
        .collect::<Vec<_>>();
    fold_messages(&mut app, 0..4);
    rendered_text(&mut app, 120, 30);
    let entries = app.view_cache().entries();
    assert!(entries[0].items.iter().all(|(_, rows)| rows.len() == 1));
    assert_eq!(entries[0].items[1].1, entries[0].items[0].1);
    assert_eq!(
        entries[0].height, 2,
        "entire ensemble folds below its header"
    );
    for history in 0..4 {
        assert!(message_folded(&app, history));
        assert!(!folded(&app, history, 0));
    }
    for entry in &entries[1..4] {
        assert_eq!(entry.height, 2, "header plus summary");
    }
    assert_eq!(entries[4].height, heights[4]);
    let text = laid_out_transcript_text(&app);
    assert!(!text.contains("workers confirmed"));
    assert!(text.contains("▸ Durable approval workflow"));
    assert!(text.contains("Approved Plan handoff"));
    assert!(text.contains("● Error"));
    assert!(!text.contains("worker failure"));
    let rebuilt = app.view_cache().rebuilds;
    rendered_text(&mut app, 120, 30);
    assert_eq!(
        app.view_cache().rebuilds,
        rebuilt,
        "unchanged ensemble and immutable rows are cached"
    );
    chord(&mut app, 'R');
    rendered_text(&mut app, 120, 30);
    assert_eq!(
        app.view_cache()
            .entries()
            .iter()
            .map(|entry| entry.height)
            .collect::<Vec<_>>(),
        heights
    );
    assert!(laid_out_transcript_text(&app).contains("worker failure"));
    // Also exercise per-item invalidation instead of only the global flag vector.
    for (history, &height) in heights.iter().enumerate().take(4).skip(1) {
        app.select_for_test(cursor(history, 0));
        chord(&mut app, 'a');
        rendered_text(&mut app, 120, 30);
        assert_eq!(app.view_cache().entries()[history].height, 2);
        chord(&mut app, 'a');
        rendered_text(&mut app, 120, 30);
        assert_eq!(app.view_cache().entries()[history].height, height);
    }
}

#[test]
fn z_chord_disarms_on_other_keys_and_is_text_in_insert() {
    let mut app = App::new();
    for _ in 0..2 {
        app.seed_history_entry(history_message(Message::user(numbered_lines(6))));
    }
    rendered_text(&mut app, 80, 12);
    app.handle_event(key(KeyCode::Char('z')));
    app.handle_event(key(KeyCode::Char('j')));
    assert!(!app.interaction().pending_z());
    app.handle_event(key(KeyCode::Char('M')));
    assert!(fold_keys(&app).is_empty());
    app.select_message_for_test(cursor(0, 0));
    app.handle_event(key(KeyCode::Char('z')));
    app.handle_event(key(KeyCode::Char('j')));
    assert_eq!(app.selection(), cursor(1, 0));
    app.handle_event(key(KeyCode::Char('a')));
    assert!(fold_keys(&app).is_empty());
    app.handle_event(key(KeyCode::Esc));
    app.handle_event(key(KeyCode::Char('z')));
    assert_eq!(app.handle_event(ctrl('c')), Some(UiAction::Quit));
    assert!(
        !app.interaction().pending_z(),
        "early returns consume the chord too"
    );
    app.handle_event(ctrl('z'));
    assert!(
        !app.interaction().pending_z(),
        "modified z is not the plain prefix"
    );
    fold_messages(&mut app, [0]);
    let intent = fold_keys(&app);
    enter_insert(&mut app);
    // Even unsupported fold-command names remain literal text in Insert.
    let text = "za zc zo zm zM zR zr zt zl zL";
    for ch in text.chars() {
        let modifiers = if ch.is_uppercase() {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        };
        assert_eq!(
            app.handle_event(modified_key(KeyCode::Char(ch), modifiers)),
            None
        );
        assert!(!app.interaction().pending_z());
        assert_eq!(fold_keys(&app), intent);
    }
    assert_eq!(app.input(), text);
}

#[test]
fn zr_does_not_trigger_a_pending_fresh_plan_retry() {
    let artifact = test_plan_artifact();
    let expected = artifact.version;
    let mut app = App::new();
    app.restore_plan_state(PlanWorkflowState::Resolved {
        artifact,
        resolution: PlanResolution::Implemented {
            implementation_id: zevria_workflow::PlanImplementationId::new(),
        },
    });
    app.set_handoff_pending(true);
    app.seed_history_entry(history_message(assistant_message(vec![
        AssistantContent::Reasoning(zevria_content::reasoning::summaries(vec!["thought".into()])),
    ])));
    chord(&mut app, 'r');
    assert!(fold_keys(&app).is_empty(), "removed zr must be inert");
    assert_eq!(
        app.handle_event(key(KeyCode::Char('r'))),
        Some(UiAction::Session(zevria_session_api::SessionCommand::Turn(
            zevria_session_api::TurnCommand::ResolvePlan {
                expected,
                decision: PlanDecision::Implement
            }
        )))
    );
}

#[test]
fn bulk_fold_hides_only_the_current_streaming_snapshot() {
    let mut app = App::new();
    start_span_turn(&mut app, 1, "prompt");
    let turn_id = TurnId::new(1);
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::ModelCallStarted {
        turn_id,
        call: 1,
    }));
    let snapshot = |text| SessionStreamState::new(turn_id, Message::assistant(text).into());
    app.reduce_without_effects(snapshot("provisional body"));
    assert!(rendered_text(&mut app, 80, 24).contains("provisional body"));
    chord(&mut app, 'm');
    assert!(message_folded(&app, 0));
    let text = rendered_text(&mut app, 80, 24);
    assert!(!text.contains("provisional body"));
    assert!(
        text.contains("◌ Turn #1 · 0s"),
        "the progress row stays visible"
    );
    app.reduce_without_effects(snapshot("fresh snapshot"));
    assert!(rendered_text(&mut app, 80, 24).contains("fresh snapshot"));
    chord(&mut app, 'M');
    assert!(!rendered_text(&mut app, 80, 24).contains("fresh snapshot"));
    chord(&mut app, 'R');
    assert!(rendered_text(&mut app, 80, 24).contains("fresh snapshot"));
    chord(&mut app, 'm');
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::Completed {
        turn_id,
        message: Message::assistant("fresh snapshot"),
        attempt_id: None,
    }));
    assert!(rendered_text(&mut app, 80, 24).contains("fresh snapshot"));
    assert!(app.view_cache().streaming().is_none());
}

fn foldable_web_reply() -> TranscriptItem {
    TranscriptItem::provider_message(zevria_model::ProviderReplay::openai_responses(
        ModelProfileRef::new("fixture", "model"),
        vec![
            json!({"type":"reasoning","id":"t1","summary":[{"type":"summary_text","text":"First thought detail"}]}),
            json!({"type":"web_search_call","id":"s","status":"completed","action":{"type":"search","query":"bees"}}),
            json!({"type":"reasoning","id":"t2","summary":[{"type":"summary_text","text":"Second thought detail"}]}),
            json!({"type":"web_search_call","id":"p","status":"completed","action":{"type":"open_page","url":"https://example.org/bees"}}),
            json!({"type":"message","id":"answer","role":"assistant","status":"completed","content":[{"type":"output_text","text":"### Field notes\n\nAnswer details"}]}),
        ],
    )).unwrap()
}

#[test]
fn bulk_web_run_is_one_row_and_one_block_navigation_stop() {
    for width in [40, 80, 120] {
        let mut app = App::new();
        app.restore(vec![
            TranscriptItem::Message(Message::user("What did you find?")),
            foldable_web_reply(),
        ]);
        chord(&mut app, 'm');
        let frame = conversation_frame_text(&rendered_buffer(&mut app, width, 40));
        assert_eq!(frame.matches('▸').count(), 1, "{frame}");
        assert!(frame.contains("What did you find?"));
        let activity = frame.lines().find(|line| line.contains('▸')).unwrap();
        assert!(
            activity.contains("▸ 2 thoughts · 1 search") && activity.contains('✓'),
            "{frame}"
        );
        if width > 40 {
            assert!(activity.contains("1 page ✓"));
        }
        assert!(frame.contains("Answer details"));
        let items = &app.view_cache().entries()[1].items;
        assert!(items[..4].iter().all(|(_, rows)| *rows == items[0].1));
        assert_ne!(items[4].1, items[0].1);
        let anchor = (1, semantic_id(&app, 1, 3), 0);
        let lead = (1, semantic_id(&app, 1, 0), 0);
        assert_eq!(
            app.view_cache().anchor_row(anchor),
            app.view_cache().anchor_row(lead)
        );

        app.select_for_test(cursor(1, 0));
        app.handle_event(key(KeyCode::Char('j')));
        assert_eq!(app.selection(), cursor(1, 4));
        app.handle_event(key(KeyCode::Char('k')));
        assert_eq!(app.selection(), cursor(1, 0));
        let Some(UiAction::Copy { text }) = app.handle_event(key(KeyCode::Char('y'))) else {
            panic!("copy activity")
        };
        for member in [
            "First thought detail",
            "bees",
            "Second thought detail",
            "example.org/bees",
        ] {
            assert!(text.contains(member), "missing {member}: {text}");
        }
        assert!(!text.contains("Answer details"));
        chord(&mut app, 'o');
        assert!((0..4).all(|index| !folded(&app, 1, index)));
        let frame = conversation_frame_text(&rendered_buffer(&mut app, width, 40));
        assert!(frame.contains("First thought detail") && frame.contains("Second thought detail"));
    }
}

#[test]
fn bulk_turn_span_absorbs_answer_entry_activity_and_opens_from_the_span() {
    let mut app = App::new();
    app.restore(vec![
        TranscriptItem::Message(Message::user("What did you find?")),
        TranscriptItem::Message(assistant_message(vec![AssistantContent::Reasoning(
            zevria_content::reasoning::summaries(vec!["Earlier thought".into()]),
        )])),
        foldable_web_reply(),
    ]);
    chord(&mut app, 'm');
    let frame = conversation_frame_text(&rendered_buffer(&mut app, 80, 40));
    assert_eq!(frame.matches('▸').count(), 1, "{frame}");
    assert!(frame.contains("▸ 3 thoughts · 1 search · 1 page ✓"));
    assert!(frame.find("What did you find?").unwrap() < frame.find("▸ 3 thoughts").unwrap());
    assert!(frame.find("▸ 3 thoughts").unwrap() < frame.find("Field notes").unwrap());
    let absorbed = (2, semantic_id(&app, 2, 2), 0);
    assert_eq!(
        app.view_cache().anchor_row(absorbed),
        Some(app.view_cache().entries()[0].extent())
    );
    assert!(
        app.view_cache().entries()[2].lines[0]
            .to_string()
            .contains("Assistant")
    );

    app.select_message_for_test(cursor(0, 0));
    app.handle_event(key(KeyCode::Char('j')));
    assert_eq!(app.selection(), cursor(1, 0));
    app.handle_event(key(KeyCode::Char('j')));
    assert_eq!(app.selection(), cursor(2, 0));
    app.handle_event(key(KeyCode::Enter));
    assert_eq!(app.selection_scope(), Some(SelectionScope::Block));
    assert_eq!(app.selection(), cursor(2, 4));
    app.handle_event(key(KeyCode::Char('k')));
    assert_eq!(app.selection(), cursor(1, 0));
    assert_eq!(app.selection_scope(), Some(SelectionScope::Message));
    let Some(UiAction::Copy { text }) = app.handle_event(key(KeyCode::Char('y'))) else {
        panic!("copy span")
    };
    assert!(text.contains("Earlier thought") && text.contains("Second thought detail"));
    assert!(!text.contains("Answer details"));
    app.handle_event(key(KeyCode::Enter));
    assert!(app.folds().span_containing(1).is_none());
    assert!((0..4).all(|index| !folded(&app, 2, index)));
}

#[test]
fn bulk_folds_hide_short_web_details_but_keep_answers_and_sources() {
    let replay = zevria_model::ProviderReplay::openai_responses(
        ModelProfileRef::new("fixture", "model"),
        vec![
            json!({"type":"message","id":"interim","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Interim prose"}]}),
            json!({"type":"web_search_call","id":"s","status":"completed","action":{"type":"search","query":"bees"}}),
            json!({"type":"message","id":"final","role":"assistant","status":"completed","content":[
                {"type":"output_text","text":"Final reply"},
                {"type":"output_text","text":"More context","annotations":[{"type":"url_citation","title":"Cited study","url":"https://example.org/study","start_index":0,"end_index":12}]}
            ]}),
            json!({"type":"web_search_call","id":"o","status":"completed","action":{"type":"open_page","url":"https://example.net/special-page"}}),
            json!({"type":"web_search_call","id":"f","status":"completed","action":{"type":"find_in_page","url":"https://example.net/special-page","pattern":"needle"}}),
        ],
    );
    let details = [
        "bees",
        "example.net",
        "needle",
        "Interim prose",
        "trailing notice",
    ];
    for width in [38, 108] {
        for scope in [
            None,
            Some(SelectionScope::Message),
            Some(SelectionScope::Block),
        ] {
            let mut app = App::new();
            app.restore(vec![
                TranscriptItem::Message(Message::user("first prompt")),
                TranscriptItem::Message(Message::assistant("### Older reply\n\nThe longer answer")),
                TranscriptItem::Message(Message::user("second prompt")),
                TranscriptItem::provider_message(replay.clone()).unwrap(),
                TranscriptItem::Error {
                    error: "trailing notice".into(),
                },
            ]);
            select_scope(&mut app, scope, cursor(3, 2));
            let expanded = conversation_frame_text(&rendered_buffer(&mut app, width, 60));
            for needle in details {
                assert!(expanded.contains(needle), "expected {needle}: {expanded}");
            }
            let original = laid_out_transcript_text(&app);
            for suffix in ['m', 'M', 'm'] {
                chord(&mut app, suffix);
                let frame = conversation_frame_text(&rendered_buffer(&mut app, width, 60));
                for needle in details {
                    assert!(!frame.contains(needle), "unexpected {needle}: {frame}");
                }
                for needle in ["Final reply", "More context", "Cited study"] {
                    assert!(frame.contains(needle), "expected {needle}: {frame}");
                }
                assert!(frame.contains("Older reply"));
                assert_eq!(frame.contains("▸ Older reply"), suffix == 'M');
                assert_eq!(frame.contains("The longer answer"), suffix == 'm');
            }
            chord(&mut app, 'R');
            rendered_buffer(&mut app, width, 60);
            assert_eq!(laid_out_transcript_text(&app), original);
        }
    }
}

#[test]
fn acp_in_place_report_rewrite_retains_survivors_and_prunes_removed_blocks() {
    let (mut app, mut reducer) = acp_transcript_app();
    for event in [
        AgentRunEvent::Prompt {
            text: numbered_lines(4),
            continuation: false,
            repair: None,
        },
        AgentRunEvent::AgentMessage {
            text: "first\n\nparagraph".into(),
            message_id: Some("first".into()),
        },
        AgentRunEvent::Thought {
            text: "thought\n\nmore".into(),
            message_id: Some("thought".into()),
        },
        AgentRunEvent::AgentMessage {
            text: "second\n\nparagraph".into(),
            message_id: Some("second".into()),
        },
    ] {
        apply_agent_event(&mut app, &mut reducer, event);
    }
    for content in 0..4 {
        app.select_for_test(cursor(0, content));
        chord(&mut app, 'c');
    }
    fold_messages(&mut app, [0]);
    let HistoryEntry::Conversation(entry) = &app.history()[0] else {
        panic!("conversation")
    };
    let ids = entry
        .blocks
        .iter()
        .map(|block| block.id)
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 4);
    reconcile_agent_report(&mut app, &mut reducer, "new report\n\nnew paragraph");
    rendered_text(&mut app, 80, 24);
    for &id in &ids[..3] {
        assert!(app.folds().entry(0).is_block_folded(id));
    }
    assert!(!app.folds().entry(0).is_block_folded(ids[3]));
    assert!(message_folded(&app, 0), "Message key survives the rewrite");
    // A structural replacement still clears selection; reselect the message
    // to verify the surviving inner folds are revealed by zo.
    app.select_message_for_test(cursor(0, 0));
    chord(&mut app, 'o');
    rendered_text(&mut app, 80, 24);
    assert!(laid_out_transcript_text(&app).contains("▸ new report"));
}

#[test]
fn root_and_child_panes_keep_independent_folds_across_navigation() {
    let mut root = App::new();
    root.seed_history_entry(history_message(Message::user(numbered_lines(6))));
    start_empty_turn(&mut root, TEST_TURN_ID, SessionMode::Build);
    fold_messages(&mut root, [0]);
    let mut views = test_session_views(root);
    let id = SubtaskId::new("fold-child");
    views.apply(SessionEvent::Subtask(SubtaskEvent::Launched {
        turn_id: TEST_TURN_ID,
        call_id: "launch".into(),
        entry_index: 0,
        descriptor: Box::new(child_descriptor("fold-child", "fold child")),
    }));
    views.apply(SessionEvent::Subtask(SubtaskEvent::Session {
        id: id.clone(),
        event: Box::new(SessionEvent::Turn(TurnEvent::Started {
            turn_id: TurnId::new(42),
            message: Message::user(numbered_lines(6)),
            mode: SessionMode::Build,
            file_selections: Default::default(),
            references: Vec::new(),
        })),
    }));
    views.handle_event(ctrl('i'));
    rendered_views_text(&mut views, 100, 20);
    assert_eq!(views.visible_child_id(), Some(&id));
    assert!(!message_folded(views.child(&id).unwrap(), 0));
    for code in [
        KeyCode::Esc,
        KeyCode::Esc,
        KeyCode::Char('z'),
        KeyCode::Char('c'),
        KeyCode::Esc,
    ] {
        views.handle_event(key(code));
    }
    assert!(message_folded(views.child(&id).unwrap(), 0));
    views.handle_event(ctrl('o'));
    assert_eq!(views.visible_child_id(), None);
    assert!(message_folded(views.root(), 0));
    for ch in ['z', 'R'] {
        views.handle_event(key(KeyCode::Char(ch)));
    }
    assert!(!message_folded(views.root(), 0));
    views.handle_event(ctrl('i'));
    assert_eq!(views.visible_child_id(), Some(&id));
    assert!(message_folded(views.child(&id).unwrap(), 0));
}

#[test]
fn message_fold_summary_counts_blocks_and_honours_inner_block_folds() {
    let mut app = App::new();
    app.seed_history_entry(HistoryEntry::Conversation(ConversationEntry {
        file_selections: Default::default(),
        references: Vec::new(),
        header: None,
        blocks: (0..3)
            .map(|id| plain_block(id, PresentationRole::Assistant, &numbered_lines(4)))
            .collect(),
    }));
    app.select_for_test(cursor(0, 1));
    chord(&mut app, 'c');
    rendered_text(&mut app, 100, 24);
    assert_eq!(app.view_cache().entries()[0].height, 12);
    assert!(folded(&app, 0, 1));
    app.handle_event(key(KeyCode::Esc));
    chord(&mut app, 'c');
    rendered_text(&mut app, 100, 24);
    let entry = &app.view_cache().entries()[0];
    assert_eq!(entry.height, 2);
    assert_eq!(
        line_text(&entry.lines[1]),
        "▸ row 0 · 3 blocks · 10 more rows"
    );
    assert!(
        entry
            .items
            .iter()
            .all(|(_, rows)| *rows == RowRange::new(1, 2))
    );
    assert_eq!(entry.selection, Some(RowRange::new(1, 2)));
    assert!(message_folded(&app, 0));
    assert!(folded(&app, 0, 1));
    chord(&mut app, 'a');
    rendered_text(&mut app, 100, 24);
    assert!(!message_folded(&app, 0));
    assert!(folded(&app, 0, 1), "za removes only the outer fold");
    assert_eq!(app.view_cache().entries()[0].height, 12);
    chord(&mut app, 'R');
    rendered_text(&mut app, 100, 24);
    assert!(!folded(&app, 0, 1));
    assert_eq!(app.view_cache().entries()[0].height, 15);
}

#[test]
fn enter_on_a_folded_message_expands_it_and_selects_blocks() {
    let mut app = App::new();
    app.seed_history_entry(HistoryEntry::Conversation(ConversationEntry {
        file_selections: Default::default(),
        references: Vec::new(),
        header: None,
        blocks: vec![
            plain_block(0, PresentationRole::Assistant, &numbered_lines(4)),
            plain_block(1, PresentationRole::Assistant, &numbered_lines(4)),
        ],
    }));
    rendered_text(&mut app, 80, 24);
    double_escape(&mut app);
    assert_eq!(app.selection(), cursor(0, 1));
    chord(&mut app, 'c');
    rendered_text(&mut app, 80, 24);
    assert!(message_folded(&app, 0));
    assert_eq!(app.handle_event(key(KeyCode::Enter)), None);
    assert!(!message_folded(&app, 0));
    assert_eq!(app.selection_scope(), Some(SelectionScope::Block));
    assert_eq!(app.selection(), cursor(0, 1));
    assert!(!app.interaction().selection_reveal());
    chord(&mut app, 'a');
    rendered_text(&mut app, 80, 24);
    assert!(!message_folded(&app, 0));
    assert!(folded(&app, 0, 1));
    let entry = &app.view_cache().entries()[0];
    assert_eq!(entry.items[0].1.len(), 4);
    assert_eq!(entry.items[1].1.len(), 1);
    assert_eq!(entry.selection, Some(entry.items[1].1));
}

#[test]
fn z_r_clears_all_four_fold_key_types_including_hidden_intent() {
    for scope in [
        None,
        Some(SelectionScope::Message),
        Some(SelectionScope::Block),
    ] {
        let mut app = App::new();
        span_turn(&mut app, 1, 3);
        app.seed_history_entry(HistoryEntry::Error(numbered_lines(4)));
        app.select_for_test(cursor(1, 0));
        chord(&mut app, 'c');
        app.select_for_test(cursor(4, 0));
        chord(&mut app, 'c');
        fold_messages(&mut app, [1, 4]);
        let expected = std::collections::HashSet::from([
            FoldKey::Span { start: 1, end: 2 },
            FoldKey::Span { start: 4, end: 4 },
            FoldKey::Message { history_index: 0 },
            FoldKey::Message { history_index: 1 },
            FoldKey::Message { history_index: 4 },
            FoldKey::Block {
                history_index: 1,
                id: semantic_id(&app, 1, 0),
            },
            FoldKey::Item {
                history_index: 4,
                content_index: 0,
            },
        ]);
        for suffix in ['m', 'M', 'm'] {
            chord(&mut app, suffix);
            assert_eq!(
                fold_keys(&app),
                expected,
                "turn folds preserve manual intent"
            );
        }
        let Some(HistoryEntry::Conversation(entry)) =
            app.conversation_projection_mut().entry_mut(1)
        else {
            panic!("conversation")
        };
        entry.blocks[0].visibility = crate::presentation::BlockVisibility::Diagnostics;
        entry.blocks[1].visibility = crate::presentation::BlockVisibility::Covered;
        select_scope(&mut app, scope, cursor(4, 0));
        rendered_text(&mut app, 100, 35);
        assert_eq!(
            fold_keys(&app),
            expected,
            "hidden intent survives rendering"
        );
        for _ in 0..2 {
            chord_with_modifiers(&mut app, 'R', KeyModifiers::SHIFT);
            assert!(fold_keys(&app).is_empty());
        }
    }
}

#[test]
fn turn_folds_drop_block_scope_only_when_the_selected_entry_is_folded() {
    for suffix in ['M', 'm'] {
        let mut app = App::new();
        span_turn(&mut app, 1, 1);
        span_turn(&mut app, 2, 1);
        app.select_for_test(cursor(0, 0));
        chord(&mut app, suffix);
        assert!(message_folded(&app, 0));
        assert_eq!(app.selection_scope(), Some(SelectionScope::Message));
        assert!(!app.interaction().selection_reveal());

        app.select_for_test(cursor(1, 1));
        chord(&mut app, suffix);
        assert_eq!(app.folds().span_containing(1).is_some(), suffix == 'M');
        assert_eq!(
            app.selection_scope(),
            Some(if suffix == 'M' {
                SelectionScope::Message
            } else {
                SelectionScope::Block
            })
        );

        app.select_for_test(cursor(3, 1));
        chord(&mut app, suffix);
        assert_eq!(app.selection_scope(), Some(SelectionScope::Block));
        assert!(!message_folded(&app, 3));
    }
}

#[test]
fn message_scope_yank_copies_every_visible_block_but_never_tool_output() {
    let args = json!({"command":"pwd"});
    let mut app = App::new();
    app.restore(vec![
        TranscriptItem::Message(assistant_message(vec![
            AssistantContent::Reasoning(zevria_content::reasoning::summaries(vec![
                "thought".into(),
            ])),
            tool_call("tool", None, "command", args.clone()),
            AssistantContent::text("answer"),
        ])),
        TranscriptItem::Message(tool_result_message(
            "tool",
            None,
            "command",
            "SECRET tool output",
        )),
    ]);
    let Some(HistoryEntry::Conversation(entry)) = app.conversation_projection_mut().entry_mut(0)
    else {
        panic!("conversation")
    };
    for visibility in [
        crate::presentation::BlockVisibility::Covered,
        crate::presentation::BlockVisibility::Diagnostics,
    ] {
        entry.blocks.push(crate::presentation::PresentationBlock {
            visibility,
            ..plain_block(
                entry.blocks.len() as u64,
                PresentationRole::Assistant,
                "hidden sentinel",
            )
        });
    }
    app.select_message_for_test(cursor(0, 1));
    let expected = Some(UiAction::Copy {
        text: format!("thought\n\n{args}\n\nanswer"),
    });
    for suffix in ['c', 'o'] {
        chord(&mut app, suffix);
        assert_eq!(app.handle_event(key(KeyCode::Char('y'))), expected);
        assert_eq!(
            app.handle_event(key(KeyCode::Char('y'))),
            expected,
            "yy is also the primary message copy"
        );
    }
    app.handle_event(key(KeyCode::Enter));
    assert_eq!(
        app.handle_event(key(KeyCode::Char('y'))),
        Some(UiAction::Copy {
            text: args.to_string()
        })
    );
    assert_eq!(
        app.handle_event(key(KeyCode::Char('y'))),
        Some(UiAction::Copy {
            text: "SECRET tool output".into()
        })
    );
    app.handle_event(key(KeyCode::Esc));
    assert_eq!(app.handle_event(key(KeyCode::Char('y'))), expected);
}

#[test]
fn message_scope_recall_uses_first_editable_block() {
    let mut app = App::new();
    app.seed_history_entry(history_message(Message::User {
        content: vec![UserContent::text("first"), UserContent::text("second")],
    }));
    app.select_message_for_test(cursor(0, 1));
    assert!(app.can_recall_selected());
    assert!(matches!(
        app.render_parts().chrome,
        crate::app::ComposerChrome::Selecting {
            can_recall: true,
            scope: SelectionScope::Message
        }
    ));
    chord(&mut app, 'c');
    ctrl_e(&mut app);
    assert_eq!(app.input(), "firstsecond");
    assert_eq!(
        app.recalled_edit_target(),
        Some(&TranscriptEditTarget::PromptOrdinal(0))
    );
    let start = editable_ensemble_start("recall-message", EnsembleWorkflow::Review, "inspect me");
    let mut app = idle_app_with_ensemble(start.clone());
    app.select_message_for_test(cursor(0, 1));
    assert!(
        app.can_recall_selected(),
        "message recall on a worker targets its prompt"
    );
    ctrl_e(&mut app);
    assert_eq!(app.input(), start.command());
    assert_eq!(
        app.recalled_edit_target(),
        Some(&TranscriptEditTarget::EnsembleRun(start.run_id))
    );
}

#[test]
fn message_selection_reuses_the_semantic_cache() {
    let mut app = App::new();
    for _ in 0..3 {
        app.seed_history_entry(HistoryEntry::Conversation(ConversationEntry {
            file_selections: Default::default(),
            references: Vec::new(),
            header: None,
            blocks: (0..3)
                .map(|id| plain_block(id, PresentationRole::Assistant, "body"))
                .collect(),
        }));
    }
    app.select_message_for_test(cursor(0, 0));
    rendered_text(&mut app, 80, 24);
    let entries = app.view_cache().rebuilds;
    let blocks = app.view_cache().block_rebuilds;
    app.handle_event(key(KeyCode::Char('j')));
    rendered_text(&mut app, 80, 24);
    assert_eq!(app.view_cache().rebuilds, entries);
    assert_eq!(app.view_cache().block_rebuilds, blocks);
    let entry = &app.view_cache().entries()[1];
    assert_eq!(
        entry.selection,
        Some(RowRange::new(
            entry.items[0].1.start(),
            entry.items[2].1.end()
        ))
    );
    for (_, body) in &entry.items {
        assert!(
            entry.lines[body.start()..body.end()]
                .iter()
                .all(|line| line.style.bg != Some(SELECTION_BG))
        );
    }
    for pair in entry.items.windows(2) {
        let gap = &entry.lines[pair[0].1.end()];
        assert!(gap.spans.is_empty());
        assert_eq!(gap.style, ratatui::style::Style::default());
    }
    rendered_text(&mut app, 80, 24);
    assert_eq!(app.view_cache().rebuilds, entries);
    app.handle_event(key(KeyCode::Enter));
    rendered_text(&mut app, 80, 24);
    assert_eq!(app.view_cache().rebuilds, entries);
    assert_eq!(
        app.view_cache().block_rebuilds,
        blocks,
        "drill-down only changes selection paint"
    );
}

#[test]
fn message_fold_keeps_the_top_row_anchored() {
    for content in [0, 1, 2] {
        let mut app = App::new();
        for _ in 0..4 {
            app.seed_history_entry(HistoryEntry::Conversation(ConversationEntry {
                file_selections: Default::default(),
                references: Vec::new(),
                header: None,
                blocks: (0..3)
                    .map(|id| plain_block(id, PresentationRole::Assistant, &numbered_lines(10)))
                    .collect(),
            }));
        }
        rendered_text(&mut app, 80, 10);
        let offset = app.view_cache().entries()[0].extent();
        let top = offset + app.view_cache().entries()[1].items[content].1.start() + 4;
        app.set_view_for_test(top, false);
        rendered_text(&mut app, 80, 10);
        app.select_message_for_test(cursor(1, content));
        chord(&mut app, 'c');
        rendered_text(&mut app, 80, 10);
        assert_eq!(app.view_scroll(), offset + 1);
        assert!(!app.view_follow());
        let entry = &app.view_cache().entries()[1];
        assert_eq!(entry.height, 2);
        assert_eq!(
            app.view_cache().semantic_anchor(offset + 1),
            Some((1, semantic_id(&app, 1, 0), 1))
        );
        assert_eq!(
            app.view_cache().semantic_anchor(offset + entry.height),
            None,
            "the gap is not part of a folded entry"
        );
        chord(&mut app, 'o');
        rendered_text(&mut app, 80, 10);
        assert_eq!(
            app.view_cache().anchor_row((1, semantic_id(&app, 1, 0), 1)),
            Some(offset + 1)
        );
    }
}

#[test]
fn summary_truncation_counts_wrapped_rows_and_preserves_unicode_at_narrow_widths() {
    let first = format!("  {}", "e\u{301} 👩‍💻 界 words ".repeat(8));
    let history = [history_message(Message::user(format!("{first}\nlast")))];
    let mut folds = FoldState::default();
    folds.fold(FoldKey::Block {
        history_index: 0,
        id: PresentationBlockId(0),
    });
    for width in [1, 2, 4, 12, 20, 24, 30, 40, 80] {
        let mut cache = ConversationCache::default();
        cache.refresh(&history, None, width, false, &FoldState::default());
        let full = cache.entries()[0].items[0].1.len();
        assert!(full > 1);
        cache.refresh(&history, None, width, false, &folds);
        let suffix = format!(" · {} more rows", full - 1);
        let show_count = usize::from(width) > 2 + crate::text::display_width(&suffix);
        let prefix = if width == 1 { "▸" } else { "▸ " };
        let budget = usize::from(width).saturating_sub(
            crate::text::display_width(prefix)
                + if show_count {
                    crate::text::display_width(&suffix)
                } else {
                    0
                },
        );
        let expected = format!(
            "{prefix}{}{}",
            if budget == 0 {
                String::new()
            } else {
                crate::text::truncate_display_width(first.trim_start(), budget)
            },
            if show_count { &suffix } else { "" }
        );
        let entry = &cache.entries()[0];
        assert_eq!(
            line_text(entry.lines.last().unwrap()),
            expected,
            "width {width}"
        );
        assert_eq!(
            entry.items[0].1.len(),
            crate::layout::prepare::wrapped_height(&entry.lines[1..], width)
        );
        assert_eq!(entry.items[0].1.len(), 1);
        assert!(entry.lines.last().unwrap().width() <= usize::from(width));
    }
}

#[test]
fn folding_does_not_expose_normally_hidden_tool_output() {
    let secret = "output must stay hidden\nsecond secret";
    let mut app = App::new();
    app.restore(vec![
        TranscriptItem::Message(assistant_message(vec![tool_call(
            "command",
            None,
            "command",
            json!({"command":"first\nsecond"}),
        )])),
        TranscriptItem::Message(tool_result_message("command", None, "command", secret)),
    ]);
    let (mut acp, mut reducer) = acp_transcript_app();
    apply_agent_event(
        &mut acp,
        &mut reducer,
        AgentRunEvent::ToolCall {
            id: "success".into(),
            title: "success".into(),
            kind: "execute".into(),
            status: "completed".into(),
            content: vec![secret.into()],
            locations: vec![AgentRunLocation {
                path: "src/main.rs".into(),
                line: Some(1),
            }],
            raw_input: None,
            raw_output: None,
        },
    );
    for pane in [&mut app, &mut acp] {
        pane.select_message_for_test(cursor(0, 0));
        for suffix in ['c', 'R'] {
            chord(pane, suffix);
            rendered_text(pane, 80, 20);
            assert!(!laid_out_transcript_text(pane).contains(secret));
            assert!(!laid_out_transcript_text(pane).contains("second secret"));
        }
    }
}

#[test]
fn long_multiline_command_expands_on_enter_zo_za_unfold_all_and_collapses_with_zc() {
    let script = "python3 -B - <<'PY'\nline1 = 1\nline2 = 2\nline3 = 3\nline4 = 4\nline5 = 5\nline6 = 6\nline7 = 7\nline8 = 8\nPY";
    let mut app = App::new();
    app.restore(vec![
        TranscriptItem::Message(assistant_message(vec![tool_call(
            "long-cmd",
            None,
            "command",
            json!({"command": script}),
        )])),
        TranscriptItem::fixture_results(
            tool_result_message("long-cmd", None, "command", "ok"),
            vec![file_metadata(
                "long-cmd",
                None,
                "command",
                ToolCallOutcome::Success,
                Vec::new(),
            )],
            vec![],
        ),
    ]);

    let initial = rendered_text(&mut app, 80, 24);
    assert!(initial.contains("◆ python3 -B - <<'PY' · 8 lines ✓"));
    assert!(initial.contains("  │ line4 = 4"));
    assert!(!initial.contains("line5 = 5"));
    assert!(initial.contains("  │ … 4 more lines"));

    app.select_for_test(cursor(0, 0));
    let selected_frame = rendered_text(&mut app, 100, 24);
    assert!(selected_frame.contains("Enter expand"));

    // Enter expands the default 4-line preview to all lines + closing delimiter.
    assert_eq!(app.handle_event(key(KeyCode::Enter)), None);
    let expanded = rendered_text(&mut app, 80, 24);
    assert!(expanded.contains("  │ line5 = 5"));
    assert!(expanded.contains("  │ line8 = 8"));
    assert!(expanded.contains("  │ PY"));
    assert!(!expanded.contains("more lines"));

    // `za` toggles back to the default 4-line preview, then expands again.
    chord(&mut app, 'a');
    let preview_again = rendered_text(&mut app, 80, 24);
    assert!(!preview_again.contains("line5 = 5"));
    assert!(preview_again.contains("  │ … 4 more lines"));

    chord(&mut app, 'a');
    assert!(rendered_text(&mut app, 80, 24).contains("  │ line8 = 8"));

    // `zc` collapses to the 1-line folded summary; `zo` opens all lines again.
    chord(&mut app, 'c');
    let folded_one_line = rendered_text(&mut app, 80, 24);
    assert!(folded_one_line.contains("▸ ◆ python3 -B - <<'PY' · 8 lines"));
    assert!(!folded_one_line.contains("line1 = 1"));

    chord(&mut app, 'o');
    let reopened = rendered_text(&mut app, 80, 24);
    assert!(reopened.contains("  │ line8 = 8"));
    assert!(reopened.contains("  │ PY"));

    // `zR` unfolds everything including default-preview long commands.
    chord(&mut app, 'a');
    assert!(!rendered_text(&mut app, 80, 24).contains("line8 = 8"));
    chord_with_modifiers(&mut app, 'R', KeyModifiers::SHIFT);
    assert!(rendered_text(&mut app, 80, 24).contains("  │ line8 = 8"));

    // Expanding while executing survives the matching tool result, and clearing
    // history reconciles `expanded_defaults` cleanly.
    let mut live = App::new();
    apply_turn_event(
        &mut live,
        SessionEvent::Turn(TurnEvent::Intermediate {
            turn_id: TEST_TURN_ID,
            attempt_id: None,
            message: assistant_message(vec![tool_call(
                "live-long-cmd",
                None,
                "command",
                json!({"command": script}),
            )]),
        }),
    );
    assert!(rendered_text(&mut live, 80, 24).contains("  │ … 4 more lines"));
    live.select_for_test(cursor(0, 0));
    assert_eq!(live.handle_event(key(KeyCode::Enter)), None);
    assert!(rendered_text(&mut live, 80, 24).contains("  │ line8 = 8"));
    let block_id = semantic_id(&live, 0, 0);
    assert!(live.folds().is_default_expanded(FoldKey::Block {
        history_index: 0,
        id: block_id,
    }));
    apply_turn_event(
        &mut live,
        SessionEvent::Turn(TurnEvent::ToolResults {
            turn_id: TEST_TURN_ID,
            message: tool_result_message("live-long-cmd", None, "command", "ok"),
            metadata: vec![file_metadata(
                "live-long-cmd",
                None,
                "command",
                ToolCallOutcome::Success,
                Vec::new(),
            )],
        }),
    );
    let finished = rendered_text(&mut live, 80, 24);
    assert!(finished.contains("◆ python3 -B - <<'PY' · 8 lines ✓"));
    assert!(finished.contains("  │ line8 = 8"));
    live.restore(Vec::new());
    assert!(live.folds().is_empty());
}

#[test]
fn file_tools_default_collapse_diffs_and_expand_with_enter_zo_za_zc_and_z_r() {
    let cases = [
        (
            "edit",
            json!({"file_path": "src/lib.rs", "replacements": [], "move_to": null}),
            FileChange::Update {
                unified_diff: "@@ -1,1 +1,1 @@\n-let old_edit = 1;\n+let new_edit = 2;\n".into(),
                move_path: None,
            },
            "▸ ◆ edit · src/lib.rs (+1 -1) ✓",
            "◆ edit · src/lib.rs (+1 -1) ✓",
            "new_edit = 2",
        ),
        (
            "write",
            json!({"file_path": "src/new.rs", "content": "fn created() {}\n"}),
            FileChange::Add {
                content: "fn created() {}\n".into(),
            },
            "▸ ◆ write · src/new.rs (+1 -0) ✓",
            "◆ write · src/new.rs (+1 -0) ✓",
            "fn created() {}",
        ),
        (
            "write",
            json!({"file_path": "src/overwrite.rs", "content": "let after = 2;\n"}),
            FileChange::Update {
                unified_diff: diffy::create_patch("let before = 1;\n", "let after = 2;\n")
                    .to_string(),
                move_path: None,
            },
            "▸ ◆ write · src/overwrite.rs (+1 -1) ✓",
            "◆ write · src/overwrite.rs (+1 -1) ✓",
            "let after = 2;",
        ),
        (
            "delete",
            json!({"file_path": "src/old.rs"}),
            FileChange::Delete {
                content: "fn removed() {}\n".into(),
            },
            "▸ ◆ delete · src/old.rs (+0 -1) ✓",
            "◆ delete · src/old.rs (+0 -1) ✓",
            "fn removed() {}",
        ),
    ];

    for (tool_name, args, change, collapsed_header, expanded_header, diff_needle) in cases {
        let mut app = App::new();
        app.restore(vec![
            TranscriptItem::Message(assistant_message(vec![tool_call(
                "file-fold",
                None,
                tool_name,
                args,
            )])),
            TranscriptItem::fixture_results(
                tool_result_message("file-fold", None, tool_name, "ok"),
                vec![file_metadata(
                    "file-fold",
                    None,
                    tool_name,
                    ToolCallOutcome::Success,
                    vec![FileChangeOutput {
                        path: "src/file.rs".into(),
                        change,
                    }],
                )],
                vec![],
            ),
        ]);

        let initial = rendered_text(&mut app, 100, 20);
        assert!(initial.contains(collapsed_header), "{initial}");
        assert!(!initial.contains(diff_needle), "{initial}");
        assert!(!initial.contains("done"), "{initial}");

        app.select_for_test(cursor(0, 0));
        let selected = rendered_text(&mut app, 100, 20);
        assert!(selected.contains("Enter expand"), "{selected}");

        // Enter expands the diff inline; hints switch to text selection.
        assert_eq!(app.handle_event(key(KeyCode::Enter)), None);
        let expanded = rendered_text(&mut app, 100, 20);
        assert!(expanded.contains(expanded_header), "{expanded}");
        assert!(!expanded.contains(collapsed_header), "{expanded}");
        assert!(expanded.contains(diff_needle), "{expanded}");
        assert!(expanded.contains("Enter select text"), "{expanded}");

        // A second Enter on an expanded diff enters Vim text selection.
        assert_eq!(app.handle_event(key(KeyCode::Enter)), None);
        assert_eq!(app.handle_event(key(KeyCode::Char('V'))), None);
        assert_eq!(
            app.handle_event(key(KeyCode::Char('y'))),
            Some(UiAction::Copy {
                text: expanded_header.into(),
            })
        );
        assert_eq!(app.handle_event(key(KeyCode::Esc)), None);

        // `za` toggles back to collapsed, then expands again.
        chord(&mut app, 'a');
        let toggled_closed = rendered_text(&mut app, 100, 20);
        assert!(
            toggled_closed.contains(collapsed_header),
            "{toggled_closed}"
        );
        assert!(!toggled_closed.contains(diff_needle), "{toggled_closed}");
        assert!(toggled_closed.contains("Enter expand"), "{toggled_closed}");

        chord(&mut app, 'a');
        assert!(rendered_text(&mut app, 100, 20).contains(diff_needle));

        // `zc` collapses the diff; `zo` opens it again.
        chord(&mut app, 'c');
        let closed = rendered_text(&mut app, 100, 20);
        assert!(closed.contains(collapsed_header), "{closed}");
        assert!(!closed.contains(diff_needle), "{closed}");
        assert!(!closed.contains("more rows"), "{closed}");

        chord(&mut app, 'o');
        assert!(rendered_text(&mut app, 100, 20).contains(diff_needle));

        // `zR` unfolds everything including default-collapsed file diffs.
        chord(&mut app, 'a');
        assert!(!rendered_text(&mut app, 100, 20).contains(diff_needle));
        chord_with_modifiers(&mut app, 'R', KeyModifiers::SHIFT);
        assert!(rendered_text(&mut app, 100, 20).contains(diff_needle));
    }
}

#[test]
fn large_write_overwrite_and_large_add_delete_stay_bounded_and_readable_when_opened() {
    // Full-context write overwrite of a 1,600-line file changing line 1,250.
    let original = (1..=1_600)
        .map(|i| format!("let value_{i:04} = {i};\n"))
        .collect::<String>();
    let updated = original.replacen("let value_1250 = 1250;", "let value_1250 = 4242;", 1);
    let mut options = diffy::DiffOptions::new();
    options.set_context_len(1_600);
    let full_context = options.create_patch(&original, &updated).to_string();

    let mut overwrite_app = App::new();
    overwrite_app.restore(vec![
        TranscriptItem::Message(assistant_message(vec![tool_call(
            "big-overwrite",
            None,
            "write",
            json!({"file_path": "src/big.rs", "content": updated}),
        )])),
        TranscriptItem::fixture_results(
            tool_result_message("big-overwrite", None, "write", "wrote big.rs"),
            vec![file_metadata(
                "big-overwrite",
                None,
                "write",
                ToolCallOutcome::Success,
                vec![FileChangeOutput {
                    path: "src/big.rs".into(),
                    change: FileChange::Update {
                        unified_diff: full_context,
                        move_path: None,
                    },
                }],
            )],
            vec![],
        ),
    ]);

    let _ = rendered_text(&mut overwrite_app, 100, 24);
    assert_eq!(overwrite_app.view_cache().entries()[0].height, 2);
    overwrite_app.select_for_test(cursor(0, 0));
    assert_eq!(overwrite_app.handle_event(key(KeyCode::Enter)), None);
    let _ = rendered_text(&mut overwrite_app, 100, 24);
    let opened = laid_out_transcript_text(&overwrite_app);
    assert!(
        opened.contains("◆ write · src/big.rs (+1 -1) ✓"),
        "{opened}"
    );
    assert!(opened.contains("@@ -1247,7 +1247,7 @@"), "{opened}");
    assert!(opened.contains("1250 - let value_1250 = 1250;"), "{opened}");
    assert!(opened.contains("1250 + let value_1250 = 4242;"), "{opened}");
    assert!(!opened.contains("value_0001"), "{opened}");
    assert!(!opened.contains("diff truncated"), "{opened}");

    // Large Add / Delete files (>1,000 lines) remain bounded when expanded.
    let huge = (0..1_010)
        .map(|i| format!("let huge_{i} = {i};\n"))
        .collect::<String>();
    for (tool_name, change) in [
        (
            "write",
            FileChange::Add {
                content: huge.clone(),
            },
        ),
        ("delete", FileChange::Delete { content: huge }),
    ] {
        let args = if tool_name == "write" {
            json!({"file_path": "src/huge.rs", "content": ""})
        } else {
            json!({"file_path": "src/huge.rs"})
        };
        let mut app = App::new();
        app.restore(vec![
            TranscriptItem::Message(assistant_message(vec![tool_call(
                "huge-file",
                None,
                tool_name,
                args,
            )])),
            TranscriptItem::fixture_results(
                tool_result_message("huge-file", None, tool_name, "ok"),
                vec![file_metadata(
                    "huge-file",
                    None,
                    tool_name,
                    ToolCallOutcome::Success,
                    vec![FileChangeOutput {
                        path: "src/huge.rs".into(),
                        change,
                    }],
                )],
                vec![],
            ),
        ]);
        let _ = rendered_text(&mut app, 100, 20);
        assert_eq!(app.view_cache().entries()[0].height, 2);
        app.select_for_test(cursor(0, 0));
        assert_eq!(app.handle_event(key(KeyCode::Enter)), None);
        let _ = rendered_text(&mut app, 100, 20);
        let expanded = laid_out_transcript_text(&app);
        assert!(expanded.contains("huge_0"), "{expanded}");
        assert!(
            expanded.contains("diff truncated after 1000 rendered lines"),
            "{expanded}"
        );
        assert!(!expanded.contains("huge_1009"), "{expanded}");
    }
}

#[test]
fn partial_failed_edit_keeps_diagnostic_visible_while_diff_is_collapsible() {
    let mut app = App::new();
    app.restore(vec![
        TranscriptItem::Message(assistant_message(vec![tool_call(
            "partial-edit",
            None,
            "edit",
            json!({"file_path": "src/partial.rs", "replacements": [], "move_to": null}),
        )])),
        TranscriptItem::fixture_results(
            tool_result_message("partial-edit", None, "edit", "partial failure"),
            vec![
                file_metadata(
                    "partial-edit",
                    None,
                    "edit",
                    ToolCallOutcome::Partial,
                    vec![FileChangeOutput {
                        path: "src/partial.rs".into(),
                        change: FileChange::Update {
                            unified_diff: "@@ -1,1 +1,1 @@\n-old_surviving\n+new_surviving\n"
                                .into(),
                            move_path: None,
                        },
                    }],
                )
                .with_diagnostic("second hunk failed\nline 2 diagnostic"),
            ],
            vec![],
        ),
    ]);

    let initial = rendered_text(&mut app, 100, 20);
    assert!(
        initial.contains("▸ ◆ edit · src/partial.rs (+1 -1) ✗"),
        "{initial}"
    );
    assert!(initial.contains("second hunk failed"), "{initial}");
    assert!(!initial.contains("new_surviving"), "{initial}");

    app.select_for_test(cursor(0, 0));
    assert!(rendered_text(&mut app, 100, 20).contains("Enter expand"));

    // Enter expands the surviving diff while keeping diagnostics visible.
    assert_eq!(app.handle_event(key(KeyCode::Enter)), None);
    let expanded = rendered_text(&mut app, 100, 20);
    assert!(
        expanded.contains("◆ edit · src/partial.rs (+1 -1) ✗"),
        "{expanded}"
    );
    assert!(expanded.contains("second hunk failed"), "{expanded}");
    assert!(expanded.contains("new_surviving"), "{expanded}");

    // `za` collapses the diff back while keeping diagnostics visible.
    chord(&mut app, 'a');
    let diag_only = rendered_text(&mut app, 100, 20);
    assert!(
        diag_only.contains("▸ ◆ edit · src/partial.rs (+1 -1) ✗"),
        "{diag_only}"
    );
    assert!(diag_only.contains("second hunk failed"), "{diag_only}");
    assert!(!diag_only.contains("new_surviving"), "{diag_only}");

    // `zc` folds the entire block (diagnostics + diff) to one preview line.
    chord(&mut app, 'c');
    let folded_one = rendered_text(&mut app, 100, 20);
    assert!(
        folded_one.contains("▸ ◆ edit · src/partial.rs (+1 -1) ✗ · 2 more rows"),
        "{folded_one}"
    );
    assert!(!folded_one.contains("second hunk failed"), "{folded_one}");

    // `zo` reopens both diagnostics and diff.
    chord(&mut app, 'o');
    let reopened = rendered_text(&mut app, 100, 20);
    assert!(reopened.contains("second hunk failed"), "{reopened}");
    assert!(reopened.contains("new_surviving"), "{reopened}");
}

#[test]
fn non_expandable_file_changes_omit_disclosure_and_enter_text_selection_directly() {
    for (tool_name, args, change, expected_header, expected_notice) in [
        (
            "write",
            json!({"file_path": "empty.rs", "content": ""}),
            FileChange::Add {
                content: String::new(),
            },
            "◆ write · empty.rs (+0 -0) ✓",
            None,
        ),
        (
            "write",
            json!({"file_path": "same.rs", "content": "same"}),
            FileChange::Update {
                unified_diff: String::new(),
                move_path: None,
            },
            "◆ write · same.rs (+0 -0) ✓",
            None,
        ),
        (
            "delete",
            json!({"file_path": "bin.dat"}),
            FileChange::Omitted {
                operation: FileChangeOperation::Delete,
                reason: "deleted file content unavailable: invalid UTF-8".into(),
                added: 0,
                removed: 0,
                bytes: 512,
            },
            "◆ delete · bin.dat (+0 -0) ✓",
            Some("diff omitted (512 bytes): deleted file content unavailable: invalid UTF-8"),
        ),
    ] {
        let mut app = App::new();
        app.restore(vec![
            TranscriptItem::Message(assistant_message(vec![tool_call(
                "non-expandable",
                None,
                tool_name,
                args,
            )])),
            TranscriptItem::fixture_results(
                tool_result_message("non-expandable", None, tool_name, "ok"),
                vec![file_metadata(
                    "non-expandable",
                    None,
                    tool_name,
                    ToolCallOutcome::Success,
                    vec![FileChangeOutput {
                        path: "file".into(),
                        change,
                    }],
                )],
                vec![],
            ),
        ]);
        app.select_for_test(cursor(0, 0));
        let rendered = rendered_text(&mut app, 100, 20);
        assert!(rendered.contains(expected_header), "{rendered}");
        assert!(!rendered.contains("▸ ◆"), "{rendered}");
        assert!(rendered.contains("Enter select text"), "{rendered}");
        if let Some(notice) = expected_notice {
            assert!(rendered.contains(notice), "{rendered}");
        }
    }
}

#[test]
fn opening_turn_fold_summary_preserves_default_collapsed_and_user_expanded_file_diffs() {
    let mut app = App::new();
    start_span_turn(&mut app, 1, "edit two files");
    span_call(
        &mut app,
        1,
        1,
        assistant_message(vec![
            tool_call(
                "edit-1",
                None,
                "edit",
                json!({"file_path": "src/one.rs", "replacements": [], "move_to": null}),
            ),
            tool_call(
                "write-2",
                None,
                "write",
                json!({"file_path": "src/two.rs", "content": "fn two() {}\n"}),
            ),
        ]),
        false,
    );
    app.reduce_without_effects(SessionEvent::Turn(TurnEvent::ToolResults {
        turn_id: TurnId::new(1),
        message: Message::User {
            content: vec![
                UserContent::tool_result(
                    zevria_foundation::message::CallId::from_wire("edit-1"),
                    zevria_foundation::message::ToolName::new("edit").unwrap(),
                    vec![ToolResultContent::text("ok")],
                ),
                UserContent::tool_result(
                    zevria_foundation::message::CallId::from_wire("write-2"),
                    zevria_foundation::message::ToolName::new("write").unwrap(),
                    vec![ToolResultContent::text("ok")],
                ),
            ],
        },
        metadata: vec![
            file_metadata(
                "edit-1",
                None,
                "edit",
                ToolCallOutcome::Success,
                vec![FileChangeOutput {
                    path: "src/one.rs".into(),
                    change: FileChange::Update {
                        unified_diff: "@@ -1,1 +1,1 @@\n-one_old\n+one_new\n".into(),
                        move_path: None,
                    },
                }],
            ),
            file_metadata(
                "write-2",
                None,
                "write",
                ToolCallOutcome::Success,
                vec![FileChangeOutput {
                    path: "src/two.rs".into(),
                    change: FileChange::Add {
                        content: "fn two() {}\n".into(),
                    },
                }],
            ),
        ],
    }));
    span_call(&mut app, 1, 2, Message::assistant("All done."), true);

    // Manually expand only the first edit before running `zm`.
    app.select_for_test(cursor(1, 0));
    assert_eq!(app.handle_event(key(KeyCode::Enter)), None);
    let pre = rendered_text(&mut app, 100, 30);
    assert!(pre.contains("one_new"), "{pre}");
    assert!(!pre.contains("fn two()"), "{pre}");

    // `zm` folds the intermediate tool entry into a span summary.
    chord(&mut app, 'm');
    let folded_turn = rendered_text(&mut app, 100, 30);
    assert!(folded_turn.contains("2 tool calls"), "{folded_turn}");
    assert!(!folded_turn.contains("one_new"), "{folded_turn}");
    assert!(!folded_turn.contains("fn two()"), "{folded_turn}");

    // Opening the folded span reveals the previously expanded edit expanded,
    // while keeping the never-expanded write diff collapsed.
    app.select_message_for_test(cursor(1, 0));
    chord(&mut app, 'o');
    let opened_span = rendered_text(&mut app, 100, 30);
    assert!(
        opened_span.contains("◆ edit · src/one.rs (+1 -1) ✓"),
        "{opened_span}"
    );
    assert!(opened_span.contains("one_new"), "{opened_span}");
    assert!(
        opened_span.contains("▸ ◆ write · src/two.rs (+1 -0) ✓"),
        "{opened_span}"
    );
    assert!(!opened_span.contains("fn two()"), "{opened_span}");

    // `zR` expands everything including the remaining default-collapsed write diff.
    chord_with_modifiers(&mut app, 'R', KeyModifiers::SHIFT);
    let unfolded_all = rendered_text(&mut app, 100, 30);
    assert!(unfolded_all.contains("one_new"), "{unfolded_all}");
    assert!(unfolded_all.contains("fn two()"), "{unfolded_all}");
}

#[test]
fn non_native_file_tools_update_plan_and_acp_keep_existing_expanded_diffs() {
    // ACP tool with file_changes stays expanded by default (out of native edit/write/delete scope).
    let (mut acp, mut reducer) = acp_transcript_app();
    apply_agent_event(
        &mut acp,
        &mut reducer,
        AgentRunEvent::ToolCall {
            id: "acp-edit".into(),
            title: "src/acp.rs".into(),
            kind: "edit".into(),
            status: "completed".into(),
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            raw_output: Some(json!({
                "type": "file_changes",
                "data": [{
                    "path": "src/acp.rs",
                    "change": {
                        "type": "update",
                        "unified_diff": "@@ -1,1 +1,1 @@\n-acp_old\n+acp_new\n",
                        "move_path": null
                    }
                }]
            })),
        },
    );
    let _ = rendered_text(&mut acp, 100, 20);
    // Attach typed metadata directly onto the ACP presentation block to match runtime projection.
    if let Some(HistoryEntry::Conversation(entry)) = acp.conversation.entry_mut(0)
        && let Some(block) = entry.blocks.first_mut()
        && let PresentationBlockKind::Tool(PresentedTool::Acp(tool)) = &mut block.kind
    {
        tool.metadata = Some(file_metadata(
            "acp-edit",
            None,
            "edit",
            ToolCallOutcome::Success,
            vec![FileChangeOutput {
                path: "src/acp.rs".into(),
                change: FileChange::Update {
                    unified_diff: "@@ -1,1 +1,1 @@\n-acp_old\n+acp_new\n".into(),
                    move_path: None,
                },
            }],
        ));
        block.revision += 1;
    }
    let acp_text = rendered_text(&mut acp, 100, 20);
    assert!(acp_text.contains("acp_new"), "{acp_text}");
    assert!(!acp_text.contains("▸ ◆"), "{acp_text}");
}
