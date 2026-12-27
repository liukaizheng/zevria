//! A completion notice is a record; only the current inspector can make an
//! "also running" row live or actionable.
use super::{BlockKind, BlockView, Phase, jobs, style};
use crate::{
    timeline::job_notice_status,
    ui::{
        status,
        theme::{palette, tones},
    },
};
use gpui_kit::{
    assets::IconName as Lucide,
    component::{
        IconName, Sizable,
        button::{Button, ButtonVariants},
        tooltip::Tooltip,
    },
    prelude::*,
    *,
};
use zevria_foundation::CommandJobNoticeKind;
use zevria_presentation::{
    jobs::{
        JobSummary, JobsInspector, NoticeJobOutput, NoticeJobRow, OutputSource, RESUMED,
        format_job_duration, job_status_icon, job_status_text,
    },
    status_icon::StatusIcon,
};

const SNAPSHOT_TOOLTIP: &str = "Status recorded when this notice was delivered. Background processes do not persist across sessions.";

struct ActionFocus {
    handle: FocusHandle,
    _watch: [Subscription; 2],
}

impl ActionFocus {
    fn new(window: &mut Window, cx: &mut Context<BlockView>) -> Self {
        let handle = cx.focus_handle();
        let focus = cx.on_focus(&handle, window, |_, _, cx| cx.notify());
        let blur = cx.on_blur(&handle, window, |_, _, cx| cx.notify());
        Self {
            handle,
            _watch: [focus, blur],
        }
    }

    fn is_focused(&self, window: &Window) -> bool {
        self.handle.is_focused(window)
    }
}

pub(super) struct NoticeJobFocus {
    show: ActionFocus,
    stop: Option<ActionFocus>,
}

impl NoticeJobFocus {
    pub(super) fn is_focused(&self, window: &Window) -> bool {
        self.show.is_focused(window)
            || self
                .stop
                .as_ref()
                .is_some_and(|stop| stop.is_focused(window))
    }
}

impl BlockView {
    pub(super) fn notice_inspector<'a>(&self, cx: &'a App) -> Option<&'a JobsInspector> {
        // A resumed notice belongs to another runtime, even if a short job ID
        // happens to be reused by a process later in this session.
        if self.row.phase == Phase::Restored {
            return None;
        }
        self.jobs_inspector(cx)
    }

    pub(super) fn notice_inspectable(&self, inspector: &JobsInspector, row: &NoticeJobRow) -> bool {
        matches!(
            inspector.notice_source(row, self.row.phase == Phase::Restored),
            OutputSource::CurrentTail | OutputSource::HistoryFragment
        )
    }

    pub(super) fn sync_notice_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut actions = Vec::new();
        if let BlockKind::Jobs {
            finished, running, ..
        } = &self.data.kind
            && let Some(inspector) = self.jobs_inspector(cx)
        {
            let failure = JobSummary::new(finished).first_failure;
            for (index, row) in finished.iter().enumerate() {
                if (self.row.expanded
                    || (self.row.phase != Phase::Restored && Some(index) == failure))
                    && self.notice_inspectable(inspector, row)
                {
                    actions.push(((false, row.id.clone()), false));
                }
            }
            if self.row.expanded {
                for row in running {
                    if self.notice_inspectable(inspector, row) {
                        let can_stop = self.row.phase != Phase::Restored
                            && inspector
                                .job(&row.id)
                                .is_some_and(JobsInspector::can_terminate);
                        actions.push(((true, row.id.clone()), can_stop));
                    }
                }
            }
        }
        let can_inspect = self.can_inspect_jobs(cx);
        let mut old = std::mem::take(&mut self.notice_job_focus);
        let mut lost_focus = false;
        for (key, can_stop) in actions {
            if !can_inspect && !can_stop {
                continue;
            }
            let mut focus = old.remove(&key).unwrap_or_else(|| NoticeJobFocus {
                show: ActionFocus::new(window, cx),
                stop: None,
            });
            if can_stop {
                focus
                    .stop
                    .get_or_insert_with(|| ActionFocus::new(window, cx));
            } else {
                lost_focus |= focus
                    .stop
                    .take()
                    .is_some_and(|stop| stop.is_focused(window));
            }
            lost_focus |= !can_inspect && focus.show.is_focused(window);
            self.notice_job_focus.insert(key, focus);
        }
        if lost_focus || old.values().any(|focus| focus.is_focused(window)) {
            window.focus(&self.disclosure_focus, cx);
        }
    }

    pub(super) fn jobs_notice(
        &self,
        kind: CommandJobNoticeKind,
        finished: &[NoticeJobRow],
        running: &[NoticeJobRow],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = palette(cx);
        let ink = status::accent(&self.controller.read(cx).model().root, cx);
        let inspector = self.notice_inspector(cx);
        let live_count = running
            .iter()
            .filter(|row| {
                inspector
                    .filter(|jobs| self.notice_inspectable(jobs, row))
                    .and_then(|inspector| inspector.job(&row.id))
                    .is_some_and(JobsInspector::can_terminate)
            })
            .count();
        let summary = JobSummary::new(finished);
        let outcome = job_notice_status(finished);
        let first_failure = summary.first_failure.map(|i| &finished[i]);
        let mut header = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex().flex_shrink_0().child(style::step_status(
                outcome,
                t.text.muted,
                cx,
            )));
        let title = if let [job] = finished {
            header = header
                .child(style::step_badge(
                    job.status.clone(),
                    style::status_color(outcome, ink, cx),
                ))
                .child(jobs::job_command(&job.command, cx).flex_1())
                .when_some(job.recorded_duration.as_ref(), |header, duration| {
                    header.child(style::step_badge(duration.clone(), t.text.muted))
                });
            format!("{}: {}", job.status, job.command.text)
        } else {
            let title = summary.title();
            header = header.child(
                style::label()
                    .flex_1()
                    .min_w_0()
                    .text_color(t.text.secondary)
                    .child(style::observed_text(title.clone())),
            );
            title
        };
        header = header.when(live_count > 0, |h| {
            h.child(
                style::step_badge(format!("{live_count} still running"), ink)
                    .id("notice-live-badge")
                    .test_support(),
            )
        });
        let preview =
            first_failure.filter(|_| !self.row.expanded && self.row.phase != Phase::Restored);
        div()
            .id("timeline-jobs-notice")
            .test_support()
            .group("timeline-block")
            .min_w_0()
            .flex()
            .flex_col()
            .rounded(px(style::RADIUS_M))
            .border_1()
            .border_color(tones(cx).hairline)
            .bg(t.surfaces.panel)
            .child(self.disclosure_header(title, header, window, cx))
            .when(kind == CommandJobNoticeKind::Continuation, |card| {
                card.child(
                    style::meta()
                        .mx(px(12.))
                        .mb(px(6.))
                        .text_color(ink)
                        .child(RESUMED)
                        .id("notice-resumed")
                        .test_support(),
                )
            })
            .when_some(preview, |card, row| {
                card.child(
                    div()
                        .mx(px(12.))
                        .mb(px(8.))
                        .min_w_0()
                        .child(self.notice_job_row(row, false, ink, window, cx))
                        .when_some(row.preview(), |d, line| {
                            d.child(
                                style::mono()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.text.secondary)
                                    .child(style::observed_text(format!("Notice · {line}"))),
                            )
                        })
                        .when(
                            !self.notice_job_focus.contains_key(&(false, row.id.clone())),
                            |d| {
                                d.child(style::meta().text_color(t.text.muted).child(
                                    if row.has_fragment() {
                                        "Expand for captured output"
                                    } else {
                                        "No captured output available"
                                    },
                                ))
                            },
                        ),
                )
            })
            .when(self.row.expanded, |card| {
                card.child(self.notice_details(finished, running, live_count, ink, window, cx))
            })
    }

    fn notice_details(
        &self,
        finished: &[NoticeJobRow],
        running: &[NoticeJobRow],
        live_count: usize,
        ink: Hsla,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = palette(cx);
        let mut budget = super::output_budget(self.show_all_output);
        let mut lines = 0;
        let mut finished_rows =
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .min_w_0()
                .when(!running.is_empty(), |rows| {
                    rows.child(
                        style::label()
                            .text_color(t.text.secondary)
                            .child("Finished")
                            .id("notice-finished-heading")
                            .test_support(),
                    )
                });
        for row in finished {
            let mut item = div()
                .min_w_0()
                .child(self.notice_job_row(row, false, ink, window, cx));
            if let Some(output) = &row.output {
                lines += [&output.note, &output.stdout, &output.stderr]
                    .into_iter()
                    .flatten()
                    .map(|text| text.lines().count())
                    .sum::<usize>();
                item = item.children(captured_output(output, &mut budget, cx));
            }
            finished_rows = finished_rows.child(item);
        }
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(8.))
            .pl(px(32.))
            .pr(px(12.))
            .pt(px(4.))
            .pb(px(10.))
            .child(finished_rows)
            .when(super::output_needs_toggle(lines), |details| {
                details.child(self.output_toggle(lines, cx))
            })
            .when(!running.is_empty(), |details| {
                details.child(div().h(px(1.)).bg(tones(cx).hairline)).child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            style::label()
                                .text_color(t.text.muted)
                                .child(if live_count > 0 {
                                    "Still running"
                                } else {
                                    "Also running at the time"
                                })
                                .id(if live_count > 0 {
                                    "notice-still-running"
                                } else {
                                    "notice-also-running"
                                })
                                .test_support(),
                        )
                        .children(
                            running
                                .iter()
                                .map(|row| self.notice_job_row(row, true, ink, window, cx)),
                        ),
                )
            })
    }

    fn notice_job_row(
        &self,
        row: &NoticeJobRow,
        was_running: bool,
        ink: Hsla,
        window: &Window,
        cx: &App,
    ) -> impl IntoElement {
        let t = palette(cx);
        let live = self
            .notice_inspector(cx)
            .filter(|jobs| self.notice_inspectable(jobs, row))
            .and_then(|jobs| jobs.job(&row.id));
        let historical = was_running && live.is_none();
        let (icon, elapsed, status_text) = match (was_running, live) {
            (true, Some(job)) if JobsInspector::can_terminate(job) => (
                StatusIcon::Running,
                Some(format_job_duration(
                    job.started_at.elapsed().unwrap_or_default(),
                )),
                "running".into(),
            ),
            (true, Some(job)) => (
                job_status_icon(&job.status),
                row.recorded_duration
                    .as_ref()
                    .map(|time| format!("{time} at notice")),
                format!("now {}", job_status_text(&job.status)),
            ),
            (true, None) => (
                StatusIcon::Pending,
                row.recorded_duration
                    .as_ref()
                    .map(|time| format!("{time} at notice")),
                "was running".into(),
            ),
            (false, _) => (
                // A finished record must never animate, even for malformed fixture text.
                if row.icon == StatusIcon::Running {
                    StatusIcon::Pending
                } else {
                    row.icon
                },
                row.recorded_duration.clone(),
                row.status.clone(),
            ),
        };
        let mut facts = elapsed.map_or_else(String::new, |time| format!(" · {time}"));
        if let Some(label) = row.delivery_label() {
            facts.push_str(&format!(" · {label}"));
        }
        if self.row.expanded {
            facts.push_str(&format!(" · {}", row.id));
        }
        let actions = self.notice_job_focus.get(&(was_running, row.id.clone()));
        let can_inspect = actions.is_some() && self.can_inspect_jobs(cx);
        let section = if was_running { "running" } else { "finished" };
        let selector = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_start()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .pt(px(2.))
                    .child(if historical {
                        style::step_icon(Lucide::Clock, t.text.muted).into_any_element()
                    } else {
                        style::step_status(icon, ink, cx)
                    })
                    .id(match icon {
                        StatusIcon::Running => "notice-running-icon",
                        _ if historical => "notice-snapshot-clock",
                        _ => "notice-outcome-icon",
                    })
                    .test_support(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(jobs::job_command(&row.command, cx))
                    .child(
                        style::meta()
                            .flex()
                            .min_w_0()
                            .text_color(t.text.muted)
                            .text_color(style::status_color(icon, ink, cx))
                            .child(style::observed_text(format!("{status_text}{facts}"))),
                    ),
            )
            .id("notice-select-job")
            .test_support()
            .when(historical, |selector| {
                selector.tooltip(|w, cx| Tooltip::new(SNAPSHOT_TOOLTIP).build(w, cx))
            })
            .when(can_inspect, |selector| {
                let id = row.id.clone();
                let controller = self.controller.clone();
                selector.cursor_pointer().on_click(move |_, _, cx| {
                    controller.update(cx, |c, cx| c.inspect_job(id.clone(), cx));
                })
            });
        div()
            .id(format!("notice-row-{section}-{}", row.id))
            .test_support()
            .group("notice-job")
            .flex()
            .items_center()
            .gap(px(4.))
            .min_w_0()
            .rounded(px(style::RADIUS_M))
            .py(px(2.))
            .when(can_inspect, |item| item.hover(|s| s.bg(tones(cx).hover)))
            .child(selector)
            .when_some(
                actions.filter(|focus| can_inspect || focus.stop.is_some()),
                |item, focus| {
                    let id = row.id.clone();
                    let controller = self.controller.clone();
                    item.child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(2.))
                            .opacity(
                                if row.icon == StatusIcon::Failed || focus.is_focused(window) {
                                    1.
                                } else {
                                    0.
                                },
                            )
                            .group_hover("notice-job", |s| s.opacity(1.))
                            .when(can_inspect, |actions| {
                                let button = if row.icon == StatusIcon::Failed {
                                    Button::new("notice-show-in-jobs")
                                        .ghost()
                                        .xsmall()
                                        .label("View output")
                                } else {
                                    style::icon_button(
                                        "notice-show-in-jobs",
                                        IconName::ExternalLink,
                                        "Show in Jobs",
                                    )
                                };
                                actions.child(button.track_focus(&focus.show.handle).on_click(
                                    move |_, _, cx| {
                                        controller.update(cx, |c, cx| c.inspect_job(id.clone(), cx))
                                    },
                                ))
                            })
                            .when_some(focus.stop.as_ref(), |actions, stop| {
                                actions.child(
                                    jobs::stop_button(row.id.clone(), self.controller.clone())
                                        .track_focus(&stop.handle),
                                )
                            }),
                    )
                },
            )
    }
}

fn captured_output(output: &NoticeJobOutput, budget: &mut usize, cx: &App) -> Option<Div> {
    let t = palette(cx);
    let mut take = |text: &Option<String>| {
        let text = text.as_deref()?;
        if *budget == 0 || text.is_empty() {
            return None;
        }
        if *budget == usize::MAX {
            return Some(text.to_owned());
        }
        let lines: Vec<_> = text.lines().take(*budget).collect();
        *budget -= lines.len();
        Some(lines.join("\n"))
    };
    let (note, stdout, stderr) = (
        take(&output.note),
        take(&output.stdout),
        take(&output.stderr),
    );
    (note.is_some() || stdout.is_some() || stderr.is_some()).then(|| {
        div()
            .min_w_0()
            .ml(px(22.))
            .mt(px(3.))
            .mb(px(3.))
            .flex()
            .flex_col()
            .gap(px(3.))
            .rounded(px(style::RADIUS_M))
            .bg(t.surfaces.canvas)
            .px(px(10.))
            .py(px(7.))
            .child(
                style::meta()
                    .text_color(t.text.muted)
                    .child("Captured in notice"),
            )
            .when_some(note, |output, text| {
                output.child(
                    style::SECONDARY
                        .apply(div())
                        .text_color(t.text.secondary)
                        .child(style::observed_text(text))
                        .id("notice-output-note")
                        .test_support(),
                )
            })
            .when_some(stdout, |output, text| {
                output.child(
                    style::mono()
                        .child(style::observed_text(text))
                        .id("notice-stdout")
                        .test_support(),
                )
            })
            .when_some(stderr, |output, text| {
                output.child(
                    style::mono()
                        .text_color(t.feedback.warning)
                        .child(style::observed_text(text))
                        .id("notice-stderr")
                        .test_support(),
                )
            })
    })
}
