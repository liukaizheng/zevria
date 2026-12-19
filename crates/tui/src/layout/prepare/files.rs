//! Typed file mutation reports and their diff presentation.
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use rig_core::message::ToolCall;
use zevria_foundation::{
    DELETE_TOOL_NAME, EDIT_TOOL_NAME, FileChange, ToolCallOutcome, WRITE_TOOL_NAME,
};

use crate::app::{ToolCallState, ToolCallStatus};
use crate::presentation::{
    native_header_status, tool_argument, tool_call_denied, tool_call_failed, tool_result_plain_text,
};
use crate::status_icon::{StatusIcon, StatusIconColor};
use crate::theme::theme;

use super::tool::render_tool_diagnostic;
use super::{FoldHeader, push_plain_text, status_span, tool_prefix};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FileToolKind {
    Edit,
    Write,
    Delete,
}

impl FileToolKind {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            EDIT_TOOL_NAME => Some(Self::Edit),
            WRITE_TOOL_NAME => Some(Self::Write),
            DELETE_TOOL_NAME => Some(Self::Delete),
            _ => None,
        }
    }
}

pub(super) fn render_file_tool(
    file_tool_kind: FileToolKind,
    call: &ToolCall,
    state: &ToolCallState,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
) -> FoldHeader {
    let denied = tool_call_denied(state);
    let failed = !denied && tool_call_failed(state);
    let interrupted = state.status == ToolCallStatus::Interrupted;
    let unsuccessful = denied || failed || interrupted;
    let status = native_header_status(call, state);
    if file_tool_kind == FileToolKind::Edit {
        return render_edit(state, lines, wrap_width, status, unsuccessful);
    }
    let compact_change =
        if state.status == ToolCallStatus::Finished && !unsuccessful && state.result.is_some() {
            state
                .metadata
                .as_ref()
                .filter(|metadata| metadata.outcome.is_success())
                .and_then(|metadata| match metadata.file_changes() {
                    [change] => Some(change),
                    _ => None,
                })
        } else {
            None
        };
    let compact_summary = compact_change.map(crate::diff_render::summarize_file_change);
    let target = file_tool_target(state).unwrap_or_else(|| "<invalid arguments>".to_string());
    let header = FoldHeader::single(format!("{} {target}", call.function.name), status);
    let mut line = header.expanded();
    if let Some(summary) = &compact_summary {
        line.spans.extend([
            Span::raw(" ("),
            Span::styled(
                format!("+{}", summary.added),
                Style::default().fg(theme().content.diff_addition),
            ),
            Span::raw(" "),
            Span::styled(
                format!("-{}", summary.removed),
                Style::default().fg(theme().content.diff_deletion),
            ),
            Span::raw(")"),
        ]);
    }
    lines.push(line);

    if state.status != ToolCallStatus::Finished {
        return header;
    }
    if unsuccessful {
        render_tool_diagnostic(state, lines);
        // A failed edit may have surviving mutations. Keep the diagnostic and
        // the captured changes; failure is not evidence of a successful rollback.
        if state.metadata.as_ref().is_none_or(|metadata| {
            metadata.outcome != zevria_foundation::ToolCallOutcome::Partial
                || metadata.file_changes().is_empty()
        }) {
            return header;
        }
    }
    if let Some(change) = compact_change {
        // Write/delete show only the summary, except for unavailable-content diagnostics.
        if matches!(change.change, FileChange::Omitted { .. }) {
            lines.extend(crate::diff_render::render_file_change_body(
                change,
                wrap_width,
                crate::diff_render::DiffRenderPolicy::Complete,
                crate::diff_render::DiffRowBackgrounds::Enabled,
            ));
        }
        return header;
    }
    if !unsuccessful && let Some(result) = &state.result {
        push_plain_text(
            &tool_result_plain_text(result),
            Style::default().fg(theme().text.muted),
            lines,
        );
    }
    if let Some(metadata) = &state.metadata {
        for change in metadata.file_changes() {
            let summary = crate::diff_render::summarize_file_change(change);
            lines.extend(crate::diff_render::render_file_change_summary(&summary));
            if matches!(change.change, FileChange::Omitted { .. }) {
                lines.extend(crate::diff_render::render_file_change_body(
                    change,
                    wrap_width,
                    crate::diff_render::DiffRenderPolicy::Complete,
                    crate::diff_render::DiffRowBackgrounds::Enabled,
                ));
            }
        }
    }
    header
}

fn render_edit(
    state: &ToolCallState,
    lines: &mut Vec<Line<'static>>,
    width: u16,
    status: StatusIcon,
    unsuccessful: bool,
) -> FoldHeader {
    let partial = state
        .metadata
        .as_ref()
        .is_some_and(|meta| meta.outcome == ToolCallOutcome::Partial);
    let changes = state
        .metadata
        .as_ref()
        .filter(|_| state.status == ToolCallStatus::Finished && (!unsuccessful || partial))
        .map_or(&[][..], |meta| meta.file_changes());
    let summaries: Vec<_> = changes
        .iter()
        .map(crate::diff_render::summarize_file_change)
        .collect();
    let target = match summaries.as_slice() {
        [] => file_tool_target(state).unwrap_or_else(|| "<invalid arguments>".into()),
        [summary] => {
            if matches!(
                changes[0].change,
                FileChange::Update {
                    move_path: Some(_),
                    ..
                }
            ) {
                summary.path.clone()
            } else {
                file_tool_target(state).unwrap_or_else(|| summary.path.clone())
            }
        }
        many => format!("{} files", many.len()),
    };
    let muted = Style::new().fg(theme().text.muted);
    let secondary = Style::new().fg(theme().text.secondary);
    let mut label = Line::from(vec![
        Span::styled("edit", Style::new().fg(theme().text.primary)),
        Span::styled(format!(" · {}", inline_path(&target)), secondary),
    ]);
    if !summaries.is_empty() {
        let (added, removed) =
            summaries
                .iter()
                .fold((0usize, 0usize), |(added, removed), summary| {
                    (
                        added.saturating_add(summary.added),
                        removed.saturating_add(summary.removed),
                    )
                });
        label
            .spans
            .push(Span::styled(format!(" (+{added} -{removed})"), muted));
    }
    let tail = edit_state(status, partial, width);
    let header = FoldHeader {
        label,
        outcomes: vec![(status, None)],
        counted: false,
        edit_tail_width: tail.width(),
    };
    let mut title = header.label.clone();
    title.spans.insert(0, tool_prefix());
    crate::text::truncate_line(
        &mut title,
        usize::from(width).saturating_sub(tail.width() + 1),
    );
    if !title.spans.is_empty() {
        title.spans.push(Span::raw(" "));
    }
    title.spans.extend(tail.spans);
    lines.push(title);
    if unsuccessful {
        render_tool_diagnostic(state, lines);
    } else if state.status == ToolCallStatus::Finished
        && changes.is_empty()
        && let Some(result) = &state.result
    {
        // An older result can lack typed evidence. Keep its readable reply,
        // but don't display duplicate model-facing prose above a real diff.
        push_plain_text(&tool_result_plain_text(result), muted, lines);
    }
    for (change, summary) in changes.iter().zip(summaries) {
        if changes.len() > 1 {
            lines.push(Line::styled(
                format!(
                    "  {} (+{} -{})",
                    inline_path(&summary.path),
                    summary.added,
                    summary.removed
                ),
                secondary,
            ));
        }
        lines.extend(crate::diff_render::render_inline_edit_body(change, width));
    }
    header
}

fn edit_state(status: StatusIcon, partial: bool, width: u16) -> Line<'static> {
    let label = match status {
        StatusIcon::Done => "done",
        StatusIcon::Failed if partial => "partial",
        StatusIcon::Failed => "failed",
        StatusIcon::Denied => "denied",
        StatusIcon::Interrupted => "interrupted",
        StatusIcon::Running => "running",
        StatusIcon::Pending => "pending",
        StatusIcon::Dismissed => "dismissed",
        StatusIcon::Updated => "updated",
        StatusIcon::Unknown => "unconfirmed",
    };
    let mut spans = vec![status_span(status)];
    let text = Span::styled(format!(" {label}"), Style::new().fg(status.color()));
    if spans[0].width() + text.width() + crate::text::display_width("◆ edit ") <= usize::from(width)
    {
        spans.push(text);
    }
    Line::from(spans)
}

fn inline_path(path: &str) -> String {
    zevria_content::readable::sanitize_readable(path).replace(['\n', '\t'], " ")
}

fn file_tool_target(state: &ToolCallState) -> Option<String> {
    tool_argument(state, "file_path")
}
