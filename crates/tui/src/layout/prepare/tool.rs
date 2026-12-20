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
    AcpToolPresentation, LaunchBatchNotice, ListMarker, PresentationBlock, PresentationBlockKind,
    PresentedTool, image_facts_label, image_read_summary, image_resized_label, launch_batch_notice,
    native_header_status, native_list, question_history, sanitize_structured_list_field,
    tool_argument, tool_call_denied, tool_call_failed,
};
use crate::status_icon::{StatusIcon, StatusIconColor};
use crate::theme::{chrome_colors, theme};

use super::files::{FileToolKind, render_file_tool};
use super::web::{render_web_activity, render_web_search};
use super::{FoldHeader, push_plain_text, status_span, tool_prefix, truncate_line_to_width};

const MAX_SUBMIT_PLAN_TITLE_GRAPHEMES: usize = 80;
const MAX_RECONCILIATION_LABEL_GRAPHEMES: usize = 96;
const MAX_LAUNCH_DIAGNOSTIC_GRAPHEMES: usize = 240;
const MULTILINE_COMMAND_MAX_UNFOLDED_LINES: usize = 5;
const MULTILINE_COMMAND_PREVIEW_LINES: usize = 4;
const MULTILINE_COMMAND_PREVIEW_LINE_MAX_ROWS: usize = 2;

/// True when a native command block has enough body lines to start in a compact
/// 4-line preview instead of dumping the full script inline.
pub(crate) fn is_long_command_block(block: &PresentationBlock) -> bool {
    let PresentationBlockKind::Tool(PresentedTool::Native { call, state }) = &block.kind else {
        return false;
    };
    if call.function.name != COMMAND_TOOL_NAME {
        return false;
    }
    let Some(command) = command_from_arguments(state) else {
        return false;
    };
    let display = zevria_presentation::shell::display(&command);
    multiline_command_body_count(&display.text) > MULTILINE_COMMAND_MAX_UNFOLDED_LINES
}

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
    command_expanded: bool,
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
            return Some(render_command_tool(
                &command,
                state,
                status,
                lines,
                wrap_width,
                command_expanded,
            ));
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

struct ParsedHeredoc<'a> {
    delimiter: &'a str,
    body: &'a [&'a str],
    closing: Option<&'a str>,
    trailing: &'a [&'a str],
}

fn command_raw_lines(text: &str) -> Vec<&str> {
    let trimmed = text.strip_suffix('\n').unwrap_or(text);
    trimmed
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

fn multiline_command_body_count(text: &str) -> usize {
    let raw = command_raw_lines(text);
    if raw.len() <= 1 {
        return 0;
    }
    if let Some(heredoc) = parse_heredoc(&raw) {
        heredoc.body.len() + heredoc.trailing.len()
    } else {
        raw.len().saturating_sub(1)
    }
}

fn render_command_tool(
    command: &str,
    state: &ToolCallState,
    status: StatusIcon,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
    command_expanded: bool,
) -> FoldHeader {
    let display = zevria_presentation::shell::display(command);
    let raw = command_raw_lines(&display.text);
    let muted = Style::new().fg(theme().text.muted);
    let badge = command_job_badge(state, muted);

    if raw.len() <= 1 {
        let mut header_line = crate::syntax::highlighted_code_lines(
            raw.first().copied().unwrap_or_default(),
            Some("bash"),
            Style::default().fg(theme().roles.tools),
        )
        .into_iter()
        .next()
        .unwrap_or_default();
        header_line.spans.extend(badge);
        let header = FoldHeader {
            label: header_line.clone(),
            outcomes: vec![(status, None)],
            counted: false,
            edit_tail_width: 0,
        };
        header_line.spans.push(Span::raw(" "));
        header_line.spans.push(status_span(status));
        push_command_header(header_line, wrap_width, lines);
        return header;
    }

    let heredoc = parse_heredoc(&raw);
    let mut header_line = crate::syntax::highlighted_code_lines(
        raw[0],
        Some("bash"),
        Style::default().fg(theme().roles.tools),
    )
    .into_iter()
    .next()
    .unwrap_or_default();
    let count_for_label = heredoc
        .as_ref()
        .map_or(raw.len(), |doc| doc.body.len().max(1));
    let line_word = if count_for_label == 1 {
        "line"
    } else {
        "lines"
    };
    header_line.spans.push(Span::styled(
        format!(" · {count_for_label} {line_word}"),
        muted,
    ));
    header_line.spans.extend(badge);
    let header = FoldHeader {
        label: header_line.clone(),
        outcomes: vec![(status, None)],
        counted: false,
        edit_tail_width: 0,
    };
    header_line.spans.push(Span::raw(" "));
    header_line.spans.push(status_span(status));
    push_command_header(header_line, wrap_width, lines);

    let body_fallback = Style::default().fg(theme().text.primary);
    let (content_body, closing_line, trailing_body) = if let Some(doc) = heredoc {
        let lang = detect_heredoc_language(raw[0], doc.delimiter);
        let body = if doc.body.is_empty() {
            Vec::new()
        } else {
            crate::syntax::highlighted_code_lines(
                &doc.body.join("\n"),
                lang.as_deref(),
                body_fallback,
            )
        };
        let trailing = if doc.trailing.is_empty() {
            Vec::new()
        } else {
            crate::syntax::highlighted_code_lines(
                &doc.trailing.join("\n"),
                Some("bash"),
                body_fallback,
            )
        };
        (body, doc.closing, trailing)
    } else {
        let mut all =
            crate::syntax::highlighted_code_lines(&raw.join("\n"), Some("bash"), body_fallback);
        let body = if all.len() > 1 {
            all.split_off(1)
        } else {
            Vec::new()
        };
        (body, None, Vec::new())
    };

    let total_body_lines = content_body.len() + trailing_body.len();
    let preview_truncated =
        !command_expanded && total_body_lines > MULTILINE_COMMAND_MAX_UNFOLDED_LINES;
    if preview_truncated {
        let mut shown = 0;
        for line in content_body
            .into_iter()
            .chain(trailing_body)
            .take(MULTILINE_COMMAND_PREVIEW_LINES)
        {
            push_command_body_line(
                line,
                wrap_width,
                Some(MULTILINE_COMMAND_PREVIEW_LINE_MAX_ROWS),
                lines,
            );
            shown += 1;
        }
        let hidden = total_body_lines.saturating_sub(shown);
        if hidden > 0 {
            let word = if hidden == 1 { "line" } else { "lines" };
            push_command_body_line(
                Line::from(Span::styled(format!("… {hidden} more {word}"), muted)),
                wrap_width,
                None,
                lines,
            );
        }
    } else {
        for line in content_body {
            push_command_body_line(line, wrap_width, None, lines);
        }
        if let Some(delim) = closing_line {
            push_command_body_line(
                Line::from(Span::styled(delim.to_owned(), muted)),
                wrap_width,
                None,
                lines,
            );
        }
        for line in trailing_body {
            push_command_body_line(line, wrap_width, None, lines);
        }
    }
    header
}

fn command_job_badge(state: &ToolCallState, muted: Style) -> Vec<Span<'static>> {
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
    let mut badge = Vec::new();
    if state.is_background_command()
        && let Some(id) = id
    {
        badge.push(Span::styled(format!(" · background · {id}"), muted));
        if let Some(job) = live {
            let ink = crate::jobs::job_ink(zevria_presentation::jobs::job_status_icon(&job.status));
            badge.push(Span::styled(" · ", muted));
            badge.push(Span::styled(job.status.to_string(), Style::new().fg(ink)));
        }
    }
    badge
}

/// Wrap a command title line so continuation rows hang under the command text
/// (col +2) rather than colliding with the leading `◆ ` marker.
fn push_command_header(mut line: Line<'static>, wrap_width: u16, lines: &mut Vec<Line<'static>>) {
    if wrap_width < 4 {
        line.spans.insert(0, tool_prefix());
        lines.push(line);
        return;
    }
    let wrapped = crate::text::wrap_lines(&[line], wrap_width - 2);
    for (index, mut row) in wrapped.into_iter().enumerate() {
        let prefix = if index == 0 {
            tool_prefix()
        } else {
            Span::raw("  ")
        };
        row.spans.insert(0, prefix);
        lines.push(row);
    }
}

/// Emit one multiline command body line inside the calm `  │ ` rail, keeping
/// every wrapped continuation row aligned inside the rail.
fn push_command_body_line(
    line: Line<'static>,
    wrap_width: u16,
    max_rows: Option<usize>,
    lines: &mut Vec<Line<'static>>,
) {
    let rail_style = Style::new().fg(chrome_colors().rule);
    if wrap_width < 4 {
        lines.push(line);
        return;
    }
    if wrap_width < 8 {
        let wrapped = crate::text::wrap_lines(&[line], wrap_width - 2);
        for mut row in wrapped {
            row.spans.insert(0, Span::raw("  "));
            lines.push(row);
        }
        return;
    }
    let body_width = wrap_width - 4;
    let mut wrapped = crate::text::wrap_lines(&[line], body_width);
    if wrapped.is_empty() {
        wrapped.push(Line::default());
    }
    let truncated = max_rows.is_some_and(|limit| wrapped.len() > limit);
    if let Some(limit) = max_rows
        && truncated
    {
        wrapped.truncate(limit);
        if let Some(last) = wrapped.last_mut() {
            let mut spans = truncate_line_to_width(last, usize::from(body_width).saturating_sub(1));
            spans.push(Span::styled("…", Style::new().fg(theme().text.muted)));
            *last = Line::from(spans);
        }
    }
    for mut row in wrapped {
        row.spans.insert(0, Span::styled("  │ ", rail_style));
        lines.push(row);
    }
}

fn parse_heredoc<'a>(raw: &'a [&'a str]) -> Option<ParsedHeredoc<'a>> {
    let first = raw.first().copied()?;
    let (delimiter, strip_tabs) = extract_heredoc_delimiter(first)?;
    let rest = &raw[1..];
    let closing_pos = rest.iter().position(|line| {
        let candidate = if strip_tabs {
            line.trim_start_matches('\t')
        } else {
            *line
        };
        candidate == delimiter
    });
    match closing_pos {
        Some(pos) => Some(ParsedHeredoc {
            delimiter,
            body: &rest[..pos],
            closing: Some(rest[pos]),
            trailing: &rest[pos + 1..],
        }),
        None => Some(ParsedHeredoc {
            delimiter,
            body: rest,
            closing: None,
            trailing: &[],
        }),
    }
}

fn extract_heredoc_delimiter(line: &str) -> Option<(&str, bool)> {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\\' => escaped = true,
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'<' if i + 1 < bytes.len() && bytes[i + 1] == b'<' => {
                // Skip `<<<` herestrings.
                if i + 2 < bytes.len() && bytes[i + 2] == b'<' {
                    i += 3;
                    continue;
                }
                let mut pos = i + 2;
                let strip_tabs = pos < bytes.len() && bytes[pos] == b'-';
                if strip_tabs {
                    pos += 1;
                }
                while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
                    pos += 1;
                }
                if pos >= bytes.len() {
                    return None;
                }
                let delim = match bytes[pos] {
                    b'\'' | b'"' => {
                        let quote = bytes[pos];
                        let start = pos + 1;
                        let end = line[start..].find(quote as char).map(|off| start + off)?;
                        &line[start..end]
                    }
                    b'\\' => {
                        let start = pos + 1;
                        let end = line[start..]
                            .find(|c: char| {
                                c.is_whitespace() || matches!(c, ';' | '|' | '&' | '>' | '<' | ')')
                            })
                            .map_or(line.len(), |off| start + off);
                        &line[start..end]
                    }
                    _ => {
                        let start = pos;
                        let end = line[start..]
                            .find(|c: char| {
                                c.is_whitespace()
                                    || matches!(c, ';' | '|' | '&' | '>' | '<' | ')' | '#')
                            })
                            .map_or(line.len(), |off| start + off);
                        &line[start..end]
                    }
                };
                if !delim.is_empty() {
                    return Some((delim, strip_tabs));
                }
                return None;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn detect_heredoc_language(first_line: &str, delimiter: &str) -> Option<String> {
    let head = first_line.split("<<").next().unwrap_or(first_line);
    // 1. Check interpreter tokens before `<<`.
    for raw_token in head.split_whitespace() {
        let token = raw_token.trim_matches(|c| matches!(c, '\'' | '"' | ';' | '(' | ')'));
        if token.is_empty() || token.starts_with('-') || token.contains('=') {
            continue;
        }
        let prog = token
            .rsplit('/')
            .next()
            .unwrap_or(token)
            .to_ascii_lowercase();
        let lang = match prog.as_str() {
            "python" | "python2" | "python3" | "pypy" | "pypy3" => Some("py"),
            p if p.starts_with("python3.") || p.starts_with("python2.") => Some("py"),
            "node" | "nodejs" | "bun" | "deno" => Some("js"),
            "ruby" => Some("rb"),
            "perl" => Some("pl"),
            "php" => Some("php"),
            "lua" | "luajit" => Some("lua"),
            "bash" | "sh" | "zsh" | "dash" | "ksh" => Some("bash"),
            "sqlite3" | "psql" | "mysql" | "mariadb" | "duckdb" => Some("sql"),
            "rscript" => Some("r"),
            _ => None,
        };
        if let Some(lang) = lang {
            return Some(lang.to_owned());
        }
    }
    // 2. Check target path extensions (e.g. `cat <<'EOF' > script.py` or `tee foo.rs`).
    let mut expect_path = false;
    for raw_token in first_line.split_whitespace() {
        let token = raw_token.trim_matches(|c| matches!(c, '\'' | '"' | ';' | ')'));
        if matches!(token, ">" | ">>" | "1>" | "1>>" | "tee") {
            expect_path = true;
            continue;
        }
        let candidate = if expect_path {
            expect_path = false;
            Some(token)
        } else {
            token
                .strip_prefix(">>")
                .or_else(|| token.strip_prefix('>'))
                .filter(|s| !s.is_empty())
        };
        if let Some(path) = candidate
            && let Some(ext) = std::path::Path::new(path)
                .extension()
                .and_then(|ext| ext.to_str())
            && crate::syntax::grammar_for_token(ext).is_some()
        {
            return Some(ext.to_owned());
        }
    }
    // 3. Fall back to delimiter hint (`PY`, `SQL`, `JSON`, etc.).
    let delim_lower = delimiter.to_ascii_lowercase();
    let from_delim = match delim_lower.as_str() {
        "py" | "python" => Some("py"),
        "js" | "mjs" | "cjs" | "javascript" => Some("js"),
        "ts" | "typescript" => Some("ts"),
        "sh" | "bash" | "zsh" => Some("bash"),
        "sql" => Some("sql"),
        "rb" | "ruby" => Some("rb"),
        "rs" | "rust" => Some("rs"),
        "c" => Some("c"),
        "cpp" | "cxx" | "cc" => Some("cpp"),
        "go" => Some("go"),
        "json" => Some("json"),
        "yaml" | "yml" => Some("yaml"),
        "toml" => Some("toml"),
        "html" | "xml" => Some("html"),
        "md" | "markdown" => Some("md"),
        "css" => Some("css"),
        "pl" | "perl" => Some("pl"),
        "php" => Some("php"),
        "lua" => Some("lua"),
        _ => None,
    };
    from_delim.map(str::to_owned)
}
