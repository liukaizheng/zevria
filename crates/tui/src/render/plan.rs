use super::*;

pub(super) fn render_plan_surface(
    frame: &mut Frame,
    layout: &FrameLayout,
    parts: &mut crate::app::RenderParts<'_>,
    dialog: crate::app::PlanDialogView<'_>,
) {
    let recovering = dialog.state.recovering();
    let choice = dialog.state.choice();
    let revise_label = if recovering {
        "2. Continue revising the plan"
    } else {
        "2. Revise the plan"
    };
    let title = format!(
        " {}{} ",
        dialog.artifact.version,
        if parts.chrome == ComposerChrome::ModePending {
            " · selecting mode · input locked"
        } else if dialog.decision_pending {
            " · decision pending"
        } else {
            ""
        }
    );
    let choices = [
        (PlanChoice::Implement, "1. Implement in new session"),
        (PlanChoice::Revise, revise_label),
    ];
    let selected_index = match choice {
        PlanChoice::Implement => 0,
        PlanChoice::Revise => 1,
    };
    let mut eligibility = crate::hints::Eligibility::default();
    if dialog.decision_pending {
        eligibility.disabled.push(crate::input::Action::Confirm);
        eligibility.labels.extend([
            (crate::input::Action::Close, "hide"),
            (crate::input::Action::Cancel, "hide"),
        ]);
    }
    let hints = crate::hints::hint_line(
        crate::input::KeyContext::PlanDecision,
        &eligibility,
        usize::from(layout.prompt.width.saturating_sub(2)),
    );
    let inner_area = zevria_tui_widgets::overlay::modal(frame, layout.prompt, title, hints);
    let mut all_rows = choices
        .iter()
        .map(|(row_choice, label)| {
            let focused = *row_choice == choice;
            let mut row = Line::from(vec![
                zevria_tui_widgets::overlay::focus_marker(focused),
                Span::raw(truncate_display_width(
                    label,
                    usize::from(inner_area.width.saturating_sub(2)),
                )),
            ]);
            if *row_choice == choice {
                row.style = crate::chrome::list_focus_style();
            }
            row
        })
        .collect::<Vec<_>>();
    if recovering && dialog.unsubmitted_draft {
        all_rows.push(Line::styled(
            "Unsubmitted draft changes are not included.",
            Style::default().fg(theme().text.muted),
        ));
    }
    let viewport = {
        let viewport = parts.view.plan_viewport_mut();
        viewport.reconcile(all_rows.len(), usize::from(inner_area.height));
        viewport.reveal(RowRange::from_start_len(selected_index, 1));
        viewport.clone()
    };
    let visible = viewport.visible_range();
    let rows = all_rows
        .into_iter()
        .skip(visible.start())
        .take(visible.end() - visible.start())
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(rows), inner_area);
    if selected_index >= visible.start() && selected_index < visible.end() {
        let y = inner_area
            .y
            .saturating_add(rows_to_u16(selected_index - visible.start()));
        paint_surface(
            frame.buffer_mut(),
            Rect::new(inner_area.x, y, inner_area.width, 1),
            crate::chrome::list_focus_style(),
        );
    }
    render_scrollbar(frame, layout.prompt, &viewport);
}
