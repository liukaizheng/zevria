//! Tool call rows (including commands), typed status, and compact diagnostics.
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use rig_core::message::ToolCall;
use unicode_segmentation::UnicodeSegmentation as _;
use zevria_foundation::{
    COMMAND_TOOL_NAME, CREATE_PLAN_TOOL_NAME, LAUNCH_SUBTASKS_TOOL_NAME, QUESTION_TOOL_NAME,
    READ_IMAGE_TOOL_NAME, READ_PLAN_TOOL_NAME, RECONCILE_REPORTS_TOOL_NAME, SKILL_TOOL_NAME,
    SUBMIT_PLAN_TOOL_NAME, TASK_TOOL_NAME, UPDATE_PLAN_TOOL_NAME, WEB_SEARCH_TOOL_NAME,
};

use crate::app::{ToolCallState, ToolCallStatus};
use crate::presentation::{
    AcpToolPresentation, LaunchBatchNotice, ListMarker, image_facts_label, image_read_summary,
    image_resized_label, launch_batch_notice, native_header_status, native_list, question_history,
    sanitize_structured_list_field, tool_argument, tool_call_denied, tool_call_failed,
};
use crate::status_icon::{StatusIcon, StatusIconColor};
use crate::theme::theme;

use super::files::{FileToolKind, render_file_tool};
use super::web::{render_web_activity, render_web_search};
use super::{FoldHeader, push_plain_text, status_span, tool_prefix};

const MAX_SUBMIT_PLAN_TITLE_GRAPHEMES: usize = 80;
const MAX_RECONCILIATION_LABEL_GRAPHEMES: usize = 96;
const MAX_LAUNCH_DIAGNOSTIC_GRAPHEMES: usize = 240;

pub(super) fn render_acp_tool(
    tool: &AcpToolPresentation,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
) -> FoldHeader {
    if let Some(activity) = tool.hosted_activity() {
        return render_web_activity(&activity, lines);
    }
    let status = tool.presented_status();
    let title = if tool.kind.is_empty() || tool.kind == tool.title {
        tool.title.clone()
    } else {
        format!("{} · {}", tool.kind, tool.title)
    };
    let header = FoldHeader::single(title, status.icon());
    lines.push(header.expanded());
    for location in &tool.locations {
        let mut rendered = location.path.display().to_string();
        if let Some(line) = location.line {
            rendered.push_str(&format!(":{line}"));
        }
        lines.push(Line::styled(
            format!("  {rendered}"),
            Style::default().fg(theme().text.muted),
        ));
    }
    if status.unsuccessful() {
        let output = tool.metadata.as_ref().map_or_else(
            || tool.output_text(),
            |metadata| metadata.diagnostic.clone(),
        );
        if let Some(output) = output {
            let readable = zevria_content::readable::sanitize_readable(&output);
            push_plain_text(&readable, Style::default().fg(status.icon().color()), lines);
        }
    }
    if let Some(metadata) = &tool.metadata
        && matches!(
            metadata.outcome,
            zevria_foundation::ToolCallOutcome::Success
                | zevria_foundation::ToolCallOutcome::Partial
        )
    {
        for change in metadata.file_changes() {
            lines.extend(crate::diff_render::render_file_change_body(
                change,
                wrap_width,
                crate::diff_render::DiffRenderPolicy::Complete,
                crate::diff_render::DiffRowBackgrounds::Enabled,
            ));
        }
    }
    header
}

pub(super) fn render_tool_call(
    call: &ToolCall,
    state: &ToolCallState,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
) -> Option<FoldHeader> {
    // Children remain separate blocks. Only information absent from those rows
    // warrants a batch notice; missing launches are a count, not an outcome.
    if call.function.name == LAUNCH_SUBTASKS_TOOL_NAME {
        let notice = launch_batch_notice(state)?;
        let rejected = matches!(notice, LaunchBatchNotice::Rejected { .. });
        let mut header = match notice {
            LaunchBatchNotice::Rejected { denied } => FoldHeader::single(
                "subtask launch".to_string(),
                if denied {
                    StatusIcon::Denied
                } else {
                    StatusIcon::Failed
                },
            ),
            LaunchBatchNotice::Ended(status) => {
                FoldHeader::single("subtask launch".to_string(), status)
            }
            LaunchBatchNotice::Unlaunched { missing, requested } => FoldHeader {
                label: Line::styled(
                    format!("{missing} of {requested} subtasks not launched"),
                    Style::default().fg(theme().feedback.error),
                ),
                outcomes: Vec::new(),
                counted: false,
                edit_tail_width: 0,
            },
        };
        let mut line = header.expanded();
        if rejected && let Some(reason) = launch_failure_reason(state) {
            let reason = Span::styled(
                format!(" · {reason}"),
                Style::default().fg(theme().feedback.error),
            );
            line.spans.push(reason.clone());
            header.label.spans.push(reason);
        }
        lines.push(line);
        return Some(header);
    }

    if call.function.name == SKILL_TOOL_NAME {
        let name =
            skill_name_from_arguments(state).unwrap_or_else(|| "<invalid arguments>".to_string());
        let unsuccessful = tool_call_denied(state)
            || tool_call_failed(state)
            || state.status == ToolCallStatus::Interrupted;
        let header =
            FoldHeader::single(format!("skill · {name}"), native_header_status(call, state));
        lines.push(header.expanded());
        if unsuccessful {
            render_tool_diagnostic(state, lines);
        }
        return Some(header);
    }
    if let Some(mut label) = zevria_presentation::blocks::mcp_tool_label(&call.function.name) {
        if let Some(detail) = state
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.mcp_call())
            && zevria_foundation::is_mcp_external_tool_name(&call.function.name)
        {
            label = format!("MCP · {} · {}", detail.server, detail.tool);
        }
        if let Some(uri) = tool_argument(state, "uri") {
            label.push_str(&format!(" · {uri}"));
        }
        let header = FoldHeader::single(label, native_header_status(call, state));
        lines.push(header.expanded());
        render_tool_diagnostic(state, lines);
        return Some(header);
    }
    if call.function.name == WEB_SEARCH_TOOL_NAME {
        return Some(render_web_search(call, state, lines, wrap_width));
    }
    if call.function.name == READ_IMAGE_TOOL_NAME {
        let path = tool_argument(state, "file_path")
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| "<invalid arguments>".into());
        let header = FoldHeader::single(
            format!("read image · {path}"),
            native_header_status(call, state),
        );
        let mut line = header.expanded();
        if let Some(summary) = image_read_summary(state) {
            let muted = Style::default().fg(theme().text.muted);
            line.spans.push(Span::styled(
                format!(" · {}", image_facts_label(&summary)),
                muted,
            ));
            lines.push(line);
            if let Some(resized) = image_resized_label(&summary) {
                lines.push(Line::styled(format!("  {resized}"), muted));
            }
        } else {
            lines.push(line);
            render_tool_diagnostic(state, lines);
        }
        return Some(header);
    }
    if call.function.name == QUESTION_TOOL_NAME {
        return Some(render_question_call(call, state, lines));
    }
    if matches!(
        call.function.name.as_str(),
        TASK_TOOL_NAME | RECONCILE_REPORTS_TOOL_NAME
    ) {
        return Some(render_native_list(call, state, lines));
    }
    if call.function.name == READ_PLAN_TOOL_NAME {
        if state
            .metadata
            .as_ref()
            .is_some_and(|meta| meta.outcome.is_success())
        {
            return None;
        }
        let header = FoldHeader::single("read_plan".into(), native_header_status(call, state));
        lines.push(header.expanded());
        render_tool_diagnostic(state, lines);
        return Some(header);
    }
    if [CREATE_PLAN_TOOL_NAME, UPDATE_PLAN_TOOL_NAME].contains(&call.function.name.as_str()) {
        return Some(render_plan_draft_call(call, state, lines, wrap_width));
    }
    if call.function.name == SUBMIT_PLAN_TOOL_NAME {
        return Some(render_submit_plan_call(call, state, lines));
    }

    let Some(file_tool_kind) = FileToolKind::from_name(&call.function.name) else {
        let status = native_header_status(call, state);
        if call.function.name == COMMAND_TOOL_NAME
            && let Some(command) = command_from_arguments(state)
        {
            let display = zevria_presentation::shell::display(&command);
            let mut command_lines = crate::syntax::highlighted_code_lines(
                &display.text,
                Some("bash"),
                Style::default().fg(theme().roles.tools),
            );
            let live = state.command_job.as_ref();
            let id = live.map(|job| &job.id).or_else(|| {
                state
                    .metadata
                    .as_ref()?
                    .detail
                    .as_ref()?
                    .command_job()
                    .map(|job| &job.id)
            });
            let muted = Style::new().fg(theme().text.muted);
            let mut badge = Vec::new();
            if state.is_background_command()
                && let Some(id) = id
            {
                badge.push(Span::styled(format!(" · background · {id}"), muted));
                if let Some(job) = live {
                    let ink = crate::jobs::job_ink(zevria_presentation::jobs::job_status_icon(
                        &job.status,
                    ));
                    badge.push(Span::styled(" · ", muted));
                    badge.push(Span::styled(job.status.to_string(), Style::new().fg(ink)));
                }
            }
            if let Some(last) = command_lines.last_mut() {
                last.spans.extend(badge.iter().cloned());
            }
            let mut label = command_lines.first().cloned().unwrap_or_default();
            if command_lines.len() > 1 {
                label.spans.extend(badge);
            }
            let header = FoldHeader {
                label,
                outcomes: vec![(status, None)],
                counted: false,
                edit_tail_width: 0,
            };
            if let Some(first) = command_lines.first_mut() {
                first.spans.insert(0, tool_prefix());
            }
            if let Some(last) = command_lines.last_mut() {
                last.spans.push(Span::raw(" "));
                last.spans.push(status_span(status));
            }
            lines.extend(command_lines);
            return Some(header);
        }
        let header = FoldHeader::single(
            format!(
                "{}({})",
                call.function.name,
                state
                    .arguments
                    .as_ref()
                    .map_or_else(|| "<invalid arguments>".into(), ToString::to_string)
            ),
            status,
        );
        lines.push(header.expanded());
        return Some(header);
    };
    Some(render_file_tool(
        file_tool_kind,
        call,
        state,
        lines,
        wrap_width,
    ))
}

fn render_native_list(
    call: &ToolCall,
    state: &ToolCallState,
    lines: &mut Vec<Line<'static>>,
) -> FoldHeader {
    let list = native_list(call, state);
    let status = list
        .as_ref()
        .map_or_else(|| native_header_status(call, state), |list| list.status);
    let header = FoldHeader::single(
        list.as_ref().map_or_else(
            || match call.function.name.as_str() {
                TASK_TOOL_NAME => "task · invalid list".to_string(),
                name => format!("{name} · <invalid arguments>"),
            },
            |list| list.label.clone(),
        ),
        status,
    );
    lines.push(header.expanded());
    if let Some(list) = list {
        if let Some(explanation) = list.explanation {
            push_plain_text(
                &explanation,
                Style::default()
                    .fg(theme().text.muted)
                    .add_modifier(Modifier::ITALIC),
                lines,
            );
        }
        let indent = if list.structured { "  " } else { "" };
        let muted = Style::default().fg(theme().text.muted);
        let checklist = call.function.name == TASK_TOOL_NAME;
        for row in list.rows {
            let checklist_style = match row.marker {
                ListMarker::Status(icon) if checklist => super::checklist_style(icon),
                _ => None,
            };
            let (marker, marker_style) = checklist_style.unwrap_or_else(|| {
                let ink = match row.marker {
                    ListMarker::Status(icon) => icon.color(),
                    ListMarker::Disagreement => theme().roles.tools,
                };
                (row.marker.glyph(), Style::new().fg(ink))
            });
            let text_style = checklist_style.map_or_else(
                || {
                    if row.muted {
                        muted
                    } else {
                        Style::new().fg(theme().text.primary)
                    }
                },
                |(_, style)| style,
            );
            let mut spans = vec![
                Span::styled(format!("{indent}{marker} "), marker_style),
                Span::styled(
                    if list.structured {
                        structured_label(&row.text, "<invalid id>")
                    } else {
                        row.text
                    },
                    text_style,
                ),
                Span::styled(row.annotation, muted),
            ];
            if let Some(trailing) = row.trailing {
                spans.push(Span::styled(" · ", muted));
                spans.push(Span::styled(
                    if list.structured {
                        structured_label(&trailing, "<empty title>")
                    } else {
                        trailing
                    },
                    text_style,
                ));
            }
            lines.push(Line::from(spans));
        }
    }
    render_tool_diagnostic(state, lines);
    header
}

fn structured_label(text: &str, fallback: &str) -> String {
    let text = sanitize_structured_list_field(text);
    compact_single_line(&text, MAX_RECONCILIATION_LABEL_GRAPHEMES)
        .unwrap_or_else(|| fallback.to_string())
}

fn render_submit_plan_call(
    call: &ToolCall,
    state: &ToolCallState,
    lines: &mut Vec<Line<'static>>,
) -> FoldHeader {
    let unsuccessful = tool_call_denied(state)
        || tool_call_failed(state)
        || state.status == ToolCallStatus::Interrupted;
    let header = FoldHeader::single(
        if state.status == ToolCallStatus::Executing {
            "submit_plan".into()
        } else {
            plan_tool_title(state).map_or_else(
                || "submit_plan".into(),
                |title| format!("submit_plan · {title}"),
            )
        },
        native_header_status(call, state),
    );
    lines.push(header.expanded());

    // Accepted Markdown is rendered once by the dedicated Plan artifact entry.
    // Rejections have no artifact, so keep their short result visible here.
    if unsuccessful {
        render_tool_diagnostic(state, lines);
    }
    header
}

fn plan_tool_title(state: &ToolCallState) -> Option<String> {
    state
        .metadata
        .as_ref()
        .and_then(|meta| meta.detail.as_ref())
        .and_then(zevria_foundation::ToolResultDetail::plan_draft)
        .map(|detail| detail.title.clone())
        .or_else(|| tool_argument(state, "title"))
        .or_else(|| {
            tool_argument(state, "markdown").and_then(|text| {
                zevria_workflow::derived_title(&text)
                    .ok()
                    .map(str::to_owned)
            })
        })
        .and_then(|title| compact_single_line(&title, MAX_SUBMIT_PLAN_TITLE_GRAPHEMES))
}

fn render_plan_draft_call(
    call: &ToolCall,
    state: &ToolCallState,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
) -> FoldHeader {
    let create = call.function.name == CREATE_PLAN_TOOL_NAME;
    let count = state
        .arguments
        .as_ref()
        .and_then(|args| args.get("edits"))
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let label = if create {
        format!(
            "create_plan · {}",
            plan_tool_title(state).unwrap_or_else(|| "<invalid arguments>".into())
        )
    } else {
        format!("update_plan · {count} edits")
    };
    let header = FoldHeader::single(label, native_header_status(call, state));
    lines.push(header.expanded());
    let failed = tool_call_denied(state)
        || tool_call_failed(state)
        || state.status == ToolCallStatus::Interrupted;
    if failed {
        render_tool_diagnostic(state, lines);
        return header;
    }
    let detail = state
        .metadata
        .as_ref()
        .and_then(|meta| meta.detail.as_ref())
        .and_then(zevria_foundation::ToolResultDetail::plan_draft);
    if create {
        if let Some(markdown) = tool_argument(state, "markdown") {
            let preview: String = markdown.chars().take(4096).collect();
            lines.extend(
                crate::markdown::markdown_lines(
                    &preview,
                    Style::default(),
                    usize::from(wrap_width),
                )
                .into_iter()
                .take(24),
            );
            if markdown.len() > preview.len() || markdown.lines().count() > 24 {
                lines.push(Line::styled(
                    "… draft preview truncated",
                    Style::default().fg(theme().text.muted),
                ));
            }
        }
    } else if let Some(change) = detail.and_then(|detail| detail.change.as_ref()) {
        let output = zevria_foundation::FileChangeOutput {
            path: "plan-draft.md".into(),
            change: change.clone(),
        };
        let summary = crate::diff_render::summarize_file_change(&output);
        lines.extend(crate::diff_render::render_file_change_summary(&summary));
        lines.extend(crate::diff_render::render_file_change_body(
            &output,
            wrap_width,
            crate::diff_render::DiffRenderPolicy::Bounded {
                max_rows: crate::diff_render::MAX_EDIT_RENDERED_DIFF_LINES,
            },
            crate::diff_render::DiffRowBackgrounds::Enabled,
        ));
    }
    if let Some(path) = detail.and_then(|detail| detail.projection.as_ref()) {
        lines.push(Line::styled(
            path.display().to_string(),
            Style::default().fg(theme().text.muted),
        ));
    }
    header
}

fn compact_single_line(text: &str, max_graphemes: usize) -> Option<String> {
    let text = if text.trim() == text
        && text.lines().count() == 1
        && !text.chars().any(char::is_control)
    {
        text.to_string()
    } else {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    if text.is_empty() {
        return None;
    }

    let mut graphemes = text.graphemes(true);
    let mut compact = graphemes.by_ref().take(max_graphemes).collect::<String>();
    if graphemes.next().is_some() {
        compact.push('…');
    }
    Some(compact)
}

fn command_from_arguments(state: &ToolCallState) -> Option<String> {
    tool_argument(state, "command").filter(|command| !command.trim().is_empty())
}

fn skill_name_from_arguments(state: &ToolCallState) -> Option<String> {
    tool_argument(state, "skill")
}

/// Only descriptor-less failures use this exception to launch-result hiding.
/// Use the display sidecar, never parse model-facing envelopes or arguments.
pub(super) fn render_tool_diagnostic(state: &ToolCallState, lines: &mut Vec<Line<'static>>) {
    if let Some(metadata) = &state.metadata
        && !metadata.outcome.is_success()
        && let Some(diagnostic) = &metadata.diagnostic
    {
        let text = zevria_content::readable::sanitize_readable(diagnostic);
        push_plain_text(
            &text,
            Style::default().fg(crate::presentation::native_tool_status(state)
                .icon()
                .color()),
            lines,
        );
    }
}

fn launch_failure_reason(state: &ToolCallState) -> Option<String> {
    state
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.diagnostic.as_deref())
        .and_then(|reason| {
            let safe = reason
                .chars()
                .map(|character| {
                    // Remove terminal controls and bidi controls, but retain
                    // joiners and variation selectors used in scripts/emoji.
                    if character.is_control()
                        || matches!(character, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    {
                        ' '
                    } else {
                        character
                    }
                })
                .collect::<String>();
            let single_line = safe.split_whitespace().collect::<Vec<_>>().join(" ");
            compact_single_line(&single_line, MAX_LAUNCH_DIAGNOSTIC_GRAPHEMES)
        })
}

/// Compact persisted presentation for an interactive question call. The
/// assistant arguments and correlated result are both transcript-backed, so
/// the same summary renders after resume without persisting the live modal.
fn render_question_call(
    call: &ToolCall,
    state: &ToolCallState,
    lines: &mut Vec<Line<'static>>,
) -> FoldHeader {
    let history = question_history(state);
    let header = FoldHeader::single(
        format!("question · {}", history.summary),
        native_header_status(call, state),
    );
    lines.push(header.expanded());
    let muted = Style::default().fg(theme().text.secondary);
    for (i, q) in history.entries.iter().enumerate() {
        push_plain_text(
            &format!("{}. {}", i + 1, q.header),
            Style::default().add_modifier(Modifier::BOLD),
            lines,
        );
        if q.question != q.header {
            push_plain_text(&q.question, Style::default(), lines);
        }
        for label in &q.options {
            push_plain_text(&format!("  · {label}"), muted, lines);
        }
        for (label, value, style) in [
            (
                "Answer",
                Some(q.answer.as_deref().unwrap_or("Unanswered")),
                Style::default(),
            ),
            ("Note", q.note.as_deref(), muted),
        ] {
            if let Some(value) = value {
                let prefix = format!("  {label}: ");
                for (row, line) in value.split('\n').enumerate() {
                    let indent = if row == 0 {
                        prefix.clone()
                    } else {
                        " ".repeat(prefix.len())
                    };
                    lines.push(Line::from(vec![
                        Span::styled(indent, muted),
                        Span::styled(line.to_owned(), style),
                    ]));
                }
            }
        }
    }
    if tool_call_denied(state) || tool_call_failed(state) {
        render_tool_diagnostic(state, lines);
    }
    header
}
