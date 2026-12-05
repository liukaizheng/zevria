//! Structured status segments: never a punctuation-joined telemetry sentence.
use super::{
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::actions::Shortcut;
use gpui_kit::component::{
    Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};
use std::time::Instant;
use zevria_foundation::ModelRole;
use zevria_presentation::{
    ConversationTail, SessionModel, jobs::JobsInspector, session::OperationKind,
    status_icon::StatusIcon, subtasks,
};
#[cfg(test)]
use zevria_session_api::TurnEvent;

pub(super) const HEIGHT: f32 = 28.;
const SEGMENT_GAP: f32 = 8.;
const CHIP_INSET: f32 = 6.;
const CHIP_GAP: f32 = 4.;
const CHIP_DOT: f32 = 8.;

#[derive(Debug, PartialEq)]
pub struct ContextGauge {
    pub percent_label: String,
    pub detail: String,
    pub fraction: Option<f32>,
    pub warning: bool,
}
impl ContextGauge {
    fn new(input: u64, window: u64) -> Self {
        let fraction = zevria_presentation::status::StatusSnapshot::context_fraction(input, window);
        Self {
            percent_label: format!("Context {:.0}%", fraction * 100.),
            detail: format!("{} of {}", compact_number(input), compact_number(window)),
            fraction: Some(fraction),
            warning: fraction > 0.8,
        }
    }
    fn unknown(detail: impl Into<String>) -> Self {
        Self {
            percent_label: "Context —".into(),
            detail: detail.into(),
            fraction: None,
            warning: false,
        }
    }

    fn from_snapshot(context: &zevria_model::ContextTokenSnapshot) -> Self {
        match context.projected_input_tokens {
            Some(tokens) => {
                let mut gauge = Self::new(tokens, context.context_window_tokens);
                let prefix = if context.source.is_estimated() {
                    "next ~"
                } else {
                    "next "
                };
                gauge.detail.insert_str(0, prefix);
                gauge
            }
            None => Self::unknown(format!(
                "estimated known portion: {}; {}",
                compact_number(context.known_input_tokens),
                context.unresolved_media.description()
            )),
        }
    }
}
#[derive(Debug, PartialEq)]
pub struct StatusLine {
    pub status: StatusIcon,
    pub mode: String,
    pub activity: String,
    pub persistence_failed: bool,
    pub profile: String,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
    pub cached_percent: Option<f64>,
    pub context: Option<ContextGauge>,
    pub network: Option<String>,
}
impl StatusLine {
    #[cfg(test)]
    pub fn new(model: &SessionModel, cancelling: bool) -> Self {
        Self::for_pane(model, cancelling, false)
    }

    pub fn for_pane(model: &SessionModel, cancelling: bool, awaiting_question: bool) -> Self {
        let persistence_failed = model.session.persistence_error().is_some();
        let resting_activity = || {
            activity(
                persistence_failed,
                model.workflow.fresh_retry_version().is_some(),
                model.workflow.dialog().is_some(),
                cancelling,
                model.tail(Instant::now()),
            )
            .into()
        };
        let (status, activity) = if persistence_failed {
            (StatusIcon::Failed, resting_activity())
        } else if awaiting_question {
            (StatusIcon::Pending, "Waiting for answer".into())
        } else {
            match model.session.operation_kind() {
                Some(OperationKind::ModelManagement | OperationKind::ModeManagement) => {
                    (StatusIcon::Pending, working_activity(model, cancelling))
                }
                _ if model.session.has_turn_work() => {
                    (StatusIcon::Running, working_activity(model, cancelling))
                }
                _ => (StatusIcon::Pending, resting_activity()),
            }
        };
        let role = model.display_role();
        let snapshot = zevria_presentation::status::StatusSnapshot::observe(
            &model.session,
            &model.model_profiles,
            role,
        );
        let cached_percent = snapshot
            .response
            .as_ref()
            .map(|usage| usage.cached_percent());
        let mut context = snapshot.context.map(ContextGauge::from_snapshot);
        if let (Some(usage), Some(percent)) = (snapshot.response, cached_percent) {
            context
                .get_or_insert_with(|| ContextGauge::unknown("Next context is not available"))
                .detail
                .push_str(&format!(
                    "\ncached {} ({percent:.0}%)\ntotal {}",
                    compact_number(usage.cached_tokens),
                    compact_number(usage.total_tokens),
                ));
        }
        Self {
            status,
            mode: match role {
                ModelRole::Build | ModelRole::Builder => "Build",
                ModelRole::Plan => "Plan",
                ModelRole::Review => "Review",
                ModelRole::Explore => "Explore",
            }
            .into(),
            activity,
            persistence_failed,
            profile: snapshot
                .profile
                .map_or_else(|| "No model".into(), ToString::to_string),
            reasoning: snapshot.reasoning.map(|level| level.to_string()),
            service_tier: snapshot.service_tier.map(|tier| tier.to_string()),
            cached_percent,
            context,
            network: model.session.network_message().map(|(m, _)| m),
        }
    }

    pub fn model_label(&self) -> String {
        let mut label = self.profile.clone();
        for setting in self.reasoning.iter().chain(&self.service_tier) {
            label.push_str(" · ");
            label.push_str(setting);
        }
        label
    }
}
fn model_segments(status: &StatusLine, cx: &App) -> Div {
    let t = palette(cx);
    style::meta()
        .font_weight(FontWeight::NORMAL)
        .flex()
        .items_center()
        .gap(px(5.))
        .min_w_0()
        .max_w_full()
        .child(
            div()
                .id("status-model-profile")
                .test_support()
                .min_w_0()
                .truncate()
                .text_color(t.text.secondary)
                .child(style::observed_text(status.profile.clone())),
        )
        .when_some(status.reasoning.as_ref(), |row, reasoning| {
            row.child(
                div()
                    .id("status-reasoning")
                    .test_support()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(t.text.secondary)
                    .child(style::observed_text(format!("· {reasoning}"))),
            )
        })
        .when_some(status.service_tier.as_ref(), |row, tier| {
            row.child(
                div()
                    .id("status-service-tier")
                    .test_support()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .bg(t.surfaces.panel)
                    .border_1()
                    .border_color(tones(cx).hairline)
                    .rounded(px(style::RADIUS_S))
                    .px(px(5.))
                    .py(px(1.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text.secondary)
                    .child(style::observed_text(tier.clone())),
            )
        })
}

// Measure the same font and tabular figures used by the native segments.
fn status_text_width(window: &Window, text: &str, weight: FontWeight) -> Pixels {
    let font = style::ui_font();
    let text_style = TextStyle {
        font_family: font.family,
        font_fallbacks: font.fallbacks,
        font_features: style::tnum(),
        font_weight: weight,
        ..window.text_style()
    };
    text.lines()
        .map(|line| {
            window
                .text_system()
                .shape_line(
                    line.to_owned().into(),
                    px(style::META.size),
                    &[text_style.to_run(line.len())],
                    None,
                )
                .width
                .ceil()
        })
        .max()
        .unwrap_or(px(0.))
}

fn panel_chip_width(window: &Window, label: &str, running: bool) -> Pixels {
    status_text_width(window, label, FontWeight::NORMAL)
        + px(2. * CHIP_INSET + 2. + if running { CHIP_DOT + CHIP_GAP } else { 0. })
}

fn activity(
    failed: bool,
    fresh: bool,
    plan: bool,
    cancelling: bool,
    tail: ConversationTail<'_>,
) -> &'static str {
    if failed {
        return "Saving failed. New work is blocked.";
    }
    if fresh {
        return "Fresh Plan handoff pending";
    }
    if plan {
        return "Plan approval";
    }
    if cancelling {
        return "Stopping…";
    }
    match tail {
        ConversationTail::None => "Ready",
        ConversationTail::Waiting { .. } => "Waiting",
        ConversationTail::Streaming { .. } => "Streaming",
        ConversationTail::Compacting { .. } => "Compacting",
        ConversationTail::Retrying { .. } => "Reconnecting",
    }
}
/// One truthful vocabulary shared by the live activity strip and status bar.
pub fn working_activity(model: &SessionModel, cancelling: bool) -> String {
    use zevria_presentation::{
        blocks::{PresentationBlockKind, PresentedToolStatus, subtask_icon},
        conversation::HistoryEntry,
    };
    match model.session.operation_kind() {
        Some(OperationKind::ModelManagement) => return "Choosing a model".into(),
        Some(OperationKind::ModeManagement) => return "Switching mode".into(),
        _ => {}
    }
    if cancelling {
        return "Stopping".into();
    }
    let streamed = match model.tail(Instant::now()) {
        ConversationTail::Compacting { .. } => return "Compacting context".into(),
        ConversationTail::Retrying {
            notice,
            retrying_for,
            ..
        } => {
            return format!(
                "Reconnecting (attempt {}, next try in {:.1} s)",
                notice.attempt,
                retrying_for.as_secs_f32()
            );
        }
        ConversationTail::Streaming {
            message: rig_core::message::Message::Assistant(message),
            ..
        } => message.content.iter().rev().find_map(|part| match part {
            rig_core::message::AssistantContent::Reasoning(reasoning)
                if zevria_content::reasoning::readable_parts(reasoning)
                    .next()
                    .is_some() =>
            {
                Some("Thinking")
            }
            rig_core::message::AssistantContent::Text(text) if !text.text.trim().is_empty() => {
                Some("Writing")
            }
            _ => None,
        }),
        _ => None,
    };
    let indices = model.session.call_header().map_or(&[][..], |header| {
        model.conversation.represented_header_indices(header)
    });
    let mut newest_web = true;
    let mut can_describe_text = true;
    for &index in indices.iter().rev() {
        let Some(HistoryEntry::Conversation(entry)) = model.conversation.entry(index) else {
            continue;
        };
        for block in entry.blocks.iter().rev() {
            // A step ends the preceding prose, even when the launch tool is
            // hidden. Keep looking past it for still-running parallel work.
            if matches!(
                block.kind,
                PresentationBlockKind::WebActivity(_)
                    | PresentationBlockKind::Tool(_)
                    | PresentationBlockKind::Subtask { .. }
            ) {
                can_describe_text = false;
            }
            if !block.visible(false) {
                continue;
            }
            match &block.kind {
                PresentationBlockKind::WebActivity(activity) if newest_web => {
                    newest_web = false;
                    if let Some(phrase) = crate::timeline::web::live_phrase(&activity.actions) {
                        return phrase.into();
                    }
                }
                PresentationBlockKind::Tool(tool)
                    if match tool {
                        zevria_presentation::blocks::PresentedTool::Native { state, .. } => {
                            zevria_presentation::blocks::native_tool_status(state)
                                == PresentedToolStatus::Running
                        }
                        zevria_presentation::blocks::PresentedTool::Acp(tool) => {
                            tool.presented_status() == PresentedToolStatus::Running
                        }
                    } =>
                {
                    let name = match tool {
                        zevria_presentation::blocks::PresentedTool::Native { call, state } => {
                            if call.function.name == zevria_foundation::WEB_SEARCH_TOOL_NAME {
                                let (phrase, _) =
                                    zevria_content::response::web_search_progress_step(
                                        &state.web_search_activity,
                                    );
                                return phrase.into();
                            }
                            super::blocks::tool_label(call.function.name.as_str())
                        }
                        zevria_presentation::blocks::PresentedTool::Acp(tool) => {
                            std::borrow::Cow::Borrowed(tool.title.as_str())
                        }
                    };
                    return streamed
                        .map_or_else(|| format!("Running {}", name.to_lowercase()), str::to_owned);
                }
                PresentationBlockKind::Subtask { descriptor, .. }
                    if subtask_icon(descriptor.status) == StatusIcon::Running =>
                {
                    return streamed.unwrap_or("Running subtasks").into();
                }
                PresentationBlockKind::Reasoning { .. } if can_describe_text => {
                    return streamed.unwrap_or("Thinking").into();
                }
                PresentationBlockKind::Text { text, .. }
                    if can_describe_text && !text.trim().is_empty() =>
                {
                    return streamed.unwrap_or("Writing").into();
                }
                _ => {}
            }
        }
    }
    streamed.unwrap_or("Waiting for the model").into()
}

pub fn compact_number(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let (divisor, suffix) = if n >= 1_000_000 {
        (1_000_000., "m")
    } else {
        (1000., "k")
    };
    let value = n as f64 / divisor;
    let rounded = format!("{value:.1}");
    format!("{}{suffix}", rounded.strip_suffix(".0").unwrap_or(&rounded))
}
pub fn accent(model: &SessionModel, cx: &App) -> Hsla {
    let t = palette(cx);
    match model.display_role() {
        ModelRole::Build | ModelRole::Builder => t.workflow.build,
        ModelRole::Plan => t.workflow.plan,
        ModelRole::Review => t.workflow.review,
        ModelRole::Explore => t.workflow.explore,
    }
}
pub(super) fn live_activity_row(
    id: &'static str,
    activity: String,
    active_ink: Hsla,
    animate: bool,
    cx: &App,
) -> impl IntoElement {
    let t = palette(cx);
    let indicator = if animate {
        div()
            .id((ElementId::from(id), "spinner"))
            .test_support()
            .flex()
            .child(style::running_spinner(px(12.), active_ink, cx))
    } else {
        style::active_dot(px(12.), active_ink)
            .id((ElementId::from(id), "paused"))
            .test_support()
    };
    div()
        .id(id)
        .test_support()
        .h(px(24.))
        .flex()
        .items_center()
        .min_w_0()
        .pl(px(4.))
        .gap(px(8.))
        .child(div().flex().flex_shrink_0().child(indicator))
        .child(
            style::meta()
                .min_w_0()
                .truncate()
                .text_color(t.text.secondary)
                .child(style::observed_text(activity)),
        )
}

fn panel_chip(
    id: &'static str,
    name: &str,
    label: String,
    running_ink: Option<Hsla>,
    selected: bool,
    shortcut: Shortcut,
    cx: &App,
) -> Button {
    let t = palette(cx);
    let action = if selected { "Hide" } else { "Show" };
    Button::new(id)
        .ghost()
        .small()
        .h(px(22.))
        .flex_shrink_0()
        .px(px(CHIP_INSET))
        .gap(px(CHIP_GAP))
        .rounded(px(style::RADIUS_S))
        .bg(if selected {
            tones(cx).list_selected
        } else {
            t.surfaces.overlay
        })
        .aria_expanded(selected)
        .tooltip(format!("{action} {name} ({})", shortcut.label()))
        .accessibility_label(format!("{action} {name}: {label}"))
        .when_some(running_ink, |button, ink| {
            button.child(
                style::active_dot(px(CHIP_DOT), ink)
                    .id("panel-chip-active")
                    .test_support(),
            )
        })
        .child(
            style::meta()
                .font_weight(FontWeight::NORMAL)
                .whitespace_nowrap()
                .text_color(if running_ink.is_some() {
                    t.text.secondary
                } else {
                    t.text.muted
                })
                .child(label),
        )
}

impl DesktopWindow {
    pub(super) fn live_activity_strip(
        &self,
        has_bottom_dock: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let controller = self.controller.read(cx);
        let model = controller.model().visible();
        let root = controller.model().controls.selected_child.is_none();
        if !model.session.has_turn_work() || (root && controller.awaiting_user_question()) {
            return None;
        }
        Some(
            div()
                .flex_shrink_0()
                .w_full()
                .bg(palette(cx).surfaces.canvas)
                .px(px(style::COLUMN_INSET))
                .pt(px(6.))
                .when(!has_bottom_dock, |d| d.pb(px(8.)))
                .child(style::Measure::column().child(live_activity_row(
                    "turn-live-activity",
                    working_activity(
                        model,
                        root && controller.active().is_some_and(|slot| slot.cancelling),
                    ),
                    accent(model, cx),
                    !controller.capturing_dialog(),
                    cx,
                )))
                .into_any_element(),
        )
    }

    pub(super) fn status_bar(
        &self,
        main_width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let controller = self.controller.read(cx);
        let model = controller.model().visible();
        let root = controller.model().controls.selected_child.is_none();
        let mut status = StatusLine::for_pane(
            model,
            root && controller.active().is_some_and(|slot| slot.cancelling),
            root && controller.awaiting_user_question(),
        );
        if controller.model().controls.models.is_open() && !status.persistence_failed {
            use zevria_presentation::models::ModelPhase;
            let (icon, activity) = match controller.model().controls.models.phase {
                ModelPhase::Loading => (StatusIcon::Running, "Loading configured models…"),
                ModelPhase::PendingChange { .. } => {
                    (StatusIcon::Running, "Applying model selection…")
                }
                ModelPhase::Cancelling { .. } => {
                    (StatusIcon::Running, "Cancelling model selection…")
                }
                _ => (StatusIcon::Pending, "Choosing a model"),
            };
            status.status = icon;
            status.activity = activity.into();
        } else if !status.persistence_failed
            && root
            && !controller.awaiting_user_question()
            && controller
                .active()
                .is_some_and(|slot| slot.edit.is_recalling())
        {
            status.activity = "Editing message".into();
        }
        let t = palette(cx);
        // Each segment reserves its preferred (untruncated) width plus the
        // gap to the next segment. The flexible spacer has a zero minimum.
        let cache_label = status
            .cached_percent
            .map(|percent| format!("Cache hit {percent:.0}%"));
        let mut preferred = px(2. * style::COLUMN_INSET);
        let text = |value: &str| status_text_width(window, value, FontWeight::NORMAL);
        let mut measure = |width: Pixels| {
            preferred += width + px(SEGMENT_GAP);
        };
        let mut row = style::meta()
            .id("status-bar")
            .test_support()
            .h(px(HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(SEGMENT_GAP))
            .px(px(style::COLUMN_INSET))
            .bg(t.surfaces.panel)
            .border_t_1()
            .border_color(t.surfaces.border)
            .overflow_hidden();
        let label = status.model_label();
        let model_segments = model_segments(&status, cx);
        let model_max_w = px(if self.compact { 220. } else { 420. });
        let full_mode = if status.persistence_failed {
            px(0.)
        } else {
            status_text_width(window, &status.mode, FontWeight::MEDIUM) + px(8.)
        };
        let has_activity_icon = matches!(status.status, StatusIcon::Running | StatusIcon::Failed);
        measure(text(&status.activity) + full_mode + px(if has_activity_icon { 20. } else { 0. }));
        let mut activity = div()
            .id("status-activity")
            .test_support()
            // Long activity can shrink before any inspector chip or Context.
            .max_w(relative(1. / 3.))
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .when(status.status == StatusIcon::Running, |activity| {
                activity.child(
                    style::active_dot(px(12.), accent(model, cx))
                        .id("status-active-dot")
                        .test_support(),
                )
            })
            .when(status.status == StatusIcon::Failed, |activity| {
                activity.child(style::status_icon(
                    status.status,
                    px(12.),
                    accent(model, cx),
                    cx,
                ))
            });
        if !status.persistence_failed {
            activity = activity.child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::MEDIUM)
                    .child(status.mode),
            );
        }
        row = row.child(
            activity.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(if status.persistence_failed {
                        t.feedback.error
                    } else {
                        t.text.secondary
                    })
                    .child(style::observed_text(status.activity)),
            ),
        );
        let plan_open = controller.model().root.workflow.dialog().is_some();
        measure(
            text(&status.profile)
                + status
                    .reasoning
                    .as_ref()
                    .map_or(px(0.), |s| px(5.) + text(&format!("· {s}")))
                + status.service_tier.as_ref().map_or(px(0.), |s| {
                    px(17.) + status_text_width(window, s, FontWeight::MEDIUM)
                })
                + if root {
                    px(2. + 2. * CHIP_INSET)
                } else {
                    px(0.)
                },
        );
        if root {
            let unavailable = controller.model_selection_available().err();
            let tooltip = format!(
                "{label}\nChange model, thinking effort and optional service tier for this session only ({}).{}",
                Shortcut::OPEN_MODELS.label(),
                unavailable.map_or_else(String::new, |reason| format!("\n{reason}"))
            );
            row = row.child(
                Button::new("status-model")
                    .ghost()
                    .small()
                    .h(px(22.))
                    .px(px(CHIP_INSET))
                    .min_w(px(36.))
                    .max_w(model_max_w)
                    .justify_start()
                    .overflow_hidden()
                    .accessibility_label(format!("Change session model settings: {label}"))
                    .tooltip(tooltip)
                    .disabled(unavailable.is_some())
                    .child(model_segments)
                    .on_click(cx.listener(|this, _, _, cx| this.open_models(cx))),
            );
            let jobs = controller.model().root.jobs_inspector().jobs();
            if !jobs.is_empty() {
                let running = jobs
                    .iter()
                    .filter(|job| JobsInspector::can_terminate(job))
                    .count();
                let label = if running == 0 {
                    "Jobs".to_owned()
                } else if running == 1 {
                    "1 job".to_owned()
                } else {
                    format!("{running} jobs")
                };
                measure(panel_chip_width(window, &label, running != 0));
                row = row.child(
                    panel_chip(
                        "status-jobs",
                        "jobs",
                        label,
                        (running != 0).then(|| accent(model, cx)),
                        controller.model().jobs_panel_visible(),
                        Shortcut::TOGGLE_JOBS,
                        cx,
                    )
                    .disabled(plan_open)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller
                            .update(cx, |controller, cx| controller.toggle_jobs(cx));
                    })),
                );
            }
        } else {
            row = row.child(
                div()
                    .id("status-child-model")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(label)
                    .flex()
                    .min_w_0()
                    .max_w(model_max_w)
                    .overflow_hidden()
                    .child(model_segments),
            );
        }
        if *controller.phase() == crate::controller::Phase::Live
            && !controller.model().side_chats.is_empty()
        {
            let running = controller
                .model()
                .side_chats
                .iter()
                .filter(|pane| pane.is_running())
                .count();
            let label = format!("Side Chat {}", controller.model().side_chats.len());
            measure(panel_chip_width(window, &label, running != 0));
            row = row.child(
                panel_chip(
                    "status-side-chat",
                    "side chat",
                    label,
                    (running != 0).then(|| accent(&controller.model().root, cx)),
                    controller.model().controls.side_chat_open,
                    Shortcut::TOGGLE_SIDE_CHAT,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.controller
                        .update(cx, |controller, cx| controller.toggle_side_chat(cx))
                })),
            );
        }
        if !controller.model().children.is_empty() {
            let running = subtasks::active_count(
                controller.model().children.iter().map(|child| child.status),
            );
            let label = subtasks::chip_label(running);
            measure(panel_chip_width(window, &label, running != 0));
            row = row.child(
                panel_chip(
                    "status-subtasks",
                    "subtasks",
                    label,
                    (running != 0).then(|| accent(&controller.model().root, cx)),
                    controller.model().subtasks_panel_visible(),
                    Shortcut::TOGGLE_SUBTASKS,
                    cx,
                )
                .disabled(plan_open)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.controller
                        .update(cx, |controller, cx| controller.toggle_subtasks(cx));
                })),
            );
        }
        row = row.child(div().flex_1().min_w_0());
        if let Some(network) = status.network {
            use gpui_kit::assets::IconName;
            measure(text(&network) + px(18.));
            let detail = network.clone();
            row = row.child(
                div()
                    .id("status-network")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(network.clone())
                    .min_w(px(14.))
                    .max_w(relative(0.25))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_color(t.feedback.warning)
                    .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .child(Icon::new(IconName::TriangleAlert).size(px(12.))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(style::observed_text(network)),
                    ),
            );
        }
        if let Some(context) = status.context {
            let track = if main_width < 500. {
                16.
            } else if self.compact {
                32.
            } else {
                64.
            };
            measure(
                text(&context.percent_label)
                    + px(if context.fraction.is_some() {
                        track + SEGMENT_GAP
                    } else {
                        0.
                    }),
            );
            if let Some(cache) = cache_label
                && preferred + text(&cache) + px(2. * SEGMENT_GAP + 1.) <= px(main_width)
            {
                row = row
                    .child(
                        div()
                            .id("status-cache-hit")
                            .test_support()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(t.text.muted)
                            .child(style::observed_text(cache)),
                    )
                    .child(
                        div()
                            .h(px(12.))
                            .w(px(1.))
                            .flex_shrink_0()
                            .bg(t.surfaces.border),
                    );
            }
            row = row.child(
                div()
                    .id("status-context")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(format!("{}\n{}", context.percent_label, context.detail))
                    .flex()
                    .items_center()
                    .gap(px(SEGMENT_GAP))
                    .flex_shrink_0()
                    .text_color(t.text.muted)
                    .tooltip(move |window, cx| {
                        Tooltip::new(context.detail.clone()).build(window, cx)
                    })
                    .child(
                        div()
                            .id("status-context-label")
                            .test_support()
                            .whitespace_nowrap()
                            .child(style::observed_text(context.percent_label)),
                    )
                    .when_some(context.fraction, |d, fraction| {
                        d.child(
                            div()
                                .id("status-context-gauge")
                                .test_support()
                                .w(px(track))
                                .h(px(3.))
                                .rounded_full()
                                .bg(tones(cx).hairline)
                                .child(
                                    div()
                                        .id("status-context-fill")
                                        .test_support()
                                        .w(relative(fraction))
                                        .h_full()
                                        .rounded_full()
                                        .bg(if context.warning {
                                            t.feedback.warning
                                        } else {
                                            accent(model, cx)
                                        }),
                                ),
                        )
                    }),
            );
        }
        row.into_any_element()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use rig_core::message::Message;
    use zevria_foundation::{ModelProfileRef, SessionMode, TurnId};
    use zevria_model::{ContextTokenSnapshot, ContextTokenSource, TokenUsage};
    use zevria_session_api::SessionEvent as E;

    const TURN: TurnId = TurnId::new(1);

    fn running_model() -> SessionModel {
        let mut model = SessionModel::default();
        model.reduce(E::Turn(TurnEvent::Started {
            turn_id: TURN,
            mode: SessionMode::Build,
            message: Message::user("Check cache usage"),
            references: Vec::new(),
        }));
        model
    }

    fn response_event(input_tokens: u64, cached_tokens: u64, output_tokens: u64) -> E {
        E::Turn(TurnEvent::UsageUpdated {
            turn_id: TURN,
            usage: TokenUsage {
                input_tokens,
                cached_tokens,
                output_tokens,
                total_tokens: input_tokens + output_tokens,
            },
            profile: ModelProfileRef::new("test", "model"),
            model_role: ModelRole::Build,
            input_token_limit: 100_000,
            context_window_tokens: 128_000,
        })
    }

    fn context_event(profile: ModelProfileRef, model_role: ModelRole, tokens: u64) -> E {
        E::Turn(TurnEvent::ContextUsageUpdated {
            turn_id: TURN,
            snapshot: Box::new(ContextTokenSnapshot {
                profile,
                model_role,
                projected_input_tokens: Some(tokens),
                known_input_tokens: tokens,
                unresolved_media: Default::default(),
                source: ContextTokenSource::Exact,
                automatic_trigger: 80_000,
                input_token_limit: 100_000,
                context_window_tokens: 128_000,
            }),
        })
    }

    #[::core::prelude::v1::test]
    fn working_activity_tracks_search_until_sources_are_summarized() {
        use rig_core::message::{
            AssistantContent, AssistantMessage, CallId, ToolCall, ToolFunction, ToolName,
        };
        use zevria_content::{HostedActivity, HostedActivityKind, HostedActivityStatus};
        use zevria_foundation::WEB_SEARCH_TOOL_NAME;
        let mut model = running_model();
        model.reduce(E::Turn(TurnEvent::ModelCallStarted {
            turn_id: TURN,
            call: 1,
        }));
        model.reduce(E::Turn(TurnEvent::Intermediate {
            turn_id: TURN,
            message: Message::Assistant(AssistantMessage::new(vec![AssistantContent::ToolCall(
                ToolCall::new(
                    CallId::from_wire("search"),
                    ToolFunction::new(
                        ToolName::new(WEB_SEARCH_TOOL_NAME).unwrap(),
                        serde_json::json!({"query":"Find the version"}),
                    ),
                ),
            )])),
            attempt_id: None,
        }));
        assert_eq!(working_activity(&model, false), "Searching the web");
        for (status, label) in [
            (HostedActivityStatus::InProgress, "Opening a page"),
            (HostedActivityStatus::Completed, "Summarizing sources"),
        ] {
            model.reduce(E::Turn(TurnEvent::WebSearchProgress {
                turn_id: TURN,
                call_id: "search".into(),
                activity: vec![HostedActivity {
                    kind: HostedActivityKind::WebSearch,
                    item_id: None,
                    output_index: 0,
                    status,
                    action: Some(
                        serde_json::json!({"type":"open_page","url":"https://example.com"}),
                    ),
                }],
            }));
            assert_eq!(working_activity(&model, false), label);
        }
    }

    #[::core::prelude::v1::test]
    fn working_activity_tracks_attached_subtasks_until_they_finish() {
        use rig_core::message::{AssistantContent, CallId, ToolCall, ToolFunction, ToolName};
        use zevria_foundation::{
            LAUNCH_SUBTASKS_TOOL_NAME, SubtaskDescriptor, SubtaskId, SubtaskKind, SubtaskStatus,
        };
        use zevria_session_api::SubtaskEvent;

        let mut model = running_model();
        let name = ToolName::new(LAUNCH_SUBTASKS_TOOL_NAME).unwrap();
        model.reduce(E::Turn(TurnEvent::ModelCallStarted {
            turn_id: TURN,
            call: 1,
        }));
        model.reduce(E::Turn(TurnEvent::Intermediate {
            turn_id: TURN,
            message: Message::from(vec![
                AssistantContent::text("I'll have a subtask review the layout."),
                AssistantContent::ToolCall(ToolCall::from_wire(
                    "launch",
                    ToolFunction::new(name.clone(), serde_json::json!({})),
                )),
            ]),
            attempt_id: None,
        }));
        let id = SubtaskId::new("child");
        model.reduce(E::Subtask(SubtaskEvent::Launched {
            turn_id: TURN,
            call_id: "launch".into(),
            entry_index: 0,
            descriptor: Box::new(SubtaskDescriptor {
                id: id.clone(),
                parent_session_id: "root".into(),
                title: "Review the layout".into(),
                kind: SubtaskKind::Explore,
                workspace: None,
                status: SubtaskStatus::Starting,
            }),
        }));
        model.reduce(E::Turn(TurnEvent::ToolResults {
            turn_id: TURN,
            message: Message::tool_result(CallId::from_wire("launch"), name, "Launched"),
            metadata: vec![],
        }));
        assert_eq!(working_activity(&model, false), "Running subtasks");
        for (status, label) in [
            (SubtaskStatus::Running, "Running subtasks"),
            (SubtaskStatus::Completed, "Waiting for the model"),
        ] {
            model.reduce(E::Subtask(SubtaskEvent::Status {
                turn_id: TURN,
                id: id.clone(),
                status,
            }));
            assert_eq!(working_activity(&model, false), label);
        }
    }

    fn usage_details(status: &StatusLine) -> Vec<&str> {
        status
            .context
            .iter()
            .flat_map(|gauge| gauge.detail.lines().skip(1))
            .collect()
    }

    #[::core::prelude::v1::test]
    fn cache_count_and_rate_match_last_response_rounding() {
        let mut model = running_model();
        for (input, cached, expected_cache, expected_total) in [
            (12_300, 10_200, "cached 10.2k (83%)", "total 14.4k"),
            (1_000, 124, "cached 124 (12%)", "total 3.1k"),
            (1_000, 126, "cached 126 (13%)", "total 3.1k"),
            (12_300, 0, "cached 0 (0%)", "total 14.4k"),
            (12_300, 12_300, "cached 12.3k (100%)", "total 14.4k"),
            (0, 0, "cached 0 (0%)", "total 2.1k"),
            (0, 100, "cached 100 (0%)", "total 2.1k"),
            // Preserve the shared helper's semantics, including no clamping.
            (1_000, 1_200, "cached 1.2k (120%)", "total 3.1k"),
        ] {
            model.reduce(response_event(input, cached, 2_100));
            let status = StatusLine::new(&model, false);
            assert_eq!(usage_details(&status), [expected_cache, expected_total]);
            let percent = status.cached_percent.expect("even a real zero is usage");
            assert!(expected_cache.ends_with(&format!("({percent:.0}%)")));
            assert_eq!(status.context.unwrap().percent_label, "Context —");
        }
    }

    #[::core::prelude::v1::test]
    fn absent_response_usage_has_no_cache_or_total_in_tooltip() {
        let mut model = running_model();
        let empty = StatusLine::new(&model, false);
        assert!(empty.context.is_none());
        assert_eq!(empty.cached_percent, None);
        model.reduce(context_event(
            ModelProfileRef::new("test", "model"),
            ModelRole::Build,
            12_300,
        ));
        let status = StatusLine::new(&model, false);
        assert!(status.context.is_some());
        assert_eq!(status.cached_percent, None);
        assert!(usage_details(&status).is_empty());
    }

    #[::core::prelude::v1::test]
    fn tool_loop_usage_replaces_cache_rate_but_next_context_does_not() {
        let mut model = running_model();
        model.reduce(E::Turn(TurnEvent::ModelCallStarted {
            turn_id: TURN,
            call: 1,
        }));
        model.reduce(response_event(12_300, 10_200, 2_100));
        model.reduce(E::Turn(TurnEvent::Intermediate {
            turn_id: TURN,
            message: Message::assistant("Checking the next tool result"),
            attempt_id: None,
        }));
        model.reduce(E::Turn(TurnEvent::ModelCallStarted {
            turn_id: TURN,
            call: 2,
        }));
        model.reduce(context_event(
            ModelProfileRef::new("test", "model"),
            ModelRole::Build,
            41_000,
        ));
        let status = StatusLine::new(&model, false);
        assert_eq!(
            usage_details(&status),
            ["cached 10.2k (83%)", "total 14.4k"]
        );
        assert_eq!(status.cached_percent, Some(10_200. / 12_300. * 100.));
        let gauge = status.context.unwrap();
        assert_eq!(gauge.detail.lines().next(), Some("next 41k of 128k"));
        assert_eq!(gauge.percent_label, "Context 32%");

        model.reduce(response_event(20_000, 10_000, 3_000));
        let status = StatusLine::new(&model, false);
        assert_eq!(usage_details(&status), ["cached 10k (50%)", "total 23k"]);
        model.reduce(E::Turn(TurnEvent::Completed {
            turn_id: TURN,
            message: Message::assistant("Done"),
            attempt_id: None,
        }));
        // Late usage cannot replace the most recently accepted response.
        model.reduce(response_event(1_000, 0, 1));
        assert_eq!(
            usage_details(&StatusLine::new(&model, false)),
            ["cached 10k (50%)", "total 23k"]
        );
    }

    #[::core::prelude::v1::test]
    fn visible_role_and_authoritative_profile_do_not_leak_cached_usage() {
        let mut model = running_model();
        model.reduce(response_event(12_300, 10_200, 2_100));
        model.reduce(context_event(
            ModelProfileRef::new("test", "plan"),
            ModelRole::Plan,
            5_000,
        ));
        assert_eq!(
            usage_details(&StatusLine::new(&model, false)),
            ["cached 10.2k (83%)", "total 14.4k"]
        );

        // A new authoritative profile clears the old response even if only
        // next-request context is available for that profile so far.
        model.reduce(context_event(
            ModelProfileRef::new("test", "replacement"),
            ModelRole::Build,
            20_000,
        ));
        let status = StatusLine::new(&model, false);
        assert_eq!(status.profile, "test/replacement");
        assert_eq!(status.cached_percent, None);
        assert!(usage_details(&status).is_empty());
        model.reduce(response_event(12_300, 10_200, 2_100));
        model.reduce(E::Turn(TurnEvent::Completed {
            turn_id: TURN,
            message: Message::assistant("Done"),
            attempt_id: None,
        }));
        model.reduce(E::Turn(TurnEvent::ModeChanged {
            mode: SessionMode::Plan,
        }));
        let status = StatusLine::new(&model, false);
        assert_eq!(status.mode, "Plan");
        assert_eq!(status.profile, "test/plan");
        assert!(status.context.is_some());
        assert_eq!(status.cached_percent, None);
        assert!(usage_details(&status).is_empty());
    }

    #[::core::prelude::v1::test]
    fn numbers_and_gauge_threshold() {
        for (n, expected) in [
            (0, "0"),
            (999, "999"),
            (1200, "1.2k"),
            (41000, "41k"),
            (200000, "200k"),
            (1250000, "1.2m"),
        ] {
            assert_eq!(compact_number(n), expected);
        }
        assert!(!ContextGauge::new(80, 100).warning);
        assert!(ContextGauge::new(81, 100).warning);
        assert_eq!(ContextGauge::new(150, 100).fraction, Some(1.));
        assert_eq!(ContextGauge::new(10, 0).fraction, Some(0.));
        let gauge = ContextGauge::new(41_000, 200_000);
        assert_eq!(gauge.detail, "41k of 200k");
        assert_eq!(
            ContextGauge::new(7_900, 272_000).percent_label,
            "Context 3%"
        );
    }
    #[::core::prelude::v1::test]
    fn context_labels_only_mark_estimates() {
        for (source, expected) in [
            (ContextTokenSource::Exact, "next 17.8k of 128k"),
            (ContextTokenSource::UsagePlusDelta, "next ~17.8k of 128k"),
            (ContextTokenSource::LocalEstimate, "next ~17.8k of 128k"),
            (ContextTokenSource::ProviderEstimate, "next ~17.8k of 128k"),
        ] {
            let context = ContextTokenSnapshot {
                profile: ModelProfileRef::new("test", "model"),
                model_role: ModelRole::Build,
                projected_input_tokens: Some(17_800),
                known_input_tokens: 17_800,
                unresolved_media: Default::default(),
                source,
                automatic_trigger: 80_000,
                input_token_limit: 100_000,
                context_window_tokens: 128_000,
            };
            let gauge = ContextGauge::from_snapshot(&context);
            assert_eq!(gauge.detail, expected, "{source:?}");
            assert_eq!(gauge.percent_label, "Context 14%");
            assert_eq!(gauge.fraction, ContextGauge::new(17_800, 128_000).fraction);
            assert!(!gauge.warning);
        }
    }

    #[::core::prelude::v1::test]
    fn incomplete_context_has_no_numeric_gauge_or_threshold_warning() {
        let context = zevria_model::ContextTokenSnapshot {
            profile: zevria_foundation::ModelProfileRef::new("test", "model"),
            model_role: ModelRole::Build,
            projected_input_tokens: None,
            known_input_tokens: 90_000,
            unresolved_media: zevria_model::media_accounting::UnresolvedMedia {
                images: 3,
                ..Default::default()
            },
            source: zevria_model::ContextTokenSource::IncompleteEstimate,
            automatic_trigger: 80_000,
            input_token_limit: 100_000,
            context_window_tokens: 128_000,
        };
        let gauge = ContextGauge::from_snapshot(&context);
        assert_eq!(gauge.fraction, None);
        assert!(!gauge.warning);
        assert_eq!(gauge.percent_label, "Context —");
        assert_eq!(
            gauge.detail,
            "estimated known portion: 90k; 3 unmeasured images"
        );
    }

    #[::core::prelude::v1::test]
    fn authoritative_activity_priority() {
        assert_eq!(
            activity(true, true, true, true, ConversationTail::None),
            "Saving failed. New work is blocked."
        );
        assert_eq!(
            activity(false, true, true, true, ConversationTail::None),
            "Fresh Plan handoff pending"
        );
        assert_eq!(
            activity(false, false, true, true, ConversationTail::None),
            "Plan approval"
        );
        assert_eq!(
            activity(false, false, false, true, ConversationTail::None),
            "Stopping…"
        );
        assert_eq!(
            activity(false, false, false, false, ConversationTail::None),
            "Ready"
        );
    }
}
