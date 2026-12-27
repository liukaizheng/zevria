//! Incremental layout cache for the conversation pane.
//!
//! Rendering used to rebuild every conversation line on every frame — a full
//! Markdown parse and syntect highlight of the whole transcript per keystroke
//! or streamed delta. History entries are immutable once committed except for
//! their tool-call lifecycle state, so this module caches each entry's
//! rendered lines and revalidates them per frame against a tiny fingerprint
//! instead of re-rendering. The in-flight streamed message is cached per
//! content block: streamed snapshots only ever append, so completed blocks
//! are reused and each delta re-renders just the block that grew.

pub(crate) mod prepare;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use crate::fold::{BlockFold, FoldMode, SpanSummary};
use ratatui::text::Line;
use zevria_foundation::message::Message;

use crate::app::{
    ActiveSelection, EntryFolds, FoldState, HeaderTimings, HistoryEntry, NativeTitle, Selection,
    SelectionScope, SpanRole, ToolCallStatus, TurnStartTarget,
};
use crate::layout::prepare::{
    ConversationBlockContext, FoldHeader, card_inset, fold_body_rows_measured,
    render_compaction_divider, render_conversation_block, render_ensemble, render_error,
    render_job_notice, render_plan_artifact, render_plan_handoff, span_summary_line,
    wrapped_height,
};
use crate::presentation::{
    ConversationEntry, NativeHeader, PresentationBlock, PresentationBlockId, PresentationBlockKind,
    PresentationRole, TextFlavor, TranscriptAppearance,
};
use crate::viewport::RowRange;

type ItemRanges = Vec<(usize, RowRange)>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum EntrySelection {
    #[default]
    None,
    Message,
    Block(usize),
}

/// Fingerprint of one visible semantic block. Every reducer mutation bumps
/// its revision, regardless of whether the source is native Zevria or ACP.
#[derive(Clone, Copy, PartialEq, Eq)]
struct BlockFingerprint {
    id: PresentationBlockId,
    revision: u64,
    header_role: Option<PresentationRole>,
    header: Option<NativeHeader>,
    separator_before: bool,
    item_gap_before: bool,
    folded: BlockFold,
    appearance: TranscriptAppearance,
    inner_width: u16,
    prompt_group: Option<PresentationBlockId>,
    default_expanded: bool,
}

/// Cached rendering of one semantic block. Role headers live with the first
/// block after a visible role transition, making the block independently
/// reusable even when diagnostics are inserted or removed around it.
struct PresentationBlockLayout {
    fingerprint: BlockFingerprint,
    width: u16,
    lines: Vec<Line<'static>>,
    visual: Option<Vec<Line<'static>>>,
    title: Option<NativeTitle>,
    body_line_start: usize,
    summary: Option<prepare::SummaryText>,
    ref_line_count: usize,
    fold_header: Option<FoldHeader>,
    height: usize,
    prefix_height: usize,
    rows: RowRange,
    decoration: RowRange,
    #[cfg(test)]
    role: Option<PresentationRole>,
}

impl PresentationBlockLayout {
    fn render(
        block: &crate::presentation::PresentationBlock,
        fingerprint: BlockFingerprint,
        title: Option<NativeTitle>,
        width: u16,
    ) -> Self {
        let mut lines = Vec::new();
        let rows = render_conversation_block(
            block,
            &mut lines,
            ConversationBlockContext {
                width,
                header_role: fingerprint.header_role,
                header: title,
                separator_before: fingerprint.separator_before,
                item_gap_before: fingerprint.item_gap_before,
                folded: fingerprint.folded,
                appearance: fingerprint.appearance,
                default_expanded: fingerprint.default_expanded,
            },
        );
        let visual = wrapped_rows(&lines, width);
        let height = visual.as_deref().unwrap_or(&lines).len();
        Self {
            fingerprint,
            width,
            lines,
            visual,
            title,
            body_line_start: rows.content_line_start,
            summary: rows.summary,
            ref_line_count: 0,
            fold_header: rows.fold_header,
            height,
            prefix_height: 0,
            rows: rows.body,
            decoration: rows.decoration,
            #[cfg(test)]
            role: block.role,
        }
    }

    fn role_row(&self) -> Option<usize> {
        // Before the title there is at most one delimiter, also one physical row.
        self.fingerprint
            .header_role
            .and_then(|_| self.body_line_start.checked_sub(1))
    }

    fn row_adornments(&self) -> impl Iterator<Item = (usize, RowAdornment)> {
        let separator = self
            .fingerprint
            .separator_before
            .then_some((0, RowAdornment::MessageRule));
        let role = self.role_row().map(|row| (row, RowAdornment::Role));
        [separator, role].into_iter().flatten()
    }

    /// Refresh only decoration, retaining Markdown/highlighting and folded body lines.
    fn refresh_header(&mut self, title: NativeTitle) -> Option<usize> {
        if self.fingerprint.header != Some(title.identity) || self.title == Some(title) {
            return None;
        }
        let line = self.role_row()?;
        self.title = Some(title);
        self.lines[line] = prepare::native_role_header(title, self.width);
        // Role headers always occupy one visual row. Ensuing body geometry is immutable.
        if let Some(visual) = &mut self.visual {
            visual[line] = self.lines[line].clone();
        }
        Some(line)
    }
}

#[cfg(test)]
/// Group boundaries for validating selection and navigation in fixtures.
pub(crate) struct DecorationRows {
    pub(crate) rows: RowRange,
    pub(crate) role: Option<PresentationRole>,
    pub(crate) card: bool,
}

/// Cached rendering of one history entry at a given width and selection.
#[derive(Default)]
pub(crate) struct EntryLayout {
    width: u16,
    revision: Option<u64>,
    workflow_title: Option<NativeTitle>,
    prefix_height: usize,
    pub(crate) span: Option<SpanRole>,
    /// Summary-only fingerprint; covered entries retain their real layouts.
    span_summary: Option<SpanSummary>,
    absorbing_span: Option<usize>,
    entry_selection: EntrySelection,
    diagnostics_visible: bool,
    appearance: TranscriptAppearance,
    #[cfg(test)]
    pub(crate) decorations: Vec<DecorationRows>,
    conversation_blocks: Option<Vec<PresentationBlockLayout>>,
    item_folds: Vec<FoldMode>,
    message_folded: FoldMode,
    /// Standalone lines for summaries and non-conversation entries. Unfolded
    /// conversation lines live only in their block layout.
    pub(crate) lines: Vec<Line<'static>>,
    visual: Option<Vec<Line<'static>>>,
    /// Wrapped height of `lines` at `width`. The inter-entry gap row that
    /// follows every entry in the pane is not included.
    pub(crate) height: usize,
    /// Every visible semantic item's original content index and entry-relative
    /// wrapped rows, independent of selection styling.
    pub(crate) items: ItemRanges,
    /// The selected content item's wrapped row range relative to the entry's
    /// first row, when this entry holds the selection.
    pub(crate) selection: Option<RowRange>,
}

/// Conversation titles live on their role blocks; a workflow card owns one title.
fn workflow_title(
    entry: &HistoryEntry,
    appearance: TranscriptAppearance,
    timings: &HeaderTimings,
) -> Option<NativeTitle> {
    if appearance != TranscriptAppearance::Native || matches!(entry, HistoryEntry::Conversation(_))
    {
        return None;
    }
    entry.prompt_header().map(|header| timings.title(header))
}

/// Most semantic lines fit without wrapping; retain one copy in that case.
fn wrapped_rows(lines: &[Line<'static>], width: u16) -> Option<Vec<Line<'static>>> {
    lines
        .iter()
        .any(|line| line.width() > usize::from(width.max(1)))
        .then(|| crate::text::wrap_lines(lines, width))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowAdornment {
    MessageRule,
    Role,
}

/// Cropped transcript rows and the paint-only treatment of particular rows.
pub(crate) struct VisibleRows {
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) adornments: Vec<(usize, RowAdornment)>,
}

impl VisibleRows {
    pub(crate) fn new(window: RowRange) -> Self {
        Self {
            lines: Vec::with_capacity(window.len()),
            adornments: Vec::new(),
        }
    }

    pub(crate) fn append(
        &mut self,
        lines: &[Line<'static>],
        base: usize,
        window: RowRange,
        adornments: impl IntoIterator<Item = (usize, RowAdornment)>,
    ) {
        let start = window.start().saturating_sub(base).min(lines.len());
        let end = window.end().saturating_sub(base).min(lines.len());
        let offset = self.lines.len();
        self.adornments
            .extend(adornments.into_iter().filter_map(|(row, kind)| {
                (start..end)
                    .contains(&row)
                    .then(|| (offset + row - start, kind))
            }));
        self.lines.extend(lines[start..end].iter().cloned());
    }
}

pub(crate) struct BodyText<'a> {
    pub(crate) lines: &'a [Line<'static>],
    pub(crate) row: usize,
    pub(crate) width: u16,
}

fn message_fold_mode(entry: &HistoryEntry, folds: EntryFolds<'_>) -> FoldMode {
    if entry.is_implementation_prompt() {
        folds.implementation_prompt_mode()
    } else {
        folds.message_mode()
    }
}

impl EntryLayout {
    fn selection_rows(items: &ItemRanges, selection: EntrySelection) -> Option<RowRange> {
        match selection {
            EntrySelection::None => None,
            EntrySelection::Message => items
                .first()
                .zip(items.last())
                .map(|((_, first), (_, last))| RowRange::new(first.start(), last.end())),
            EntrySelection::Block(selected) => items
                .iter()
                .find_map(|&(index, rows)| (index == selected).then_some(rows)),
        }
    }

    fn set_selection(&mut self, selection: EntrySelection) {
        self.entry_selection = selection;
        self.selection = Self::selection_rows(&self.items, selection);
    }

    fn text_block(&self, index: usize) -> Option<&PresentationBlockLayout> {
        let range = self.items.iter().find(|(item, _)| *item == index)?.1;
        self.conversation_blocks
            .as_ref()?
            .iter()
            .find(|block| block.rows.shifted(block.prefix_height) == range)
    }

    pub(crate) fn text_body(&self, item: usize) -> Option<BodyText<'_>> {
        if let Some(block) = self.text_block(item) {
            let (lines, width) = block.summary.as_ref().map_or_else(
                || {
                    (
                        &block.lines
                            [block.body_line_start..block.lines.len() - block.ref_line_count],
                        self.width,
                    )
                },
                |summary| (summary.lines.as_slice(), summary.width),
            );
            return (!lines.is_empty()).then_some(BodyText {
                lines,
                row: self.offset() + block.prefix_height + block.rows.start(),
                width,
            });
        }
        (!self.lines.is_empty() && self.conversation_blocks.is_none()).then_some(BodyText {
            lines: &self.lines,
            row: self.offset(),
            width: self.width,
        })
    }

    pub(crate) fn offset(&self) -> usize {
        self.prefix_height
    }

    /// Standalone artifacts and diagnostic-only entries do not start a chat group.
    pub(crate) fn is_chat(&self) -> bool {
        self.conversation_blocks.as_ref().is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block.fingerprint.header_role.is_some())
        })
    }

    /// Painting, total height, and hit testing share the same trailing gap.
    pub(crate) fn extent(&self) -> usize {
        self.height.saturating_add(usize::from(self.height > 0))
    }

    pub(crate) fn append_visible_lines_with_text(
        &self,
        offset: usize,
        window: RowRange,
        visible: &mut VisibleRows,
        text: Option<(usize, &crate::app::text_select::VimTextSelection)>,
    ) {
        let selection_bg = crate::theme::theme().surfaces.selection_background;
        if let Some(blocks) = &self.conversation_blocks
            && !self.message_folded.is_folded()
        {
            let local_start = window.start().saturating_sub(offset);
            let first =
                blocks.partition_point(|block| block.prefix_height + block.height <= local_start);
            let target =
                text.and_then(|(item, selection)| Some((self.text_block(item)?, selection)));
            for block in &blocks[first..] {
                let base = offset + block.prefix_height;
                if base >= window.end() {
                    break;
                }
                if let Some((target, selection)) = target
                    && std::ptr::eq(target, block)
                {
                    let end = block.lines.len() - block.ref_line_count;
                    let mut lines = block.lines[..block.body_line_start].to_vec();
                    let body = block.summary.as_ref().map_or_else(
                        || &block.lines[block.body_line_start..end],
                        |summary| summary.lines.as_slice(),
                    );
                    let highlighted = crate::app::text_select::highlight_vim_selection(
                        body,
                        selection,
                        selection_bg,
                    );
                    if let Some(summary) = &block.summary {
                        lines.extend(summary.visualize(&highlighted));
                    } else {
                        lines.extend(highlighted);
                    }
                    lines.extend(block.lines[end..].iter().cloned());
                    let rows = crate::text::wrap_lines(&lines, self.width);
                    visible.append(&rows, base, window, block.row_adornments());
                } else {
                    visible.append(
                        block.visual.as_deref().unwrap_or(&block.lines),
                        base,
                        window,
                        block.row_adornments(),
                    );
                }
            }
        } else if let Some((_, selection)) = text {
            let lines = crate::app::text_select::highlight_vim_selection(
                &self.lines,
                selection,
                selection_bg,
            );
            let rows = crate::text::wrap_lines(&lines, self.width);
            visible.append(&rows, offset, window, None);
        } else {
            let blocks = self.conversation_blocks.as_deref().unwrap_or_default();
            let single_body_row = matches!(blocks, [block] if block.rows.len() == 1);
            let adornments = blocks
                .first()
                .into_iter()
                .flat_map(PresentationBlockLayout::row_adornments)
                .filter(|(_, kind)| single_body_row || *kind == RowAdornment::Role);
            visible.append(
                self.visual.as_deref().unwrap_or(&self.lines),
                offset,
                window,
                adornments,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        entry: &HistoryEntry,
        revision: Option<u64>,
        width: u16,
        diagnostics_visible: bool,
        appearance: TranscriptAppearance,
        entry_folds: EntryFolds<'_>,
        timings: &HeaderTimings,
    ) -> bool {
        self.span.is_none()
            && self.appearance == appearance
            && self.width == width
            && self.workflow_title == workflow_title(entry, appearance, timings)
            && self.message_folded == message_fold_mode(entry, entry_folds)
            && self.diagnostics_visible == diagnostics_visible
            && self.absorbing_span == entry_folds.absorbing_span().map(|(start, _)| start)
            && match entry {
                HistoryEntry::Conversation(entry) => self.conversation_matches(
                    entry,
                    width,
                    diagnostics_visible,
                    appearance,
                    entry_folds,
                    timings,
                ),
                // These entries are immutable until tail replacement.
                HistoryEntry::PlanArtifact(_)
                | HistoryEntry::PlanHandoff(..)
                | HistoryEntry::JobNotice(..)
                | HistoryEntry::Compaction(_)
                | HistoryEntry::CompactionIssue(_)
                | HistoryEntry::Error(_) => {
                    self.conversation_blocks.is_none()
                        && (revision.is_none() || self.revision == revision)
                        && self
                            .item_folds
                            .iter()
                            .copied()
                            .eq((0..entry.selectable_upper_bound())
                                .map(|index| entry_folds.item_mode(index)))
                }
                HistoryEntry::Ensemble(_)
                | HistoryEntry::ImplementationReviewStart(_)
                | HistoryEntry::ImplementationFix(_) => {
                    revision.is_some()
                        && self.revision == revision
                        && self
                            .item_folds
                            .iter()
                            .copied()
                            .eq((0..entry.selectable_upper_bound())
                                .map(|index| entry_folds.item_mode(index)))
                }
            }
    }

    /// Refresh a real layout regardless of whether it is rendered or covered.
    /// Moving between the two stores preserves reusable semantic block layouts.
    #[allow(clippy::too_many_arguments)]
    fn ensure_current(
        slot: &mut Option<Self>,
        entry: &HistoryEntry,
        revision: Option<u64>,
        entry_selection: EntrySelection,
        width: u16,
        diagnostics_visible: bool,
        appearance: TranscriptAppearance,
        entry_folds: EntryFolds<'_>,
        timings: &HeaderTimings,
    ) -> Option<usize> {
        if slot.as_ref().is_some_and(|cached| {
            cached.matches(
                entry,
                revision,
                width,
                diagnostics_visible,
                appearance,
                entry_folds,
                timings,
            )
        }) {
            slot.as_mut()
                .expect("cached entry matched")
                .set_selection(entry_selection);
            return None;
        }
        let reusable = slot
            .as_mut()
            .and_then(|cached| cached.conversation_blocks.take())
            .unwrap_or_default();
        let (mut built, rebuilt_blocks) = Self::build(
            entry,
            entry_selection,
            width,
            diagnostics_visible,
            reusable,
            appearance,
            entry_folds,
            timings,
        );
        built.revision = revision;
        *slot = Some(built);
        Some(rebuilt_blocks)
    }

    /// Clock-only updates leave the layout, selection and fold geometry intact.
    fn refresh_title(&mut self, title: NativeTitle) {
        let Some(blocks) = &mut self.conversation_blocks else {
            return;
        };
        let mut offset = 0;
        for block in blocks {
            if let Some(row) = block.refresh_header(title) {
                // A message fold retains the first block's title. Tests also keep
                // a flat copy of the logical lines for expanded entries.
                if let Some(line) = self.lines.get_mut(offset + row) {
                    *line = block.lines[row].clone();
                }
                if let Some(visual) = &mut self.visual {
                    visual[row] = block.lines[row].clone();
                }
            }
            if self.message_folded.is_folded() {
                break;
            }
            offset += block.lines.len();
        }
    }

    fn span_placeholder(role: SpanRole, width: u16) -> Self {
        Self {
            span: Some(role),
            width,
            ..Self::default()
        }
    }

    fn refresh_summary(&mut self, summary: SpanSummary, selected: bool) -> bool {
        let selection = if selected {
            EntrySelection::Message
        } else {
            EntrySelection::None
        };
        self.entry_selection = selection;
        self.selection = selected.then_some(RowRange::new(0, 1));
        if self.span_summary.as_ref() == Some(&summary) {
            return false;
        }
        self.lines = vec![span_summary_line(&summary, self.width)];
        self.height = 1;
        self.span_summary = Some(summary);
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn conversation_matches(
        &self,
        entry: &ConversationEntry,
        width: u16,
        diagnostics_visible: bool,
        appearance: TranscriptAppearance,
        entry_folds: EntryFolds<'_>,
        timings: &HeaderTimings,
    ) -> bool {
        let Some(cached) = &self.conversation_blocks else {
            return false;
        };
        let mut cached = cached.iter();
        for (_, _, expected) in
            conversation_fingerprints(entry, width, diagnostics_visible, appearance, entry_folds)
        {
            if !cached.next().is_some_and(|layout| {
                layout.width == width
                    && layout.fingerprint == expected
                    && layout.title == expected.header.map(|header| timings.title(header))
            }) {
                return false;
            }
        }
        cached.next().is_none()
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        entry: &HistoryEntry,
        entry_selection: EntrySelection,
        width: u16,
        diagnostics_visible: bool,
        reusable_blocks: Vec<PresentationBlockLayout>,
        appearance: TranscriptAppearance,
        entry_folds: EntryFolds<'_>,
        timings: &HeaderTimings,
    ) -> (Self, usize) {
        let mut lines = Vec::new();
        let message_folded = message_fold_mode(entry, entry_folds);
        let workflow_title = workflow_title(entry, appearance, timings);
        let mut rebuilt_blocks = 0;
        let (items, conversation_blocks) = match entry {
            HistoryEntry::Conversation(entry) => {
                let (blocks, items, rebuilt) = build_conversation_blocks(
                    entry,
                    width,
                    diagnostics_visible,
                    reusable_blocks,
                    appearance,
                    entry_folds,
                    timings,
                );
                rebuilt_blocks = rebuilt;
                let items = if message_folded.is_folded()
                    && let Some(first) = blocks.first()
                {
                    let prefix_len = first.body_line_start;
                    lines.extend(first.lines[..prefix_len].iter().cloned());
                    let prefix_rows = wrapped_height(&lines, width);
                    let full_rows = blocks.last().map_or(0, |last| {
                        last.prefix_height
                            .saturating_add(last.height)
                            .saturating_sub(prefix_rows)
                    });
                    let body = first.lines[prefix_len..]
                        .iter()
                        .chain(blocks[1..].iter().flat_map(|block| block.lines.iter()));
                    if full_rows > 1 {
                        lines.extend(body.take(1).cloned());
                    } else if width > 0 {
                        lines.extend(body.cloned());
                    }
                    let card = appearance == TranscriptAppearance::Acp
                        && first.fingerprint.prompt_group.is_some();
                    fold_body_rows_measured(
                        &mut lines,
                        prefix_len,
                        width,
                        card.then_some((first.fingerprint.inner_width, card_inset(width))),
                        Some(blocks.len()),
                        if blocks.len() == 1 {
                            first.fold_header.as_ref()
                        } else {
                            None
                        },
                        full_rows,
                    );
                    let rows = RowRange::from_start_len(
                        prefix_rows,
                        wrapped_height(&lines[prefix_len..], width),
                    );
                    items.into_iter().map(|(index, _)| (index, rows)).collect()
                } else {
                    items
                };
                (items, Some(blocks))
            }
            HistoryEntry::PlanArtifact(artifact) => (
                vec![(
                    0,
                    render_plan_artifact(
                        artifact,
                        &mut lines,
                        width,
                        if message_folded.is_folded() {
                            message_folded
                        } else {
                            entry_folds.item_mode(0)
                        },
                    ),
                )],
                None,
            ),
            HistoryEntry::PlanHandoff(handoff, _) => (
                vec![(
                    0,
                    render_plan_handoff(
                        handoff,
                        workflow_title,
                        &mut lines,
                        width,
                        if message_folded.is_folded() {
                            message_folded
                        } else {
                            entry_folds.item_mode(0)
                        },
                    ),
                )],
                None,
            ),
            entry @ (HistoryEntry::ImplementationReviewStart(_)
            | HistoryEntry::ImplementationFix(_)) => {
                let (title, prompt) = entry
                    .implementation_prompt()
                    .expect("implementation prompt");
                (
                    vec![(
                        0,
                        prepare::render_implementation_prompt_block(
                            title,
                            workflow_title,
                            prompt,
                            &mut lines,
                            width,
                            message_folded,
                        ),
                    )],
                    None,
                )
            }
            HistoryEntry::JobNotice(notice, _) => (
                vec![(
                    0,
                    render_job_notice(
                        notice,
                        workflow_title,
                        &mut lines,
                        width,
                        if message_folded.is_folded() {
                            message_folded
                        } else {
                            entry_folds.item_mode(0)
                        },
                    ),
                )],
                None,
            ),
            HistoryEntry::Ensemble(ensemble) => (
                render_ensemble(
                    ensemble,
                    workflow_title,
                    &mut lines,
                    width,
                    &entry_folds,
                    message_folded,
                )
                .into_iter()
                .enumerate()
                .collect(),
                None,
            ),
            HistoryEntry::Compaction(checkpoint) => {
                lines.push(render_compaction_divider(*checkpoint, width));
                (Vec::new(), None)
            }
            HistoryEntry::CompactionIssue(_) | HistoryEntry::Error(_) => {
                let folded = if message_folded.is_folded() {
                    message_folded
                } else {
                    entry_folds.item_mode(0)
                };
                match entry {
                    HistoryEntry::CompactionIssue(issue) => {
                        prepare::render_compaction_issue(issue, &mut lines, width, folded)
                    }
                    HistoryEntry::Error(error) => render_error(error, &mut lines, width, folded),
                    _ => unreachable!(),
                }
                let start = if message_folded.is_folded() {
                    wrapped_height(&lines[..1], width)
                } else {
                    0
                };
                let rows = RowRange::new(start, wrapped_height(&lines, width));
                (vec![(0, rows)], None)
            }
        };
        // Geometry tests inspect every logical line. The real cache and the
        // viewport painter keep unfolded content exclusively in block layouts.
        #[cfg(test)]
        if let Some(blocks) = &conversation_blocks
            && !message_folded.is_folded()
        {
            lines.extend(blocks.iter().flat_map(|block| block.lines.iter().cloned()));
        }
        let blocks = conversation_blocks
            .as_ref()
            .filter(|_| !message_folded.is_folded());
        let visual = if blocks.is_none() {
            wrapped_rows(&lines, width)
        } else {
            None
        };
        let height = blocks.map_or_else(
            || visual.as_deref().unwrap_or(&lines).len(),
            |blocks| {
                blocks
                    .last()
                    .map_or(0, |last| last.prefix_height + last.height)
            },
        );
        #[cfg(test)]
        let decorations = conversation_blocks
            .as_ref()
            .map_or_else(Vec::new, |blocks| {
                if message_folded.is_folded() {
                    return blocks
                        .first()
                        .map(|block| DecorationRows {
                            rows: RowRange::from_start_len(0, height),
                            role: block.role,
                            card: appearance == TranscriptAppearance::Acp
                                && block.fingerprint.prompt_group.is_some(),
                        })
                        .into_iter()
                        .collect();
                }
                blocks
                    .iter()
                    .map(|block| DecorationRows {
                        rows: block.decoration.shifted(block.prefix_height),
                        role: block.role,
                        card: appearance == TranscriptAppearance::Acp
                            && block.fingerprint.prompt_group.is_some(),
                    })
                    .collect()
            });
        let selection = Self::selection_rows(&items, entry_selection);
        (
            Self {
                width,
                revision: None,
                workflow_title,
                prefix_height: 0,
                span: None,
                span_summary: None,
                absorbing_span: entry_folds.absorbing_span().map(|(start, _)| start),
                entry_selection,
                diagnostics_visible,
                appearance,
                #[cfg(test)]
                decorations,
                message_folded,
                item_folds: if conversation_blocks.is_some() {
                    Vec::new()
                } else {
                    (0..entry.selectable_upper_bound())
                        .map(|index| entry_folds.item_mode(index))
                        .collect()
                },
                conversation_blocks,
                lines,
                visual,
                height,
                items,
                selection,
            },
            rebuilt_blocks,
        )
    }
}

fn block_header(
    block: &PresentationBlock,
    current_role: Option<PresentationRole>,
    appearance: TranscriptAppearance,
) -> (Option<PresentationRole>, bool) {
    if appearance == TranscriptAppearance::Acp && block.prompt_group.is_some() {
        return (
            block.prompt.as_ref().and(block.role),
            block.prompt.is_some() && current_role.is_some(),
        );
    }
    (
        block.role.filter(|role| current_role != Some(*role)),
        block
            .role
            .is_some_and(|role| current_role.is_some() && current_role != Some(role)),
    )
}

fn native_header(
    entry: &ConversationEntry,
    header_role: Option<PresentationRole>,
    appearance: TranscriptAppearance,
) -> Option<NativeHeader> {
    entry.header.filter(|header| {
        appearance == TranscriptAppearance::Native
            && matches!(
                (header, header_role),
                (NativeHeader::Prompt(_), Some(PresentationRole::User))
                    | (
                        NativeHeader::Assistant { .. },
                        Some(PresentationRole::Assistant)
                    )
            )
    })
}

fn effective_width(block: &PresentationBlock, appearance: TranscriptAppearance, width: u16) -> u16 {
    if appearance == TranscriptAppearance::Acp && block.prompt_group.is_some() {
        width.saturating_sub(card_inset(width) * 2).max(1)
    } else {
        width
    }
}

fn conversation_fingerprints<'a>(
    entry: &'a ConversationEntry,
    width: u16,
    diagnostics_visible: bool,
    appearance: TranscriptAppearance,
    entry_folds: EntryFolds<'a>,
) -> impl Iterator<Item = (usize, &'a PresentationBlock, BlockFingerprint)> + 'a {
    let mut current_role = None;
    let mut previous_item = None;
    let mut previous_is_summary = false;
    let folds = entry_folds.block_folds(entry, diagnostics_visible);
    entry
        .blocks
        .iter()
        .enumerate()
        .filter(move |(_, block)| block.visible(diagnostics_visible))
        .map(move |(index, block)| {
            // Derived child rows share their top-level tool's item identity,
            // including when the tool header itself is hidden.
            let item = match block.kind {
                PresentationBlockKind::Subtask { parent, .. } => parent,
                _ => block.id,
            };
            let folded = folds[index];
            let (header_role, separator_before, item_gap_before) = if folded == BlockFold::Merged {
                (None, false, false)
            } else {
                // Provider summary items are individually selectable, but a run of
                // contiguous items reads as one compact list, not separate paragraphs.
                let summary = folded == BlockFold::Expanded
                    && matches!(block.kind, PresentationBlockKind::Reasoning { .. });
                let gap = previous_item.is_some_and(|previous| previous != item)
                    && !(previous_is_summary && summary);
                previous_item = Some(item);
                previous_is_summary = summary;
                let (role, separator) = block_header(block, current_role, appearance);
                if let Some(role) = block.role {
                    current_role = Some(role);
                }
                (role, separator, gap)
            };
            let fingerprint = BlockFingerprint {
                id: block.id,
                revision: block.revision,
                header_role,
                header: native_header(entry, header_role, appearance),
                separator_before,
                item_gap_before,
                folded,
                appearance,
                inner_width: effective_width(block, appearance, width),
                prompt_group: block.prompt_group,
                default_expanded: entry_folds.is_block_default_expanded(block.id),
            };
            (index, block, fingerprint)
        })
}

#[allow(clippy::too_many_arguments)]
fn build_conversation_blocks(
    entry: &ConversationEntry,
    width: u16,
    diagnostics_visible: bool,
    reusable_blocks: Vec<PresentationBlockLayout>,
    appearance: TranscriptAppearance,
    entry_folds: EntryFolds<'_>,
    timings: &HeaderTimings,
) -> (Vec<PresentationBlockLayout>, ItemRanges, usize) {
    let mut reusable = reusable_blocks
        .into_iter()
        .map(|layout| (layout.fingerprint.id, layout))
        .collect::<HashMap<_, _>>();
    let mut blocks = Vec::new();
    let mut prefix_height = 0_usize;
    let mut activity_rows = None;
    let mut items = Vec::new();
    let mut rebuilt = 0;
    let reference_target = (!entry.references.is_empty() || !entry.file_selections.is_empty())
        .then(|| {
            entry
                .blocks
                .iter()
                .rev()
                .find(|block| {
                    block.role == Some(PresentationRole::User) && block.visible(diagnostics_visible)
                })
                .map(|block| block.id)
        })
        .flatten();
    for (index, block, fingerprint) in
        conversation_fingerprints(entry, width, diagnostics_visible, appearance, entry_folds)
    {
        let title = fingerprint.header.map(|header| timings.title(header));
        let mut layout = match reusable.remove(&block.id) {
            Some(mut layout) if layout.width == width && layout.fingerprint == fingerprint => {
                if let Some(title) = title {
                    let _ = layout.refresh_header(title);
                }
                layout
            }
            _ => {
                rebuilt += 1;
                let mut layout = PresentationBlockLayout::render(block, fingerprint, title, width);
                if reference_target == Some(block.id)
                    && fingerprint.folded == BlockFold::Expanded
                    && width > 0
                {
                    let count = layout.lines.len();
                    layout
                        .lines
                        .extend(prepare::side_reference_lines(&entry.references, width));
                    layout
                        .lines
                        .extend(entry.file_selections.iter().map(|item| {
                            ratatui::text::Line::styled(
                                crate::text::truncate_display_width(
                                    &format!("  ↳ {}  Ctrl+P", item.label()),
                                    usize::from(width),
                                ),
                                ratatui::style::Style::new().fg(crate::theme::theme().text.muted),
                            )
                        }));
                    layout.ref_line_count = layout.lines.len() - count;
                    layout.height += layout.ref_line_count;
                    layout.decoration = RowRange::new(layout.decoration.start(), layout.height);
                    if let Some(visual) = &mut layout.visual {
                        visual.extend(layout.lines[count..].iter().cloned());
                    }
                }
                layout
            }
        };
        let rows = layout.rows.shifted(prefix_height);
        match fingerprint.folded {
            BlockFold::Activity(_) => {
                activity_rows = Some(rows);
                items.push((index, rows));
            }
            BlockFold::Merged => {
                // Absorbed blocks have no item geometry in this entry; their
                // disclosure lives in the preceding span.
                if let Some(rows) = activity_rows {
                    items.push((index, rows));
                }
            }
            _ => {
                activity_rows = None;
                items.push((index, rows));
            }
        }
        layout.prefix_height = prefix_height;
        prefix_height = prefix_height.saturating_add(layout.height);
        blocks.push(layout);
    }
    (blocks, items, rebuilt)
}

/// Cached rendering of the in-flight message or render-only pending header.
#[derive(PartialEq, Eq)]
struct StreamingKey {
    snapshot: Option<zevria_presentation::session::StreamSnapshotId>,
    header: Option<NativeHeader>,
    width: u16,
    folded: bool,
    has_body: bool,
}

struct StreamingLayout {
    key: StreamingKey,
    title: Option<NativeTitle>,
    blocks: Vec<PresentationBlockLayout>,
    lines: Vec<Line<'static>>,
    height: usize,
}

impl StreamingLayout {
    /// A clock tick must not re-project, hash or rewrap the current snapshot.
    fn refresh_title(&mut self, title: NativeTitle) {
        if self.title == Some(title) {
            return;
        }
        self.title = Some(title);
        if self.blocks.is_empty() {
            self.lines[0] = prepare::native_role_header(title, self.key.width);
            return;
        }
        for block in &mut self.blocks {
            if let Some(row) = block.refresh_header(title) {
                self.lines[block.prefix_height + row] = block.lines[row].clone();
            }
        }
    }
}

struct PendingPromptLayout {
    id: u64,
    width: u16,
    lines: Vec<Line<'static>>,
    height: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutContext {
    epoch: zevria_presentation::blocks::ProjectionEpoch,
    folds: u64,
    structure: u64,
    timings: u64,
    width: u16,
    diagnostics_visible: bool,
    selected: Option<ActiveSelection>,
    appearance: TranscriptAppearance,
}

type TimingKey = (zevria_presentation::blocks::ProjectionEpoch, u64);

/// Per-frame validated cache of the conversation pane's wrapped lines.
#[derive(Default)]
pub(crate) struct ConversationCache {
    entries: Vec<EntryLayout>,
    layout_key: Option<(LayoutContext, u64)>,
    geometry_revision: u64,
    timing_key: Option<TimingKey>,
    timing_revision: u64,
    /// Real layouts under summaries/placeholders, including the representative.
    covered: HashMap<usize, EntryLayout>,
    streaming: Option<StreamingLayout>,
    pending_prompt: Option<PendingPromptLayout>,
    appearance: TranscriptAppearance,
    header_timings: HeaderTimings,
    /// Entry rebuilds since startup, so tests can assert cache hits.
    #[cfg(test)]
    pub(crate) rebuilds: usize,
    /// Semantic block rebuilds since startup. ACP streaming should change
    /// only the active block, not reparse the whole prompt cycle.
    #[cfg(test)]
    pub(crate) block_rebuilds: usize,
}

impl ConversationCache {
    pub(crate) fn refresh_pending_prompt(
        &mut self,
        preview: Option<&zevria_presentation::PromptPreview>,
        width: u16,
    ) {
        let Some(preview) = preview else {
            self.pending_prompt = None;
            return;
        };
        if self
            .pending_prompt
            .as_ref()
            .is_some_and(|cached| cached.id == preview.id() && cached.width == width)
        {
            return;
        }
        let lines = prepare::render_pending_prompt(preview, width);
        let lines = wrapped_rows(&lines, width).unwrap_or(lines);
        let height = lines.len();
        self.pending_prompt = Some(PendingPromptLayout {
            id: preview.id(),
            width,
            lines,
            height,
        });
    }

    pub(crate) fn pending_prompt(&self) -> Option<(&[Line<'static>], usize)> {
        self.pending_prompt
            .as_ref()
            .map(|cached| (cached.lines.as_slice(), cached.height))
    }

    pub(crate) fn set_appearance(&mut self, appearance: TranscriptAppearance) {
        self.appearance = appearance;
    }

    /// Install decoration state before refreshing committed and streaming layouts.
    #[cfg(test)]
    pub(crate) fn set_header_timings(&mut self, timings: HeaderTimings) {
        self.header_timings = timings;
        self.timing_key = None;
        self.timing_revision += 1;
    }

    pub(crate) fn observe_header_timings(
        &mut self,
        conversation: &zevria_presentation::conversation::ConversationState,
        now: std::time::Instant,
    ) {
        let key = (conversation.epoch(), conversation.header_timing_revision());
        if self.timing_key == Some(key) {
            // A tick changes only running titles. Avoid revalidating the entire
            // history, including layouts currently hidden under span summaries.
            for (header, seconds) in conversation.running_header_seconds(now) {
                let Some(title) = self.header_timings.tick(header, seconds) else {
                    continue;
                };
                for &index in conversation.represented_header_indices(header) {
                    if let Some(entry) = self
                        .covered
                        .get_mut(&index)
                        .or_else(|| self.entries.get_mut(index))
                    {
                        entry.refresh_title(title);
                    }
                }
            }
            return;
        }
        self.timing_key = Some(key);
        self.header_timings = HeaderTimings::observe(conversation, now);
        self.timing_revision += 1;
    }

    /// Drop cached committed entries at and after a semantic replacement
    /// boundary. Reducers call this immediately rather than storing a hidden
    /// one-frame invalidation marker on `App`.
    pub(crate) fn invalidate_from(&mut self, index: usize) {
        self.layout_key = None;
        self.entries.truncate(index);
        self.covered.retain(|&history, _| history < index);
    }

    /// Bring the per-entry cache in line with `history`, re-rendering only
    /// entries whose width, selection, or tool-call state changed.
    #[cfg(test)]
    pub(crate) fn refresh(
        &mut self,
        history: &[HistoryEntry],
        selected: Option<ActiveSelection>,
        width: u16,
        diagnostics_visible: bool,
        folds: &FoldState,
    ) {
        self.refresh_with_revisions(history, None, selected, width, diagnostics_visible, folds);
    }

    pub(crate) fn refresh_with_revisions(
        &mut self,
        history: &[HistoryEntry],
        conversation: Option<&zevria_presentation::conversation::ConversationState>,
        selected: Option<ActiveSelection>,
        width: u16,
        diagnostics_visible: bool,
        folds: &FoldState,
    ) {
        let key = conversation.map(|conversation| {
            (
                LayoutContext {
                    epoch: conversation.epoch(),
                    folds: folds.revision(),
                    structure: conversation.structure_revision(),
                    timings: self.timing_revision,
                    width,
                    diagnostics_visible,
                    selected,
                    appearance: self.appearance,
                },
                conversation.revision(),
            )
        });
        if key.is_some() && self.layout_key == key {
            return;
        }
        if let (Some((old, _)), Some((new, _))) = (self.layout_key, key)
            && old.epoch != new.epoch
        {
            self.entries.clear();
            self.covered.clear();
            self.streaming = None;
        }
        let mut from = 0;
        if let Some(conversation) = conversation
            && !folds.has_spans()
            && let Some((old_context, old_revision)) = self.layout_key
            && key.is_some_and(|(context, _)| context == old_context)
        {
            from = conversation
                .changed_entries_since(old_revision)
                .min()
                .unwrap_or(history.len())
                .min(self.entries.len());
        }
        self.layout_key = key;
        self.geometry_revision += 1;
        self.entries.truncate(history.len());
        self.covered.retain(|&index, _| index < history.len());
        for (index, entry) in history.iter().enumerate().skip(from) {
            let entry_folds = folds.entry(index);
            let role = entry_folds.span();
            let entry_selection = selected
                .filter(|active| role.is_none() && active.selection.history_index == index)
                .map_or(EntrySelection::None, |active| match active.scope {
                    SelectionScope::Message => EntrySelection::Message,
                    SelectionScope::Block => EntrySelection::Block(active.selection.content_index),
                });
            let mut rendered = self.entries.get_mut(index).map(std::mem::take);
            let mut real = self.covered.remove(&index).or_else(|| {
                if rendered
                    .as_ref()
                    .is_some_and(|cached| cached.span.is_none())
                {
                    rendered.take()
                } else {
                    None
                }
            });
            let rebuilt = EntryLayout::ensure_current(
                &mut real,
                entry,
                conversation.map(|conversation| conversation.entry_revision(index)),
                entry_selection,
                width,
                diagnostics_visible,
                self.appearance,
                entry_folds,
                &self.header_timings,
            );
            #[cfg(not(test))]
            let _ = rebuilt;
            #[cfg(test)]
            if let Some(blocks) = rebuilt {
                self.rebuilds += 1;
                self.block_rebuilds += blocks;
            }
            let real = real.expect("ensured layout");
            let layout = if let Some(role) = role {
                self.covered.insert(index, real);
                rendered
                    .filter(|cached| cached.span == Some(role) && cached.width == width)
                    .unwrap_or_else(|| EntryLayout::span_placeholder(role, width))
            } else {
                real
            };
            match self.entries.get_mut(index) {
                Some(slot) => *slot = layout,
                None => self.entries.push(layout),
            }
        }
        if folds.has_spans() {
            for (start, layout) in self.entries.iter_mut().enumerate() {
                let Some(SpanRole::Summary { end }) = layout.span else {
                    continue;
                };
                let selected = selected
                    .is_some_and(|active| (start..=end).contains(&active.selection.history_index));
                let rebuilt = layout.refresh_summary(
                    folds.span_summary(history, start, diagnostics_visible),
                    selected,
                );
                #[cfg(not(test))]
                let _ = rebuilt;
                #[cfg(test)]
                if rebuilt {
                    self.rebuilds += 1;
                }
                // Content indices can change even when the summary fingerprint
                // does not (for example, diagnostics replacing another block).
                layout.items.clear();
                layout.items.extend(
                    self.covered[&start]
                        .items
                        .iter()
                        .map(|&(index, _)| (index, RowRange::new(0, 1))),
                );
            }
        }
        let mut offset = from.checked_sub(1).map_or(0, |i| {
            self.entries[i]
                .prefix_height
                .saturating_add(self.entries[i].extent())
        });
        for entry in &mut self.entries[from..] {
            entry.prefix_height = offset;
            offset = offset.saturating_add(entry.extent());
        }
    }

    /// Ordered destinations validated against the same extents and decoration
    /// rows used for painting. Multiple prompts under one fold are one stop.
    pub(crate) fn turn_start_positions(
        &self,
        targets: &[TurnStartTarget],
    ) -> Vec<(TurnStartTarget, usize)> {
        let mut positions = targets
            .iter()
            .filter_map(|&target| {
                let (history, within) = self.turn_start_location(target)?;
                Some((
                    target,
                    self.entries[history].prefix_height.saturating_add(within),
                ))
            })
            .collect::<Vec<_>>();
        positions.dedup_by_key(|(_, row)| *row);
        positions
    }

    pub(crate) fn turn_start_row(&self, target: TurnStartTarget) -> Option<usize> {
        let (history, within) = self.turn_start_location(target)?;
        let offset = self.entries[history].prefix_height;
        Some(offset.saturating_add(within))
    }

    fn turn_start_location(&self, target: TurnStartTarget) -> Option<(usize, usize)> {
        let history = target.history_index;
        let entry = self.entries.get(history)?;
        let representative = match entry.span {
            Some(SpanRole::Summary { .. }) => history,
            Some(SpanRole::Hidden { start }) => start,
            None => history,
        };
        let real = self.covered.get(&history).unwrap_or(entry);
        if real.height == 0 {
            return None;
        }
        let mut within = 0usize;
        if let Some(id) = target.block {
            let blocks = real.conversation_blocks.as_ref()?;
            let block = blocks.iter().find(|block| block.fingerprint.id == id)?;
            if real.message_folded.is_folded() {
                within = blocks.first()?.decoration.start();
            } else {
                within = blocks
                    .iter()
                    .take_while(|block| block.fingerprint.id != id)
                    .map(|block| block.height)
                    .sum::<usize>()
                    .saturating_add(block.decoration.start());
            }
        }
        let visible = self.entries.get(representative)?;
        if visible.height == 0 {
            return None;
        }
        Some((
            representative,
            if entry.span.is_some() { 0 } else { within },
        ))
    }

    /// Containment lookup, not a search for the next available block: special
    /// entries and gaps must not acquire an anchor to later conversation content.
    pub(crate) fn semantic_anchor(
        &self,
        top: usize,
    ) -> Option<(usize, PresentationBlockId, usize)> {
        let history = self.entry_at_row(top);
        if let Some(entry) = self.entries.get(history) {
            let offset = entry.prefix_height;
            if matches!(entry.span, Some(SpanRole::Summary { .. })) && top == offset {
                return self
                    .covered
                    .get(&history)?
                    .conversation_blocks
                    .as_ref()?
                    .first()
                    .map(|block| (history, block.fingerprint.id, 0));
            }
            let mut block_offset = offset;
            if let Some(blocks) = &entry.conversation_blocks {
                if entry.message_folded.is_folded() {
                    if offset <= top && top < offset.saturating_add(entry.height) {
                        return blocks
                            .first()
                            .map(|block| (history, block.fingerprint.id, top - offset));
                    }
                } else {
                    for block in blocks {
                        let block_end = block_offset.saturating_add(block.height);
                        if block_offset <= top && top < block_end {
                            return Some((
                                history,
                                block.fingerprint.id,
                                top.saturating_sub(block_offset),
                            ));
                        }
                        block_offset = block_end;
                    }
                }
            }
        }
        None
    }

    pub(crate) fn anchor_row(&self, anchor: (usize, PresentationBlockId, usize)) -> Option<usize> {
        let (history, id, within) = anchor;
        let entry = self.entries.get(history)?;
        let representative = match entry.span {
            Some(SpanRole::Summary { .. }) => Some(history),
            Some(SpanRole::Hidden { start }) => Some(start),
            None => None,
        };
        if let Some(start) = representative {
            return Some(
                self.entries
                    .iter()
                    .take(start)
                    .map(EntryLayout::extent)
                    .sum(),
            );
        }
        let mut offset = self
            .entries
            .iter()
            .take(history)
            .map(EntryLayout::extent)
            .sum::<usize>();
        let blocks = entry.conversation_blocks.as_ref()?;
        if entry.message_folded.is_folded() {
            return blocks
                .iter()
                .any(|block| block.fingerprint.id == id)
                .then(|| offset.saturating_add(within.min(entry.height.saturating_sub(1))));
        }
        let mut activity = None;
        for block in blocks {
            match block.fingerprint.folded {
                BlockFold::Activity(_) => activity = Some((offset, block.height)),
                BlockFold::Merged => {}
                _ => activity = None,
            }
            if block.fingerprint.id == id {
                if block.fingerprint.folded == BlockFold::Merged {
                    if let Some((lead, height)) = activity {
                        return Some(lead.saturating_add(within.min(height.saturating_sub(1))));
                    }
                    return entry
                        .absorbing_span
                        .map(|start| self.entries[..start].iter().map(EntryLayout::extent).sum());
                }
                return Some(offset.saturating_add(within.min(block.height.saturating_sub(1))));
            }
            offset = offset.saturating_add(block.height);
        }
        None
    }

    pub(crate) fn geometry_revision(&self) -> u64 {
        self.geometry_revision
    }

    pub(crate) fn entry_at_row(&self, row: usize) -> usize {
        self.entries
            .partition_point(|entry| entry.prefix_height.saturating_add(entry.extent()) <= row)
    }

    pub(crate) fn total_height(&self) -> usize {
        self.entries.last().map_or(0, |entry| {
            entry.prefix_height.saturating_add(entry.extent())
        })
    }

    pub(crate) fn entries(&self) -> &[EntryLayout] {
        &self.entries
    }

    /// The bottommost committed semantic item with any content row in the
    /// rendered window. Gaps, hidden blocks, and the ephemeral tail are not
    /// targets; there is deliberately no off-screen fallback.
    pub(crate) fn selection_at_bottom(&self, window: RowRange) -> Option<Selection> {
        if window.is_empty() {
            return None;
        }
        let mut offset = 0_usize;
        let mut selected = None;
        for (history_index, entry) in self.entries.iter().enumerate() {
            if offset >= window.end() {
                break;
            }
            for &(content_index, rows) in &entry.items {
                let rows = rows.shifted(offset);
                if rows.start() >= window.end() {
                    break;
                }
                if !rows.is_empty() && rows.intersects(window) {
                    selected = Some(Selection {
                        history_index,
                        content_index,
                    });
                }
            }
            offset = offset.saturating_add(entry.extent());
        }
        selected
    }

    /// The in-flight message or header-only tail's lines and wrapped height.
    /// Neither tail contributes items to committed selection geometry.
    pub(crate) fn streaming(&self) -> Option<(&[Line<'static>], usize)> {
        self.streaming
            .as_ref()
            .map(|streaming| (streaming.lines.as_slice(), streaming.height))
    }

    pub(crate) fn append_streaming_rows(
        &self,
        visible: &mut VisibleRows,
        base: usize,
        window: RowRange,
    ) {
        if let Some(streaming) = &self.streaming {
            let adornments = streaming
                .blocks
                .is_empty()
                .then_some((0, RowAdornment::Role))
                .into_iter()
                .chain(streaming.blocks.iter().flat_map(|block| {
                    block
                        .row_adornments()
                        .map(move |(row, kind)| (block.prefix_height + row, kind))
                }));
            visible.append(&streaming.lines, base, window, adornments);
        }
    }

    /// Cache streamed content, or only its native header before readable content
    /// arrives. The caller omits the header when committed content already owns it.
    #[cfg(test)]
    pub(crate) fn refresh_streaming(
        &mut self,
        streaming: Option<&Message>,
        header: Option<NativeHeader>,
        width: u16,
        entry_folds: EntryFolds<'_>,
    ) {
        self.refresh_streaming_at(streaming, None, header, width, entry_folds);
    }

    pub(crate) fn refresh_streaming_at(
        &mut self,
        streaming: Option<&Message>,
        snapshot: Option<zevria_presentation::session::StreamSnapshotId>,
        header: Option<NativeHeader>,
        width: u16,
        entry_folds: EntryFolds<'_>,
    ) {
        let title = header.map(|header| self.header_timings.title(header));
        let key = StreamingKey {
            snapshot,
            header,
            width,
            folded: entry_folds.stream_is_folded(),
            has_body: streaming.is_some(),
        };
        if (streaming.is_none() || snapshot.is_some())
            && let Some(cached) = &mut self.streaming
            && cached.key == key
        {
            if let Some(title) = title {
                cached.refresh_title(title);
            }
            return;
        }
        let entry = streaming.and_then(|message| {
            let HistoryEntry::Conversation(entry) =
                HistoryEntry::from_message(message.clone(), ToolCallStatus::Finished)?
            else {
                return None;
            };
            // Hidden-only content still needs a real, single-row pending title.
            entry
                .blocks
                .iter()
                .any(|block| block.visible(false))
                .then_some(entry)
        });
        let Some(mut entry) = entry else {
            let Some(title) = title else {
                self.streaming = None;
                return;
            };
            let lines = vec![prepare::native_role_header(title, width)];
            let height = wrapped_height(&lines, width);
            self.streaming = Some(StreamingLayout {
                key,
                title: Some(title),
                blocks: Vec::new(),
                lines,
                height,
            });
            return;
        };
        entry.header = header;
        for block in &mut entry.blocks {
            block.revision = streaming_block_revision(block);
        }

        let cached = self
            .streaming
            .take()
            .filter(|cached| cached.key.width == width);
        let reusable = cached.map_or_else(Vec::new, |cached| cached.blocks);
        let (blocks, _, rebuilt) = build_conversation_blocks(
            &entry,
            width,
            false,
            reusable,
            TranscriptAppearance::Native,
            entry_folds,
            &self.header_timings,
        );
        #[cfg(test)]
        {
            self.block_rebuilds += rebuilt;
        }
        #[cfg(not(test))]
        let _ = rebuilt;
        let height = blocks
            .last()
            .map_or(0, |last| last.prefix_height.saturating_add(last.height));
        let lines = blocks
            .iter()
            .flat_map(|block| {
                block
                    .visual
                    .as_deref()
                    .unwrap_or(&block.lines)
                    .iter()
                    .cloned()
            })
            .collect();
        self.streaming = Some(StreamingLayout {
            key,
            title,
            blocks,
            lines,
            height,
        });
    }
}

/// Content hash used as the revision for ephemeral message snapshots. Committed
/// blocks get reducer-owned monotonic revisions; streams have no such state,
/// so hashing preserves the same cache contract without leaking message types
/// into rendering.
fn streaming_block_revision(block: &PresentationBlock) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    let kind = match &block.kind {
        PresentationBlockKind::Text {
            flavor: TextFlavor::Plain,
            ..
        } => 0_u8,
        PresentationBlockKind::Text {
            flavor: TextFlavor::Markdown,
            ..
        } => 1,
        PresentationBlockKind::Reasoning { .. } => 2,
        PresentationBlockKind::Tool(_) => 3,
        PresentationBlockKind::Plan(_) => 4,
        PresentationBlockKind::Placeholder(_) => 5,
        PresentationBlockKind::Diagnostic(_) => 6,
        PresentationBlockKind::Error(_) => 7,
        PresentationBlockKind::Image { .. } => 8,
        PresentationBlockKind::WebActivity(_) => 9,
        PresentationBlockKind::Subtask { .. } => 10,
    };
    kind.hash(&mut hash);
    block.primary_copy().hash(&mut hash);
    block.secondary_copy().hash(&mut hash);
    hash.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{EnsembleHistory, FoldKey};
    use zevria_foundation::TurnId;
    use zevria_foundation::message::AssistantContent;
    use zevria_workflow::EnsembleRunId;
    use zevria_workflow::EnsembleWorkflow;
    use zevria_workflow::PlanArtifact;
    use zevria_workflow::PlanHandoff;
    use zevria_workflow::PlanId;
    use zevria_workflow::PlanVersion;

    fn conversation_entry() -> HistoryEntry {
        HistoryEntry::from_message(
            Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
                AssistantContent::text("first block\nwith a wrapped line of text\nlast row"),
                AssistantContent::text("second block\ninterior row\nlast row"),
            ])),
            ToolCallStatus::Finished,
        )
        .expect("visible conversation blocks")
    }

    fn non_conversation_entries() -> [HistoryEntry; 5] {
        let artifact = PlanArtifact {
            version: PlanVersion {
                id: PlanId::new(),
                revision: 1,
            },
            title: "Approved plan".into(),
            markdown: "# Approved plan\n\nKeep the viewport stable.".into(),
            source_turn_id: TurnId::new(1),
        };
        [
            HistoryEntry::PlanArtifact(artifact.clone()),
            HistoryEntry::PlanHandoff(
                PlanHandoff::new(
                    zevria_workflow::PlanImplementationId::new(),
                    artifact,
                    "source-session",
                ),
                None,
            ),
            HistoryEntry::Ensemble(EnsembleHistory {
                header: None,
                run_id: EnsembleRunId::from_string("anchor-ensemble"),
                workflow: EnsembleWorkflow::Review,
                prompt: "Review the implementation.".into(),
                workers: Vec::new(),
                baseline: None,
            }),
            HistoryEntry::Error("A visible error.".into()),
            HistoryEntry::Compaction(zevria_presentation::compaction::TEST_CHECKPOINT),
        ]
    }

    #[test]
    fn elapsed_decoration_refreshes_wrapping_folds_and_covered_geometry_without_body_rebuilds() {
        use crate::app::{ConversationState, FoldKey};
        use std::time::{Duration, Instant};

        fn assert_geometry(actual: &EntryLayout, expected: &EntryLayout) {
            let rows = |entry: &EntryLayout| {
                let window = RowRange::from_start_len(0, entry.height);
                let mut visible = VisibleRows::new(window);
                entry.append_visible_lines_with_text(0, window, &mut visible, None);
                (visible.lines, visible.adornments)
            };
            let (rendered, adornments) = rows(actual);
            let (expected_lines, expected_adornments) = rows(expected);
            assert_eq!(rendered, expected_lines);
            assert_eq!(adornments, expected_adornments);
            assert_eq!(actual.height, expected.height);
            assert_eq!(actual.items, expected.items);
            assert_eq!(actual.selection, expected.selection);
            assert_eq!(actual.extent(), expected.extent());
            assert_eq!(actual.height, wrapped_height(&rendered, actual.width));
            let decorations = |entry: &EntryLayout| {
                entry
                    .decorations
                    .iter()
                    .map(|decoration| (decoration.rows, decoration.role, decoration.card))
                    .collect::<Vec<_>>()
            };
            assert_eq!(decorations(actual), decorations(expected));
        }

        let now = Instant::now();
        let mut conversation = ConversationState::default();
        conversation.set_header_time_for_test(9, 5, 59);
        let turn = conversation.allocate_live_turn();
        conversation.push_user_turn(Message::user("before"), turn);
        let header = conversation.allocate_call(turn);
        conversation.set_header_time_for_test(9, 6, 0);
        conversation.start_header(header, now);
        conversation.commit_response(
            Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
                AssistantContent::text("**cached Markdown**\n\n```rust\nfn main() {}\n```"),
                AssistantContent::text("second block\n\nlast row"),
            ])),
            None,
            ToolCallStatus::Finished,
            Some(header),
        );
        let turn = conversation.allocate_turn();
        conversation.push_user_turn(Message::user("after"), turn);
        let targets = conversation.turn_starts(false);
        let HistoryEntry::Conversation(entry) = &conversation.history()[1] else {
            panic!()
        };
        let block_id = entry.blocks[0].id;
        let mut saw_growth = false;
        for width in [1, 8, 27, 30, 100] {
            for folding in ["none", "block", "message", "span", "span+message"] {
                for scope in [
                    None,
                    Some(SelectionScope::Block),
                    Some(SelectionScope::Message),
                ] {
                    let selected = scope.map(|scope| ActiveSelection {
                        selection: Selection {
                            history_index: 1,
                            content_index: 0,
                        },
                        scope,
                    });
                    let mut folds = FoldState::default();
                    if folding == "block" {
                        folds.fold(FoldKey::Block {
                            history_index: 1,
                            id: block_id,
                        });
                    }
                    if folding.contains("message") {
                        folds.fold(FoldKey::Message { history_index: 1 });
                    }
                    if folding.contains("span") {
                        folds.fold(FoldKey::Span { start: 0, end: 1 });
                    }
                    let mut cache = ConversationCache::default();
                    let refresh = |cache: &mut ConversationCache, at| {
                        cache.observe_header_timings(&conversation, at);
                        cache.refresh_with_revisions(
                            conversation.history(),
                            Some(&conversation),
                            selected,
                            width,
                            false,
                            &folds,
                        );
                    };
                    refresh(&mut cache, now + Duration::from_secs(9));
                    let rebuilt = cache.block_rebuilds;
                    let geometry = cache.geometry_revision();
                    let real = cache.covered.get(&1).unwrap_or(&cache.entries[1]);
                    let bodies = real
                        .conversation_blocks
                        .as_ref()
                        .unwrap()
                        .iter()
                        .map(|block| block.lines[block.body_line_start..].to_vec())
                        .collect::<Vec<_>>();
                    let first_header_height = real.items[0].1.start();
                    for seconds in [10, 59, 60, 3723] {
                        let at = now + Duration::from_secs(seconds);
                        refresh(&mut cache, at);
                        assert_eq!(cache.geometry_revision(), geometry);
                        assert_eq!(cache.block_rebuilds, rebuilt);
                        let real = cache.covered.get(&1).unwrap_or(&cache.entries[1]);
                        assert_eq!(
                            real.conversation_blocks
                                .as_ref()
                                .unwrap()
                                .iter()
                                .map(|block| block.lines[block.body_line_start..].to_vec())
                                .collect::<Vec<_>>(),
                            bodies
                        );
                        let header_height = wrapped_height(&real.lines[..1], width);
                        assert_eq!(real.items[0].1.start(), header_height);
                        saw_growth |= header_height > first_header_height;
                        if !folding.contains("span") {
                            let offset = cache.entries[0].extent();
                            assert_eq!(
                                cache.selection_at_bottom(RowRange::from_start_len(
                                    offset,
                                    header_height
                                )),
                                None,
                                "header decoration is not selectable"
                            );
                            assert_eq!(
                                cache
                                    .selection_at_bottom(RowRange::from_start_len(
                                        offset + header_height,
                                        1
                                    ))
                                    .unwrap()
                                    .history_index,
                                1
                            );
                        }
                        // A cold layout is the geometry oracle, including message folds
                        // and retained layouts hidden under span summaries.
                        let mut fresh = ConversationCache::default();
                        fresh.set_header_timings(HeaderTimings::observe(&conversation, at));
                        fresh.refresh(conversation.history(), selected, width, false, &folds);
                        for (actual, expected) in cache.entries.iter().zip(&fresh.entries) {
                            assert_geometry(actual, expected);
                        }
                        for (index, actual) in &cache.covered {
                            assert_geometry(actual, &fresh.covered[index]);
                        }
                        assert_eq!(
                            cache.turn_start_positions(&targets),
                            fresh.turn_start_positions(&targets)
                        );
                        let rows = cache.entries.iter().map(EntryLayout::extent).sum::<usize>();
                        for row in 0..rows {
                            assert_eq!(cache.semantic_anchor(row), fresh.semantic_anchor(row));
                            assert_eq!(
                                cache.selection_at_bottom(RowRange::from_start_len(row, 1)),
                                fresh.selection_at_bottom(RowRange::from_start_len(row, 1))
                            );
                        }
                        let entry_rebuilds = cache.rebuilds;
                        refresh(&mut cache, at + Duration::from_millis(250));
                        assert_eq!(
                            cache.rebuilds, entry_rebuilds,
                            "subsecond ticks leave the header cache intact"
                        );
                    }
                    if folding.contains("span") {
                        folds.unfold(FoldKey::Span { start: 0, end: 1 });
                        cache.refresh(conversation.history(), selected, width, false, &folds);
                        assert!(cache.covered.is_empty());
                        let expected = if width == 100 {
                            "● Assistant · #(1 - 1) · 09:06 · 1h 02m 03s"
                        } else {
                            "● Assistant · #(1 - 1) · 1h 02m 03s"
                        };
                        assert_eq!(
                            crate::tests::role_label_text(&cache.entries[1].lines[0]),
                            crate::text::truncate_display_width(expected, usize::from(width))
                        );
                        if selected.is_none() {
                            assert_eq!(
                                cache.block_rebuilds, rebuilt,
                                "uncovering reuses updated bodies"
                            );
                        }
                    }
                }
            }
        }
        assert!(
            !saw_growth,
            "duration changes must not change header height"
        );
    }

    #[test]
    fn turn_positions_use_wrapped_header_geometry_and_deduplicate_folded_starts() {
        use crate::app::{ConversationState, FoldKey};
        use crate::presentation::{BlockVisibility, DisplayTurn};

        let mut conversation = ConversationState::default();
        let HistoryEntry::Conversation(mut mixed) = HistoryEntry::from_message(
            Message::Assistant(zevria_foundation::message::AssistantMessage::new(
                [
                    "prefix",
                    "diagnostic",
                    "prompt",
                    "more prompt",
                    "answer",
                    "diagnostic",
                    "image",
                ]
                .into_iter()
                .map(AssistantContent::text)
                .collect(),
            )),
            ToolCallStatus::Finished,
        )
        .unwrap() else {
            panic!()
        };
        for index in [1, 5] {
            mixed.blocks[index].role = None;
            mixed.blocks[index].visibility = BlockVisibility::Diagnostics;
            mixed.blocks[index].kind =
                PresentationBlockKind::Diagnostic(crate::presentation::PresentedDiagnostic {
                    label: "diagnostic".into(),
                    text: "diagnostic\nwrapped rows".into(),
                    tone: crate::presentation::DiagnosticTone::Muted,
                });
        }
        for index in [2, 3, 6] {
            mixed.blocks[index].role = Some(PresentationRole::User);
        }
        mixed.blocks[6].kind = PresentationBlockKind::Image {
            image: zevria_content::PromptImage::from_rgba(1, 1, &[1, 2, 3, 255]).unwrap(),
            ordinal: 1,
            editable: false,
        };
        conversation.push_entry(HistoryEntry::Conversation(mixed));
        let mut special = non_conversation_entries();
        let HistoryEntry::PlanHandoff(_, header) = &mut special[1] else {
            panic!()
        };
        *header = Some(NativeHeader::Prompt(DisplayTurn(2)));
        for entry in special {
            conversation.push_entry(entry);
        }
        conversation.push_entry(HistoryEntry::Conversation(ConversationEntry {
            file_selections: Default::default(),
            references: Vec::new(),
            header: Some(NativeHeader::Prompt(DisplayTurn(3))),
            blocks: Vec::new(),
        }));
        for width in [1, 6, 17, 80] {
            for diagnostics in [false, true] {
                let mut cache = ConversationCache::default();
                cache.set_appearance(TranscriptAppearance::Acp);
                let targets = conversation.turn_starts(diagnostics);
                assert_eq!(
                    targets.len(),
                    4,
                    "two grouped blocks, handoff, and zero-height prompt"
                );
                cache.refresh(
                    conversation.history(),
                    None,
                    width,
                    diagnostics,
                    &FoldState::default(),
                );
                let positions = cache.turn_start_positions(&targets);
                assert_eq!(
                    positions.len(),
                    3,
                    "hidden zero-height destination is omitted"
                );
                assert!(positions.windows(2).all(|pair| pair[0].1 < pair[1].1));
                let entry = &cache.entries()[0];
                for (target, row) in &positions[..2] {
                    let id = target.block.unwrap();
                    let mut prefix = 0;
                    for block in entry.conversation_blocks.as_ref().unwrap() {
                        if block.fingerprint.id == id {
                            assert_eq!(*row, prefix + block.decoration.start());
                            assert!(
                                *row < prefix + block.rows.start(),
                                "the header is before the selectable body"
                            );
                            assert!(block.decoration.start() > 0, "do not land on the separator");
                            break;
                        }
                        prefix += block.height;
                    }
                }
                assert_eq!(
                    positions[2].1,
                    cache.entries()[..2]
                        .iter()
                        .map(EntryLayout::extent)
                        .sum::<usize>()
                );
                let mut folds = FoldState::default();
                folds.fold(FoldKey::Message { history_index: 0 });
                cache.refresh(conversation.history(), None, width, diagnostics, &folds);
                assert_eq!(cache.turn_start_row(targets[0]), Some(0));
                assert_eq!(cache.turn_start_row(targets[1]), Some(0));
                assert_eq!(cache.turn_start_positions(&targets).len(), 2);
                folds.fold(FoldKey::Span { start: 0, end: 2 });
                cache.refresh(conversation.history(), None, width, diagnostics, &folds);
                assert_eq!(cache.turn_start_positions(&targets), vec![(targets[0], 0)]);
            }
        }
    }

    #[test]
    fn span_fold_cache_reuses_real_layouts_and_refreshes_covered_changes() {
        use crate::app::FoldKey;

        let mut history = vec![
            conversation_entry(),
            conversation_entry(),
            conversation_entry(),
        ];
        let mut cache = ConversationCache::default();
        let mut folds = FoldState::default();
        cache.refresh(&history, None, 80, false, &folds);
        let rebuilt = cache.block_rebuilds;
        folds.fold(FoldKey::Span { start: 0, end: 1 });
        cache.refresh(&history, None, 80, false, &folds);
        assert_eq!(cache.block_rebuilds, rebuilt);
        assert_eq!(cache.covered.len(), 2);
        assert_eq!(cache.entries[0].lines[0].to_string(), "▸ 4 notes");
        assert_eq!(cache.entries[1].span, Some(SpanRole::Hidden { start: 0 }));
        assert_eq!(
            cache.selection_at_bottom(RowRange::new(0, 1)),
            Some(Selection {
                history_index: 0,
                content_index: 1
            })
        );
        assert_eq!(cache.selection_at_bottom(RowRange::new(1, 2)), None);
        let selected = Some(ActiveSelection {
            selection: Selection {
                history_index: 1,
                content_index: 1,
            },
            scope: SelectionScope::Block,
        });
        cache.refresh(&history, selected, 80, false, &folds);
        assert_eq!(cache.entries[0].selection, Some(RowRange::new(0, 1)));
        assert_eq!(cache.entries[1].selection, None);
        assert_eq!(
            cache.block_rebuilds, rebuilt,
            "selection styles only the summary"
        );
        let entries = cache.rebuilds;
        cache.refresh(&history, selected, 80, false, &folds);
        assert_eq!(cache.rebuilds, entries);
        folds.fold(FoldKey::Block {
            history_index: 1,
            id: PresentationBlockId(0),
        });
        cache.refresh(&history, selected, 80, false, &folds);
        assert_eq!(cache.block_rebuilds, rebuilt + 1);
        folds.fold(FoldKey::Message { history_index: 0 });
        cache.refresh(&history, selected, 80, false, &folds);
        let before = cache.entries[0].span_summary.clone();
        let HistoryEntry::Conversation(entry) = &mut history[1] else {
            unreachable!()
        };
        let PresentationBlockKind::Text { text, .. } = &mut entry.blocks[1].kind else {
            unreachable!()
        };
        *text = "new wrapped content ".repeat(100);
        entry.blocks[1].touch();
        cache.refresh(&history, selected, 80, false, &folds);
        assert_eq!(
            cache.entries[0].span_summary, before,
            "wrapping does not change the digest"
        );
        assert_eq!(
            cache.block_rebuilds,
            rebuilt + 2,
            "only the mutated covered block rebuilds"
        );

        // Invalidating a covered entry must discard its real layout too, not
        // restore the old immutable entry when the span is later expanded.
        history[1] = HistoryEntry::Error("replacement".into());
        cache.invalidate_from(1);
        assert!(!cache.covered.contains_key(&1));
        cache.refresh(&history, None, 80, false, &folds);
        assert!(cache.covered[&1].conversation_blocks.is_none());
        assert!(
            cache.entries[0].lines[0]
                .to_string()
                .contains("2 notes · 1 notice")
        );
        folds.unfold(FoldKey::Span { start: 0, end: 1 });
        cache.refresh(&history, None, 80, false, &folds);
        assert!(cache.covered.is_empty());
        assert!(
            cache.entries[1]
                .lines
                .iter()
                .any(|line| line.to_string().contains("replacement"))
        );
        assert!(
            cache.entries[0].message_folded.is_folded(),
            "inner Message intent survives"
        );
        cache.invalidate_from(0);
        assert!(cache.entries.is_empty() && cache.covered.is_empty());
    }

    #[test]
    fn span_fold_counts_only_visible_blocks_and_recounts_diagnostics() {
        let mut diagnostic = conversation_entry();
        let HistoryEntry::Conversation(entry) = &mut diagnostic else {
            unreachable!()
        };
        for block in &mut entry.blocks {
            block.visibility = crate::presentation::BlockVisibility::Diagnostics;
        }
        let history = [
            conversation_entry(),
            diagnostic,
            conversation_entry(),
            conversation_entry(),
        ];
        let mut cache = ConversationCache::default();
        let mut folds = FoldState::default();
        folds.fold(FoldKey::Span { start: 0, end: 2 });
        for diagnostics in [false, true, false] {
            cache.refresh(&history, None, 80, diagnostics, &folds);
            assert_eq!(
                cache.entries[0].span_summary.as_ref().unwrap().digest.notes,
                if diagnostics { 6 } else { 4 }
            );
            assert_eq!(cache.covered[&1].height > 0, diagnostics);
            assert_eq!(cache.entries[1].extent(), 0);
            assert_eq!(folds.span_containing(0), Some((0, 2)));
        }
    }

    #[test]
    fn span_fold_singleton_stays_one_row_even_in_narrow_panes() {
        let mut entry = conversation_entry();
        let HistoryEntry::Conversation(conversation) = &mut entry else {
            unreachable!()
        };
        conversation.blocks.truncate(1);
        conversation.blocks[0].role = None;
        let PresentationBlockKind::Text { text, .. } = &mut conversation.blocks[0].kind else {
            unreachable!()
        };
        *text = "x".into();
        let history = [entry, conversation_entry()];
        let mut cache = ConversationCache::default();
        let mut folds = FoldState::default();
        folds.fold(FoldKey::Span { start: 0, end: 0 });
        for width in [80, 40, 12, 4, 2, 1, 80] {
            cache.refresh(&history, None, width, false, &folds);
            let entry = &cache.entries[0];
            assert_eq!(entry.height, 1);
            assert_eq!(wrapped_height(&entry.lines, width), 1);
            assert_eq!(entry.span, Some(SpanRole::Summary { end: 0 }));
            if width >= 40 {
                assert_eq!(entry.lines[0].to_string(), "▸ 1 note");
            }
        }
    }

    #[test]
    fn fold_flag_invalidates_exactly_one_block_fingerprint() {
        let history = [conversation_entry()];
        let mut cache = ConversationCache::default();
        let mut folds = FoldState::default();
        cache.refresh(&history, None, 80, false, &folds);
        let fingerprints = cache.entries[0]
            .conversation_blocks
            .as_ref()
            .unwrap()
            .iter()
            .map(|block| block.fingerprint)
            .collect::<Vec<_>>();
        let rebuilt = cache.block_rebuilds;
        folds.fold(crate::app::FoldKey::Block {
            history_index: 0,
            id: fingerprints[1].id,
        });
        cache.refresh(&history, None, 80, false, &folds);
        assert_eq!(cache.block_rebuilds, rebuilt + 1);
        let blocks = cache.entries[0].conversation_blocks.as_ref().unwrap();
        assert!(blocks[0].fingerprint == fingerprints[0]);
        assert!(
            blocks[1].fingerprint
                == BlockFingerprint {
                    folded: BlockFold::Preview,
                    ..fingerprints[1]
                }
        );
        assert_eq!(blocks[1].rows.len(), 1);
        cache.refresh(&history, None, 80, false, &folds);
        assert_eq!(cache.block_rebuilds, rebuilt + 1);
        folds.clear();
        cache.refresh(&history, None, 80, false, &folds);
        assert_eq!(cache.block_rebuilds, rebuilt + 2);
    }

    #[test]
    fn semantic_anchors_do_not_fall_forward_from_non_conversation_entries() {
        for special in non_conversation_entries() {
            let history = [special, conversation_entry()];
            let mut cache = ConversationCache::default();
            cache.refresh(&history, None, 24, false, &FoldState::default());
            let first = &cache.entries[0];
            assert!(first.conversation_blocks.is_none());
            assert!(first.height > 0);
            for top in 0..first.extent() {
                assert_eq!(
                    cache.semantic_anchor(top),
                    None,
                    "row {top} in {:?} must not anchor to the later conversation",
                    history[0]
                );
            }
            assert_eq!(
                cache.semantic_anchor(first.extent()).map(|anchor| anchor.0),
                Some(1)
            );
        }
    }

    #[test]
    fn clearing_an_unkeyed_stream_discards_body_with_same_header() {
        let mut cache = ConversationCache::default();
        let header = Some(NativeHeader::Assistant {
            turn: zevria_presentation::blocks::DisplayTurn(1),
            call: 1,
        });
        let message = Message::assistant("body\n".repeat(12));
        cache.refresh_streaming(Some(&message), header, 24, EntryFolds::none());
        assert!(cache.streaming().unwrap().1 > 1);
        cache.refresh_streaming(None, header, 24, EntryFolds::none());
        assert!(cache.streaming.as_ref().unwrap().blocks.is_empty());
        cache.refresh_streaming(None, None, 24, EntryFolds::none());
        assert!(cache.streaming().is_none());
    }

    #[test]
    fn semantic_anchors_exclude_gaps_and_uncommitted_rows() {
        let mut cache = ConversationCache::default();
        assert_eq!(cache.semantic_anchor(0), None);
        cache.refresh(
            &[conversation_entry(), conversation_entry()],
            None,
            24,
            false,
            &FoldState::default(),
        );
        let mut offset = 0;
        for entry in &cache.entries {
            assert_eq!(cache.semantic_anchor(offset + entry.height), None);
            offset += entry.extent();
        }

        cache.refresh_streaming(
            Some(&Message::assistant("ephemeral tail\n".repeat(8))),
            None,
            24,
            EntryFolds::none(),
        );
        let (_, tail_height) = cache.streaming().expect("streamed tail");
        assert!(tail_height > 0);
        for top in offset..=offset + tail_height {
            assert_eq!(cache.semantic_anchor(top), None);
        }
        assert_eq!(cache.semantic_anchor(usize::MAX), None);
    }

    #[test]
    fn semantic_anchors_preserve_block_boundaries_and_round_trip_mixed_history() {
        let mut history = vec![conversation_entry()];
        for special in non_conversation_entries() {
            history.push(special);
            history.push(conversation_entry());
        }
        history.insert(
            1,
            HistoryEntry::Conversation(ConversationEntry {
                file_selections: Default::default(),
                references: Vec::new(),
                header: None,
                blocks: vec![],
            }),
        );
        let mut hidden = conversation_entry();
        let HistoryEntry::Conversation(entry) = &mut hidden else {
            unreachable!();
        };
        for block in &mut entry.blocks {
            block.visibility = crate::presentation::BlockVisibility::Diagnostics;
        }
        history.insert(2, hidden);

        for width in [12, 80] {
            for diagnostics_visible in [false, true] {
                let mut cache = ConversationCache::default();
                cache.refresh(
                    &history,
                    None,
                    width,
                    diagnostics_visible,
                    &FoldState::default(),
                );
                let mut expected = Vec::new();
                for (index, layout) in cache.entries.iter().enumerate() {
                    if let HistoryEntry::Conversation(entry) = &history[index] {
                        let visible = entry
                            .blocks
                            .iter()
                            .filter(|block| block.visible(diagnostics_visible));
                        let blocks = layout.conversation_blocks.as_ref().expect("conversation");
                        assert_eq!(blocks.len(), visible.clone().count());
                        for (block, rendered) in visible.zip(blocks) {
                            assert!(rendered.height >= 3, "fixture includes interior rows");
                            let start = expected.len();
                            for within in [0, rendered.height / 2, rendered.height - 1] {
                                assert_eq!(
                                    cache.semantic_anchor(start + within),
                                    Some((index, block.id, within)),
                                    "block start, interior, and last row retain identity and offset"
                                );
                            }
                            expected.extend(
                                (0..rendered.height).map(|within| Some((index, block.id, within))),
                            );
                        }
                    } else {
                        expected.extend(std::iter::repeat_n(None, layout.height));
                    }
                    expected.extend(std::iter::repeat_n(None, layout.extent() - layout.height));
                }
                assert_eq!(
                    expected.len(),
                    cache.entries.iter().map(EntryLayout::extent).sum::<usize>()
                );
                for (top, anchor) in expected.into_iter().enumerate() {
                    assert_eq!(
                        cache.semantic_anchor(top),
                        anchor,
                        "row {top}, width {width}"
                    );
                    if let Some(anchor) = anchor {
                        assert_eq!(
                            cache.anchor_row(anchor),
                            Some(top),
                            "row {top}, width {width}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn semantic_anchors_exclude_empty_and_saturated_block_ranges() {
        let mut cache = ConversationCache::default();
        cache.refresh(
            &[HistoryEntry::Error("prefix".into()), conversation_entry()],
            None,
            80,
            false,
            &FoldState::default(),
        );
        let start = cache.entries[0].extent();
        let entry = &mut cache.entries[1];
        let blocks = entry.conversation_blocks.as_mut().expect("conversation");
        // Exercise a zero-height block before a nonempty block at the same row.
        entry.height -= blocks[0].height;
        blocks[0].height = 0;
        let second_id = blocks[1].fingerprint.id;
        for top in 0..start {
            assert_eq!(cache.semantic_anchor(top), None);
        }
        assert_eq!(cache.semantic_anchor(start), Some((1, second_id, 0)));

        let entry = &mut cache.entries[1];
        entry.conversation_blocks.as_mut().unwrap()[1].height = 0;
        entry.height = 0;
        for top in 0..=start {
            assert_eq!(cache.semantic_anchor(top), None);
        }

        // Saturation makes the second block's [MAX, MAX) range empty even
        // though its stored height is nonzero.
        cache.invalidate_from(0);
        cache.refresh(
            &[HistoryEntry::Error("prefix".into()), conversation_entry()],
            None,
            80,
            false,
            &FoldState::default(),
        );
        cache.entries[0].height = usize::MAX - 2;
        cache.entries[1].prefix_height = cache.entries[0].extent();
        let first_id = cache.entries[1].conversation_blocks.as_ref().unwrap()[0]
            .fingerprint
            .id;
        assert_eq!(cache.semantic_anchor(usize::MAX - 2), None);
        let anchor = cache
            .semantic_anchor(usize::MAX - 1)
            .expect("last representable row");
        assert_eq!(anchor, (1, first_id, 0));
        assert_eq!(cache.anchor_row(anchor), Some(usize::MAX - 1));
        assert_eq!(cache.semantic_anchor(usize::MAX), None);
    }

    #[test]
    fn empty_item_ranges_and_saturated_extents_are_safe() {
        let mut cache = ConversationCache::default();
        cache.refresh(
            &[HistoryEntry::Error("error".into())],
            None,
            80,
            false,
            &FoldState::default(),
        );
        cache.entries[0].items = vec![(0, RowRange::new(1, 1))];
        assert_eq!(cache.selection_at_bottom(RowRange::new(0, 2)), None);
        cache.entries[0].height = usize::MAX;
        assert_eq!(cache.entries[0].extent(), usize::MAX);
        cache.entries[0].items = vec![(0, RowRange::from_start_len(usize::MAX, 1))];
        assert_eq!(
            cache.selection_at_bottom(RowRange::new(0, usize::MAX)),
            None
        );
    }
}
