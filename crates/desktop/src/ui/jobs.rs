//! Session commands, presented as a live list above a bounded output tail.
use super::{
    status, style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions::{self, Shortcut},
    controller::{SessionController, SlotId},
};
use gpui_kit::{
    component::{IconName, button::Button},
    prelude::*,
    *,
};
use std::collections::HashMap;
use zevria_foundation::{CommandJobEntry, CommandJobId};
use zevria_presentation::jobs::{
    JobOutput, JobRow, JobsInspector, JobsMessage, byte_label, group_heading, summary_title,
    terminal_tail_text,
};

pub(super) struct JobsPanelView {
    pub(super) visible: bool,
    pub(super) focus: FocusHandle,
    pub(super) list_focus: FocusHandle,
    row_focus: HashMap<(SlotId, CommandJobId), FocusHandle>,
    list_scroll: ScrollHandle,
    output_scroll: ScrollHandle,
    selected: Option<(SlotId, CommandJobId)>,
    selected_index: Option<usize>,
    copy_feedback: style::CopyFeedback,
}

impl JobsPanelView {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            visible: false,
            focus: cx.focus_handle(),
            list_focus: cx.focus_handle(),
            row_focus: HashMap::new(),
            list_scroll: ScrollHandle::new(),
            output_scroll: ScrollHandle::new(),
            selected: None,
            selected_index: None,
            copy_feedback: style::CopyFeedback::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn output_scroll(&self) -> ScrollHandle {
        self.output_scroll.clone()
    }

    pub(super) fn prune(&mut self, controller: &SessionController) {
        self.row_focus
            .retain(|(slot, _), _| controller.slot(*slot).is_some());
    }

    pub(super) fn sync_selection(&mut self, inspector: Option<(SlotId, &JobsInspector)>) {
        let selected = inspector
            .and_then(|(slot, inspector)| inspector.inspected().cloned().map(|id| (slot, id)));
        let index = inspector.and_then(|(_, jobs)| {
            jobs.entries()
                .iter()
                .position(|job| Some(job.id()) == jobs.inspected())
        });
        if self.selected != selected {
            self.selected = selected;
            self.copy_feedback.clear();
            self.output_scroll = ScrollHandle::new();
        } else if self.selected_index == index {
            return;
        }
        self.selected_index = index;
        if let Some(index) = index {
            self.list_scroll.scroll_to_item(index);
        }
    }
}

impl DesktopWindow {
    fn copy_job_output(&mut self, id: &CommandJobId, cx: &mut Context<Self>) {
        let model = self.controller.read(cx).model();
        let inspector = model.root.jobs_inspector();
        if !model.jobs_panel_visible() || inspector.inspected() != Some(id) {
            return;
        }
        let Some(output) = inspector.detail() else {
            return;
        };
        let mut copy = output.stdout_tail.clone();
        if !output.stderr_tail.is_empty() {
            if !copy.is_empty() && !copy.ends_with('\n') {
                copy.push('\n');
            }
            copy.push_str(&output.stderr_tail);
        }
        if !copy.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(copy));
            self.jobs_ui
                .copy_feedback
                .trigger((), cx, |this| &mut this.jobs_ui.copy_feedback);
        }
    }

    pub(super) fn jobs_panel(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let owner = cx.entity();
        let controller = self.controller.read(cx);
        let active = controller.active_slot_id()?;
        if !controller.model().jobs_panel_visible() {
            return None;
        }
        let inspector = controller.model().root.jobs_inspector();
        let jobs = inspector.entries();
        let selected = inspector.inspected();
        let summary = summary_title(&jobs);
        let summary = summary
            .strip_prefix("Jobs · ")
            .unwrap_or(&summary)
            .to_owned();
        let selected_job = selected.and_then(|id| inspector.entry(id));
        let ink = status::accent(&controller.model().root, cx);
        let t = palette(cx);
        let tone = tones(cx);
        let view = &mut self.jobs_ui;
        view.row_focus.retain(|(slot, id), _| {
            controller
                .slot(*slot)
                .is_some_and(|slot| slot.model.root.jobs_inspector().entry(id).is_some())
        });
        let mut list = div()
            .id("job-list")
            .test_support()
            .track_focus(&view.list_focus)
            .tab_stop(true)
            .track_scroll(&view.list_scroll)
            .overflow_y_scroll()
            .max_h(relative(0.4))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(style::SPACE_XXS))
            .px(px(style::SPACE_L))
            .pb(px(10.))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let delta = if Shortcut::UP.is_pressed(&event.keystroke) {
                    -1
                } else if Shortcut::DOWN.is_pressed(&event.keystroke) {
                    1
                } else {
                    return;
                };
                let inspector = this.controller.read(cx).model().root.jobs_inspector();
                let jobs = inspector.entries();
                let current = jobs
                    .iter()
                    .position(|job| {
                        this.jobs_ui
                            .row_focus
                            .get(&(active, job.id().clone()))
                            .is_some_and(|focus| focus.contains_focused(window, cx))
                    })
                    .or_else(|| {
                        jobs.iter()
                            .position(|job| Some(job.id()) == inspector.inspected())
                    })
                    .unwrap_or(0);
                let index = current
                    .saturating_add_signed(delta)
                    .min(jobs.len().saturating_sub(1));
                if let Some(job) = jobs.get(index) {
                    let id = job.id().clone();
                    if let Some(focus) = this.jobs_ui.row_focus.get(&(active, id.clone())) {
                        window.focus(focus, cx);
                    }
                    this.controller
                        .update(cx, |controller, cx| controller.inspect_job(id, cx));
                }
                cx.stop_propagation();
            }));
        if jobs.is_empty() {
            list = list.child(
                style::meta()
                    .px(px(style::SPACE_M))
                    .py(px(10.))
                    .text_color(t.text.muted)
                    .child(style::observed_text("No background jobs in this session.")),
            );
        }
        for (index, job) in jobs.iter().copied().enumerate() {
            let id = job.id().clone();
            let row_focus = view
                .row_focus
                .entry((active, id.clone()))
                .or_insert_with(|| cx.focus_handle())
                .clone();
            let active = Some(&id) == selected;
            let focused = row_focus.contains_focused(window, cx);
            let keyboard_focus = row_focus.is_focused(window) && window.last_input_was_keyboard();
            let show_controls = focused || (active && view.list_focus.is_focused(window));
            let row = JobRow::from(job);
            let select = self.controller.clone();
            let keyboard = select.clone();
            let key_id = id.clone();
            let key_focus = row_focus.clone();
            let mut item = div()
                .id(SharedString::from(format!("job-row-{id}")))
                .test_support()
                .group("job-row")
                .track_focus(&row_focus)
                .tab_stop(true)
                .relative()
                .rounded(px(style::RADIUS_M))
                .role(Role::Group)
                .aria_label(format!("{}: {}, {}", row.id, row.command.text, row.status))
                .aria_selected(active)
                .when(active, |item| item.bg(tone.list_selected))
                .when(!active, |item| item.hover(|s| s.bg(tone.hover)))
                .flex()
                .items_center()
                .gap(px(style::SPACE_S))
                .pl(px(10.))
                .pr(px(style::SPACE_M))
                .on_key_down(move |event, window, cx| {
                    if key_focus.is_focused(window)
                        && (Shortcut::ENTER.is_pressed(&event.keystroke)
                            || Shortcut::SPACE.is_pressed(&event.keystroke))
                    {
                        keyboard.update(cx, |controller, cx| {
                            controller.inspect_job(key_id.clone(), cx)
                        });
                        cx.stop_propagation();
                    }
                })
                .child(
                    div()
                        .id("select-job")
                        .test_support()
                        .cursor_pointer()
                        .flex_1()
                        .min_w_0()
                        .on_click(move |_, window, cx| {
                            window.focus(&row_focus, cx);
                            select.update(cx, |controller, cx| {
                                controller.inspect_job(id.clone(), cx)
                            });
                        })
                        .child(job_row(&row, ink, cx)),
                );
            if job.running() {
                item = item.child(
                    div()
                        .flex_shrink_0()
                        .opacity(if show_controls { 1. } else { 0. })
                        .group_hover("job-row", |s| s.opacity(1.))
                        .child(
                            stop_button(job.id().clone(), self.controller.clone()).size(px(26.)),
                        ),
                );
            }
            // Group headings share the item's layout slot, not its focus target.
            let slot =
                div()
                    .flex_shrink_0()
                    .when_some(group_heading(&jobs, index), |slot, label| {
                        slot.child(
                            style::label()
                                .px(px(10.))
                                .py(px(4.))
                                .text_color(t.text.secondary)
                                .child(style::observed_text(label)),
                        )
                    });
            list = list.child(
                slot.child(
                    item.when(active, |item| {
                        item.child(style::selection_marker("job-row-marker", ink))
                    })
                    .when(keyboard_focus, |item| {
                        item.child(style::control_focus_ring(
                            "job-row-focus-ring",
                            style::RADIUS_M,
                            style::CONTROL_FOCUS_OUTSET,
                            cx,
                        ))
                    }),
                ),
            );
        }
        // Compare with the old extent before laying out the new tail. If the
        // reader has scrolled up, leave their offset alone until they reach the end.
        let scroll = &view.output_scroll;
        if scroll.max_offset().y + scroll.offset().y <= px(1.) {
            scroll.scroll_to_bottom();
        }
        let mut panel =
            style::inspector_panel("jobs-panel", self.plan_width, self.plan_overlay, cx)
                .test_support()
                .track_focus(&view.focus)
                .key_context("ZevriaJobs")
                .on_action(cx.listener(|this, _: &actions::Cancel, _, cx| {
                    this.controller
                        .update(cx, |controller, cx| controller.toggle_jobs(cx));
                    cx.stop_propagation();
                }))
                .child(style::inspector_header(
                    "Jobs",
                    summary,
                    style::icon_button("close-jobs", IconName::PanelRightClose, "Close Jobs")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller
                                .update(cx, |controller, cx| controller.toggle_jobs(cx));
                        })),
                    cx,
                ))
                .child(list);
        if let Some(id) = selected {
            panel = panel.child(detail(
                id,
                selected_job,
                inspector.detail(),
                scroll,
                owner,
                view.copy_feedback.is_active(()),
                cx,
            ));
        }
        if let Some(JobsMessage::Rejected(message)) = inspector.message() {
            panel = panel.child(
                style::meta()
                    .flex_shrink_0()
                    .px(px(style::INSPECTOR_INSET))
                    .py(px(style::SPACE_M))
                    .text_color(t.feedback.warning)
                    .child(message.clone()),
            );
        }
        Some(panel.into_any_element())
    }
}

pub(super) fn job_command(command: &zevria_presentation::shell::ShellDisplay, cx: &App) -> Div {
    let spans = command.spans.iter().map(|(range, token)| {
        (
            range.clone(),
            HighlightStyle {
                color: Some(style::shell_ink(*token, cx)),
                ..Default::default()
            },
        )
    });
    style::mono()
        .min_w_0()
        .truncate()
        .child(StyledText::new(command.text.clone()).with_highlights(spans))
}

fn job_row(row: &JobRow, ink: Hsla, cx: &App) -> Div {
    let t = palette(cx);
    let elapsed = row
        .duration
        .as_ref()
        .map(|s| format!(" · {s}"))
        .unwrap_or_default();
    let meta = format!("{elapsed} · {} · {}", row.mode, row.id);
    div()
        .flex()
        .items_start()
        .gap(px(style::SPACE_M))
        .py(px(style::SPACE_M))
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .pt(px(style::SPACE_XXS))
                .child(style::inspector_status(row.icon, ink, cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(job_command(&row.command, cx))
                .child(
                    style::meta()
                        .flex()
                        .min_w_0()
                        .text_color(t.text.muted)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(style::status_color(row.icon, ink, cx))
                                .child(row.status.clone()),
                        )
                        .child(style::meta().min_w_0().truncate().child(meta)),
                ),
        )
}

pub(super) fn stop_button(id: CommandJobId, controller: Entity<SessionController>) -> Button {
    style::icon_button("job-stop", IconName::Square, "Stop command").on_click(move |_, _, cx| {
        controller.update(cx, |controller, cx| {
            controller.terminate_job(id.clone(), cx)
        });
    })
}

pub(super) fn background_button(id: CommandJobId, controller: Entity<SessionController>) -> Button {
    style::icon_button("job-background", IconName::ArrowDown, "Move to background").on_click(
        move |_, _, cx| {
            controller.update(cx, |controller, cx| {
                controller.background_job(id.clone(), cx)
            });
        },
    )
}

fn detail(
    id: &CommandJobId,
    job: Option<CommandJobEntry<'_>>,
    view: Option<&JobOutput>,
    scroll: &ScrollHandle,
    owner: Entity<DesktopWindow>,
    copied: bool,
    cx: &App,
) -> Div {
    let t = palette(cx);
    let tone = tones(cx);
    let mut heading = div()
        .flex()
        .items_center()
        .justify_between()
        .flex_shrink_0()
        .px(px(style::INSPECTOR_INSET))
        .py(px(style::SPACE_M))
        .child(div().min_w_0().flex_1().flex().flex_col().when_some(
            job.map(JobRow::from),
            |d, row| {
                d.child(job_command(&row.command, cx)).child(
                    style::meta().text_color(t.text.secondary).child(format!(
                        "{} · {}",
                        row.status,
                        row.duration.as_deref().unwrap_or("duration unknown")
                    )),
                )
            },
        ));
    let mut output = div()
        .id("job-output")
        .test_support()
        .track_scroll(scroll)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(style::SPACE_L))
        .px(px(style::INSPECTOR_INSET))
        .pb(px(style::SPACE_XL));
    let history = matches!(job, Some(CommandJobEntry::History(_)));
    let source = if history {
        "History · read-only fragments"
    } else {
        "Current output tail"
    };
    output = output.child(
        style::meta()
            .text_color(t.text.muted)
            .child(format!("{source} · {id}")),
    );
    if let Some(view) =
        view.filter(|view| !view.stdout_tail.is_empty() || !view.stderr_tail.is_empty())
    {
        let job_id = id.clone();
        heading = heading.child(
            style::copy_button(
                "job-copy-output",
                copied,
                "Copy output",
                "Copied output",
                cx,
            )
            .label(if copied {
                "Copied output"
            } else {
                "Copy output"
            })
            .on_click(move |_, _, cx| {
                owner.update(cx, |this, cx| this.copy_job_output(&job_id, cx));
            }),
        );
        let mut well = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(style::RADIUS_M))
            .border_1()
            .border_color(t.surfaces.border)
            .bg(t.surfaces.panel);
        let mut separate = false;
        for (label, tail, bytes, ink) in [
            (
                "stdout",
                &view.stdout_tail,
                view.stdout_bytes,
                t.text.primary,
            ),
            ("stderr", &view.stderr_tail, view.stderr_bytes, tone.stderr),
        ] {
            well = well.child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .when(separate, |d| d.border_t_1().border_color(t.surfaces.border))
                    .child(
                        style::meta()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(10.))
                            .py(px(5.))
                            .bg(t.surfaces.canvas)
                            .text_color(t.text.muted)
                            .child(label)
                            .child(format!(
                                "{} of {}",
                                byte_label(tail.len()),
                                byte_label(bytes)
                            )),
                    )
                    .child(
                        style::mono()
                            .px(px(10.))
                            .py(px(style::SPACE_M))
                            .text_color(ink)
                            .child(terminal_tail_text(tail).trim_end_matches('\n').to_owned()),
                    ),
            );
            separate = true;
        }
        output = output.child(well);
    } else {
        let empty = if history {
            "No output recorded in this session."
        } else if job.is_some_and(CommandJobEntry::running) {
            "No output yet."
        } else {
            "No output."
        };
        output = output.child(
            style::meta()
                .text_color(t.text.muted)
                .child(style::observed_text(empty)),
        );
    }
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(tones(cx).hairline)
        .child(heading)
        .child(output)
}
