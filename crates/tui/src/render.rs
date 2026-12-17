//! Frame composition over independently rendered surfaces.
mod composer;
mod plan;
use composer::render_composer_surface;
use plan::render_plan_surface;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};
use unicode_segmentation::UnicodeSegmentation as _;
use zevria_foundation::SessionMode;

use crate::app::{App, ComposerChrome, ConversationTail, PlanChoice, RetryCountdown};
use crate::chrome::{
    CHROME_PAD_LEFT, PROMPT_PREFIX, PROMPT_PREFIX_WIDTH, PromptInfo, ScreenRows, paint_accent,
    paint_rounded_prompt, paint_rule, paint_selection, paint_surface, selection_style,
    style_selected_line,
};
use crate::composer::ComposerLayout;
use crate::frame_layout::{FrameLayout, LowerSurface};
use crate::layout::prepare::{
    message_separator_line, presentation_role, push_plain_text, wrapped_height,
};
use crate::pane_header::render_pane_header;
use crate::presentation::{PresentationRole, TranscriptAppearance};
use crate::status::render_status_bar;
use crate::status_icon::{StatusIcon, StatusIconColor};
use crate::text::{format_elapsed, truncate_display_width};
use crate::theme::theme;
use crate::viewport::{RowRange, render_scrollbar, rows_to_u16};
use zevria_workflow::EnsembleWorkflow;

const MAX_INPUT_ROWS: usize = 6;

impl App {
    /// Draw the conversation pane and input from derived presentation state.
    pub fn render(&mut self, frame: &mut Frame) {
        let cursor = self.surface().cursor;
        let _ = self.render_surface(frame, false, cursor);
    }

    pub(crate) fn render_surface(
        &mut self,
        frame: &mut Frame,
        workspace_header_required: bool,
        cursor_owned: bool,
    ) -> FrameLayout {
        self.render_surface_with_model_change(frame, workspace_header_required, cursor_owned, None)
    }

    pub(crate) fn render_surface_with_model_change(
        &mut self,
        frame: &mut Frame,
        workspace_header_required: bool,
        cursor_owned: bool,
        pending_model: Option<String>,
    ) -> FrameLayout {
        let surface = self.surface();
        let context = self.key_context(surface);
        let eligibility = self.hint_eligibility();
        let quote_strip = self.quote_strip();
        let mut parts = self.render_parts();
        let frame_area = frame.area();
        paint_surface(
            frame.buffer_mut(),
            frame_area,
            Style::new()
                .fg(theme().text.primary)
                .bg(theme().surfaces.canvas),
        );
        let inspect = matches!(parts.chrome, ComposerChrome::Inspect);
        let plan_approval = parts.plan_dialog.is_some();
        let composer_layout = if inspect || plan_approval {
            None
        } else {
            let prompt_width = FrameLayout::padded_width(frame_area);
            let composer_width = FrameLayout::composer_text_width(prompt_width).max(1);
            parts.view.set_composer_width(composer_width);
            Some(ComposerLayout::new(
                parts.input,
                parts.input_cursor,
                composer_width,
            ))
        };
        let lower = if inspect {
            LowerSurface::None
        } else if plan_approval {
            LowerSurface::Plan {
                requested_height: if parts
                    .plan_dialog
                    .is_some_and(|dialog| dialog.state.recovering() && dialog.unsubmitted_draft)
                {
                    5
                } else {
                    4
                },
            }
        } else {
            let requested_height = composer_layout
                .as_ref()
                .map_or(1, |layout| layout.rows().len().min(MAX_INPUT_ROWS))
                .saturating_add(2);
            LowerSurface::Composer {
                requested_height: rows_to_u16(requested_height),
            }
        };
        let header_required = workspace_header_required || parts.pane_header.is_some();
        let mut layout = FrameLayout::compute(frame_area, inspect, lower, header_required);
        if layout.header_enabled {
            if let Some(header) = &parts.pane_header {
                render_pane_header(frame.buffer_mut(), layout.header, header);
            }
            paint_rule(
                frame.buffer_mut(),
                layout.header_rule,
                Style::new()
                    .fg(theme().surfaces.border)
                    .bg(theme().surfaces.canvas),
            );
        }
        let model_status = pending_model.map(|next| match &parts.status.profile {
            Some(profile) => format!("Current: {profile} · {next} [Alt+M]"),
            None => format!("{next} [Alt+M]"),
        });
        for label in [
            quote_strip.filter(|_| !inspect && !plan_approval),
            model_status,
        ]
        .into_iter()
        .flatten()
        {
            let content = layout.conversation_content;
            if content.height <= 1 {
                break;
            }
            let lines = Paragraph::new(label)
                .style(Style::new().fg(theme().text.secondary))
                .wrap(Wrap { trim: true });
            let height = rows_to_u16(lines.line_count(content.width.max(1)))
                .min(content.height - 1)
                .min(2);
            frame.render_widget(
                lines,
                Rect {
                    height,
                    y: content.bottom() - height,
                    ..content
                },
            );
            for area in [
                &mut layout.conversation,
                &mut layout.conversation_content,
                &mut layout.conversation_scrollbar,
                &mut layout.selection_band,
            ] {
                area.height = area.height.saturating_sub(height);
            }
        }
        let banner_width = layout.conversation_content.width;
        let max_height = layout.conversation_content.height.saturating_sub(1);
        if banner_width > 0 && max_height > 0 {
            let mut lines = Vec::new();
            // Errors are actionable; never let a wrapped excerpt push them out.
            if let Some(error) = parts.side_error {
                let style = Style::new().fg(theme().feedback.error);
                for line in error.lines().filter(|line| !line.is_empty()).take(3) {
                    lines.push(Line::styled(line.to_owned(), style));
                }
            }
            if let Some(excerpt) = parts.side_excerpt {
                let preview = excerpt.lines().take(2).collect::<Vec<_>>().join(" ");
                lines.push(Line::styled(
                    format!("↳ Selected excerpt: {preview}"),
                    Style::new().fg(theme().text.muted),
                ));
            }
            if !lines.is_empty() {
                let height = rows_to_u16(wrapped_height(&lines, banner_width))
                    .min(3)
                    .min(max_height);
                frame.render_widget(
                    Paragraph::new(lines).wrap(Wrap { trim: false }),
                    Rect {
                        height,
                        ..layout.conversation_content
                    },
                );
                for area in [
                    &mut layout.conversation,
                    &mut layout.conversation_content,
                    &mut layout.conversation_scrollbar,
                    &mut layout.selection_band,
                ] {
                    let offset = height.min(area.height);
                    area.y += offset;
                    area.height -= offset;
                }
            }
        }

        if layout.status.height > 0 {
            render_status_bar(frame, layout.status, &parts.status);
        }

        let wrap_width = layout.conversation_content.width.max(1);
        {
            let cache = parts.view.conversation_cache_mut();
            cache.set_appearance(parts.appearance);
            cache.observe_header_timings(parts.conversation, parts.observed_at);
            cache.refresh_with_revisions(
                parts.history,
                Some(parts.conversation),
                parts.selected.filter(|_| parts.text_selection.is_none()),
                wrap_width,
                parts.diagnostics_visible,
                parts.folds,
            );
            cache.refresh_pending_prompt(parts.pending_prompt, wrap_width);
            let streaming = match parts.tail {
                ConversationTail::Streaming { message, .. } => Some(message),
                ConversationTail::None
                | ConversationTail::Compacting { .. }
                | ConversationTail::Waiting { .. }
                | ConversationTail::Retrying { .. } => None,
            };
            cache.refresh_streaming_at(
                streaming,
                parts.stream_snapshot,
                parts
                    .assistant_header
                    .filter(|_| streaming.is_some() || parts.pending_header),
                wrap_width,
                parts.stream_folds,
            );
        }

        // Message content stays cached; timing and its boundary are layout-owned.
        let preview_height = parts
            .view
            .conversation_cache()
            .pending_prompt()
            .map_or(0, |(_, height)| height);
        let streaming_height = parts
            .view
            .conversation_cache()
            .streaming()
            .map_or(0, |(_, height)| height);
        let mut status_lines = operation_status_lines(
            &parts.tail,
            parts.pending_prompt.is_some(),
            parts.mcp_loading,
        );
        if let Some((message, warning)) = &parts.network_status {
            status_lines.push(Line::from(Span::styled(
                message.clone(),
                Style::default().fg(if *warning {
                    theme().feedback.warning
                } else {
                    theme().text.muted
                }),
            )));
        }
        status_lines.extend(queue_status_lines(&parts.queue, usize::from(wrap_width)));
        let status_height = wrapped_height(&status_lines, wrap_width);
        // Committed entries already own a trailing gap. A render-only message
        // needs a blank row before the roleless status block.
        let chat_height = preview_height.saturating_add(streaming_height);
        let status_gap = usize::from(chat_height > 0 && status_height > 0);
        let tail_height = chat_height
            .saturating_add(status_gap)
            .saturating_add(status_height);
        let tail_is_chat = chat_height > 0;
        let viewport_height = usize::from(layout.conversation_content.height);

        let cache = parts.view.conversation_cache();
        let selection_range = parts.selected.and_then(|active| {
            let entry = cache.entries().get(active.selection.history_index)?;
            let representative = match entry.span {
                Some(crate::fold::SpanRole::Hidden { start }) => &cache.entries()[start],
                _ => entry,
            };
            if let Some(text) = parts.text_selection
                && let Some((lines, start)) =
                    representative.text_body(active.selection.content_index)
            {
                let line = text.cursor.line.min(lines.len() - 1);
                let delta = wrapped_height(&lines[..line], wrap_width);
                let display = lines[line].to_string();
                let gutter = crate::app::text_select::gutter(&lines[line]);
                let cursor = display[gutter..]
                    .grapheme_indices(true)
                    .nth(text.cursor.grapheme)
                    .map_or(display.len(), |(offset, _)| gutter + offset);
                let subrow = ComposerLayout::new(&display, cursor, wrap_width)
                    .caret()
                    .row;
                return Some(RowRange::from_start_len(start + delta + subrow, 1));
            }
            representative
                .selection
                .map(|range| range.shifted(representative.offset()))
        });
        let entries_total = cache.total_height();
        let preview_range = RowRange::from_start_len(entries_total, preview_height);
        let streaming_range = RowRange::from_start_len(preview_range.end(), streaming_height);
        let status_range = RowRange::from_start_len(
            streaming_range.end().saturating_add(status_gap),
            status_height,
        );
        let total = status_range.end();
        parts.view.refresh_current_turn_positions(
            parts.conversation,
            parts.diagnostics_visible,
            layout.conversation_content,
        );
        parts.view.reconcile_conversation_viewport(
            total,
            viewport_height,
            selection_range.filter(|_| parts.selection_reveal || parts.text_selection.is_some()),
            parts.selected.is_some(),
        );

        parts
            .view
            .record_rendered_selection_window(layout.conversation_content);
        let viewport = parts.view.conversation_viewport().clone();
        let window = viewport.visible_range();
        let scroll = viewport.top();
        let mut visible = Vec::new();
        let mut accent_ranges = Vec::new();
        let mut surface_ranges = Vec::new();
        let mut window_start = None;
        let mut painted_commit = None;
        let cache = parts.view.conversation_cache();
        for (index, entry) in cache
            .entries()
            .iter()
            .enumerate()
            .skip(cache.entry_at_row(window.start()))
        {
            let offset = entry.offset();
            if offset >= window.end() {
                break;
            }
            let entry_range = RowRange::from_start_len(offset, entry.height);
            let separator = usize::from(entry.height > 0);
            let end = offset.saturating_add(entry.extent());
            if RowRange::new(offset, end).intersects(window) {
                let text = parts
                    .selected
                    .filter(|active| active.selection.history_index == index)
                    .and_then(|active| {
                        parts
                            .text_selection
                            .map(|text| (active.selection.content_index, text))
                    });
                if text.is_some() {
                    entry.append_visible_lines_with_text(
                        offset,
                        window,
                        &mut window_start,
                        &mut visible,
                        text,
                    );
                } else {
                    entry.append_visible_lines(offset, window, &mut window_start, &mut visible);
                }
                if let Some((prompt_index, probe)) = parts.accepted_prompt_paint
                    && prompt_index == index
                    && entry_range.intersects(window)
                {
                    painted_commit = Some(probe);
                }
                if separator > 0 && (window.start()..window.end()).contains(&entry_range.end()) {
                    window_start.get_or_insert(entry_range.end());
                    visible.push(
                        if parts.appearance == TranscriptAppearance::Native
                            && history_has_visible_chat_group(
                                &parts.history[index],
                                parts.diagnostics_visible,
                            )
                            && cache.entries()[index + 1..]
                                .iter()
                                .position(|entry| entry.height > 0)
                                .map_or(tail_height > 0 && tail_is_chat, |next| {
                                    history_has_visible_chat_group(
                                        &parts.history[index + 1 + next],
                                        parts.diagnostics_visible,
                                    )
                                })
                        {
                            message_separator_line(wrap_width)
                        } else {
                            Line::default()
                        },
                    );
                }
                for decoration in &entry.decorations {
                    if decoration.role == Some(PresentationRole::User) || decoration.card {
                        surface_ranges.push(decoration.rows.shifted(offset));
                    }
                }
                if parts.appearance == TranscriptAppearance::Acp && !entry.decorations.is_empty() {
                    for decoration in &entry.decorations {
                        let range = decoration.rows.shifted(offset);
                        if let Some(role) = decoration.role {
                            accent_ranges.push((range, presentation_role(role).1));
                        }
                    }
                } else if entry.height > 0 {
                    let color = parts
                        .history
                        .get(index)
                        .map_or(theme().text.muted, |history| {
                            history_accent(history, parts.diagnostics_visible)
                        });
                    accent_ranges.push((entry_range, color));
                }
            }
        }
        if RowRange::from_start_len(entries_total, tail_height).intersects(window) {
            window_start.get_or_insert(entries_total);
            if let Some((lines, _)) = parts.view.conversation_cache().pending_prompt() {
                visible.extend(lines.iter().cloned());
                surface_ranges.push(preview_range);
                accent_ranges.push((preview_range, theme().roles.you));
            }
            if let Some((lines, _)) = parts.view.conversation_cache().streaming() {
                visible.extend(lines.iter().cloned());
            }
            if status_gap > 0 {
                visible.push(Line::default());
            }
            visible.extend(status_lines);
            accent_ranges.push((streaming_range, theme().roles.assistant));
        }
        let window_scroll = scroll.saturating_sub(window_start.unwrap_or(scroll));
        for range in surface_ranges {
            if let Some(rows) = project_rows(range, window, layout.conversation_content) {
                paint_surface(
                    frame.buffer_mut(),
                    Rect::new(
                        layout.conversation_content.x,
                        rows.start,
                        layout.conversation_content.width,
                        rows.end.saturating_sub(rows.start),
                    ),
                    Style::default().bg(theme().surfaces.panel),
                );
            }
        }
        frame.render_widget(
            Paragraph::new(visible)
                .wrap(Wrap { trim: false })
                .scroll((rows_to_u16(window_scroll), 0)),
            layout.conversation_content,
        );
        if layout.conversation_content.width > 0 && viewport_height > 0 {
            if let Some(probe) = painted_commit {
                probe.mark_painted();
            }
            if preview_range.intersects(window)
                && let Some(probe) = parts.pending_prompt.and_then(|p| p.paint_probe())
            {
                probe.mark_painted();
            }
        }
        for (range, color) in accent_ranges {
            if let Some(rows) = project_rows(range, window, layout.conversation) {
                paint_accent(
                    frame.buffer_mut(),
                    layout.conversation.x,
                    rows,
                    Style::default().fg(color),
                );
            }
        }
        if parts.text_selection.is_none()
            && let Some(selection) = selection_range
            && let Some(rows) = project_rows(selection, window, layout.conversation)
        {
            paint_selection(
                frame.buffer_mut(),
                layout.selection_band,
                rows,
                selection_style(),
            );
        }
        render_scrollbar(frame, layout.conversation_scrollbar, &viewport);

        if let Some(dialog) = parts.plan_dialog {
            render_plan_surface(frame, &layout, &mut parts, dialog);
        } else if !inspect {
            let composer_layout = composer_layout
                .as_ref()
                .expect("ordinary interactive panes have a composer layout");
            render_composer_surface(frame, &layout, &mut parts, composer_layout, cursor_owned);
        }

        if layout.hints.height > 0 {
            let hints =
                crate::hints::hint_line(context, &eligibility, usize::from(layout.hints.width));
            frame.render_widget(Paragraph::new(hints), layout.hints);
        }

        if parts.command_menu_active
            && let Some(completion) = &parts.completion
        {
            crate::completion::render_menu(
                frame,
                crate::completion::MenuGeometry {
                    prompt: layout.prompt,
                    modal_body: layout.modal_body,
                },
                parts.menu,
                completion,
                parts.view.completion_viewport_mut(),
                &eligibility,
            );
        }

        self.render_help(frame, layout.modal_body);
        layout
    }
}

/// Queue rows are render-only, outside cached history and selection geometry.
pub(crate) fn queue_status_lines(
    queue: &crate::app::QueueView,
    width: usize,
) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let muted = Style::default().fg(theme().text.muted);
    let mut lines = Vec::new();
    if let Some(reason) = queue.paused {
        lines.push(Line::from(Span::styled(
            truncate_display_width(&format!("Queue paused · {}", reason.label()), width),
            Style::default().fg(theme().feedback.warning),
        )));
    }
    for row in &queue.rows {
        let (mode, color) = match row.mode {
            SessionMode::Build => ("Build", theme().workflow.build),
            SessionMode::Plan => ("Plan", theme().workflow.plan),
        };
        let icon = StatusIcon::Pending.glyph(0);
        let prefix = format!("{icon} {mode} · ");
        let text = truncate_display_width(&format!("{prefix}{}", row.preview), width);
        if let Some(rest) = text.strip_prefix(&format!("{icon} ")) {
            // Preserve mode styling even when a narrow pane truncates the label.
            let mode_end = rest
                .char_indices()
                .nth(mode.len())
                .map_or(rest.len(), |(i, _)| i);
            lines.push(Line::from(vec![
                Span::styled(format!("{icon} "), muted),
                Span::styled(rest[..mode_end].to_owned(), Style::default().fg(color)),
                Span::styled(rest[mode_end..].to_owned(), muted),
            ]));
        } else {
            lines.push(Line::from(Span::styled(text, muted)));
        }
    }
    if queue.hidden > 0 {
        lines.push(Line::from(Span::styled(
            truncate_display_width(&format!("+{} more queued", queue.hidden), width),
            muted,
        )));
    }
    lines
}

/// Render transient status from already-observed time, never from a live clock.
fn operation_status_lines(
    tail: &ConversationTail<'_>,
    preparing: bool,
    mcp_loading: bool,
) -> Vec<Line<'static>> {
    let (elapsed, headline, color) = match tail {
        ConversationTail::None => return Vec::new(),
        ConversationTail::Waiting { elapsed } => (
            elapsed,
            if mcp_loading {
                "Loading MCP servers…"
            } else if preparing {
                "Preparing prompt…"
            } else {
                "running…"
            }
            .to_string(),
            theme().text.muted,
        ),
        ConversationTail::Streaming { elapsed, .. } => {
            (elapsed, "streaming".to_string(), theme().text.muted)
        }
        ConversationTail::Compacting { elapsed } => (
            elapsed,
            "Compacting context…".to_string(),
            theme().text.muted,
        ),
        ConversationTail::Retrying {
            notice,
            countdown,
            retrying_for,
            elapsed,
        } => {
            let delay = match countdown {
                RetryCountdown::Immediate => "reconnecting now".to_string(),
                RetryCountdown::Elapsed => "waiting for next attempt to start".to_string(),
                RetryCountdown::Pending(remaining) => {
                    let seconds = remaining
                        .as_secs()
                        .saturating_add(u64::from(remaining.subsec_nanos() > 0));
                    format!("next attempt in {seconds}s")
                }
            };
            (
                elapsed,
                format!(
                    "⚠ reconnecting (attempt {}) · {delay} · retrying up to {}m {}s",
                    notice.attempt,
                    retrying_for.as_secs() / 60,
                    retrying_for.as_secs() % 60
                ),
                theme().feedback.warning,
            )
        }
    };
    let spinner = StatusIcon::Running.glyph(((elapsed.as_millis() / 250) % 4) as usize);
    let mut lines = vec![Line::from(vec![
        Span::styled(spinner, Style::default().fg(StatusIcon::Running.color())),
        Span::styled(
            format!(" {headline} · {}", format_elapsed(*elapsed)),
            Style::default().fg(color),
        ),
    ])];
    if let ConversationTail::Retrying { notice, .. } = tail {
        push_plain_text(
            &format!("request interrupted: {}", notice.error),
            crate::chrome::dim_style(),
            &mut lines,
        );
    }
    lines
}

fn project_rows(range: RowRange, window: RowRange, area: Rect) -> Option<ScreenRows> {
    let start = range.start().max(window.start());
    let end = range.end().min(window.end());
    if start >= end || area.height == 0 {
        return None;
    }
    let local_start = rows_to_u16(start.saturating_sub(window.start())).min(area.height);
    let local_end = rows_to_u16(end.saturating_sub(window.start())).min(area.height);
    (local_start < local_end).then(|| {
        ScreenRows::new(
            area.y.saturating_add(local_start),
            area.y.saturating_add(local_end),
        )
    })
}

fn history_accent(entry: &crate::app::HistoryEntry, diagnostics_visible: bool) -> Color {
    match entry {
        crate::app::HistoryEntry::Conversation(entry) => entry
            .blocks
            .iter()
            .filter(|block| block.visible(diagnostics_visible))
            .find_map(|block| block.role)
            .map_or(theme().text.muted, |role| match role {
                PresentationRole::User => theme().roles.you,
                PresentationRole::Assistant => theme().roles.assistant,
                PresentationRole::System => theme().roles.system,
            }),
        crate::app::HistoryEntry::PlanArtifact(_)
        | crate::app::HistoryEntry::PlanHandoff(..)
        | crate::app::HistoryEntry::ImplementationReviewStart(_)
        | crate::app::HistoryEntry::ImplementationFix(_) => theme().workflow.plan,
        crate::app::HistoryEntry::Ensemble(ensemble) => match ensemble.workflow {
            EnsembleWorkflow::Plan => theme().workflow.plan,
            EnsembleWorkflow::Review => theme().workflow.review,
        },
        crate::app::HistoryEntry::JobNotice(..) => theme().roles.system,
        crate::app::HistoryEntry::Error(_) => theme().feedback.error,
        crate::app::HistoryEntry::CompactionDivider => theme().text.muted,
    }
}

fn history_has_visible_chat_group(
    entry: &crate::app::HistoryEntry,
    diagnostics_visible: bool,
) -> bool {
    matches!(
        entry,
        crate::app::HistoryEntry::Conversation(entry)
            if entry
                .blocks
                .iter()
                .any(|block| block.visible(diagnostics_visible) && block.role.is_some())
    )
}
