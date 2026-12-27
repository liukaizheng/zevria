//! Global shell-job overlay. The shared inspector owns the command lifecycle.
use crate::{
    hints::{Eligibility, hint_line},
    input::{Action, ChordState, KeyContext},
    status_icon::{StatusIcon, StatusIconColor, running_frame},
    text::{display_width, truncate_display_width},
    theme::theme,
};
use ratatui::{
    Frame,
    crossterm::event::KeyEvent,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use std::time::Instant;
use zevria_foundation::{CommandJobEntry, CommandJobId};
use zevria_presentation::jobs::{
    JobRow, JobsInspector, JobsMessage, group_heading, summary_title, tail_byte_label,
    terminal_tail_text,
};
use zevria_tui_widgets::overlay::{ListAction, ListNav, modal};

pub(crate) fn job_ink(icon: StatusIcon) -> Color {
    match icon {
        StatusIcon::Running => icon.color(),
        StatusIcon::Done => theme().feedback.success,
        StatusIcon::Failed => theme().feedback.error,
        StatusIcon::Interrupted => theme().feedback.warning,
        _ => theme().text.muted,
    }
}

pub(crate) struct JobsOverlay {
    follow: bool,
    nav: ListNav,
    keys: ChordState,
    opened_at: Instant,
}

impl Default for JobsOverlay {
    fn default() -> Self {
        Self {
            follow: false,
            nav: ListNav::default(),
            keys: ChordState::default(),
            opened_at: Instant::now(),
        }
    }
}

impl JobsOverlay {
    pub fn show(&mut self, inspector: &mut JobsInspector) {
        if !inspector.is_open() {
            self.opened_at = Instant::now();
            self.follow = false;
            self.keys.clear();
            self.nav.selected = 0;
            self.nav.request_reveal();
            self.invalidate_geometry();
            inspector.show();
        }
    }

    pub fn invalidate_geometry(&mut self) {
        self.nav.invalidate_geometry();
    }

    fn selected<'a>(&self, inspector: &'a JobsInspector) -> Option<CommandJobEntry<'a>> {
        if let Some(id) = inspector.inspected() {
            inspector.entry(id)
        } else {
            inspector.entries().get(self.nav.selected).copied()
        }
    }

    pub fn context(&self, inspector: &JobsInspector) -> KeyContext {
        if inspector.inspected().is_some() {
            KeyContext::JobsInspect
        } else {
            KeyContext::JobsList
        }
    }

    pub fn hint_eligibility(&self, inspector: &JobsInspector) -> Eligibility {
        let mut hints = Eligibility::default();
        hints
            .labels
            .extend([(Action::Confirm, "inspect"), (Action::Back, "list")]);
        let job = self.selected(inspector);
        if job.is_none() {
            hints.disabled.push(Action::Confirm);
        }
        if !job.is_some_and(CommandJobEntry::running) {
            hints.disabled.push(Action::Terminate);
        }
        hints
    }

    pub fn selection_anchor(&self, inspector: &JobsInspector) -> (bool, Option<CommandJobId>) {
        (
            inspector.inspected().is_some(),
            self.selected(inspector).map(|job| job.id().clone()),
        )
    }

    pub fn reconcile(
        &mut self,
        inspector: &JobsInspector,
        (inspecting, selected): (bool, Option<CommandJobId>),
    ) {
        if inspector.inspected().is_none() {
            if inspecting {
                self.return_to_list();
            }
            if let Some(id) = selected
                && let Some(index) = inspector.entries().iter().position(|job| job.id() == &id)
                && index != self.nav.selected
            {
                self.nav.selected = index;
                self.nav.request_reveal();
            }
            self.nav.selected = self
                .nav
                .selected
                .min(inspector.entries().len().saturating_sub(1));
        }
    }

    fn return_to_list(&mut self) {
        self.follow = false;
        self.nav.viewport.jump_start();
        self.nav.request_reveal();
    }

    pub fn handle_input(&mut self, inspector: &mut JobsInspector, key: KeyEvent) {
        let Some(action) = self.keys.resolve(self.context(inspector), key) else {
            return;
        };
        if self.hint_eligibility(inspector).disabled.contains(&action) {
            return;
        }
        match action {
            Action::Cancel | Action::Close => inspector.close(),
            Action::Back => {
                let anchor = self.selection_anchor(inspector);
                inspector.back();
                self.reconcile(inspector, anchor);
            }
            Action::Confirm if inspector.inspected().is_none() => {
                if let Some(job) = self.selected(inspector) {
                    inspector.inspect(job.id().clone());
                    self.follow = !inspector.inspecting_history();
                }
            }
            Action::Terminate => {
                if let Some(job) = self.selected(inspector) {
                    inspector.terminate(job.id().clone());
                }
            }
            _ => {
                if let Some(action) = action.list_action() {
                    if inspector.inspected().is_some() {
                        self.nav.pan(action);
                        self.follow = action == ListAction::End
                            || self.nav.viewport.top() >= self.nav.viewport.max_top();
                    } else {
                        self.nav.handle(action, inspector.entries().len());
                    }
                }
            }
        }
    }

    pub fn render(&mut self, inspector: &JobsInspector, frame: &mut Frame, bounds: Rect) {
        use zevria_tui_widgets::overlay::{centered_dialog, modal_inner};
        let inspect = inspector.inspected().is_some();
        let width = bounds.width.min(if inspect { 92 } else { 76 });
        let inner_width = modal_inner(Rect::new(0, 0, width, bounds.height)).width;
        let jobs = inspector.entries();
        let (list_rows, list_ranges) = if inspect {
            (Vec::new(), Vec::new())
        } else {
            list_lines(&jobs, inner_width, self.nav.selected)
        };
        let desired = if inspect {
            18
        } else {
            crate::viewport::rows_to_u16(list_rows.len().max(1) + 4).min(18)
        };
        let area = centered_dialog(bounds, width, desired);
        let spin = running_frame(self.opened_at.elapsed());
        let title_width = usize::from(area.width.saturating_sub(2));
        let inspected = inspector.inspected();
        let row = inspected
            .and_then(|_| self.selected(inspector))
            .map(JobRow::from);
        let title = row.as_ref().map_or_else(
            || {
                Line::raw(truncate_display_width(
                    &format!(" {} ", summary_title(&jobs)),
                    title_width,
                ))
            },
            |row| inspect_title(row, title_width, spin),
        );
        let footer = hint_line(
            self.context(inspector),
            &self.hint_eligibility(inspector),
            title_width,
        );
        let footer = if title_width < 45 {
            let stop = self
                .selected(inspector)
                .is_some_and(CommandJobEntry::running);
            let hint = match (inspect, stop) {
                (true, true) => "b list · x stop · Esc",
                (true, false) => "b list · Esc",
                (false, true) => "Enter view · x stop · Esc",
                (false, false) => "Enter view · Esc",
            };
            Line::raw(if title_width < hint.len() {
                match (inspect, stop) {
                    (true, true) => "b x Esc",
                    (true, false) => "b Esc",
                    (false, true) => "Enter x Esc",
                    (false, false) => "Enter Esc",
                }
            } else {
                hint
            })
        } else {
            footer
        };
        let mut inner = modal(frame, area, title, footer);
        let width = usize::from(inner.width);
        let muted = Style::new().fg(theme().text.muted);

        if let Some(id) = inspected
            && inner.height > 1
        {
            let mode = if inspector.inspecting_history() {
                "read-only session fragments"
            } else if self.follow {
                "following"
            } else {
                "manual"
            };
            let mut summary = if width >= 50 {
                format!("{id} · {mode}")
            } else {
                mode.to_owned()
            };
            if let Some(detail) = inspector.detail() {
                summary.push_str(&format!(
                    " · stdout {} · stderr {}",
                    tail_byte_label(detail.stdout_bytes),
                    tail_byte_label(detail.stderr_bytes),
                ));
            }
            frame.render_widget(
                Line::styled(truncate_display_width(&summary, width), muted),
                Rect { height: 1, ..inner },
            );
            inner.y = inner.y.saturating_add(1);
            inner.height -= 1;
        }
        if let Some(message) = inspector.message()
            && inner.height > 1
        {
            let (text, style) = match message {
                JobsMessage::Accepted => ("Control accepted".into(), muted),
                JobsMessage::Rejected(message) => (
                    terminal_tail_text(message)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                    Style::new().fg(theme().feedback.error),
                ),
            };
            inner.height -= 1;
            frame.render_widget(
                Line::styled(truncate_display_width(&text, width), style),
                Rect {
                    y: inner.y.saturating_add(inner.height),
                    height: 1,
                    ..inner
                },
            );
        }
        let (lines, entries) = if inspected.is_some() {
            (self.detail_lines(inspector, row.as_ref()), Vec::new())
        } else if jobs.is_empty() {
            (
                vec![Line::styled("No background jobs in this session.", muted)],
                Vec::new(),
            )
        } else {
            (list_rows, list_ranges)
        };
        let lines = if entries.is_empty() {
            crate::text::wrap_lines(&lines, inner.width)
        } else {
            lines
        };
        let physical = lines.len();
        let has_list = !entries.is_empty();
        // Inspection pans the output only; keep the job identity pinned above it.
        if inspected.is_some() {
            self.nav
                .viewport
                .reconcile(physical, usize::from(inner.height));
        } else {
            self.nav
                .reconcile_rows(entries, physical, usize::from(inner.height));
        }
        if self.follow {
            self.nav.viewport.jump_end();
        }
        let visible = self.nav.viewport.visible_range();
        frame.render_widget(
            Paragraph::new(lines[visible.start()..visible.end()].to_vec()),
            inner,
        );
        if has_list {
            self.nav.paint_selected(frame, inner);
        }
        crate::viewport::render_scrollbar(frame, area, &self.nav.viewport);
    }

    fn detail_lines(&self, inspector: &JobsInspector, row: Option<&JobRow>) -> Vec<Line<'static>> {
        let t = theme();
        let mut lines = Vec::new();
        if let Some(detail) = inspector.detail() {
            for (name, tail, bytes, color) in [
                (
                    "stdout",
                    &detail.stdout_tail,
                    detail.stdout_bytes,
                    t.text.primary,
                ),
                (
                    "stderr",
                    &detail.stderr_tail,
                    detail.stderr_bytes,
                    t.feedback.warning,
                ),
            ] {
                if !tail.is_empty() {
                    lines.push(
                        Span::styled(
                            format!("{name} ({}):", tail_byte_label(bytes)),
                            Style::new().fg(t.text.secondary),
                        )
                        .into(),
                    );
                    lines.extend(
                        terminal_tail_text(tail)
                            .lines()
                            .map(|text| Line::styled(text.to_owned(), Style::new().fg(color))),
                    );
                }
            }
        }
        if lines.is_empty() {
            let text = if inspector.inspecting_history() {
                "No output recorded in this session."
            } else if inspector.detail().is_none() {
                "Loading output tails…"
            } else if row.is_some_and(|row| row.icon != StatusIcon::Running) {
                "No output."
            } else {
                "No output yet."
            };
            lines.push(Line::styled(text, Style::new().fg(t.text.muted)));
        }
        lines
    }
}

fn glyph(icon: StatusIcon, spin: usize) -> Span<'static> {
    Span::styled(icon.glyph(spin), Style::new().fg(job_ink(icon)))
}

fn shell_spans(command: &str, width: usize) -> Vec<Span<'static>> {
    crate::syntax::highlighted_code_lines(
        &truncate_display_width(command, width),
        Some("bash"),
        Style::new().fg(theme().text.primary),
    )
    .into_iter()
    .next()
    .unwrap_or_default()
    .spans
}

fn inspect_title(row: &JobRow, width: usize, spin: usize) -> Line<'static> {
    if width < 58 {
        let result = if row.mode == "history" {
            format!("history · {}", row.status)
        } else {
            row.status.clone()
        };
        let prefix = format!(" {} {} · ", row.icon.glyph(spin), result);
        let mut spans = vec![Span::styled(
            truncate_display_width(&prefix, width),
            Style::new().fg(job_ink(row.icon)),
        )];
        spans.extend(shell_spans(
            &row.command.text,
            width.saturating_sub(display_width(&prefix)),
        ));
        return Line::from(spans);
    }
    let mut meta = format!(" · {} · {}", row.mode, row.status);
    if let Some(duration) = &row.duration {
        meta.push_str(&format!(" · {duration}"));
    }
    meta.push(' ');
    let meta_width = display_width(&meta).min(width.saturating_sub(10) / 2);
    let mut spans = vec![
        Span::raw(" Job output · "),
        glyph(row.icon, spin),
        Span::raw(" "),
    ];
    spans.extend(shell_spans(
        &row.command.text,
        width.saturating_sub(meta_width + 16),
    ));
    spans.push(Span::styled(
        truncate_display_width(&meta, meta_width),
        Style::new().fg(theme().text.muted),
    ));
    Line::from(spans)
}

fn list_lines(
    jobs: &[CommandJobEntry<'_>],
    width: u16,
    focused: usize,
) -> (Vec<Line<'static>>, Vec<crate::viewport::RowRange>) {
    use zevria_tui_widgets::overlay::focus_marker;
    let mut lines = Vec::new();
    let mut ranges = Vec::with_capacity(jobs.len());
    for (index, job) in jobs.iter().enumerate() {
        let row = JobRow::from(*job);
        if let Some(label) = group_heading(jobs, index) {
            lines.push(Line::styled(label, Style::new().fg(theme().text.secondary)));
        }
        let start = lines.len();
        if width < 45 {
            let prefix = if row.mode == "history" {
                "history · "
            } else {
                ""
            };
            let status = format!("{prefix}{} · ", row.status);
            let available = usize::from(width.saturating_sub(2));
            let mut label = Line::from(focus_marker(index == focused));
            label.spans.push(Span::styled(
                truncate_display_width(&status, available),
                Style::new().fg(job_ink(row.icon)),
            ));
            label.spans.extend(shell_spans(
                &row.command.text,
                available.saturating_sub(display_width(&status)),
            ));
            lines.push(label);
            ranges.push(crate::viewport::RowRange::new(start, lines.len()));
            continue;
        }
        let content_width = width.saturating_sub(2).max(1);
        let command = Line::from(shell_spans(&row.command.text, usize::MAX));
        let mut rows = crate::text::wrap_lines(&[command], content_width).into_iter();
        let mut label = Line::from(focus_marker(index == focused));
        let first = rows.next().unwrap_or_default();
        label.spans.extend(first.spans);
        let mut tail = format!(
            "{}  {}  {}  ",
            row.status,
            row.duration.as_deref().unwrap_or("—"),
            row.mode
        );
        tail.push_str(row.icon.glyph(0));
        // Keep the first row's entire command wherever possible. If metadata
        // would force truncation, give it its own row instead.
        let status = Span::styled(tail, Style::new().fg(job_ink(row.icon)));
        if label.width() + status.width() < usize::from(width) {
            lines.push(crate::text::with_right_tail(label, status, width));
        } else {
            crate::text::truncate_line(&mut label, usize::from(width));
            lines.push(label);
            lines.push(crate::text::with_right_tail(Line::default(), status, width));
        }
        for mut line in rows {
            line.spans.insert(0, Span::raw("  "));
            lines.push(line);
        }
        ranges.push(crate::viewport::RowRange::new(start, lines.len()));
    }
    (lines, ranges)
}

#[cfg(test)]
#[path = "job_view_tests.rs"]
mod tests;
