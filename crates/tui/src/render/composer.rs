use super::*;

pub(super) fn render_composer_surface(
    frame: &mut Frame,
    layout: &FrameLayout,
    parts: &mut crate::app::RenderParts<'_>,
    composer_layout: &ComposerLayout,
    cursor_owned: bool,
    awaiting_question: bool,
) {
    let accent = theme().roles.you;
    let geometry = layout.editor;
    let mut flags = composer_flags(parts.chrome, parts.retained_plan, parts.composer_locked);
    if parts.draft_recovery == crate::input::DraftRecoveryHint::Saved {
        if !flags.is_empty() {
            flags.push_str(" · ");
        }
        flags.push_str("Rejected draft saved");
    }
    if !parts.image_ranges.is_empty() {
        if !flags.is_empty() {
            flags.push_str(" · ");
        }
        flags.push_str(&format!("{} images", parts.image_ranges.len()));
    }
    if parts.queue.len > 0 {
        if !flags.is_empty() {
            flags.push_str(" · ");
        }
        flags.push_str(&format!("{} queued", parts.queue.len));
        if parts.queue.paused.is_some() {
            flags.push_str(" · paused");
        }
    }
    if parts.paste_pending {
        if !flags.is_empty() {
            flags.push_str(" · ");
        }
        flags.push_str("pasting");
    }
    crate::chrome::paint_message_header(frame.buffer_mut(), layout.message_header, &flags);
    paint_rule(
        frame.buffer_mut(),
        layout.message_footer,
        Style::new().fg(chrome_colors().rule),
    );
    let text_area = geometry.text;
    let viewport_rows = usize::from(text_area.height);
    let total_rows = composer_layout.rows().len();
    let caret_row = composer_layout.caret().row;
    parts
        .view
        .reconcile_composer_viewport(total_rows, viewport_rows, caret_row);
    let composer_viewport = parts.view.composer_viewport().clone();
    let visible = composer_viewport.visible_range();
    let input_lines = composer_layout.rows()[visible.start()..visible.end()]
        .iter()
        .map(|row| {
            let mut spans = Vec::new();
            let mut offset = row.display_range().start;
            for range in &parts.image_ranges {
                let start = range.start.max(row.display_range().start);
                let end = range.end.min(row.display_range().end);
                if start >= end {
                    continue;
                }
                if offset < start {
                    spans.push(Span::raw(parts.input[offset..start].to_string()));
                }
                spans.push(Span::styled(
                    parts.input[start..end].to_string(),
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ));
                offset = end;
            }
            if offset < row.display_range().end {
                spans.push(Span::raw(
                    parts.input[offset..row.display_range().end].to_string(),
                ));
            }
            Line::from(spans)
        })
        .collect::<Vec<_>>();

    if text_area.height > 0 {
        if !awaiting_question {
            frame.render_widget(
                Paragraph::new(Line::styled(PROMPT_PREFIX, Style::default().fg(accent))),
                geometry.prefix,
            );
        }
        let placeholder = if awaiting_question {
            Some("Waiting for your answer.")
        } else if parts.input.is_empty() && !cursor_owned {
            Some(match parts.chrome {
                ComposerChrome::Selecting { scope, .. } => match scope {
                    crate::app::SelectionScope::Message => "Esc, then i to type",
                    crate::app::SelectionScope::Block => "Esc twice, then i to type",
                },
                _ if parts.composer_locked => "Input unavailable",
                _ => "Press i to start typing",
            })
        } else {
            None
        };
        let input_lines = if let Some(placeholder) = placeholder {
            vec![Line::styled(
                truncate_display_width(placeholder, usize::from(text_area.width)),
                crate::chrome::dim_style(),
            )]
        } else {
            input_lines
        };
        frame.render_widget(
            Paragraph::new(input_lines).style(Style::default().fg(if parts.composer_locked {
                theme().text.muted
            } else {
                theme().text.primary
            })),
            text_area,
        );
    }
    render_scrollbar(frame, geometry.scrollbar, &composer_viewport);

    if cursor_owned
        && !awaiting_question
        && !parts.composer_locked
        && text_area.width > 0
        && viewport_rows > 0
        && caret_row >= visible.start()
        && caret_row < visible.end()
    {
        let caret_column = composer_layout
            .caret()
            .column
            .min(text_area.width.saturating_sub(1));
        let local_caret_row = rows_to_u16(caret_row.saturating_sub(composer_viewport.top()));
        frame.set_cursor_position((
            text_area.x.saturating_add(caret_column),
            text_area.y.saturating_add(local_caret_row),
        ));
    }
}

fn composer_flags(chrome: ComposerChrome, retained_plan: bool, composer_locked: bool) -> String {
    let mut flags = Vec::new();
    if retained_plan {
        flags.push("plan retained");
    }
    match chrome {
        ComposerChrome::Recalling { .. } => flags.push("recalling"),
        ComposerChrome::Selecting { .. } => flags.push("selecting"),
        ComposerChrome::Busy | ComposerChrome::WorkerBusy => flags.push("busy"),
        ComposerChrome::ModePending => flags.push("selecting mode"),
        ComposerChrome::PersistenceDegraded => flags.push("persistence degraded"),
        ComposerChrome::FreshPlanRetry => flags.push("plan retry"),
        ComposerChrome::Command | ComposerChrome::Worker { command: true, .. } => {
            flags.push("command")
        }
        ComposerChrome::Inspect
        | ComposerChrome::Idle { .. }
        | ComposerChrome::Worker { command: false, .. } => {}
    }
    if composer_locked {
        flags.push("locked");
    }
    flags.join(" · ")
}
