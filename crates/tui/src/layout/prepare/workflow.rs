//! Plan, checklist, worker, and background-job transcript summaries.
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use zevria_workflow::{AgentRunStatus, EnsembleWorkflow, PlanArtifact, PlanHandoff};

use crate::app::{EnsembleHistory, EntryFolds, NativeTitle};
use crate::fold::FoldMode;
use crate::presentation::{PresentedChecklist, PresentedPlan, PresentedPlanContent};
use crate::status_icon::{StatusIcon, StatusIconColor};
use crate::text::display_width;
use crate::theme::theme;
use crate::viewport::RowRange;

use super::roles::{append_native_header, role_header};
use super::{
    ensure_content_line, fold_body_rows, push_plain_text, truncate_line_to_width, wrapped_height,
};

pub(crate) fn render_plan_artifact(
    artifact: &PlanArtifact,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
    folded: FoldMode,
) -> RowRange {
    render_plan_block(
        &format!("Plan artifact · revision {}", artifact.version.revision),
        None,
        &format!("{} · {}", artifact.title, artifact.version),
        &artifact.markdown,
        lines,
        wrap_width,
        folded,
    )
}

pub(crate) fn render_plan_handoff(
    handoff: &PlanHandoff,
    header: Option<NativeTitle>,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
    folded: FoldMode,
) -> RowRange {
    render_plan_block(
        "Approved Plan handoff",
        header,
        &format!(
            "{} · source {}",
            handoff.artifact.version, handoff.source_session_id
        ),
        &handoff.artifact.markdown,
        lines,
        wrap_width,
        folded,
    )
}

pub(crate) fn render_job_notice(
    notice: &zevria_presentation::jobs::NoticeProjection,
    header: Option<NativeTitle>,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
    folded: FoldMode,
) -> RowRange {
    use zevria_presentation::jobs::{JobSummary, NoticeJobRow, RESUMED};
    let (finished, running) = notice.rows();
    let summary = JobSummary::new(&finished);
    let mut title = role_header("Background jobs finished", theme().roles.system);
    append_native_header(&mut title, header, wrap_width);
    lines.push(title);
    let start = lines.len();
    let muted = Style::new().fg(theme().text.muted);
    if finished.len() > 1 {
        lines.push(Line::styled(
            summary.title(),
            Style::new().fg(theme().text.secondary),
        ));
    }
    if notice.kind() == zevria_foundation::CommandJobNoticeKind::Continuation {
        lines.push(Line::styled(RESUMED, muted));
    }
    let job_line = |row: &NoticeJobRow, at_notice: bool| {
        let (icon, status) = if at_notice || row.icon == StatusIcon::Running {
            (StatusIcon::Pending, "was running")
        } else {
            (row.icon, row.status.as_str())
        };
        let duration = row
            .recorded_duration
            .as_ref()
            .map(|d| format!(" · {d}"))
            .unwrap_or_default();
        let delivery = row
            .delivery_label()
            .map(|s| format!(" · {s}"))
            .unwrap_or_default();
        Line::from(vec![
            Span::styled(
                format!("{} {status}", icon.glyph(0)),
                Style::new().fg(crate::jobs::job_ink(icon)),
            ),
            Span::styled(
                format!("{duration} · {}{delivery}", row.command.text),
                muted,
            ),
        ])
    };
    // Keep the first failure in the folded preview; copy always uses the original notice.
    if let Some(index) = summary.first_failure {
        lines.push(job_line(&finished[index], false));
    }
    for (i, row) in finished.iter().enumerate() {
        if Some(i) != summary.first_failure {
            lines.push(job_line(row, false));
        }
    }
    if !running.is_empty() {
        lines.push(Line::styled(
            "Also running at the time:",
            Style::new().fg(theme().text.secondary),
        ));
        lines.extend(running.iter().map(|row| job_line(row, true)));
    }
    fold_body_rows(lines, start, wrap_width, None, None, None, folded);
    RowRange::new(
        wrapped_height(&lines[..start], wrap_width),
        wrapped_height(lines, wrap_width),
    )
}

pub(crate) fn render_ensemble(
    ensemble: &EnsembleHistory,
    title: Option<NativeTitle>,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
    entry_folds: &EntryFolds<'_>,
    message_folded: FoldMode,
) -> Vec<RowRange> {
    let entry_start = lines.len();
    let workflow_color = match ensemble.workflow {
        EnsembleWorkflow::Plan => theme().workflow.plan,
        EnsembleWorkflow::Review => theme().workflow.review,
    };
    let mut header = role_header(&ensemble.workflow.to_string(), workflow_color);
    append_native_header(&mut header, title, wrap_width);
    lines.push(header);
    let mut ranges = Vec::with_capacity(ensemble.workers.len().saturating_add(1));
    let prompt_start = lines.len();
    push_plain_text(
        &ensemble.prompt.display_projection(),
        Style::default(),
        lines,
    );
    ensure_content_line(lines, prompt_start);
    fold_body_rows(
        lines,
        prompt_start,
        wrap_width,
        None,
        None,
        None,
        entry_folds.item_mode(0),
    );
    ranges.push((prompt_start, lines.len()));
    if ensemble.workflow == EnsembleWorkflow::Plan {
        let confirmed = ensemble
            .workers
            .iter()
            .filter(|worker| {
                matches!(
                    worker.status,
                    AgentRunStatus::Confirmed | AgentRunStatus::Completed
                )
            })
            .count();
        let abandoned = ensemble
            .workers
            .iter()
            .filter(|worker| worker.status == AgentRunStatus::Abandoned)
            .count();
        let participating = ensemble.workers.len() - abandoned;
        let mut confirmation_count = if participating == 0 {
            format!("Ensemble cancelled · no participating workers · {abandoned} abandoned")
        } else if abandoned == 0 {
            format!(
                "{confirmed}/{participating} workers confirmed · synthesis waits for every exact revision"
            )
        } else {
            format!(
                "{confirmed}/{participating} workers confirmed · {abandoned} abandoned · synthesis waits for every participating revision"
            )
        };
        if let Some(worker) = ensemble
            .workers
            .iter()
            .find(|worker| ensemble.baseline.as_ref() == Some(&worker.descriptor.id))
        {
            confirmation_count.push_str(&format!(" · baseline: {}", worker.descriptor.label));
        }
        lines.push(Line::raw(confirmation_count));
    }
    for (index, worker) in ensemble.workers.iter().enumerate() {
        let row_start = lines.len();
        let descriptor = &worker.descriptor;
        let status = worker.status;
        let icon = StatusIcon::agent(status);
        let color = icon.color();
        lines.push(Line::from(vec![
            Span::styled(
                format!("{} {}", icon.glyph(0), descriptor.label),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    " · {} · {}{}",
                    descriptor.safe_mode,
                    status,
                    if ensemble.baseline.as_ref() == Some(&descriptor.id) {
                        " · baseline"
                    } else {
                        ""
                    }
                ),
                Style::default().fg(theme().text.muted),
            ),
        ]));
        if let Some(failure) = &worker.failure {
            lines.push(Line::styled(
                format!("    {failure}"),
                Style::default().fg(color),
            ));
        }
        fold_body_rows(
            lines,
            row_start,
            wrap_width,
            None,
            None,
            None,
            entry_folds.item_mode(index + 1),
        );
        ranges.push((row_start, lines.len()));
    }
    if message_folded.is_folded() {
        fold_body_rows(
            lines,
            prompt_start,
            wrap_width,
            None,
            Some(ranges.len()),
            None,
            message_folded,
        );
        let rows = RowRange::from_start_len(
            wrapped_height(&lines[entry_start..prompt_start], wrap_width),
            wrapped_height(&lines[prompt_start..], wrap_width),
        );
        return vec![rows; ranges.len()];
    }
    // Measure each intervening segment and item once, rather than repeatedly
    // cloning and wrapping a growing prefix for every worker.
    let mut previous_end = entry_start;
    let mut offset = 0_usize;
    ranges
        .into_iter()
        .map(|(start, end)| {
            offset = offset.saturating_add(wrapped_height(&lines[previous_end..start], wrap_width));
            let rows =
                RowRange::from_start_len(offset, wrapped_height(&lines[start..end], wrap_width));
            offset = rows.end();
            previous_end = end;
            rows
        })
        .collect()
}

pub(super) fn render_presented_plan(
    plan: &PresentedPlan,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
) {
    match &plan.content {
        PresentedPlanContent::Checklist(checklist) => render_checklist(checklist, lines),
        PresentedPlanContent::Markdown(markdown) => {
            lines.push(Line::styled(
                "plan",
                Style::default()
                    .fg(theme().text.muted)
                    .add_modifier(Modifier::BOLD),
            ));
            lines.extend(crate::markdown::markdown_lines(
                markdown,
                Style::default(),
                usize::from(wrap_width),
            ));
        }
    }
}

fn render_checklist(checklist: &PresentedChecklist, lines: &mut Vec<Line<'static>>) {
    lines.push(Line::from(vec![
        Span::styled(
            checklist.label.clone(),
            Style::default().fg(theme().roles.tools),
        ),
        Span::styled(
            format!(
                " · {}/{} completed",
                checklist.completed_count(),
                checklist.items.len()
            ),
            Style::default().fg(theme().text.muted),
        ),
    ]));
    for item in &checklist.items {
        let icon = item.status.icon();
        let status_style = super::checklist_style(icon);
        let (glyph, marker_style) =
            status_style.unwrap_or_else(|| (icon.glyph(0), Style::new().fg(icon.color())));
        let text_style = status_style.map_or_else(Style::new, |(_, style)| style);
        let priority = item
            .priority
            .as_ref()
            .map(|priority| format!(" · {priority}"))
            .unwrap_or_default();
        lines.push(Line::from(vec![
            Span::styled(format!("  {glyph} "), marker_style),
            Span::styled(item.text.clone(), text_style),
            Span::styled(priority, Style::default().fg(theme().text.muted)),
        ]));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_plan_block(
    label: &str,
    title: Option<NativeTitle>,
    metadata: &str,
    markdown: &str,
    lines: &mut Vec<Line<'static>>,
    wrap_width: u16,
    folded: FoldMode,
) -> RowRange {
    let start = lines.len();
    let mut header = role_header(label, theme().workflow.plan);
    append_native_header(&mut header, title, wrap_width);
    lines.push(header);
    let content_start = lines.len();
    if !metadata.is_empty() {
        lines.push(Line::styled(
            metadata.to_string(),
            Style::default().fg(theme().text.muted),
        ));
    }
    lines.extend(crate::markdown::markdown_lines(
        markdown,
        Style::default(),
        usize::from(wrap_width),
    ));
    fold_body_rows(lines, content_start, wrap_width, None, None, None, folded);
    RowRange::from_start_len(0, wrapped_height(&lines[start..], wrap_width))
}

pub(in crate::layout) fn render_implementation_prompt_block(
    title: &str,
    header: Option<NativeTitle>,
    prompt: &str,
    lines: &mut Vec<Line<'static>>,
    width: u16,
    mode: FoldMode,
) -> RowRange {
    let start = lines.len();
    let mut label = role_header(title, theme().workflow.plan);
    append_native_header(&mut label, header, width);
    lines.push(label);
    let body = crate::markdown::markdown_lines(prompt, Style::default(), usize::from(width));
    if mode.is_folded() {
        let extra = wrapped_height(&body, width).saturating_sub(1);
        let width = usize::from(width);
        let muted = Style::default().fg(theme().text.muted);
        let suffix = if extra > 0 {
            format!(" · {extra} more rows")
        } else {
            String::new()
        };
        let suffix = if width > 2 + display_width(&suffix) {
            suffix
        } else {
            String::new()
        };
        let prefix = if width <= 1 { "▸" } else { "▸ " };
        let preview = Line::raw(crate::fold::preview_line(prompt));
        let mut spans = vec![Span::styled(prefix, muted)];
        spans.extend(truncate_line_to_width(
            &preview,
            width.saturating_sub(display_width(prefix) + display_width(&suffix)),
        ));
        if !suffix.is_empty() {
            spans.push(Span::styled(suffix, muted));
        }
        lines.push(Line::from(spans));
    } else {
        lines.extend(body);
    }
    RowRange::from_start_len(0, wrapped_height(&lines[start..], width))
}
