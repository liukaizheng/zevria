//! Typed file mutation reports and their collapsible diff presentation.
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use zevria_foundation::message::ToolCall;
use zevria_foundation::{
    DELETE_TOOL_NAME, EDIT_TOOL_NAME, FileChange, FileChangeOutput, ToolCallOutcome,
    WRITE_TOOL_NAME,
};

use crate::app::{ToolCallState, ToolCallStatus};
use crate::presentation::{
    PresentationBlock, PresentationBlockKind, PresentedTool, native_header_status, tool_argument,
    tool_call_denied, tool_call_failed, tool_result_plain_text,
};
use crate::theme::theme;

use super::tool::render_tool_diagnostic;
use super::{FoldHeader, push_plain_text};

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

    const fn label(self) -> &'static str {
        match self {
            Self::Edit => EDIT_TOOL_NAME,
            Self::Write => WRITE_TOOL_NAME,
            Self::Delete => DELETE_TOOL_NAME,
        }
    }
}

fn visible_file_changes(state: &ToolCallState) -> &[FileChangeOutput] {
    if state.status != ToolCallStatus::Finished {
        return &[];
    }
    state
        .metadata
        .as_ref()
        .filter(|meta| {
            matches!(
                meta.outcome,
                ToolCallOutcome::Success | ToolCallOutcome::Partial
            )
        })
        .map_or(&[][..], |meta| meta.file_changes())
}

fn file_change_has_diff_body(change: &FileChange) -> bool {
    match change {
        FileChange::Add { content } | FileChange::Delete { content } => !content.is_empty(),
        FileChange::Update { unified_diff, .. } => !unified_diff.is_empty(),
        FileChange::Omitted { .. } => false,
    }
}

/// True when a native `edit`, `write`, or `delete` block has captured diff
/// content that starts collapsed and can be expanded inline.
pub(crate) fn is_collapsible_file_diff_block(block: &PresentationBlock) -> bool {
    let PresentationBlockKind::Tool(PresentedTool::Native { call, state }) = &block.kind else {
        return false;
    };
    FileToolKind::from_name(&call.function.name).is_some()
        && visible_file_changes(state)
            .iter()
            .any(|change| file_change_has_diff_body(&change.change))
}

pub(super) fn render_file_tool(
    file_tool_kind: FileToolKind,
    call: &ToolCall,
    state: &ToolCallState,
    lines: &mut Vec<Line<'static>>,
    width: u16,
    diff_expanded: bool,
) -> FoldHeader {
    let denied = tool_call_denied(state);
    let failed = !denied && tool_call_failed(state);
    let interrupted = state.status == ToolCallStatus::Interrupted;
    let cancelled = state
        .metadata
        .as_ref()
        .is_some_and(|meta| meta.outcome == ToolCallOutcome::Cancelled);
    let unsuccessful = denied || failed || interrupted || cancelled;
    let status = native_header_status(call, state);
    let changes = visible_file_changes(state);
    let summaries: Vec<_> = changes
        .iter()
        .map(crate::diff_render::summarize_file_change)
        .collect();
    let has_collapsible_diff = changes
        .iter()
        .any(|change| file_change_has_diff_body(&change.change));
    let collapsed_diff = has_collapsible_diff && !diff_expanded;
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
        Span::styled(
            file_tool_kind.label(),
            Style::new().fg(theme().text.primary),
        ),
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
        label.spans.extend([
            Span::styled(" (", muted),
            Span::styled(
                format!("+{added}"),
                Style::new().fg(theme().content.diff_addition),
            ),
            Span::styled(" ", muted),
            Span::styled(
                format!("-{removed}"),
                Style::new().fg(theme().content.diff_deletion),
            ),
            Span::styled(")", muted),
        ]);
    }
    let header = FoldHeader {
        label,
        outcomes: vec![(status, None)],
        counted: false,
    };
    let mut title = header.expanded();
    if collapsed_diff {
        title.spans.insert(0, Span::styled("▸ ", muted));
    }
    lines.push(title);

    if unsuccessful {
        render_tool_diagnostic(state, lines);
    } else if state.status == ToolCallStatus::Finished
        && changes.is_empty()
        && let Some(result) = &state.result
    {
        // An older or metadata-less result lacks typed file changes. Keep its
        // readable reply, without duplicating model-facing prose above a diff.
        push_plain_text(&tool_result_plain_text(result), muted, lines);
    }
    for (change, summary) in changes.iter().zip(summaries) {
        // Unavailable-content diagnostics stay visible even while the diff is collapsed.
        if collapsed_diff && !matches!(change.change, FileChange::Omitted { .. }) {
            continue;
        }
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

fn inline_path(path: &str) -> String {
    zevria_content::readable::sanitize_readable(path).replace(['\n', '\t'], " ")
}

fn file_tool_target(state: &ToolCallState) -> Option<String> {
    tool_argument(state, "file_path")
}
