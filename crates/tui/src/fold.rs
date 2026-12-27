//! Terminal-specific selection and default disclosure policy.

use zevria_presentation::conversation::{
    ConversationState, HistoryEntry, Selection, SelectionScope,
};
pub(crate) use zevria_presentation::fold::*;

pub(crate) fn for_selection(
    conversation: &ConversationState,
    selection: Selection,
    scope: SelectionScope,
    diagnostics_visible: bool,
) -> Option<FoldKey> {
    let Selection {
        history_index,
        content_index,
    } = selection;
    let entry = conversation.entry(history_index)?;
    if entry.is_implementation_prompt() {
        // Both selection scopes open the same single prompt item.
        return (content_index == 0).then_some(FoldKey::ImplementationPrompt { history_index });
    }
    if scope == SelectionScope::Message {
        return entry
            .message_fold_eligible(diagnostics_visible)
            .then_some(FoldKey::Message { history_index });
    }
    if !entry.index_is_selectable(content_index, diagnostics_visible) {
        return None;
    }
    Some(match conversation.selection_identity(selection) {
        Some(id) => FoldKey::Block { history_index, id },
        None => FoldKey::Item {
            history_index,
            content_index,
        },
    })
}

pub(crate) trait TerminalFolds {
    fn is_default_collapsed_block(&self, history: &[HistoryEntry], key: FoldKey) -> bool;
    fn open(&mut self, history: &[HistoryEntry], key: FoldKey, diagnostics_visible: bool);
    fn unfold_all(&mut self, history: &[HistoryEntry]);
}

impl TerminalFolds for FoldState {
    fn is_default_collapsed_block(&self, history: &[HistoryEntry], key: FoldKey) -> bool {
        !self.contains(key)
            && !self.is_default_expanded(key)
            && is_default_collapsed_block_key(history, key)
    }

    fn open(&mut self, history: &[HistoryEntry], key: FoldKey, diagnostics_visible: bool) {
        let group = self.group(history, key, diagnostics_visible);
        let expand_nested_defaults = group.len() == 1 && self.mode(group[0]) != FoldMode::Summary;
        for member in group {
            self.unfold(member);
            if expand_nested_defaults && is_default_collapsed_block_key(history, member) {
                self.expand_default(member);
            }
        }
    }

    fn unfold_all(&mut self, history: &[HistoryEntry]) {
        self.clear();
        for (history_index, entry) in history.iter().enumerate() {
            if entry.is_implementation_prompt() {
                self.unfold(FoldKey::ImplementationPrompt { history_index });
            } else if let HistoryEntry::Conversation(entry) = entry {
                for block in &entry.blocks {
                    if crate::layout::prepare::is_default_collapsed_block(block) {
                        self.expand_default(FoldKey::Block {
                            history_index,
                            id: block.id,
                        });
                    }
                }
            }
        }
    }
}

pub(crate) fn is_default_collapsed_block_key(history: &[HistoryEntry], key: FoldKey) -> bool {
    let FoldKey::Block { history_index, id } = key else {
        return false;
    };
    let Some(HistoryEntry::Conversation(entry)) = history.get(history_index) else {
        return false;
    };
    entry
        .blocks
        .iter()
        .find(|block| block.id == id)
        .is_some_and(crate::layout::prepare::is_default_collapsed_block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use zevria_foundation::message::Message;
    use zevria_presentation::blocks::{BlockVisibility, DisplayTurn, NativeHeader};
    use zevria_presentation::conversation::{EnsembleHistory, ToolCallStatus};
    use zevria_presentation::{
        blocks::{PresentationBlockId, PresentationBlockKind},
        status_icon::StatusIcon,
    };

    #[test]
    fn preview_uses_only_provider_text() {
        assert_eq!(
            preview_line("\n\n### **Trace** the [source](file.rs) with `rg`\nnext line"),
            "Trace the source with rg"
        );
        assert_eq!(preview_line(" \n "), "");
    }
    fn message(text: &str) -> HistoryEntry {
        HistoryEntry::from_message(Message::user(text), ToolCallStatus::Finished).unwrap()
    }

    fn selection(history_index: usize, content_index: usize) -> Selection {
        Selection {
            history_index,
            content_index,
        }
    }

    #[test]
    fn selection_keys_use_stable_ids_and_exclude_dividers_and_invalid_items() {
        let mut conversation = ConversationState::default();
        conversation.push_entry(message("body"));
        conversation.push_entry(HistoryEntry::Error("error".into()));
        conversation.push_entry(HistoryEntry::Compaction(
            zevria_presentation::compaction::TEST_CHECKPOINT,
        ));
        assert_eq!(
            for_selection(&conversation, selection(0, 0), SelectionScope::Block, false),
            Some(FoldKey::Block {
                history_index: 0,
                id: PresentationBlockId(0),
            })
        );
        assert_eq!(
            for_selection(&conversation, selection(1, 0), SelectionScope::Block, false),
            Some(FoldKey::Item {
                history_index: 1,
                content_index: 0,
            })
        );
        for selected in [
            selection(2, 0),
            selection(0, 1),
            selection(1, 1),
            selection(3, 0),
        ] {
            assert_eq!(
                for_selection(&conversation, selected, SelectionScope::Block, false),
                None
            );
        }
        for history_index in [0, 1] {
            assert_eq!(
                for_selection(
                    &conversation,
                    selection(history_index, 0),
                    SelectionScope::Message,
                    false
                ),
                Some(FoldKey::Message { history_index }),
            );
        }
        assert_eq!(
            for_selection(
                &conversation,
                selection(2, 0),
                SelectionScope::Message,
                false
            ),
            None
        );
        assert!(!EntryFolds::none().is_message_folded());
        assert!(!EntryFolds::none().is_block_folded(PresentationBlockId(0)));
        assert!(!EntryFolds::none().is_item_folded(0));
    }

    #[test]
    fn hidden_conversation_blocks_are_not_fold_targets() {
        let mut conversation = ConversationState::default();
        let HistoryEntry::Conversation(mut entry) = message("diagnostic") else {
            unreachable!()
        };
        entry.blocks[0].visibility = BlockVisibility::Diagnostics;
        conversation.push_entry(HistoryEntry::Conversation(entry));
        for scope in [SelectionScope::Block, SelectionScope::Message] {
            assert!(for_selection(&conversation, selection(0, 0), scope, false).is_none());
            assert!(for_selection(&conversation, selection(0, 0), scope, true).is_some());
        }
    }

    #[test]
    fn local_actions_preserve_nested_intent() {
        let span = FoldKey::Span { start: 1, end: 2 };
        let message = FoldKey::Message { history_index: 1 };
        let block = FoldKey::Block {
            history_index: 1,
            id: PresentationBlockId(3),
        };
        let item = FoldKey::Item {
            history_index: 2,
            content_index: 0,
        };
        let mut folds = FoldState::default();
        for key in [block, item, message, span] {
            folds.fold(key);
            folds.fold(key);
        }
        assert_eq!(folds.entry(1).span(), Some(SpanRole::Summary { end: 2 }));
        folds.unfold(span);
        folds.unfold(span);
        assert_eq!(folds.entry(2).span(), None);
        assert!(folds.entry(1).is_message_folded());
        folds.toggle(message);
        assert!(!folds.entry(1).is_message_folded());
        assert!(folds.entry(1).is_block_folded(PresentationBlockId(3)));
        assert!(folds.entry(2).is_item_folded(0));
        folds.unfold_all(&[]);
        assert_eq!(folds, FoldState::default());
    }

    fn prompt(text: &str, turn: usize) -> HistoryEntry {
        let HistoryEntry::Conversation(mut entry) = message(text) else {
            unreachable!()
        };
        entry.header = Some(NativeHeader::Prompt(DisplayTurn(turn)));
        HistoryEntry::Conversation(entry)
    }

    fn state(entries: impl IntoIterator<Item = HistoryEntry>) -> ConversationState {
        let mut conversation = ConversationState::default();
        for entry in entries {
            conversation.push_entry(entry);
        }
        conversation
    }

    fn block_key(conversation: &ConversationState, row: usize, part: usize) -> FoldKey {
        for_selection(
            conversation,
            selection(row, part),
            SelectionScope::Block,
            true,
        )
        .unwrap()
    }

    use zevria_presentation::fold::fixtures::{indexed_response, live_and_restored, tool_round};

    #[test]
    fn digests_pluralize_and_aggregate_status_without_a_default_glyph() {
        let mut digest = ActivityDigest::default();
        assert_eq!(digest.label(), "");
        digest += ActivityDigest {
            thoughts: 1,
            searches: 2,
            status: Some(StatusIcon::Done),
            ..ActivityDigest::default()
        };
        digest += ActivityDigest {
            pages: 1,
            web_other: 2,
            notices: 1,
            status: Some(StatusIcon::Failed),
            ..ActivityDigest::default()
        };
        digest += ActivityDigest {
            notes: 2,
            images: 1,
            ..ActivityDigest::default()
        };
        assert_eq!(
            digest.label(),
            "1 thought · 2 searches · 1 page · 2 web actions · 2 notes · 1 notice · 1 image"
        );
        assert_eq!(digest.status, Some(StatusIcon::Failed));
    }

    #[test]
    fn visible_runs_skip_hidden_diagnostics_and_stop_at_answer_parts() {
        use zevria_transcript::TranscriptItem;
        let mut conversation = ConversationState::default();
        conversation.restore(vec![
            TranscriptItem::Message(Message::user("prompt")),
            indexed_response(),
        ]);
        let HistoryEntry::Conversation(entry) = conversation.entry_mut(1).unwrap() else {
            unreachable!()
        };
        let mut hidden = entry.blocks[0].clone();
        hidden.id = PresentationBlockId(u64::MAX);
        hidden.visibility = BlockVisibility::Diagnostics;
        hidden.kind = PresentationBlockKind::Error("hidden diagnostic".into());
        entry.blocks.insert(1, hidden);
        let mut folds = FoldState::default();
        folds.fold_turns(&conversation, false, TurnFold::AllFinals);
        let HistoryEntry::Conversation(entry) = conversation.entry(1).unwrap() else {
            unreachable!()
        };
        let modes = folds.entry(1).block_folds(entry, false);
        assert!(
            matches!(modes[0], BlockFold::Activity(d) if d.notes == 1 && d.searches == 1 && d.notices == 0)
        );
        assert_eq!(
            modes[1..5],
            [
                BlockFold::Expanded,
                BlockFold::Merged,
                BlockFold::Expanded,
                BlockFold::Expanded
            ]
        );
        assert!(matches!(modes[5], BlockFold::Activity(d) if d.pages == 1 && d.web_other == 1));
        assert_eq!(modes[6], BlockFold::Merged);
        let first = block_key(&conversation, 1, 0);
        let search = block_key(&conversation, 1, 2);
        assert_eq!(
            folds.representative(conversation.history(), search, false),
            first
        );
        assert_eq!(
            folds.group(conversation.history(), search, false),
            [first, search]
        );
        folds.open(conversation.history(), first, false);
        assert!(!folds.contains(first) && !folds.contains(search));
        assert!(folds.contains(block_key(&conversation, 1, 5)));
    }

    #[test]
    fn stream_snapshot_uses_one_activity_run() {
        let HistoryEntry::Conversation(entry) =
            HistoryEntry::from_message(tool_round(), ToolCallStatus::Executing).unwrap()
        else {
            unreachable!()
        };
        let modes = EntryFolds::stream(true).block_folds(&entry, false);
        assert!(matches!(modes[0], BlockFold::Activity(d) if d.notes == 1 && d.tool_calls == 1));
        assert_eq!(modes[1], BlockFold::Merged);
    }

    #[test]
    fn span_absorbs_leading_activity_and_opens_it_without_touching_nested_folds() {
        use zevria_transcript::TranscriptItem;
        let mut conversation = ConversationState::default();
        conversation.restore(vec![
            TranscriptItem::Message(Message::user("prompt")),
            TranscriptItem::Message(tool_round()),
            indexed_response(),
        ]);
        let mut folds = FoldState::default();
        let nested = block_key(&conversation, 1, 0);
        folds.fold(nested);
        folds.fold_turns(&conversation, false, TurnFold::AllFinals);
        let history = conversation.history();
        let span = FoldKey::Span { start: 1, end: 1 };
        let lead = block_key(&conversation, 2, 0);
        let search = block_key(&conversation, 2, 1);
        let HistoryEntry::Conversation(entry) = &history[2] else {
            unreachable!()
        };
        let modes = folds.entry(2).block_folds(entry, false);
        assert_eq!(
            modes[..3],
            [BlockFold::Merged, BlockFold::Merged, BlockFold::Expanded]
        );
        assert_eq!(folds.representative(history, search, false), span);
        assert_eq!(folds.group(history, span, false), [span, lead, search]);
        let summary = folds.span_summary(history, 1, false);
        assert_eq!(summary.answer, None);
        assert_eq!(summary.digest.label(), "1 tool call · 1 search · 2 notes");
        folds.open(history, span, false);
        assert!(
            [span, lead, search]
                .into_iter()
                .all(|key| !folds.contains(key))
        );
        assert_eq!(folds.mode(nested), FoldMode::Preview);
        assert!(folds.contains(block_key(&conversation, 2, 4)));
    }

    #[test]
    fn older_answer_preview_excludes_all_final_parts_and_reconciles_the_first_identity() {
        use zevria_transcript::restored_attempt;
        let item = indexed_response();
        let attempt = restored_attempt(&item, 0).unwrap();
        let mut conversation = state([prompt("first prompt", 1)]);
        conversation.update_response_attempt(attempt.clone());
        conversation.complete_response(item.display_message().unwrap(), Some(&attempt.id), None);
        conversation.push_entry(prompt("second prompt", 2));
        let mut folds = FoldState::default();
        folds.fold_turns(&conversation, false, TurnFold::LastFinal);
        let summary = folds.span_summary(conversation.history(), 1, false);
        assert_eq!(summary.answer.as_deref(), Some("First part"));
        assert_eq!(
            summary.digest.label(),
            "1 search · 1 page · 1 web action · 1 note"
        );
        let source = &attempt.presentation.last().unwrap().source;
        let HistoryEntry::Conversation(entry) = conversation.entry_mut(1).unwrap() else {
            unreachable!()
        };
        let first = entry
            .blocks
            .iter()
            .position(|block| block.primary_copy() == "First part")
            .unwrap();
        let old = entry.blocks.remove(first).id;
        conversation.alias_attempt_part((1, old), &attempt.id, source);
        let (_, new) = conversation.resolved_identity((1, old));
        assert_ne!(old, new);
        folds.reconcile(&conversation);
        assert!(
            folds
                .span_summary(conversation.history(), 1, false)
                .answer
                .as_deref()
                .is_some_and(|line| line.starts_with("Second"))
        );
        let HistoryEntry::Conversation(entry) = conversation.entry_mut(1).unwrap() else {
            unreachable!()
        };
        entry.blocks.retain(|block| block.id != new);
        folds.reconcile(&conversation);
        assert_eq!(
            folds.span_summary(conversation.history(), 1, false).answer,
            None
        );
    }

    #[test]
    fn bulk_folds_set_final_answer_visibility_for_live_and_restored_turns() {
        for (state, final_rows) in live_and_restored() {
            let conversation = &state;
            let mut folds = FoldState::default();
            for row in final_rows {
                for key in [
                    FoldKey::Message { history_index: row },
                    block_key(conversation, row, 2),
                    block_key(conversation, row, 3),
                ] {
                    folds.fold(key);
                }
            }
            let manual_tool = block_key(conversation, 1, 1);
            folds.fold(manual_tool);
            for action in [
                TurnFold::AllFinals,
                TurnFold::LastFinal,
                TurnFold::AllFinals,
            ] {
                folds.fold_turns(conversation, false, action);
                for (i, row) in final_rows.into_iter().enumerate() {
                    if i == 0 && action == TurnFold::LastFinal {
                        assert_eq!(folds.span_containing(row), Some((row - 1, row + 2)));
                        continue;
                    }
                    assert_eq!(folds.entry(row).span(), None);
                    assert!(!folds.entry(row).is_message_folded());
                    for part in [2, 3] {
                        assert_eq!(
                            folds.mode(block_key(conversation, row, part)),
                            FoldMode::Expanded
                        );
                    }
                    for part in [0, 1, 4, 5] {
                        assert_eq!(
                            folds.mode(block_key(conversation, row, part)),
                            FoldMode::Summary
                        );
                    }
                    assert_eq!(folds.span_containing(row + 1), Some((row + 1, row + 2)));
                }
                assert_eq!(folds.mode(manual_tool), FoldMode::Preview);
                let before = folds.clone();
                folds.fold_turns(conversation, false, action);
                assert_eq!(folds, before);
            }
            let web = block_key(conversation, final_rows[1], 1);
            folds.toggle(web);
            assert_eq!(folds.mode(web), FoldMode::Expanded);
            folds.fold(web);
            assert_eq!(folds.mode(web), FoldMode::Preview);
            folds.unfold_all(&[]);
            assert_eq!(folds, FoldState::default());
        }
    }

    #[test]
    fn display_boundaries_keep_plan_outputs_and_dividers_but_not_prompt_only_turns() {
        use zevria_workflow::{
            EnsembleRunId, EnsembleWorkflow, PlanArtifact, PlanHandoff, PlanId, PlanVersion,
        };
        let artifact = PlanArtifact {
            version: PlanVersion {
                id: PlanId::new(),
                revision: 1,
            },
            title: "Plan".into(),
            markdown: "Plan body".into(),
            source_turn_id: zevria_foundation::TurnId::new(1),
        };
        let mut conversation = state([
            message("leading prompt"),
            HistoryEntry::from_message(
                Message::assistant("leading output"),
                ToolCallStatus::Finished,
            )
            .unwrap(),
            prompt("first", 1),
            HistoryEntry::PlanArtifact(artifact.clone()),
            HistoryEntry::Compaction(zevria_presentation::compaction::TEST_CHECKPOINT),
        ]);
        conversation.complete_response(Message::assistant("Plan prose"), None, None);
        conversation.push_entry(HistoryEntry::PlanHandoff(
            PlanHandoff::new(
                zevria_workflow::PlanImplementationId::new(),
                artifact,
                "source",
            ),
            Some(NativeHeader::Prompt(DisplayTurn(2))),
        ));
        conversation.complete_response(Message::assistant("handoff answer"), None, None);
        conversation.push_entry(HistoryEntry::Ensemble(EnsembleHistory {
            header: Some(NativeHeader::Prompt(DisplayTurn(3))),
            run_id: EnsembleRunId::from_string("span-ensemble"),
            workflow: EnsembleWorkflow::Review,
            prompt: "review".into(),
            workers: Vec::new(),
            baseline: None,
        }));
        let mut folds = FoldState::default();
        let manual_plan = FoldKey::Item {
            history_index: 3,
            content_index: 0,
        };
        folds.fold(manual_plan);
        folds.fold_turns(&conversation, false, TurnFold::AllFinals);
        assert!(!folds.contains(manual_plan));
        for row in [1, 3, 4, 7] {
            assert_eq!(folds.entry(row).span(), None);
            assert!(!folds.entry(row).is_message_folded());
        }
        assert_eq!(folds.span_containing(0), Some((0, 0)));
        assert_eq!(
            folds.span_containing(5),
            Some((5, 5)),
            "Plan, not closing prose"
        );
        for row in [2, 6, 8] {
            assert_eq!(folds.entry(row).message_mode(), FoldMode::Summary);
        }
        folds.fold_turns(&conversation, false, TurnFold::LastFinal);
        for row in [1, 3, 7] {
            assert!(
                folds.span_containing(row).is_some(),
                "no previous answer fallback"
            );
        }
        assert_eq!(folds.span_containing(4), None);
        assert_eq!(
            folds.span_summary(conversation.history(), 3, false),
            SpanSummary {
                digest: ActivityDigest::default(),
                answer: Some("Plan body".into()),
            }
        );
        assert!(folds.entry(8).is_message_folded());
    }

    #[test]
    fn in_place_previews_fold_by_id_and_open_on_commit_not_on_revision() {
        use zevria_transcript::restored_attempt;
        let item = indexed_response();
        let mut attempt = restored_attempt(&item, 0).unwrap();
        let later = attempt.presentation.split_off(2);
        let mut conversation = state([prompt("prompt", 1)]);
        conversation.update_response_attempt(attempt.clone());
        let first = block_key(&conversation, 1, 2);
        let mut folds = FoldState::default();
        let old_web = block_key(&conversation, 1, 1);
        folds.fold(old_web);
        folds.fold_turns(&conversation, false, TurnFold::LastFinal);
        assert_eq!(folds.mode(first), FoldMode::Summary);
        assert!(!folds.entry(1).is_message_folded() && folds.entry(1).span().is_none());
        attempt.presentation.extend(later);
        attempt.touch();
        conversation.update_response_attempt(attempt.clone());
        folds.reconcile(&conversation);
        let second = block_key(&conversation, 1, 3);
        assert_eq!(folds.mode(second), FoldMode::Expanded);
        assert_eq!(folds.mode(first), FoldMode::Summary);
        conversation.complete_response(item.display_message().unwrap(), Some(&attempt.id), None);
        folds.reconcile(&conversation);
        assert_eq!(folds.mode(first), FoldMode::Expanded);
        assert_eq!(folds.mode(old_web), FoldMode::Summary);
        folds.unfold_all(&[]);
        assert_eq!(folds, FoldState::default());
    }

    #[test]
    fn latest_failed_or_interim_turn_has_no_final_output() {
        let mut conversation = state([prompt("completed", 1)]);
        conversation.complete_response(Message::assistant("older answer"), None, None);
        conversation.push_entry(prompt("unfinished", 2));
        conversation.commit_response(
            Message::assistant("interim without tool"),
            None,
            ToolCallStatus::Executing,
            None,
        );
        conversation.push_error("failure".into());
        let mut folds = FoldState::default();
        folds.fold_turns(&conversation, false, TurnFold::LastFinal);
        assert_eq!(folds.span_containing(1), Some((1, 1)));
        assert!(folds.entry(2).is_message_folded());
        assert_eq!(folds.span_containing(3), Some((3, 4)));
        folds.fold_turns(&conversation, false, TurnFold::AllFinals);
        assert_eq!(folds.span_containing(1), None);
        assert_eq!(folds.span_containing(3), Some((3, 4)));

        use zevria_transcript::TranscriptItem;
        conversation.restore(vec![
            TranscriptItem::Message(Message::user("completed")),
            TranscriptItem::Message(Message::assistant("older answer")),
            TranscriptItem::Message(Message::user("cancelled")),
            TranscriptItem::Message(Message::assistant("retained partial body")),
            TranscriptItem::Message(tool_round()),
            TranscriptItem::Error {
                error: zevria_presentation::blocks::TURN_CANCELLED.into(),
            },
        ]);
        folds.fold_turns(&conversation, false, TurnFold::AllFinals);
        assert!(folds.span_containing(1).is_none());
        assert_eq!(folds.span_containing(3), Some((3, 5)));
    }

    #[test]
    fn lossy_headerless_preview_is_provisional_until_completed() {
        use zevria_presentation::agents::AgentTranscriptReducer;
        use zevria_workflow::{AgentRunEvent, AgentRunStatus};
        let mut reducer = AgentTranscriptReducer::default();
        let mut conversation = ConversationState::default();
        reducer.apply_event(
            &mut conversation,
            AgentRunEvent::Prompt {
                text: "prompt".into(),
                continuation: false,
                repair: None,
            },
        );
        reducer.apply_preview(
            &mut conversation,
            AgentRunEvent::AgentMessage {
                text: "provisional answer".into(),
                message_id: Some("preview".into()),
            },
        );
        let answer = block_key(&conversation, 0, 1);
        let mut folds = FoldState::default();
        folds.fold_turns(&conversation, false, TurnFold::LastFinal);
        assert_eq!(folds.mode(answer), FoldMode::Summary);
        reducer.apply_event(
            &mut conversation,
            AgentRunEvent::Status {
                status: AgentRunStatus::Completed,
                detail: None,
            },
        );
        folds.reconcile(&conversation);
        assert_eq!(folds.mode(answer), FoldMode::Expanded);
        assert_eq!(
            folds.mode(block_key(&conversation, 0, 0)),
            FoldMode::Summary
        );
    }

    #[test]
    fn headerless_fallback_ignores_diagnostics_and_incomplete_attempts() {
        use zevria_content::ResponseAttemptOutcome;
        let mut diagnostic = message("hidden diagnostic");
        let HistoryEntry::Conversation(entry) = &mut diagnostic else {
            unreachable!()
        };
        entry.blocks[0].visibility = BlockVisibility::Diagnostics;
        let mut conversation = state([diagnostic, message("old ACP prompt")]);
        conversation.push_message(Message::assistant("ACP answer"), ToolCallStatus::Finished);
        conversation.push_entry(HistoryEntry::Error("trailing notice".into()));
        let mut incomplete = zevria_transcript::restored_attempt(&indexed_response(), 0).unwrap();
        incomplete.close_uncommitted(ResponseAttemptOutcome::Failed);
        conversation.update_response_attempt(incomplete);
        let mut folds = FoldState::default();
        for (visible, start) in [(false, 1), (true, 0)] {
            folds.fold_turns(&conversation, visible, TurnFold::AllFinals);
            assert_eq!(folds.span_containing(1), Some((start, 1)));
            assert_eq!(folds.entry(2).span(), None);
            assert_eq!(folds.span_containing(4), Some((3, 4)));
        }
        conversation.push_entry(message("new cycle"));
        assert_eq!(folds.span_containing(5), None);
    }

    #[test]
    fn fold_spans_replace_overlaps_but_preserve_adjacent_spans_and_inner_intent() {
        let mut folds = FoldState::default();
        folds.fold(FoldKey::Message { history_index: 1 });
        folds.fold(FoldKey::Span { start: 0, end: 2 });
        folds.fold(FoldKey::Span { start: 4, end: 4 });
        folds.fold(FoldKey::Span { start: 2, end: 3 });
        assert_eq!(folds.span_containing(0), None);
        assert_eq!(folds.span_containing(2), Some((2, 3)));
        assert_eq!(folds.span_containing(4), Some((4, 4)));
        folds.fold(FoldKey::Span { start: 1, end: 5 });
        assert_eq!(folds.keys().len(), 2);
        folds.fold(FoldKey::Span { start: 3, end: 3 });
        assert_eq!(folds.span_containing(2), None);
        assert_eq!(folds.span_containing(3), Some((3, 3)));
        assert!(folds.entry(1).is_message_folded());
        folds.unfold_all(&[]);
        assert!(folds.keys().is_empty());
    }

    #[test]
    fn fold_turns_reconcile_prunes_truncation_and_empty_ranges() {
        for truncate in [false, true] {
            let mut conversation = state([prompt("first", 1)]);
            conversation.complete_response(Message::assistant("last"), None, None);
            conversation.push_entry(prompt("next", 2));
            conversation.push_entry(message("middle"));
            conversation.complete_response(Message::assistant("last"), None, None);
            let mut folds = FoldState::default();
            folds.fold_turns(&conversation, false, TurnFold::AllFinals);
            assert_eq!(
                folds.keys(),
                HashSet::from([
                    FoldKey::Message { history_index: 0 },
                    FoldKey::Message { history_index: 2 },
                    FoldKey::Span { start: 3, end: 3 },
                ])
            );
            if truncate {
                conversation.commit_edit(3, None);
            } else {
                let Some(HistoryEntry::Conversation(entry)) = conversation.entry_mut(3) else {
                    unreachable!()
                };
                entry.blocks.clear();
            }
            folds.reconcile(&conversation);
            assert_eq!(
                folds.keys(),
                HashSet::from([
                    FoldKey::Message { history_index: 0 },
                    FoldKey::Message { history_index: 2 },
                ])
            );
            if truncate {
                conversation.push_entry(message("replacement"));
                assert_eq!(folds.span_containing(3), None);
                assert!(!folds.entry(3).is_message_folded());
            }
            let Some(HistoryEntry::Conversation(entry)) = conversation.entry_mut(0) else {
                unreachable!()
            };
            entry.blocks[0].visibility = BlockVisibility::Diagnostics;
            folds.reconcile(&conversation);
            assert!(folds.entry(0).is_message_folded(), "hidden intent survives");
            for index in [0, 2] {
                let Some(HistoryEntry::Conversation(entry)) = conversation.entry_mut(index) else {
                    unreachable!()
                };
                entry.blocks.clear();
                folds.reconcile(&conversation);
                assert!(!folds.entry(index).is_message_folded());
            }
            assert!(folds.keys().is_empty());
        }
    }

    #[test]
    fn reconcile_never_hides_a_new_compaction_divider_at_a_reused_position() {
        let mut conversation = ConversationState::default();
        for entry in [message("first"), message("to edit")] {
            conversation.push_entry(entry);
        }
        conversation.complete_response(Message::assistant("last"), None, None);
        let mut folds = FoldState::default();
        folds.fold_turns(&conversation, false, TurnFold::AllFinals);
        assert_eq!(folds.span_containing(1), Some((0, 1)));
        conversation.commit_edit(1, Some(zevria_presentation::compaction::TEST_CHECKPOINT));
        assert!(matches!(
            conversation.entry(1),
            Some(HistoryEntry::Compaction(_))
        ));
        folds.reconcile(&conversation);
        assert_eq!(folds.span_containing(1), None);
    }

    #[test]
    fn reconcile_prunes_truncated_entries_after_commit_edit() {
        let mut conversation = ConversationState::default();
        for entry in [
            message("retained"),
            HistoryEntry::Error("retained".into()),
            HistoryEntry::Error("removed".into()),
            message("removed"),
        ] {
            conversation.push_entry(entry);
        }
        let mut folds = FoldState::default();
        for history_index in 0..conversation.history().len() {
            folds.fold(FoldKey::Message { history_index });
        }
        assert_eq!(folds.keys().len(), 4);
        assert!(
            folds
                .keys()
                .iter()
                .all(|key| matches!(key, FoldKey::Message { .. }))
        );
        conversation.commit_edit(2, Some(zevria_presentation::compaction::TEST_CHECKPOINT));
        folds.reconcile(&conversation);
        assert_eq!(folds.keys().len(), 2);
        assert!(folds.entry(0).is_message_folded());
        assert!(folds.entry(1).is_message_folded());
        // Reused positions in the new branch do not inherit removed intent.
        conversation.push_entry(message("new item"));
        assert!(!folds.entry(3).is_message_folded());
        let Some(HistoryEntry::Conversation(entry)) = conversation.entry_mut(0) else {
            panic!("conversation")
        };
        entry.blocks.clear();
        folds.reconcile(&conversation);
        assert!(!folds.entry(0).is_message_folded());
        assert_eq!(folds.keys().len(), 1);
    }

    #[test]
    fn reconcile_follows_identity_aliases_without_losing_unrelated_folds() {
        use zevria_content::{
            AssistantPartIdentity, AssistantPresentationContent, AssistantPresentationPart,
            AssistantSourceAddress, ResponseAttempt,
        };
        let mut conversation = ConversationState::default();
        conversation.push_entry(message("initial projection"));
        conversation.push_entry(HistoryEntry::Error("unrelated".into()));
        let mut folds = FoldState::default();
        folds.fold(FoldKey::Block {
            history_index: 0,
            id: PresentationBlockId(0),
        });
        folds.fold(FoldKey::Item {
            history_index: 1,
            content_index: 0,
        });
        let source = AssistantSourceAddress {
            output_index: 0,
            part: AssistantPartIdentity::Summary(0),
            item_id: Some("thought".into()),
        };
        let mut attempt =
            ResponseAttempt::new(zevria_foundation::ModelProfileRef::new("provider", "model"));
        attempt.presentation.push(AssistantPresentationPart {
            source: source.clone(),
            content: AssistantPresentationContent::Reasoning {
                text: "ordered projection".into(),
            },
        });
        attempt.touch();
        conversation.update_native_attempt(attempt.clone(), None);
        let old = (0, PresentationBlockId(0));
        conversation.alias_attempt_part(old, &attempt.id, &source);
        let resolved = conversation.resolved_identity(old);
        assert_ne!(resolved, old);
        let Some(HistoryEntry::Conversation(entry)) = conversation.entry_mut(0) else {
            panic!("conversation")
        };
        entry.blocks.clear();
        folds.reconcile(&conversation);
        assert_eq!(folds.keys().len(), 2);
        assert!(!folds.entry(0).is_block_folded(old.1));
        assert!(folds.entry(resolved.0).is_block_folded(resolved.1));
        assert!(folds.entry(1).is_item_folded(0));
        folds.reconcile(&conversation);
        assert_eq!(folds.keys().len(), 2, "reconciliation is idempotent");
    }

    #[test]
    fn bulk_reopens_output_but_preserves_unrelated_manual_intent() {
        let mut conversation = state([
            prompt("prompt", 1),
            message("earlier message"),
            HistoryEntry::Error("error".into()),
        ]);
        conversation.complete_response(Message::assistant("final message"), None, None);
        let manual = [
            block_key(&conversation, 1, 0),
            block_key(&conversation, 2, 0),
        ];
        let mut folds = FoldState::default();
        for key in manual.into_iter().chain([
            FoldKey::Message { history_index: 3 },
            block_key(&conversation, 3, 0),
        ]) {
            folds.fold(key);
        }
        for action in [TurnFold::AllFinals, TurnFold::LastFinal] {
            folds.fold_turns(&conversation, false, action);
            assert!(!folds.entry(3).is_message_folded());
            assert_eq!(
                folds.mode(block_key(&conversation, 3, 0)),
                FoldMode::Expanded
            );
            for key in manual {
                assert_eq!(folds.mode(key), FoldMode::Preview);
            }
        }
    }
}
