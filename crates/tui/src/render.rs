//! Frame composition over independently rendered surfaces.
mod composer;
mod plan;
use composer::render_composer_surface;
use plan::render_plan_surface;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use unicode_segmentation::UnicodeSegmentation as _;
use zevria_foundation::SessionMode;

use crate::app::{App, ComposerChrome, ConversationTail, PlanChoice, RetryCountdown};
use crate::chrome::{PROMPT_PREFIX, paint_rule, paint_surface};
use crate::composer::ComposerLayout;
use crate::frame_layout::{FrameLayout, LowerSurface, TranscriptInsets};
use crate::input::Surface;
use crate::layout::prepare::{push_plain_text, wrapped_height};
use crate::layout::{RowAdornment, VisibleRows};
use crate::pane_header::render_pane_header;
use crate::status::render_status_bar;
use crate::status_icon::{StatusIcon, StatusIconColor, running_frame};
use crate::text::{format_elapsed, truncate_display_width};
use crate::theme::{chrome_colors, theme};
use crate::viewport::{RowRange, render_scrollbar, rows_to_u16};

impl App {
    /// Draw the conversation pane and input from derived presentation state.
    pub fn render(&mut self, frame: &mut Frame) {
        let owner = self.surface();
        self.render_workspace(frame, false, owner, None, false);
    }

    #[cfg(test)]
    pub(crate) fn render_surface(
        &mut self,
        frame: &mut Frame,
        workspace_header_required: bool,
        cursor_owned: bool,
    ) -> FrameLayout {
        let mut owner = self.surface();
        owner.cursor &= cursor_owned;
        self.render_workspace(frame, workspace_header_required, owner, None, false)
    }

    pub(crate) fn render_workspace(
        &mut self,
        frame: &mut Frame,
        workspace_header_required: bool,
        owner: Surface,
        pending_model: Option<String>,
        awaiting_question: bool,
    ) -> FrameLayout {
        let surface = self.surface();
        let owns_input = !owner.captures && surface.id == owner.id;
        let paint_local_overlay = surface.captures && surface.id == owner.id;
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
            let composer_width = FrameLayout::composer_width(frame_area).max(1);
            parts.view.set_composer_width(composer_width);
            Some(ComposerLayout::new(
                parts.input,
                parts.input_cursor,
                composer_width,
            ))
        };
        let lower = if inspect || (frame_area.height == 1 && !owner.cursor && !plan_approval) {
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
            LowerSurface::Composer {
                input_rows: composer_layout
                    .as_ref()
                    .map_or(1, |layout| rows_to_u16(layout.rows().len())),
            }
        };
        let model_status = pending_model.map(|next| match &parts.status.profile {
            Some(profile) => format!("Current: {profile} · {next} [Alt+M]"),
            None => format!("{next} [Alt+M]"),
        });
        let width = FrameLayout::conversation_width(frame_area).max(1);
        let mut notices = Vec::new();
        for label in [
            quote_strip.filter(|_| !inspect && !plan_approval),
            model_status,
        ]
        .into_iter()
        .flatten()
        {
            notices.extend(
                crate::text::wrap_lines(
                    &[Line::styled(label, crate::chrome::secondary_style())],
                    width,
                )
                .into_iter()
                .take(2),
            );
        }
        let banner = side_banner(parts.side_error, parts.side_excerpt, width);
        let layout = FrameLayout::measure(
            frame_area,
            inspect,
            lower,
            workspace_header_required || parts.pane_header.is_some(),
            TranscriptInsets {
                banner: rows_to_u16(banner.len()),
                notices: rows_to_u16(notices.len()),
            },
        );
        if let Some(header) = &parts.pane_header {
            render_pane_header(frame.buffer_mut(), layout.header, header);
        }
        paint_rule(
            frame.buffer_mut(),
            layout.header_rule,
            Style::new().fg(chrome_colors().rule),
        );
        frame.render_widget(Paragraph::new(banner), layout.banner);
        frame.render_widget(Paragraph::new(notices), layout.notices);
        render_conversation(frame, &layout, &mut parts);

        if let Some(dialog) = parts.plan_dialog {
            render_plan_surface(frame, &layout, &mut parts, dialog);
        } else if let Some(composer_layout) = &composer_layout {
            render_composer_surface(
                frame,
                &layout,
                &mut parts,
                composer_layout,
                owns_input && owner.cursor,
                awaiting_question,
            );
        }
        if !owner.captures && layout.hints.height > 0 {
            let hints = crate::hints::pane_hint_line(
                context,
                &eligibility,
                usize::from(layout.hints.width),
            );
            frame.render_widget(hints, layout.hints);
        }
        if layout.status.height > 0 {
            render_status_bar(frame, layout.status, &parts.status);
        }
        if owns_input
            && parts.command_menu_active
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
        if paint_local_overlay {
            self.render_help(frame, layout.modal_body);
        }
        layout
    }
}

fn side_banner(error: Option<&str>, excerpt: Option<&str>, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    // Errors are actionable; a wrapped excerpt must not push one out.
    if let Some(error) = error {
        for line in error.lines().filter(|line| !line.is_empty()).take(3) {
            lines.push(Line::styled(line.to_owned(), crate::chrome::error_style()));
        }
    }
    if let Some(excerpt) = excerpt {
        let preview = excerpt.lines().take(2).collect::<Vec<_>>().join(" ");
        lines.push(Line::styled(
            format!("↳ Selected excerpt: {preview}"),
            crate::chrome::dim_style(),
        ));
    }
    crate::text::wrap_lines(&lines, width)
        .into_iter()
        .take(3)
        .collect()
}

fn render_conversation(
    frame: &mut Frame,
    layout: &FrameLayout,
    parts: &mut crate::app::RenderParts<'_>,
) {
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
        parts.display_turn,
        parts.assistant_header.map(|header| header.turn()),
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
    let status_lines = crate::text::wrap_lines(&status_lines, wrap_width);
    let status_height = status_lines.len();
    // Committed entries already own a trailing gap. A render-only message
    // needs a blank row before the roleless status block.
    let chat_height = preview_height.saturating_add(streaming_height);
    let status_gap = usize::from(chat_height > 0 && status_height > 0);
    let viewport_height = usize::from(layout.conversation_content.height);

    let cache = parts.view.conversation_cache();
    let selection_range = parts.selected.and_then(|active| {
        let entry = cache.entries().get(active.selection.history_index)?;
        let representative = match entry.span {
            Some(crate::fold::SpanRole::Hidden { start }) => &cache.entries()[start],
            _ => entry,
        };
        if let Some(text) = parts.text_selection
            && let Some(body) = representative.text_body(active.selection.content_index)
        {
            let line = text.cursor.line.min(body.lines.len() - 1);
            let delta = wrapped_height(&body.lines[..line], body.width);
            let line = &body.lines[line];
            let display = line.to_string();
            let gutter = crate::app::text_select::gutter(line);
            let cursor = display[..gutter].graphemes(true).count() + text.cursor.grapheme;
            let subrow = crate::text::visual_row_at_grapheme(line, body.width, cursor);
            return Some(RowRange::from_start_len(body.row + delta + subrow, 1));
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

    let selection_area = if layout.conversation.width < 3 {
        Rect::default()
    } else {
        layout.conversation_content
    };
    parts.view.record_rendered_selection_window(selection_area);
    let viewport = parts.view.conversation_viewport().clone();
    let window = viewport.visible_range();
    let mut visible = VisibleRows::new(window);
    let mut painted_commit = None;
    let cache = parts.view.conversation_cache();
    let mut entries = cache
        .entries()
        .iter()
        .enumerate()
        .skip(cache.entry_at_row(window.start()))
        .filter(|(_, entry)| entry.height > 0)
        .peekable();
    while let Some((index, entry)) = entries.next() {
        let offset = entry.offset();
        if offset >= window.end() {
            break;
        }
        let entry_range = RowRange::from_start_len(offset, entry.height);
        let text = parts
            .selected
            .filter(|active| active.selection.history_index == index)
            .and_then(|active| {
                parts
                    .text_selection
                    .map(|text| (active.selection.content_index, text))
            });
        entry.append_visible_lines_with_text(offset, window, &mut visible, text);
        if let Some((prompt_index, probe)) = parts.accepted_prompt_paint
            && prompt_index == index
            && entry_range.intersects(window)
        {
            painted_commit = Some(probe);
        }
        if (window.start()..window.end()).contains(&entry_range.end()) {
            // Inspect the next visible entry even when its heading is below the viewport.
            // The final gap stays blank before a timer, queue or end of history.
            if entry.is_chat()
                && entries
                    .peek()
                    .map_or(chat_height > 0, |(_, next)| next.is_chat())
            {
                visible
                    .adornments
                    .push((visible.lines.len(), RowAdornment::MessageRule));
            }
            visible.lines.push(Line::default());
        }
    }
    if let Some((lines, _)) = cache.pending_prompt() {
        visible.append(
            lines,
            preview_range.start(),
            window,
            [(0, RowAdornment::Role)],
        );
    }
    cache.append_streaming_rows(&mut visible, streaming_range.start(), window);
    if status_gap > 0 && (window.start()..window.end()).contains(&streaming_range.end()) {
        visible.lines.push(Line::default());
    }
    visible.append(&status_lines, status_range.start(), window, None);

    for &(index, kind) in &visible.adornments {
        let title = std::mem::take(&mut visible.lines[index]);
        let (area, title) = match kind {
            RowAdornment::MessageRule => {
                let area = layout.conversation;
                paint_rule(
                    frame.buffer_mut(),
                    Rect::new(area.x, area.y + rows_to_u16(index), area.width, 1),
                    Style::new().fg(chrome_colors().rule),
                );
                continue;
            }
            RowAdornment::Role => (layout.conversation, title),
            RowAdornment::EditTitle { tail_width } => {
                let body = layout.conversation_content;
                // Keep the edit marker one column inside the role gutter.
                let outdent = u16::from(body.x.saturating_sub(layout.conversation.x) >= 2);
                let area = Rect::new(body.x - outdent, body.y, body.width + outdent, body.height);
                (area, align_edit_tail(title, tail_width, area.width))
            }
        };
        frame.render_widget(
            title,
            Rect::new(area.x, area.y + rows_to_u16(index), area.width, 1),
        );
    }
    for (index, line) in visible.lines.iter().enumerate() {
        if let Some(bg) = line.style.bg {
            let area = layout.conversation;
            paint_surface(
                frame.buffer_mut(),
                Rect::new(area.x, area.y + rows_to_u16(index), area.width, 1),
                Style::new().bg(bg),
            );
        }
    }
    frame.render_widget(Paragraph::new(visible.lines), layout.conversation_content);
    if parts.text_selection.is_none()
        && let Some(range) = selection_range
    {
        paint_transcript_selection(
            frame,
            layout.conversation,
            range.relative_to(window.start()).clamped(window.len()),
            &visible.adornments,
        );
    }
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
    render_scrollbar(frame, layout.conversation_scrollbar, &viewport);
}

fn align_edit_tail(mut title: Line<'static>, tail_width: usize, width: u16) -> Line<'static> {
    let pad = usize::from(width).saturating_sub(title.width());
    if pad > 0 {
        // Character selection may split styled spans. Measure back across the
        // complete status suffix instead of assuming the last span owns it.
        let mut start = title.spans.len();
        let mut remaining = tail_width;
        while remaining > 0 && start > 0 {
            start -= 1;
            remaining = remaining.saturating_sub(title.spans[start].width());
        }
        title.spans.insert(start, Span::raw(" ".repeat(pad)));
    }
    title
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
    turn: Option<crate::presentation::DisplayTurn>,
    assistant_turn: Option<crate::presentation::DisplayTurn>,
) -> Vec<Line<'static>> {
    let spinner = |elapsed, ink| {
        Span::styled(
            StatusIcon::Running.glyph(running_frame(elapsed)),
            Style::new().fg(ink),
        )
    };
    let (elapsed, headline, color) = match tail {
        ConversationTail::None => return Vec::new(),
        ConversationTail::Waiting { elapsed } if mcp_loading || preparing => (
            elapsed,
            if mcp_loading {
                "Loading MCP servers…"
            } else {
                "Preparing prompt…"
            }
            .to_string(),
            theme().text.muted,
        ),
        ConversationTail::Waiting { elapsed } | ConversationTail::Streaming { elapsed, .. } => {
            let label =
                turn.map_or_else(|| "Running".to_owned(), |turn| format!("Turn #{}", turn.0));
            return vec![Line::from(vec![
                spinner(*elapsed, chrome_colors().running_summary),
                Span::styled(
                    format!(" {label} · {} elapsed", format_elapsed(*elapsed)),
                    Style::new().fg(theme().text.secondary),
                ),
            ])];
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
    let headline = if let Some(turn) = assistant_turn {
        format!("Turn #{} · {headline}", turn.0)
    } else {
        headline
    };
    let mut lines = vec![Line::from(vec![
        spinner(*elapsed, StatusIcon::Running.color()),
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

/// Apply just the background after the paragraph, so even explicit diff fills,
/// indentation and empty cells share the band without changing the copied text.
fn paint_transcript_selection(
    frame: &mut Frame,
    area: Rect,
    rows: RowRange,
    adornments: &[(usize, RowAdornment)],
) {
    if rows.is_empty() {
        return;
    }
    // A single ACP entry can contain several role headings and message rules.
    // Split only there, never at blank rows between items of the same message.
    let boundaries = adornments.iter().filter_map(|&(row, kind)| {
        (matches!(kind, RowAdornment::Role | RowAdornment::MessageRule)
            && (rows.start()..rows.end()).contains(&row))
        .then_some(row)
    });
    let fill = Style::new().bg(chrome_colors().selection_fill);
    let mut start = rows.start();
    for end in boundaries.chain(std::iter::once(rows.end())) {
        if start < end {
            paint_surface(
                frame.buffer_mut(),
                Rect::new(
                    area.x,
                    area.y + rows_to_u16(start),
                    area.width,
                    rows_to_u16(end - start),
                ),
                fill,
            );
        }
        start = end + 1;
    }
}
