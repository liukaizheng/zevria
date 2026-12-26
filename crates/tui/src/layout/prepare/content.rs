//! Semantic body dispatch and plain text, media, and diagnostic rows.
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::fold::FoldMode;
use crate::presentation::{
    DiagnosticTone, PresentationBlock, PresentationBlockKind, PresentedTool, TextFlavor,
    subtask_icon,
};
use crate::status_icon::StatusIconColor;
use crate::theme::theme;

use super::roles::role_header;
use super::tool::{render_acp_tool, render_tool_call};
use super::web::render_web_activity;
use super::workflow::render_presented_plan;
use super::{FoldHeader, fold_body_rows};

pub(crate) fn render_compaction_issue(
    issue: &zevria_presentation::compaction::CompactionIssue,
    lines: &mut Vec<Line<'static>>,
    width: u16,
    folded: FoldMode,
) {
    use zevria_presentation::compaction::CompactionIssue;
    let cancelled = matches!(issue, CompactionIssue::Cancelled);
    let ink = if cancelled {
        theme().text.muted
    } else {
        theme().feedback.error
    };
    let mark = if cancelled { "–" } else { "×" };
    let title = crate::text::truncate_display_width(
        &format!("{mark} {}", issue.title()),
        usize::from(width),
    );
    lines.push(Line::styled(title, Style::new().fg(ink)));
    if cancelled {
        return;
    }
    let start = lines.len();
    if let Some(hint) = issue.explanation() {
        lines.push(Line::styled(
            format!("  {hint}"),
            Style::new().fg(theme().text.secondary),
        ));
    }
    lines.extend(
        issue
            .detail()
            .lines()
            .map(|line| Line::styled(format!("  {line}"), Style::new().fg(ink))),
    );
    fold_body_rows(lines, start, width, None, None, None, folded);
}

pub(crate) fn render_error(
    error: &str,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
    folded: FoldMode,
) {
    lines.push(role_header("Error", theme().feedback.error));
    let content_start = lines.len();
    for line in error.lines() {
        lines.push(Line::styled(
            line.to_string(),
            Style::default().fg(theme().feedback.error),
        ));
    }
    fold_body_rows(lines, content_start, wrap_width, None, None, None, folded);
}

pub(super) fn render_presentation_block(
    block: &PresentationBlock,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
    default_expanded: bool,
) -> Option<FoldHeader> {
    match &block.kind {
        PresentationBlockKind::Text { text, flavor, .. } => match flavor {
            TextFlavor::Plain => push_plain_text(text, Style::default(), lines),
            TextFlavor::Markdown => lines.extend(crate::markdown::markdown_lines(
                text,
                Style::default(),
                usize::from(wrap_width),
            )),
        },
        PresentationBlockKind::Reasoning { parts } => {
            let summary = SummaryText::new(parts, wrap_width, 0);
            lines.extend(summary.visualize(&summary.lines));
        }
        PresentationBlockKind::WebActivity(activity) => {
            return Some(render_web_activity(activity, lines));
        }
        PresentationBlockKind::Tool(PresentedTool::Native { call, state }) => {
            return render_tool_call(call, state, lines, wrap_width, default_expanded);
        }
        PresentationBlockKind::Tool(PresentedTool::Acp(tool)) => {
            return Some(render_acp_tool(tool, lines, wrap_width));
        }
        PresentationBlockKind::Subtask { descriptor, .. } => {
            let workspace = descriptor
                .workspace
                .as_ref()
                .map(|path| format!(" · {path}"))
                .unwrap_or_default();
            let icon = subtask_icon(descriptor.status);
            let header = FoldHeader::single(
                format!("{} · {}{workspace}", descriptor.kind, descriptor.title),
                icon,
            );
            let mut line = header.expanded();
            line.spans[0] = Span::styled("◇ ", Style::new().fg(icon.color()));
            lines.push(line);
            return Some(header);
        }
        PresentationBlockKind::Plan(plan) => render_presented_plan(plan, lines, wrap_width),
        PresentationBlockKind::Image { image, ordinal, .. } => {
            push_placeholder(&image.label(*ordinal), lines)
        }
        PresentationBlockKind::Placeholder(placeholder) => push_placeholder(placeholder, lines),
        PresentationBlockKind::Diagnostic(diagnostic) => {
            let color = match diagnostic.tone {
                DiagnosticTone::Muted => theme().text.muted,
                DiagnosticTone::Info => theme().feedback.info,
                DiagnosticTone::Success => theme().feedback.success,
                DiagnosticTone::Warning => theme().feedback.warning,
                DiagnosticTone::Error => theme().feedback.error,
            };
            let mut text = diagnostic.text.lines();
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{} · ", diagnostic.label),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    text.next().unwrap_or_default().to_string(),
                    Style::default().fg(color),
                ),
            ]));
            for line in text {
                lines.push(Line::styled(
                    format!("  {line}"),
                    Style::default().fg(color),
                ));
            }
        }
        PresentationBlockKind::Error(error) => {
            lines.push(Line::styled(
                format!("error · {error}"),
                Style::default().fg(theme().feedback.error),
            ));
        }
    }
    None
}

/// A summary keeps logical lines for text selection, separate from the
/// synthetic bullets and hanging indents that its visual rows receive.
pub(in crate::layout) struct SummaryText {
    pub(in crate::layout) lines: Vec<Line<'static>>,
    pub(in crate::layout) width: u16,
    item_starts: Vec<usize>,
    has_marker: bool,
    card_inset: u16,
}

fn plain_reasoning_line(mut line: Line<'static>) -> Line<'static> {
    line.style
        .add_modifier
        .remove(Modifier::BOLD | Modifier::ITALIC);
    for span in &mut line.spans {
        span.style
            .add_modifier
            .remove(Modifier::BOLD | Modifier::ITALIC);
    }
    line
}

impl SummaryText {
    pub(super) fn new(parts: &[String], width: u16, card_inset: u16) -> Self {
        let has_marker = width >= 4; // leave room for a wide grapheme
        let width = width.saturating_sub(2 * u16::from(has_marker)).max(1);
        let ink = Style::default().fg(theme().text.muted);
        let mut lines = Vec::new();
        let mut item_starts = Vec::new();
        for part in parts
            .iter()
            .map(|part| part.trim())
            .filter(|part| !part.is_empty())
        {
            let start = lines.len();
            let item = crate::markdown::markdown_lines_toned(part, ink, usize::from(width));
            lines.extend(
                item.into_iter()
                    .filter(|row| row.spans.iter().any(|span| !span.content.trim().is_empty()))
                    .map(plain_reasoning_line),
            );
            if lines.len() > start {
                item_starts.push(start);
            }
        }
        Self {
            lines,
            width,
            item_starts,
            has_marker,
            card_inset,
        }
    }

    pub(in crate::layout) fn visualize(&self, logical: &[Line<'static>]) -> Vec<Line<'static>> {
        let marker = Style::new().fg(theme().text.muted);
        let mut rows = Vec::with_capacity(logical.len());
        for (index, line) in logical.iter().enumerate() {
            let first_row = rows.len();
            rows.extend(crate::text::wrap_lines(
                std::slice::from_ref(line),
                self.width,
            ));
            for (wrapped, row) in rows[first_row..].iter_mut().enumerate() {
                if self.has_marker {
                    let bullet = wrapped == 0 && self.item_starts.binary_search(&index).is_ok();
                    row.spans
                        .insert(0, Span::styled(if bullet { "• " } else { "  " }, marker));
                }
                if self.card_inset > 0 {
                    row.spans.insert(0, Span::raw(" "));
                }
            }
        }
        rows
    }
}

pub(crate) fn push_plain_text(text: &str, style: Style, lines: &mut Vec<Line<'static>>) {
    if text.is_empty() {
        return;
    }
    for line in text.lines() {
        lines.push(Line::styled(line.to_string(), style));
    }
}

fn push_placeholder(label: &str, lines: &mut Vec<Line<'static>>) {
    lines.push(Line::styled(
        label.to_string(),
        Style::default().fg(theme().text.muted),
    ));
}
