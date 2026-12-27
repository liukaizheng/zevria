//! Convert shared semantic folds into disclosures *before* thought/web grouping.
use super::*;
use zevria_presentation::fold::{
    ActivityDigest, BlockFold, FoldKey, FoldMode, SpanRole, preview_line,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SummaryTarget {
    History(FoldKey),
    Stream,
}

#[derive(Clone, Debug)]
pub struct Summary {
    pub target: SummaryTarget,
    pub counts: String,
    pub status: Option<StatusIcon>,
    // A summary is not an alias. Keep each underlying key, anchor and original
    // copy payload, without duplicating potentially large command results.
    members: Vec<Member>,
}

#[derive(Clone, Debug)]
struct Member {
    key: String,
    anchor: Option<Anchor>,
    text: Arc<str>,
    thought: bool,
}

impl Summary {
    pub(super) fn copy(&self) -> String {
        self.members
            .iter()
            .map(|m| m.text.as_ref())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

impl BlockData {
    pub fn summary(&self) -> Option<&Summary> {
        match &self.kind {
            BlockKind::Summary(summary) => Some(summary),
            _ => None,
        }
    }

    /// Keys whose disclosure intent survives while this row is visible.
    pub fn originals(&self) -> impl Iterator<Item = (&str, Option<Anchor>, bool)> {
        let summary = self.summary();
        summary
            .is_none()
            .then(|| (self.key.as_str(), self.source, self.thought().is_some()))
            .into_iter()
            .chain(summary.into_iter().flat_map(|s| {
                s.members
                    .iter()
                    .map(|m| (m.key.as_str(), m.anchor, m.thought))
            }))
    }
}

pub(super) enum Cover {
    Visible,
    Start(SummaryTarget, String, ActivityDigest),
    Merged,
}

pub(super) fn covers(
    folds: &FoldState,
    history: &[HistoryEntry],
    index: usize,
    entry: &Entry,
    stream: Option<&HistoryEntry>,
) -> Vec<Cover> {
    if folds.is_empty() || entry.fragments.is_empty() {
        return vec![];
    }
    let row = folds.entry(index);
    let whole = |first| {
        std::iter::once(first)
            .chain(std::iter::repeat_with(|| Cover::Merged))
            .take(entry.fragments.len())
            .collect()
    };
    if let Some(stream) = stream {
        let mut digest = ActivityDigest::default();
        digest.add_entry(stream, false);
        return whole(Cover::Start(SummaryTarget::Stream, String::new(), digest));
    }
    if let Some(role) = row.span() {
        return match role {
            SpanRole::Hidden { .. } => whole(Cover::Merged),
            SpanRole::Summary { end } => {
                let summary = folds.span_summary(history, index, false);
                whole(Cover::Start(
                    SummaryTarget::History(FoldKey::Span { start: index, end }),
                    summary.answer.unwrap_or_default(),
                    summary.digest,
                ))
            }
        };
    }
    let source = &history[index];
    let prompt = |key, fragment: &Fragment| {
        let text = match fragment {
            Fragment::Prompt(data) | Fragment::Row { data, .. } => preview_line(&data.primary),
            Fragment::Reasoning { segment, .. } => preview_line(&segment.text),
        };
        let preview = match source.prompt_header() {
            Some(header) => format!("{header}  {text}"),
            None => text,
        };
        Cover::Start(
            SummaryTarget::History(key),
            preview,
            ActivityDigest::default(),
        )
    };
    if row.item_mode(0) == FoldMode::Preview {
        return whole(prompt(
            FoldKey::Item {
                history_index: index,
                content_index: 0,
            },
            &entry.fragments[0].1,
        ));
    }
    if row.message_mode().is_folded() || row.implementation_prompt_mode() == FoldMode::Summary {
        let key = if source.is_implementation_prompt() {
            FoldKey::ImplementationPrompt {
                history_index: index,
            }
        } else {
            FoldKey::Message {
                history_index: index,
            }
        };
        return whole(prompt(key, &entry.fragments[0].1));
    }
    let HistoryEntry::Conversation(source) = source else {
        return vec![];
    };
    let modes = row.block_folds(source, false);
    entry
        .fragments
        .iter()
        .map(|(part, fragment)| {
            let key = FoldKey::Block {
                history_index: index,
                id: source.blocks[*part].id,
            };
            match modes[*part] {
                BlockFold::Expanded => Cover::Visible,
                BlockFold::Preview => prompt(key, fragment),
                BlockFold::Activity(digest) => {
                    Cover::Start(SummaryTarget::History(key), String::new(), digest)
                }
                BlockFold::Merged => Cover::Merged,
            }
        })
        .collect()
}

impl Timeline<'_> {
    pub(super) fn cover(
        &mut self,
        cover: Cover,
        fragment: &Fragment,
        bindings: Option<&mut Vec<Binding>>,
    ) {
        let (member, history_index, stamp, identity) = match fragment {
            Fragment::Reasoning {
                segment,
                history_index,
                source,
                identity,
            } => (
                Member {
                    key: source.map_or_else(
                        || identity.key(self.epoch),
                        |id| format!("{}-{}", self.epoch, id.0),
                    ),
                    anchor: source.map(|id| (*history_index, id)),
                    text: segment.text.clone(),
                    thought: true,
                },
                *history_index,
                segment.stamp,
                Some(*identity),
            ),
            Fragment::Prompt(data) | Fragment::Row { data, .. } => (
                Member {
                    key: data.key.clone(),
                    anchor: data.source,
                    text: data.primary.clone(),
                    thought: false,
                },
                data.history_index,
                data.revision,
                match fragment {
                    Fragment::Row { identity, .. } => *identity,
                    _ => None,
                },
            ),
        };
        if let Some(anchor) = member.anchor {
            self.anchors.insert(anchor, member.key.clone());
        }
        if let Some((bindings, identity)) = bindings.zip(identity) {
            bindings.push(Binding {
                identity,
                key: member.key.clone(),
                text: member.text.clone(),
            });
        }
        if let Cover::Start(target, preview, digest) = cover {
            let counts = digest.label();
            let revision = hash((&preview, &counts, digest.status));
            let mut data = BlockData::new(
                format!("{}-summary-{target:?}", self.epoch),
                history_index,
                BlockKind::Summary(Summary {
                    target,
                    counts,
                    status: digest.status,
                    members: vec![],
                }),
                preview,
            );
            data.revision = revision;
            self.push_row(Arc::new(data), Phase::Finished);
        }
        let row = self.turn.rows.last_mut().expect("fold run has a lead");
        let data = Arc::make_mut(&mut row.data);
        let BlockKind::Summary(summary) = &mut data.kind else {
            unreachable!("fold run split by visible row")
        };
        data.revision = hash((data.revision, &member.key, stamp));
        summary.members.push(member);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zevria_foundation::message::Message;
    use zevria_presentation::fold::{
        TurnFold,
        fixtures::{indexed_response, live_and_restored},
    };

    fn project(conversation: &ConversationState, folds: &FoldState) -> Vec<TimelineRow> {
        Projector::default()
            .project_from(
                conversation,
                "epoch",
                None,
                false,
                None,
                None,
                &HashSet::new(),
                false,
                None,
                None,
                &[],
                folds,
                false,
            )
            .rows
    }

    #[test]
    fn shared_live_and_replay_turns_keep_all_answer_parts_and_only_their_sources() {
        for (conversation, answers) in live_and_restored() {
            let mut folds = FoldState::default();
            for mode in [
                TurnFold::AllFinals,
                TurnFold::LastFinal,
                TurnFold::AllFinals,
            ] {
                folds.fold_turns(&conversation, false, mode);
                let rows = project(&conversation, &folds);
                assert_eq!(rows.iter().filter(|r| r.turn_start).count(), 2);
                for (i, answer) in answers.into_iter().enumerate() {
                    let activity = rows
                        .iter()
                        .find(|r| r.data.history_index == answer - 1)
                        .unwrap();
                    let summary = activity.data.summary().unwrap();
                    let expected = folds.span_summary(conversation.history(), answer - 1, false);
                    assert_eq!(summary.counts, expected.digest.label());
                    assert_eq!(summary.status, expected.digest.status);
                    let parts: Vec<_> = rows
                        .iter()
                        .filter(|r| {
                            r.data.history_index == answer
                                && matches!(r.data.kind, BlockKind::Prose { .. })
                        })
                        .collect();
                    if mode == TurnFold::LastFinal && i == 0 {
                        assert!(parts.is_empty());
                        assert_eq!(activity.data.body.as_ref(), "First part");
                        assert!(activity.data.sources.is_empty());
                        assert!(activity.data.primary_copy().contains("Second"));
                    } else {
                        assert_eq!(summary.counts, "1 tool call · 1 search · 2 notes");
                        assert_eq!(parts.len(), 2);
                        assert_eq!(parts[0].data.body.as_ref(), "First part");
                        assert_eq!(parts[1].data.sources.len(), 1);
                    }
                }
            }
        }
    }

    #[test]
    fn appended_blocks_and_committed_answers_escape_provisional_folds() {
        let item = indexed_response();
        let mut attempt = zevria_transcript::restored_attempt(&item, 0).unwrap();
        let later = attempt.presentation.split_off(2);
        let mut conversation = ConversationState::default();
        conversation.push_user_turn(Message::user("question"), DisplayTurn(1));
        conversation.update_response_attempt(attempt.clone());
        let mut folds = FoldState::default();
        folds.fold_turns(&conversation, false, TurnFold::LastFinal);
        let folded = project(&conversation, &folds);
        assert_eq!(folded.len(), 2);
        assert_eq!(
            folded[1].data.summary().unwrap().counts,
            "1 search · 1 page · 1 web action · 2 notes"
        );
        attempt.presentation.extend(later);
        attempt.touch();
        conversation.update_response_attempt(attempt.clone());
        folds.reconcile(&conversation);
        let growing = project(&conversation, &folds);
        assert_eq!(
            growing[1].data.summary().unwrap().counts,
            "1 search · 2 notes"
        );
        assert_eq!(growing[2].data.sources.len(), 1);
        conversation.complete_response(item.display_message().unwrap(), Some(&attempt.id), None);
        folds.reconcile(&conversation);
        let committed = project(&conversation, &folds);
        assert_eq!(
            committed[1].data.summary().unwrap().counts,
            "1 search · 1 note"
        );
        assert_eq!(committed[2].data.body.as_ref(), "First part");
        assert_eq!(committed[3].data.sources.len(), 1);
    }

    #[test]
    fn headerless_plan_divider_and_failed_last_turn_do_not_promote_interim_text() {
        use zevria_workflow::{PlanArtifact, PlanId, PlanVersion};
        let mut conversation = ConversationState::default();
        conversation.push_entry(
            HistoryEntry::from_message(
                Message::assistant("**Lead**\nMore"),
                ToolCallStatus::Finished,
            )
            .unwrap(),
        );
        conversation.push_user_turn(Message::user("Plan"), DisplayTurn(1));
        conversation.push_entry(HistoryEntry::PlanArtifact(PlanArtifact {
            version: PlanVersion {
                id: PlanId::new(),
                revision: 1,
            },
            title: "Title".into(),
            markdown: "\n## [Plan](doc.md) `body`\nDetails".into(),
            source_turn_id: zevria_foundation::TurnId::new(1),
        }));
        conversation.push_entry(HistoryEntry::Compaction(
            zevria_presentation::compaction::TEST_CHECKPOINT,
        ));
        conversation.push_user_turn(Message::user("Next"), DisplayTurn(2));
        conversation.commit_response(
            Message::assistant("Interim"),
            None,
            ToolCallStatus::Executing,
            None,
        );
        conversation.push_error("failed".into());
        let mut folds = FoldState::default();
        folds.fold_turns(&conversation, false, TurnFold::LastFinal);
        let rows = project(&conversation, &folds);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].data.body.as_ref(), "Lead");
        assert_eq!(rows[2].data.body.as_ref(), "Plan body");
        assert_eq!(rows[2].data.summary().unwrap().counts, "");
        assert!(matches!(rows[3].data.kind, BlockKind::Compaction(_)));
        assert_eq!(rows[5].data.summary().unwrap().counts, "1 note · 1 notice");
        assert_eq!(
            rows[5].data.summary().unwrap().status,
            Some(StatusIcon::Failed)
        );
        folds.fold_turns(&conversation, false, TurnFold::AllFinals);
        let rows = project(&conversation, &folds);
        assert!(matches!(rows[2].data.kind, BlockKind::Document { .. }));
        // A parked pane can miss the intervening shortened history entirely.
        conversation.commit_edit(4, None);
        conversation.push_user_turn(Message::user("Replacement"), DisplayTurn(2));
        conversation.complete_response(Message::assistant("New"), None, None);
        conversation.push_error("new notice".into());
        folds.reconcile(&conversation);
        let rows = project(&conversation, &folds);
        assert!(rows[4..].iter().all(|r| r.data.summary().is_none()));
        assert!(rows[1].data.summary().is_some());
    }
}
