//! Assemble independently cacheable transcript blocks and fold summaries.
//! No Frame or input-policy ownership.

mod content;
mod files;
mod roles;
mod tool;
mod web;
mod workflow;

use ratatui::{
    style::Style,
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::fold::{ActivityDigest, BlockFold, FoldMode, SpanSummary};
use crate::presentation::{
    NativeHeader, PresentationBlock, PresentationBlockKind, PresentationRole, PromptPhase,
    TextFlavor, TranscriptAppearance,
};
use crate::status_icon::{StatusIcon, StatusIconColor};
use crate::text::display_width;
use crate::theme::theme;
use crate::viewport::RowRange;

pub(super) use content::SummaryText;
use content::render_presentation_block;
pub(crate) use content::{push_plain_text, render_error};
use roles::{append_native_header, fit_role_header};
pub(crate) use roles::{
    native_assistant_header, presentation_role, render_compaction_divider, role_header,
};
pub(super) use roles::{render_pending_prompt, side_reference_lines};
pub(crate) use tool::is_long_command_block;
pub(super) use workflow::render_implementation_prompt_block;
pub(crate) use workflow::{
    render_ensemble, render_job_notice, render_plan_artifact, render_plan_handoff,
};

/// How many rows a block of lines occupies once wrapped to `width`.
pub(crate) fn wrapped_height(lines: &[Line<'static>], width: u16) -> usize {
    crate::text::wrapped_rows(lines, width)
}

/// Render one independently cacheable semantic block. `header_role` is the
/// role transition computed from the surrounding visible blocks.
pub(crate) struct ConversationBlockContext {
    pub(crate) width: u16,
    pub(crate) header_role: Option<PresentationRole>,
    pub(crate) header: Option<NativeHeader>,
    pub(crate) separator_before: bool,
    pub(crate) item_gap_before: bool,
    pub(crate) folded: BlockFold,
    pub(crate) appearance: TranscriptAppearance,
    pub(crate) command_expanded: bool,
}

fn status_span(icon: StatusIcon) -> Span<'static> {
    Span::styled(icon.glyph(0), Style::default().fg(icon.color()))
}

/// Checklist markers and their text share an ink; ordinary tool outcomes
/// continue to use their own status colors.
fn checklist_style(icon: StatusIcon) -> Option<(&'static str, Style)> {
    let chrome = crate::theme::chrome_colors();
    let (glyph, ink) = match icon {
        StatusIcon::Done => ("✓", chrome.task_done),
        StatusIcon::Running => (StatusIcon::Running.glyph(0), chrome.task_active),
        StatusIcon::Pending => ("○", chrome.task_pending),
        _ => return None,
    };
    Some((glyph, Style::new().fg(ink)))
}

fn tool_prefix() -> Span<'static> {
    Span::styled("◆ ", Style::default().fg(theme().roles.tools))
}

/// Logical header, not a parsed screen line. Kept in the block cache so a
/// single-block message fold retains outcomes even for multiline commands.
#[derive(Clone)]
pub(crate) struct FoldHeader {
    label: Line<'static>,
    outcomes: Vec<(StatusIcon, Option<usize>)>,
    counted: bool,
    /// Styled suffix when the edit title is shown. Padding is paint-only.
    pub(super) edit_tail_width: usize,
}

impl FoldHeader {
    fn single(label: String, status: StatusIcon) -> Self {
        Self {
            label: Line::from(Span::styled(
                label,
                Style::default().fg(theme().roles.tools),
            )),
            outcomes: vec![(status, None)],
            counted: false,
            edit_tail_width: 0,
        }
    }

    fn status_spans(&self) -> Vec<Span<'static>> {
        let mut spans = Vec::new();
        for (index, &(icon, count)) in self.outcomes.iter().enumerate() {
            if index > 0 {
                spans.push(Span::styled(" · ", Style::default().fg(theme().text.muted)));
            }
            if let Some(count) = count {
                spans.push(Span::styled(
                    format!("{count} "),
                    Style::default().fg(theme().text.muted),
                ));
            }
            spans.push(status_span(icon));
        }
        spans
    }

    /// Prefer complete counts/order; when impossible retain the most important
    /// non-success outcomes first. Never turn a mixed group into a lone tick.
    fn limited_status_spans(&self, width: usize) -> Vec<Span<'static>> {
        let full = self.status_spans();
        if spans_width(&full) <= width {
            return full;
        }
        let mut outcomes = self.outcomes.clone();
        outcomes.sort_by_key(|(icon, _)| match icon {
            StatusIcon::Failed => 0,
            StatusIcon::Denied => 1,
            StatusIcon::Interrupted => 2,
            StatusIcon::Running => 3,
            StatusIcon::Pending => 4,
            StatusIcon::Updated | StatusIcon::Unknown => 5,
            StatusIcon::Dismissed => 6,
            StatusIcon::Done => 7,
        });
        let budget = width.saturating_sub(usize::from(width > 1));
        let mut spans = Vec::new();
        for (icon, count) in outcomes {
            let mut next = Vec::new();
            if !spans.is_empty() {
                next.push(Span::raw(" · "));
            }
            if let Some(count) = count {
                next.push(Span::styled(
                    format!("{count} "),
                    Style::default().fg(theme().text.muted),
                ));
            }
            next.push(status_span(icon));
            if spans_width(&spans) + spans_width(&next) > budget {
                if spans.is_empty() && budget > 0 {
                    spans.push(status_span(icon));
                }
                break;
            }
            spans.extend(next);
        }
        if width > 1 {
            if spans_width(&spans) + 1 < width {
                spans.push(Span::raw(" "));
            }
            spans.push(Span::styled("…", Style::default().fg(theme().text.muted)));
        }
        spans
    }

    fn folded(&self, width: usize, hidden_rows: usize) -> Line<'static> {
        if width == 0 {
            return Line::default();
        }
        let full_status = self.status_spans();
        let status_width = spans_width(&full_status);
        if !self.outcomes.is_empty() && width < 4 + status_width && status_width <= width {
            return Line::from(full_status);
        }
        if width < 5 {
            return if self.outcomes.is_empty() {
                Line::from(truncate_line_to_width(
                    &single_line_label(&self.label),
                    width,
                ))
            } else {
                Line::from(self.limited_status_spans(width))
            };
        }
        let status = self.limited_status_spans(width - 4);
        let separator = usize::from(!status.is_empty());
        let available = width.saturating_sub(4 + spans_width(&status) + separator);
        let label = single_line_label(&self.label);
        let suffix = format!(" · {hidden_rows} more rows");
        let show_count = hidden_rows > 0 && label.width() + display_width(&suffix) <= available;
        let label_budget = available.saturating_sub(if show_count {
            display_width(&suffix)
        } else {
            0
        });
        let mut spans = vec![
            Span::styled("▸ ", Style::default().fg(theme().text.muted)),
            tool_prefix(),
        ];
        spans.extend(truncate_line_to_width(&label, label_budget));
        if !status.is_empty() {
            if label_budget > 0 {
                spans.push(Span::raw(" "));
            }
            spans.extend(status);
        }
        if show_count {
            spans.push(Span::styled(
                suffix,
                Style::default().fg(theme().text.muted),
            ));
        }
        Line::from(spans)
    }

    fn expanded(&self) -> Line<'static> {
        let mut spans = vec![tool_prefix()];
        spans.extend(self.label.spans.iter().cloned().map(|mut span| {
            span.style = self.label.style.patch(span.style);
            span
        }));
        if !self.outcomes.is_empty() {
            spans.push(Span::styled(
                if self.counted { " · " } else { " " },
                Style::default().fg(theme().text.muted),
            ));
            spans.extend(self.status_spans());
        }
        Line::from(spans)
    }
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

fn single_line_label(label: &Line<'static>) -> Line<'static> {
    let mut label = label.clone();
    for span in &mut label.spans {
        if span.content.chars().any(char::is_control) {
            span.content = span
                .content
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect::<String>()
                .into();
        }
    }
    label
}

pub(crate) struct RenderedBlockRows {
    /// Native assistant decoration can be replaced without touching body lines.
    pub(crate) assistant_header_line: Option<usize>,
    pub(crate) fold_header: Option<FoldHeader>,
    pub(super) summary: Option<SummaryText>,
    pub(crate) content_line_start: usize,
    pub(crate) body: RowRange,
    pub(crate) decoration: RowRange,
}

pub(crate) fn card_inset(width: u16) -> u16 {
    u16::from(width >= 6)
}

pub(crate) fn render_conversation_block(
    block: &PresentationBlock,
    lines: &mut Vec<Line<'static>>,
    context: ConversationBlockContext,
) -> RenderedBlockRows {
    let ConversationBlockContext {
        width: wrap_width,
        header_role,
        header: identity,
        separator_before,
        item_gap_before,
        folded,
        appearance,
        command_expanded,
    } = context;
    if folded == BlockFold::Merged {
        return RenderedBlockRows {
            assistant_header_line: None,
            fold_header: None,
            summary: None,
            content_line_start: 0,
            body: RowRange::new(0, 0),
            decoration: RowRange::new(0, 0),
        };
    }
    let acp = appearance == TranscriptAppearance::Acp;
    let card = acp && block.prompt_group.is_some();
    let inset = if card { card_inset(wrap_width) } else { 0 };
    let inner_width = wrap_width.saturating_sub(inset * 2).max(1);
    let block_start = lines.len();
    if separator_before {
        lines.push(Line::default());
    }
    let decoration_start = lines.len() - block_start;
    if item_gap_before && !separator_before {
        // Layout-owned spacing belongs to the message/card surface, but not
        // the selectable or foldable body. Role/prompt separators already
        // provide the boundary row when present.
        lines.push(Line::default());
    }
    let assistant_header_line = (!acp
        && header_role == Some(PresentationRole::Assistant)
        && matches!(identity, Some(NativeHeader::Assistant { .. })))
    .then_some(lines.len() - block_start);
    if let Some(role) = header_role {
        let (label, color) = presentation_role(role);
        let mut header = role_header(label, color);
        if !acp {
            append_native_header(&mut header, identity);
        }
        if acp && let Some(prompt) = &block.prompt {
            if let Some(origin) = prompt.origin.label() {
                header.spans.push(Span::styled(
                    format!(" · {origin}"),
                    Style::default().fg(theme().text.muted),
                ));
            }
            let badge = match prompt.phase {
                Some(PromptPhase::Queued) => Some((StatusIcon::Pending, None)),
                Some(PromptPhase::Dispatched) => Some((StatusIcon::Running, None)),
                Some(PromptPhase::Recovering) => Some((
                    StatusIcon::Running,
                    Some(format!(
                        " recovering {}",
                        prompt.latest_attempt.unwrap_or(0)
                    )),
                )),
                Some(PromptPhase::Cancelling) => {
                    Some((StatusIcon::Running, Some(" cancelling".to_string())))
                }
                Some(PromptPhase::Failed) => Some((StatusIcon::Failed, None)),
                Some(PromptPhase::Interrupted) => Some((StatusIcon::Interrupted, None)),
                Some(PromptPhase::Succeeded) | None => None,
            };
            if let Some((icon, phase)) = badge {
                header.spans.push(Span::raw(" "));
                header.spans.push(status_span(icon));
                if let Some(phase) = phase {
                    header.spans.push(Span::styled(
                        phase,
                        Style::default().fg(theme().feedback.warning),
                    ));
                }
            }
        }
        lines.push(fit_role_header(header, wrap_width));
    }
    let content_start = lines.len();
    let summary = match (&block.kind, folded) {
        (PresentationBlockKind::Reasoning { parts }, BlockFold::Expanded | BlockFold::Preview) => {
            Some(SummaryText::new(parts, inner_width, inset))
        }
        _ => None,
    };
    let mut fold_header;
    if let BlockFold::Activity(digest) = folded {
        fold_header = None;
        push_fold_summary(
            lines,
            wrap_width,
            card.then_some((inner_width, inset)),
            digest,
        );
    } else if let Some(summary) = &summary {
        lines.extend(summary.visualize(&summary.lines));
        fold_header = None;
    } else if card {
        let mut body = Vec::new();
        if let PresentationBlockKind::Text {
            text,
            flavor: TextFlavor::Plain,
            ..
        } = &block.kind
        {
            body.extend(text.split('\n').map(|line| Line::raw(line.to_owned())));
            fold_header = None;
        } else {
            fold_header =
                render_presentation_block(block, &mut body, inner_width, command_expanded);
        }
        for line in body {
            push_card_line(line, inner_width, inset, lines);
        }
    } else {
        fold_header = render_presentation_block(block, lines, wrap_width, command_expanded);
    }
    ensure_content_line(lines, content_start);
    if folded == BlockFold::Preview {
        let full = wrapped_height(&lines[content_start..], wrap_width);
        fold_body_rows_measured(
            lines,
            content_start,
            wrap_width,
            card.then_some((inner_width, inset)),
            None,
            fold_header.as_ref(),
            full,
        );
        if (full > 1 || wrap_width == 0)
            && let Some(header) = &mut fold_header
        {
            // A replacement preview has its own compact status; a one-row
            // title that could not fold still paints like a normal title.
            header.edit_tail_width = 0;
        }
    }
    let start = wrapped_height(&lines[block_start..content_start], wrap_width);
    let height = wrapped_height(&lines[content_start..], wrap_width);
    RenderedBlockRows {
        assistant_header_line,
        fold_header,
        summary: summary.filter(|_| folded == BlockFold::Expanded),
        content_line_start: content_start - block_start,
        body: RowRange::from_start_len(start, height),
        decoration: RowRange::new(decoration_start, start + height),
    }
}

/// Literal cards wrap once against their measured inner width. The outer
/// Paragraph sees physical rows, not a second wrapping decision.
fn push_card_line(line: Line<'static>, width: u16, inset: u16, lines: &mut Vec<Line<'static>>) {
    let mut row: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    let prefix = " ".repeat(usize::from(inset));
    for span in line.spans {
        for grapheme in span.content.graphemes(true) {
            let cells = display_width(grapheme);
            if used > 0 && used + cells > usize::from(width) {
                let mut spans = vec![Span::raw(prefix.clone())];
                spans.append(&mut row);
                lines.push(Line::from(spans).style(line.style));
                used = 0;
            }
            // Two-cell glyphs cannot paint in a one-cell viewport. Retain
            // the physical row and exact copy payload rather than splitting.
            let rendered = if cells > usize::from(width) {
                " "
            } else {
                grapheme
            };
            if let Some(last) = row.last_mut().filter(|last| last.style == span.style) {
                last.content.to_mut().push_str(rendered);
            } else {
                row.push(Span::styled(rendered.to_owned(), span.style));
            }
            used += cells.min(usize::from(width));
        }
    }
    let mut spans = vec![Span::raw(prefix)];
    spans.append(&mut row);
    lines.push(Line::from(spans).style(line.style));
}

fn activity_summary_line(digest: ActivityDigest, width: usize) -> Line<'static> {
    let muted = Style::default().fg(theme().text.muted);
    let show_status = digest.status.filter(|_| width >= 5);
    let label_width = width.saturating_sub(if show_status.is_some() { 2 } else { 0 });
    let label = Line::styled(format!("▸ {}", digest.label()), muted);
    let mut spans = truncate_line_to_width(&label, label_width);
    if let Some(status) = show_status {
        spans.push(Span::raw(" "));
        spans.push(status_span(status));
    }
    Line::from(spans)
}

fn push_fold_summary(
    lines: &mut Vec<Line<'static>>,
    width: u16,
    card: Option<(u16, u16)>,
    digest: ActivityDigest,
) {
    if let Some((width, inset)) = card {
        push_card_line(
            activity_summary_line(digest, usize::from(width)),
            width,
            inset,
            lines,
        );
    } else {
        lines.push(activity_summary_line(digest, usize::from(width)));
    }
}

pub(crate) fn span_summary_line(summary: &SpanSummary, width: u16) -> Line<'static> {
    let width = usize::from(width);
    let Some(answer) = &summary.answer else {
        return activity_summary_line(summary.digest, width);
    };
    let muted = Style::default().fg(theme().text.muted);
    let line = Line::from(vec![Span::styled("▸ ", muted), Span::raw(answer.clone())]);
    let counts = summary.digest.label();
    let mut spans = truncate_line_to_width(&line, width);
    if !counts.is_empty() && line.width() + 2 + display_width(&counts) <= width {
        spans.push(Span::styled(format!("  {counts}"), muted));
    }
    Line::from(spans)
}

/// Message and item folds, whether local or bulk, keep a one-row preview.
pub(crate) fn fold_body_rows(
    lines: &mut Vec<Line<'static>>,
    content_start: usize,
    wrap_width: u16,
    card: Option<(u16, u16)>,
    blocks: Option<usize>,
    header: Option<&FoldHeader>,
    mode: FoldMode,
) {
    if !mode.is_folded() {
        return;
    }
    let full = wrapped_height(&lines[content_start..], wrap_width);
    fold_body_rows_measured(lines, content_start, wrap_width, card, blocks, header, full);
}

/// Fold a body whose layout has already been measured. The caller only needs
/// to supply its first logical line when the body spans more than one row.
pub(crate) fn fold_body_rows_measured(
    lines: &mut Vec<Line<'static>>,
    content_start: usize,
    wrap_width: u16,
    card: Option<(u16, u16)>,
    blocks: Option<usize>,
    header: Option<&FoldHeader>,
    full: usize,
) {
    if wrap_width == 0 {
        lines.truncate(content_start);
        return;
    }
    if full <= 1 {
        return;
    }
    let text_width = usize::from(card.map_or(wrap_width, |(width, _)| width));
    let summary = if let Some(header) = header {
        header.folded(text_width, full - 1)
    } else {
        let block_count = blocks
            .filter(|&count| count > 1)
            .map_or_else(String::new, |count| format!(" · {count} blocks"));
        let suffix = format!("{block_count} · {} more rows", full - 1);
        let muted = Style::default().fg(theme().text.muted);
        // Aggregate/text folds have no lifecycle outcome. Keep their existing
        // wording but omit optional counts when a narrow row cannot fit them.
        let show_count = text_width > 2 + display_width(&suffix);
        let prefix = if text_width == 1 { "▸" } else { "▸ " };
        let budget = text_width.saturating_sub(
            display_width(prefix)
                + if show_count {
                    display_width(&suffix)
                } else {
                    0
                },
        );
        let mut spans = vec![Span::styled(prefix, muted)];
        spans.extend(truncate_line_to_width(
            &single_line_label(&lines[content_start]),
            budget,
        ));
        if show_count {
            spans.push(Span::styled(suffix, muted));
        }
        Line::from(spans)
    };
    lines.truncate(content_start);
    if let Some((width, inset)) = card {
        push_card_line(summary, width, inset, lines);
    } else {
        lines.push(summary);
    }
}

/// Clip on grapheme boundaries, preserving inherited and per-span styling.
/// Leading whitespace (including an ACP card's inset) is not summary content.
pub(crate) fn truncate_line_to_width(line: &Line<'_>, max_width: usize) -> Vec<Span<'static>> {
    clip_line_to_width(line, max_width, true)
}

fn clip_line_to_width(
    line: &Line<'_>,
    max_width: usize,
    trim_leading_whitespace: bool,
) -> Vec<Span<'static>> {
    if max_width == 0 {
        return Vec::new();
    }
    let graphemes = line
        .spans
        .iter()
        .flat_map(|span| {
            span.content
                .graphemes(true)
                .map(move |grapheme| (grapheme, line.style.patch(span.style)))
        })
        .skip_while(|(grapheme, _)| {
            trim_leading_whitespace && grapheme.chars().all(char::is_whitespace)
        });
    let truncated = graphemes
        .clone()
        .map(|(text, _)| display_width(text))
        .sum::<usize>()
        > max_width;
    let budget = max_width - usize::from(truncated);
    let mut used = 0;
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (grapheme, style) in graphemes {
        let cells = display_width(grapheme);
        if used + cells > budget {
            break;
        }
        if let Some(last) = spans.last_mut().filter(|last| last.style == style) {
            last.content.to_mut().push_str(grapheme);
        } else {
            spans.push(Span::styled(grapheme.to_owned(), style));
        }
        used += cells;
    }
    if truncated {
        let style = spans.last().map_or(line.style, |span| span.style);
        spans.push(Span::styled("…", style));
    }
    spans
}

pub(crate) fn ensure_content_line(lines: &mut Vec<Line<'static>>, content_line_start: usize) {
    if lines.len() == content_line_start {
        lines.push(Line::from(" "));
    }
}
