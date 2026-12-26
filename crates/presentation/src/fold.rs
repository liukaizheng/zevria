//! Pane-local, explicit folding intent. No fold state enters the transcript.

#[cfg(feature = "test-support")]
pub mod fixtures;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::{AddAssign, RangeInclusive},
};

use crate::{
    blocks::{
        ConversationEntry, DiagnosticTone, PresentationBlock, PresentationBlockId,
        PresentationBlockKind, PresentationRole, PresentedTool, TURN_CANCELLED, WebActionKind,
        WebActivityPresentation, aggregate_web_status, incomplete_response_outcome,
        native_header_status, subtask_icon,
    },
    conversation::{ConversationState, FinalOutput, HistoryEntry},
    session::StreamSnapshotId,
    status_icon::StatusIcon,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FoldKey {
    Span {
        start: usize,
        end: usize,
    },
    Message {
        history_index: usize,
    },
    ImplementationPrompt {
        history_index: usize,
    },
    Block {
        history_index: usize,
        id: PresentationBlockId,
    },
    Item {
        history_index: usize,
        content_index: usize,
    },
}

impl FoldKey {
    pub fn history_index(self) -> usize {
        match self {
            Self::Span { start, .. } => start,
            Self::Message { history_index }
            | Self::ImplementationPrompt { history_index }
            | Self::Block { history_index, .. }
            | Self::Item { history_index, .. } => history_index,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpanRole {
    Summary { end: usize },
    Hidden { start: usize },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TurnFold {
    /// `zm`: show each turn's final output.
    AllFinals,
    /// `zM`: show only the last turn's final output, if it has one.
    LastFinal,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FoldMode {
    #[default]
    Expanded,
    /// Ordinary local fold: keep a one-line preview of the body.
    Preview,
    /// Bulk intent: derive a preview or a grouped summary from the content.
    Summary,
}

impl FoldMode {
    pub fn is_folded(self) -> bool {
        self != Self::Expanded
    }
}

/// Counts of semantic work, not rendered rows, provider calls, or history entries.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ActivityDigest {
    pub thoughts: usize,
    pub tool_calls: usize,
    pub searches: usize,
    pub pages: usize,
    pub web_other: usize,
    pub subtasks: usize,
    pub notes: usize,
    pub notices: usize,
    pub images: usize,
    pub status: Option<StatusIcon>,
}

impl ActivityDigest {
    fn add_status(&mut self, status: StatusIcon) {
        self.status = Some(aggregate_web_status(
            self.status.into_iter().chain([status]),
        ));
    }

    fn add_web(&mut self, activity: &WebActivityPresentation) {
        for action in &activity.actions {
            match action.kind {
                WebActionKind::Search => self.searches += 1,
                WebActionKind::OpenPage => self.pages += 1,
                WebActionKind::FindInPage | WebActionKind::Other => self.web_other += 1,
            }
        }
        if activity.actions.is_empty() {
            self.web_other += activity.members.len().max(1);
        }
        self.add_status(activity.status());
    }

    pub fn add_block(&mut self, block: &PresentationBlock) {
        use PresentationBlockKind as Kind;
        match &block.kind {
            Kind::Reasoning { .. } => self.thoughts += 1,
            Kind::WebActivity(activity) => self.add_web(activity),
            Kind::Tool(PresentedTool::Acp(tool)) => {
                if let Some(activity) = tool.hosted_activity() {
                    self.add_web(&activity);
                } else {
                    self.tool_calls += 1;
                    self.add_status(tool.presented_status().icon());
                }
            }
            Kind::Tool(PresentedTool::Native { call, state }) => {
                self.tool_calls += 1;
                self.add_status(native_header_status(call, state));
            }
            Kind::Subtask { descriptor, .. } => {
                self.subtasks += 1;
                self.add_status(subtask_icon(descriptor.status));
            }
            Kind::Image { .. } => self.images += 1,
            Kind::Placeholder(label) if label == "[image]" => self.images += 1,
            Kind::Placeholder(_) => {
                if let Some(outcome) = incomplete_response_outcome(&block.kind) {
                    self.notices += 1;
                    self.add_status(
                        if outcome == zevria_content::ResponseAttemptOutcome::Interrupted {
                            StatusIcon::Interrupted
                        } else {
                            StatusIcon::Failed
                        },
                    );
                } else {
                    self.notes += 1;
                }
            }
            Kind::Diagnostic(diagnostic) => {
                self.notices += 1;
                self.add_status(if diagnostic.tone == DiagnosticTone::Error {
                    StatusIcon::Failed
                } else {
                    StatusIcon::Denied
                });
            }
            Kind::Error(_) => {
                self.notices += 1;
                self.add_status(StatusIcon::Failed);
            }
            Kind::Text { .. } | Kind::Plan(_) => self.notes += 1,
        }
    }

    pub fn add_entry(&mut self, entry: &HistoryEntry, diagnostics_visible: bool) {
        match entry {
            HistoryEntry::Conversation(entry) => {
                for block in &entry.blocks {
                    if block.visible(diagnostics_visible) {
                        self.add_block(block);
                    }
                }
            }
            HistoryEntry::Ensemble(ensemble) => {
                self.notes += 1;
                self.subtasks += ensemble.workers.len();
                for worker in &ensemble.workers {
                    self.add_status(StatusIcon::agent(worker.status));
                }
            }
            HistoryEntry::CompactionIssue(issue) => {
                self.notices += 1;
                self.add_status(
                    if matches!(issue, crate::compaction::CompactionIssue::Cancelled) {
                        StatusIcon::Interrupted
                    } else {
                        StatusIcon::Failed
                    },
                );
            }
            HistoryEntry::Error(error) => {
                self.notices += 1;
                self.add_status(if error == TURN_CANCELLED {
                    StatusIcon::Interrupted
                } else {
                    StatusIcon::Failed
                });
            }
            HistoryEntry::JobNotice(..) => self.notices += 1,
            HistoryEntry::PlanArtifact(_)
            | HistoryEntry::PlanHandoff(..)
            | HistoryEntry::ImplementationReviewStart(_)
            | HistoryEntry::ImplementationFix(_) => self.notes += 1,
            HistoryEntry::Compaction(_) => {}
        }
    }

    pub fn label(self) -> String {
        [
            (self.thoughts, "thought", "thoughts"),
            (self.tool_calls, "tool call", "tool calls"),
            (self.searches, "search", "searches"),
            (self.pages, "page", "pages"),
            (self.web_other, "web action", "web actions"),
            (self.subtasks, "subtask", "subtasks"),
            (self.notes, "note", "notes"),
            (self.notices, "notice", "notices"),
            (self.images, "image", "images"),
        ]
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }))
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

impl AddAssign for ActivityDigest {
    fn add_assign(&mut self, rhs: Self) {
        self.thoughts += rhs.thoughts;
        self.tool_calls += rhs.tool_calls;
        self.searches += rhs.searches;
        self.pages += rhs.pages;
        self.web_other += rhs.web_other;
        self.subtasks += rhs.subtasks;
        self.notes += rhs.notes;
        self.notices += rhs.notices;
        self.images += rhs.images;
        if let Some(status) = rhs.status {
            self.add_status(status);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BlockFold {
    #[default]
    Expanded,
    Preview,
    Activity(ActivityDigest),
    Merged,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SpanSummary {
    pub digest: ActivityDigest,
    pub answer: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SpanAnswer {
    // The first part supplies the preview. Keep the remaining identities so
    // that no part of the final answer is counted as interim prose.
    Answer(Vec<(usize, PresentationBlockId)>),
    Document(usize),
}

impl SpanAnswer {
    /// `None` removes the answer; otherwise report whether its anchors changed.
    fn reconcile(
        &mut self,
        conversation: &ConversationState,
        range: RangeInclusive<usize>,
    ) -> Option<bool> {
        match self {
            Self::Answer(ids) => {
                let resolve = |identity| {
                    let (row, id) = conversation.resolved_identity(identity);
                    (range.contains(&row) && conversation.selection_for_identity(row, id).is_some())
                        .then_some((row, id))
                };
                // The first part owns the preview. Don't promote another part
                // if that anchor was deleted.
                resolve(*ids.first()?)?;
                let mut changed = false;
                ids.retain_mut(|identity| {
                    let Some(resolved) = resolve(*identity) else {
                        changed = true;
                        return false;
                    };
                    changed |= *identity != resolved;
                    *identity = resolved;
                    true
                });
                Some(changed)
            }
            Self::Document(row) => conversation
                .entry(*row)
                .is_some_and(|entry| matches!(entry, HistoryEntry::PlanArtifact(_)))
                .then_some(false),
        }
    }

    fn preview(&self, history: &[HistoryEntry], diagnostics_visible: bool) -> Option<String> {
        let text = match *self {
            Self::Answer(ref ids) => {
                let &(row, id) = ids.first()?;
                let HistoryEntry::Conversation(entry) = history.get(row)? else {
                    return None;
                };
                let block = entry
                    .blocks
                    .iter()
                    .find(|block| block.id == id && block.visible(diagnostics_visible))?;
                match &block.kind {
                    PresentationBlockKind::Text { text, .. } => preview_line(text),
                    _ => preview_line(&block.primary_copy()),
                }
            }
            Self::Document(row) => match history.get(row)? {
                HistoryEntry::PlanArtifact(plan) => {
                    let line = preview_line(&plan.markdown);
                    if line.is_empty() {
                        preview_line(&plan.title)
                    } else {
                        line
                    }
                }
                _ => return None,
            },
        };
        (!text.is_empty()).then_some(text)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SpanFold {
    bulk: bool,
    end: usize,
    answer: Option<SpanAnswer>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BulkFold {
    Summary,
    /// Remove this intent if a folded preview becomes a committed answer.
    Provisional,
}

/// Membership records user intent, even when a body currently fits one row.
/// Turn folding never changes the default of future items.
#[derive(Clone, Debug, Default)]
pub struct FoldState {
    revision: u64,
    folded: HashSet<FoldKey>,
    expanded_defaults: HashSet<FoldKey>,
    bulk: HashMap<FoldKey, BulkFold>,
    snapshot_revision: Option<u64>,
    stream: Option<StreamSnapshotId>,
    // Non-overlapping inclusive ranges, keyed by start. Rendering and turn
    // navigation can find a row's representative without scanning other folds.
    spans: BTreeMap<usize, SpanFold>,
}

impl PartialEq for FoldState {
    fn eq(&self, other: &Self) -> bool {
        self.expanded_defaults == other.expanded_defaults
            && self.folded == other.folded
            && self.bulk == other.bulk
            && self.spans == other.spans
            && self.stream == other.stream
    }
}
impl Eq for FoldState {}

impl FoldState {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn has_spans(&self) -> bool {
        !self.spans.is_empty()
    }

    pub fn contains(&self, key: FoldKey) -> bool {
        match key {
            FoldKey::Span { start, end } => {
                self.spans.get(&start).is_some_and(|span| span.end == end)
            }
            _ => self.mode(key).is_folded(),
        }
    }

    pub fn mode(&self, key: FoldKey) -> FoldMode {
        if self.bulk.contains_key(&key)
            || matches!(key, FoldKey::Span { start, end } if self.spans.get(&start).is_some_and(|span| span.end == end))
        {
            FoldMode::Summary
        } else if self.folded.contains(&key)
            || (matches!(key, FoldKey::ImplementationPrompt { .. })
                && !self.expanded_defaults.contains(&key))
        {
            FoldMode::Preview
        } else {
            FoldMode::Expanded
        }
    }

    pub fn is_default_expanded(&self, key: FoldKey) -> bool {
        self.expanded_defaults.contains(&key)
    }

    pub fn expand_default(&mut self, key: FoldKey) {
        let changed = self.folded.remove(&key)
            | self.bulk.remove(&key).is_some()
            | self.expanded_defaults.insert(key);
        if changed {
            self.revision += 1;
        }
    }

    pub fn collapse_default(&mut self, key: FoldKey) {
        if self.expanded_defaults.remove(&key) {
            self.revision += 1;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn toggle(&mut self, key: FoldKey) {
        if self.contains(key) {
            self.unfold(key);
        } else {
            self.fold(key);
        }
    }

    pub fn fold(&mut self, key: FoldKey) {
        if let FoldKey::Span { start, end } = key {
            debug_assert!(start <= end);
            if self.contains(key) {
                return;
            }
            // Supersede only overlapping spans; no nested folds are affected.
            let overlaps = self
                .spans
                .range(..=end)
                .rev()
                .take_while(|(_, span)| span.end >= start)
                .map(|(&old_start, _)| old_start)
                .collect::<Vec<_>>();
            for old_start in overlaps {
                self.spans.remove(&old_start);
            }
            self.spans.insert(
                start,
                SpanFold {
                    bulk: false,
                    end,
                    answer: None,
                },
            );
            self.revision += 1;
        } else if !self.contains(key) {
            self.expanded_defaults.remove(&key);
            self.folded.insert(key);
            self.revision += 1;
        }
    }

    pub fn unfold(&mut self, key: FoldKey) {
        let changed = match key {
            FoldKey::Span { start, .. } => {
                self.contains(key) && self.spans.remove(&start).is_some()
            }
            _ => {
                self.folded.remove(&key)
                    | self.bulk.remove(&key).is_some()
                    | (matches!(key, FoldKey::ImplementationPrompt { .. })
                        && self.expanded_defaults.insert(key))
            }
        };
        if changed {
            self.revision += 1;
        }
    }

    /// Replace the bulk result for the current snapshot, without resetting
    /// unrelated manual folds. A leading headerless run is its own display turn.
    pub fn fold_turns(
        &mut self,
        conversation: &ConversationState,
        diagnostics_visible: bool,
        fold: TurnFold,
    ) {
        self.revision += 1;
        self.spans.clear();
        self.bulk.clear();
        self.stream = None;
        self.snapshot_revision = Some(conversation.revision());
        let history = conversation.history();
        let growing = conversation.growing_entries();
        let starts = std::iter::once(0)
            .chain((1..history.len()).filter(|&index| history[index].has_prompt_header()));
        let mut groups = starts.chain(std::iter::once(history.len())).peekable();
        while let Some(start) = groups.next()
            && let Some(&end) = groups.peek()
            && start < end
        {
            let group = start..end;
            let output = conversation.final_output(group.clone(), diagnostics_visible);
            let protect_output = fold == TurnFold::AllFinals || end == history.len();
            let mut span = None;
            for index in group {
                let entry = &history[index];
                let result = output
                    .as_ref()
                    .filter(|(at, _)| *at == index)
                    .map(|(_, output)| output);
                let protected = result.filter(|_| protect_output);
                let in_place = growing.contains(&index);
                if protected.is_some() || in_place || matches!(entry, HistoryEntry::Compaction(_)) {
                    self.finish_span(&mut span);
                }
                if !entry.message_fold_eligible(diagnostics_visible) {
                    continue;
                }
                let message = if entry.is_implementation_prompt() {
                    FoldKey::ImplementationPrompt {
                        history_index: index,
                    }
                } else {
                    FoldKey::Message {
                        history_index: index,
                    }
                };
                if protected.is_some() {
                    self.unfold(message);
                }
                match (protected, entry) {
                    (Some(FinalOutput::PlanArtifact), _) => self.unfold(FoldKey::Item {
                        history_index: index,
                        content_index: 0,
                    }),
                    (protected, HistoryEntry::Conversation(conversation_entry))
                        if protected.is_some() || in_place =>
                    {
                        for (content_index, block) in conversation_entry.blocks.iter().enumerate() {
                            let key = FoldKey::Block {
                                history_index: index,
                                id: block.id,
                            };
                            if matches!(protected, Some(FinalOutput::Answer(ids)) if ids.contains(&block.id))
                            {
                                self.unfold(key);
                                self.unfold(FoldKey::Item {
                                    history_index: index,
                                    content_index,
                                });
                            } else if block.visible(diagnostics_visible) {
                                let intent = if in_place
                                    && !conversation.is_committed_answer(index, block.id)
                                {
                                    BulkFold::Provisional
                                } else {
                                    BulkFold::Summary
                                };
                                self.bulk.insert(key, intent);
                            }
                        }
                    }
                    _ if entry.has_prompt_header() => {
                        self.finish_span(&mut span);
                        self.bulk.insert(message, BulkFold::Summary);
                    }
                    _ => {
                        let (_, span) = span.get_or_insert((
                            index,
                            SpanFold {
                                bulk: true,
                                end: index,
                                answer: None,
                            },
                        ));
                        span.end = index;
                        if let Some(result) = result {
                            span.answer = Some(match result {
                                FinalOutput::Answer(ids) => {
                                    SpanAnswer::Answer(ids.iter().map(|&id| (index, id)).collect())
                                }
                                FinalOutput::PlanArtifact => SpanAnswer::Document(index),
                            });
                        }
                    }
                }
            }
            self.finish_span(&mut span);
        }
    }

    fn finish_span(&mut self, span: &mut Option<(usize, SpanFold)>) {
        if let Some((start, span)) = span.take() {
            self.spans.insert(start, span);
        }
    }

    pub fn fold_stream(&mut self, snapshot: Option<StreamSnapshotId>) {
        if self.stream != snapshot {
            self.stream = snapshot;
            self.revision += 1;
        }
    }

    pub fn stream_is_folded(&self, snapshot: Option<StreamSnapshotId>) -> bool {
        snapshot.is_some() && snapshot == self.stream
    }

    pub fn stream_folds(&self, snapshot: Option<StreamSnapshotId>) -> EntryFolds<'_> {
        EntryFolds::stream(self.stream_is_folded(snapshot))
    }

    pub fn has_bulk(&self) -> bool {
        !self.bulk.is_empty() || self.stream.is_some() || self.spans.values().any(|span| span.bulk)
    }

    pub fn span_containing(&self, history_index: usize) -> Option<(usize, usize)> {
        let (&start, span) = self.spans.range(..=history_index).next_back()?;
        (history_index <= span.end).then_some((start, span.end))
    }

    pub fn span_summary(
        &self,
        history: &[HistoryEntry],
        start: usize,
        diagnostics_visible: bool,
    ) -> SpanSummary {
        let Some(span) = self.spans.get(&start) else {
            return SpanSummary::default();
        };
        let answer = span
            .answer
            .as_ref()
            .and_then(|answer| answer.preview(history, diagnostics_visible));
        let answer_parts = span.answer.as_ref();
        let mut digest = ActivityDigest::default();
        for (row, entry) in history.iter().enumerate().take(span.end + 1).skip(start) {
            match (answer_parts, entry) {
                (Some(SpanAnswer::Answer(ids)), HistoryEntry::Conversation(entry)) => {
                    for block in &entry.blocks {
                        if block.visible(diagnostics_visible) && !ids.contains(&(row, block.id)) {
                            digest.add_block(block);
                        }
                    }
                }
                (Some(SpanAnswer::Document(document)), _) if *document == row => {}
                _ => digest.add_entry(entry, diagnostics_visible),
            }
        }
        for block in self.absorbed_blocks(history, span.end, diagnostics_visible) {
            digest.add_block(block);
        }
        SpanSummary { digest, answer }
    }

    fn absorbed_blocks<'a>(
        &self,
        history: &'a [HistoryEntry],
        end: usize,
        diagnostics_visible: bool,
    ) -> impl Iterator<Item = &'a PresentationBlock> {
        let row = end + 1;
        let folds = self.entry(row);
        history
            .get(row)
            .into_iter()
            .flat_map(move |entry| match entry {
                HistoryEntry::Conversation(entry) if folds.absorbing_span().is_some() => {
                    Some(entry)
                }
                _ => None,
            })
            .flat_map(move |entry| folds.visible_modes(entry, diagnostics_visible))
            .take_while(|&(_, _, mode)| mode == FoldMode::Summary)
            .map(|(_, block, _)| block)
    }

    /// Return the target of the visible disclosure for a semantic key.
    pub fn representative(
        &self,
        history: &[HistoryEntry],
        key: FoldKey,
        diagnostics_visible: bool,
    ) -> FoldKey {
        let history_index = key.history_index();
        if let Some((start, end)) = self.span_containing(history_index) {
            return FoldKey::Span { start, end };
        }
        let folds = self.entry(history_index);
        if folds.is_message_folded() || matches!(key, FoldKey::Span { .. }) {
            return FoldKey::Message { history_index };
        }
        if let Some(HistoryEntry::Conversation(entry)) = history.get(history_index) {
            match key {
                FoldKey::Message { .. } => {
                    if let Some((start, end)) = folds.absorbing_span()
                        && folds
                            .visible_modes(entry, diagnostics_visible)
                            .all(|(_, _, mode)| mode == FoldMode::Summary)
                    {
                        return FoldKey::Span { start, end };
                    }
                }
                FoldKey::Block { id, .. } => {
                    if let Some((lead, absorbed)) = folds.run_lead(entry, id, diagnostics_visible) {
                        return if let Some((start, end)) = absorbed {
                            FoldKey::Span { start, end }
                        } else {
                            FoldKey::Block {
                                history_index,
                                id: entry.blocks[lead].id,
                            }
                        };
                    }
                }
                _ => {}
            }
        }
        key
    }

    /// Members of one visual disclosure, in transcript order. Folds nested
    /// inside a range or message keep their independent intent when it opens.
    pub fn group(
        &self,
        history: &[HistoryEntry],
        key: FoldKey,
        diagnostics_visible: bool,
    ) -> Vec<FoldKey> {
        let key = self.representative(history, key, diagnostics_visible);
        match key {
            FoldKey::Span { end, .. } => std::iter::once(key)
                .chain(
                    self.absorbed_blocks(history, end, diagnostics_visible)
                        .map(|block| FoldKey::Block {
                            history_index: end + 1,
                            id: block.id,
                        }),
                )
                .collect(),
            FoldKey::Block { history_index, id }
                if let Some(HistoryEntry::Conversation(entry)) = history.get(history_index) =>
            {
                let group: Vec<_> = self
                    .entry(history_index)
                    .visible_modes(entry, diagnostics_visible)
                    .skip_while(|(_, block, _)| block.id != id)
                    .take_while(|&(_, _, mode)| mode == FoldMode::Summary)
                    .map(|(_, block, _)| FoldKey::Block {
                        history_index,
                        id: block.id,
                    })
                    .collect();
                if group.is_empty() { vec![key] } else { group }
            }
            _ => vec![key],
        }
    }

    pub fn entry(&self, history_index: usize) -> EntryFolds<'_> {
        EntryFolds {
            state: Some(self),
            history_index,
            stream_summary: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
            && self.folded.is_empty()
            && self.bulk.is_empty()
            && self.expanded_defaults.is_empty()
            && self.stream.is_none()
    }

    pub fn reconcile(&mut self, conversation: &ConversationState) {
        // The stream fold is keyed by its own snapshot identity, not by
        // committed history. It cannot require structural reconciliation.
        if self.spans.is_empty()
            && self.folded.is_empty()
            && self.bulk.is_empty()
            && self.expanded_defaults.is_empty()
        {
            return;
        }
        let mut changed = false;
        let history = conversation.history();
        // A pane may have missed both a truncation and the subsequent append.
        // Index-only bulk targets must never cover those new entries.
        let original = |index| {
            self.snapshot_revision
                .is_none_or(|at| conversation.existed_at(index, at))
        };
        self.spans.retain(|&start, span| {
            let live = (!span.bulk || original(span.end))
                && history.get(start..=span.end).is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|entry| entry.selectable_upper_bound() > 0)
                        && !entries
                            .iter()
                            .any(|entry| matches!(entry, HistoryEntry::Compaction(_)))
                });
            changed |= !live;
            if live && let Some(answer) = &mut span.answer {
                match answer.reconcile(conversation, start..=span.end) {
                    Some(updated) => changed |= updated,
                    None => {
                        span.answer = None;
                        changed = true;
                    }
                }
            }
            live
        });
        let resolve = |key| match key {
            FoldKey::Span { .. } => unreachable!("only local folds are stored here"),
            FoldKey::Message { history_index } => conversation
                .entry(history_index)
                .is_some_and(|entry| entry.selectable_upper_bound() > 0)
                .then_some(key),
            FoldKey::ImplementationPrompt { history_index } => conversation
                .entry(history_index)
                .is_some_and(HistoryEntry::is_implementation_prompt)
                .then_some(key),
            FoldKey::Block { history_index, id } => {
                let (history_index, id) = conversation.resolved_identity((history_index, id));
                conversation
                    .selection_for_identity(history_index, id)
                    .is_some()
                    .then_some(FoldKey::Block { history_index, id })
            }
            FoldKey::Item {
                history_index,
                content_index,
            } => conversation
                .entry(history_index)
                .is_some_and(|entry| {
                    !matches!(entry, HistoryEntry::Conversation(_))
                        && content_index < entry.selectable_upper_bound()
                })
                .then_some(key),
        };
        let mut moved_expanded = Vec::new();
        self.expanded_defaults.retain(|&old| match resolve(old) {
            Some(key) if key == old => true,
            Some(key) => {
                changed = true;
                moved_expanded.push(key);
                false
            }
            None => {
                changed = true;
                false
            }
        });
        self.expanded_defaults.extend(moved_expanded);
        let mut moved = Vec::new();
        self.folded.retain(|&old| match resolve(old) {
            Some(key) if key == old => true,
            Some(key) => {
                changed = true;
                moved.push(key);
                false
            }
            None => {
                changed = true;
                false
            }
        });
        self.folded.extend(moved);
        let mut moved = Vec::new();
        self.bulk.retain(|&old, &mut intent| {
            let Some(key) = resolve(old).filter(|key| {
                matches!(key, FoldKey::Block { .. }) || original(key.history_index())
            }) else {
                changed = true;
                return false;
            };
            if intent == BulkFold::Provisional
                && let FoldKey::Block { history_index, id } = key
                && conversation.is_committed_answer(history_index, id)
            {
                changed = true;
                return false;
            }
            if old != key {
                changed = true;
                moved.push((key, intent));
                false
            } else {
                true
            }
        });
        for (key, intent) in moved {
            // Persistent summary intent wins over a provisional fold regardless
            // of which alias carried it or how the hash map was traversed.
            let merged = self.bulk.entry(key).or_insert(intent);
            if intent == BulkFold::Summary {
                *merged = intent;
            }
        }
        if changed {
            self.revision += 1;
        }
    }

    pub fn clear(&mut self) {
        if !self.is_empty() {
            self.revision += 1;
        }
        self.folded.clear();
        self.expanded_defaults.clear();
        self.bulk.clear();
        self.spans.clear();
        self.stream = None;
        self.snapshot_revision = None;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn keys(&self) -> HashSet<FoldKey> {
        self.folded
            .iter()
            .chain(self.bulk.keys())
            .copied()
            .chain(self.spans.iter().map(|(&start, span)| FoldKey::Span {
                start,
                end: span.end,
            }))
            .collect()
    }
}

/// Read-only fold modes for one history entry or an ephemeral tail snapshot.
#[derive(Clone, Copy)]
pub struct EntryFolds<'a> {
    state: Option<&'a FoldState>,
    history_index: usize,
    stream_summary: bool,
}

impl EntryFolds<'_> {
    pub const fn none() -> Self {
        Self {
            state: None,
            history_index: 0,
            stream_summary: false,
        }
    }

    pub fn stream(folded: bool) -> Self {
        Self {
            stream_summary: folded,
            ..Self::none()
        }
    }

    pub fn implementation_prompt_mode(self) -> FoldMode {
        self.state.map_or(FoldMode::Preview, |state| {
            state.mode(FoldKey::ImplementationPrompt {
                history_index: self.history_index,
            })
        })
    }

    pub fn span(self) -> Option<SpanRole> {
        let (start, end) = self.state?.span_containing(self.history_index)?;
        Some(if self.history_index == start {
            SpanRole::Summary { end }
        } else {
            SpanRole::Hidden { start }
        })
    }

    pub fn stream_is_folded(self) -> bool {
        self.stream_summary
    }

    pub fn is_message_folded(self) -> bool {
        self.message_mode().is_folded()
    }

    pub fn message_mode(self) -> FoldMode {
        self.mode(FoldKey::Message {
            history_index: self.history_index,
        })
    }

    pub fn is_block_default_expanded(self, id: PresentationBlockId) -> bool {
        self.state.is_some_and(|state| {
            state.is_default_expanded(FoldKey::Block {
                history_index: self.history_index,
                id,
            })
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_block_folded(self, id: PresentationBlockId) -> bool {
        self.block_mode(id).is_folded()
    }

    pub fn block_mode(self, id: PresentationBlockId) -> FoldMode {
        if self.stream_summary {
            FoldMode::Summary
        } else {
            self.mode(FoldKey::Block {
                history_index: self.history_index,
                id,
            })
        }
    }

    /// A span can absorb this entry's leading activity run, but cannot reach
    /// through another span or a (bulk or manual) message preview.
    pub fn absorbing_span(self) -> Option<(usize, usize)> {
        let previous = self.history_index.checked_sub(1)?;
        let state = self.state?;
        if self.is_message_folded() || self.span().is_some() {
            return None;
        }
        state
            .span_containing(previous)
            .filter(|&(_, end)| end == previous)
    }

    fn visible_modes(
        self,
        entry: &ConversationEntry,
        diagnostics_visible: bool,
    ) -> impl Iterator<Item = (usize, &PresentationBlock, FoldMode)> {
        entry
            .blocks
            .iter()
            .enumerate()
            .filter(move |&(_, block)| block.visible(diagnostics_visible))
            .map(move |(index, block)| {
                let mode = self.block_mode(block.id);
                // ACP can keep the prompt and response in one entry. A prompt
                // folded by block still reads like a prompt, not an activity.
                let mode =
                    if mode == FoldMode::Summary && block.role == Some(PresentationRole::User) {
                        FoldMode::Preview
                    } else {
                        mode
                    };
                (index, block, mode)
            })
    }

    /// One mode per original block index. Invisible blocks do not break a run
    /// and have an unused `Expanded` slot to preserve those indices.
    pub fn block_folds(
        self,
        entry: &ConversationEntry,
        diagnostics_visible: bool,
    ) -> Vec<BlockFold> {
        let mut modes = vec![BlockFold::Expanded; entry.blocks.len()];
        if !self.stream_summary
            && self
                .state
                .is_none_or(|state| state.bulk.is_empty() && state.folded.is_empty())
        {
            return modes;
        }
        if self.is_message_folded() {
            // Local previews still shape the message body's hidden row count.
            for (index, block) in entry.blocks.iter().enumerate() {
                if self.block_mode(block.id) == FoldMode::Preview {
                    modes[index] = BlockFold::Preview;
                }
            }
            return modes;
        }
        let mut absorbed = self.absorbing_span().is_some();
        let mut lead = None;
        for (index, block, mode) in self.visible_modes(entry, diagnostics_visible) {
            match mode {
                FoldMode::Summary if absorbed => modes[index] = BlockFold::Merged,
                FoldMode::Summary => {
                    let lead = *lead.get_or_insert_with(|| {
                        modes[index] = BlockFold::Activity(ActivityDigest::default());
                        index
                    });
                    if let BlockFold::Activity(digest) = &mut modes[lead] {
                        digest.add_block(block);
                    }
                    if lead != index {
                        modes[index] = BlockFold::Merged;
                    }
                }
                FoldMode::Expanded | FoldMode::Preview => {
                    absorbed = false;
                    lead = None;
                    if mode == FoldMode::Preview {
                        modes[index] = BlockFold::Preview;
                    }
                }
            }
        }
        modes
    }

    fn run_lead(
        self,
        entry: &ConversationEntry,
        id: PresentationBlockId,
        diagnostics_visible: bool,
    ) -> Option<(usize, Option<(usize, usize)>)> {
        if self.block_mode(id) != FoldMode::Summary {
            return None;
        }
        let mut lead = None;
        let mut absorbed = self.absorbing_span();
        for (index, block, mode) in self.visible_modes(entry, diagnostics_visible) {
            if mode == FoldMode::Summary {
                lead.get_or_insert(index);
            } else {
                lead = None;
                absorbed = None;
            }
            if block.id == id {
                return Some((lead?, absorbed));
            }
        }
        None
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_item_folded(self, content_index: usize) -> bool {
        self.item_mode(content_index).is_folded()
    }

    pub fn item_mode(self, content_index: usize) -> FoldMode {
        self.mode(FoldKey::Item {
            history_index: self.history_index,
            content_index,
        })
    }

    fn mode(self, key: FoldKey) -> FoldMode {
        self.state
            .map_or(FoldMode::Expanded, |state| state.mode(key))
    }
}

/// First supplied non-empty line, without Markdown presentation markers.
pub fn preview_line(text: &str) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim();
    let line = line.trim_start_matches(['#', '>', '-', '+', '*', ' ']);
    let mut result = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '`' | '*' | '_' | '~' | '[' | ']' => {
                if ch == ']' && chars.peek() == Some(&'(') {
                    chars.next();
                    let mut depth = 1;
                    for ch in chars.by_ref() {
                        if ch == '(' {
                            depth += 1;
                        }
                        if ch == ')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                }
            }
            _ => result.push(ch),
        }
    }
    result.trim().to_owned()
}
