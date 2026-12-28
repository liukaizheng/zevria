//! Structured status segments in fixed, viewport-sized slots.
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
    ConversationTail, SessionModel, compaction, session::OperationKind, status_icon::StatusIcon,
    subtasks,
};
#[cfg(test)]
use zevria_session_api::TurnEvent;

pub(super) const HEIGHT: f32 = 28.;
const INDICATOR_W: f32 = style::ICON_SMALL;
const STATUS_GAP: f32 = 8.;
const TELEMETRY_GAP: f32 = 6.;
const NETWORK_MIN_W: f32 = 14.;
const NETWORK_RESERVE_W: f32 = 120.;
const NETWORK_MAX_W: f32 = 320.;
const MIN_CHIP_W: f32 = 36.;
const CHIP_HEIGHT: f32 = 22.;
const PANEL_COUNT: usize = 3; // jobs, side chat, subtasks, in fit priority order
const CHIP_INSET: f32 = 6.;
const MODEL_GAP: f32 = 5.;
const TIER_INSET: f32 = 5.;
const CHIP_CONTENT_GAP: f32 = 4.;
const CHIP_DOT: f32 = 8.;

#[derive(Debug, Clone, PartialEq)]
pub struct ContextStatus {
    pub full_label: String,
    pub compact_label: String,
    pub detail: String,
    pub warning: bool,
}
impl ContextStatus {
    fn new(input: u64, window: u64) -> Self {
        let (full, compact) = zevria_presentation::status::format_context_value(input, window);
        let full_label = format!("Ctx {full}");
        let compact_label = compact.map_or_else(|| full_label.clone(), |pct| format!("Ctx {pct}"));
        Self {
            full_label,
            compact_label,
            detail: format!("{} of {}", compact_number(input), compact_number(window)),
            warning: zevria_presentation::status::StatusSnapshot::context_warning(input, window),
        }
    }
    fn unknown(detail: impl Into<String>) -> Self {
        Self {
            full_label: "Ctx —".into(),
            compact_label: "Ctx —".into(),
            detail: detail.into(),
            warning: false,
        }
    }

    fn from_snapshot(context: &zevria_model::ContextTokenSnapshot) -> Self {
        match context.projected_input_tokens {
            Some(tokens) => {
                let limit = zevria_presentation::status::StatusSnapshot::context_limit(context);
                let mut status = Self::new(tokens, limit);
                let prefix = if context.source.is_estimated() {
                    "next ~"
                } else {
                    "next "
                };
                status.detail.insert_str(0, prefix);
                status
            }
            None => Self {
                full_label: format!("Ctx known {}", compact_number(context.known_input_tokens)),
                compact_label: "Ctx —".into(),
                detail: format!(
                    "estimated known portion: {}; {}",
                    compact_number(context.known_input_tokens),
                    context.unresolved_media.description()
                ),
                warning: false,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CacheStatus {
    pub full_label: String,
    pub compact_label: String,
    pub detail: String,
    pub percent: f64,
}
impl CacheStatus {
    fn from_usage(usage: zevria_model::TokenUsage) -> Self {
        let percent = usage.cached_percent();
        let (full, compact) = zevria_presentation::status::format_cache_value(usage);
        Self {
            full_label: format!("Cache {full}"),
            compact_label: format!("Cache {compact}"),
            detail: format!(
                "cached {} of {} ({percent:.1}%)\ntotal {}",
                compact_number(usage.cached_tokens),
                compact_number(usage.input_tokens),
                compact_number(usage.total_tokens),
            ),
            percent,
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
    pub transport: Option<&'static str>,
    pub cache: Option<CacheStatus>,
    pub context: Option<ContextStatus>,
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
        let cache = snapshot.response.map(CacheStatus::from_usage);
        let mut context = snapshot.context.map(ContextStatus::from_snapshot);
        if let Some(usage) = snapshot.response {
            let percent = usage.cached_percent();
            context
                .get_or_insert_with(|| ContextStatus::unknown("Next context is not available"))
                .detail
                .push_str(&format!(
                    "\ncached {}/{} ({percent:.1}%)\ntotal {}",
                    compact_number(usage.cached_tokens),
                    compact_number(usage.input_tokens),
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
            transport: snapshot.transport_label(),
            cache,
            context,
            network: model.session.network_message().map(|(m, _)| m),
        }
    }

    pub fn model_label(&self) -> String {
        let mut label = self.profile.clone();
        for setting in self
            .reasoning
            .as_deref()
            .into_iter()
            .chain(self.service_tier.as_deref())
            .chain(self.transport)
        {
            label.push_str(" · ");
            label.push_str(setting);
        }
        label
    }
}

fn model_segments(status: &StatusLine, width: Pixels, window: &Window, cx: &App) -> Div {
    let t = palette(cx);
    let reasoning = status.reasoning.as_ref().map(|level| format!("· {level}"));
    // The model slot never expands. Keep the full label in the tooltip and
    // accessibility text even when this optional suffix would cause clipping.
    let transport = status
        .transport
        .map(|label| format!("· {label}"))
        .filter(|label| {
            let text = |value: &str| status_text_width(window, value, FontWeight::NORMAL);
            let mut required = px(2. * (CHIP_INSET + 1.)) + text(&status.profile);
            if let Some(reasoning) = &reasoning {
                required += px(MODEL_GAP) + text(reasoning);
            }
            if let Some(tier) = &status.service_tier {
                required += px(MODEL_GAP + 2. * (TIER_INSET + 1.))
                    + status_text_width(window, tier, FontWeight::MEDIUM);
            }
            required + px(MODEL_GAP) + text(label) <= width
        });
    style::meta()
        .font_weight(FontWeight::NORMAL)
        .flex()
        .items_center()
        .gap(px(MODEL_GAP))
        .min_w_0()
        .w_full()
        .child(
            div()
                .id("status-model-profile")
                .test_support()
                .min_w_0()
                .truncate()
                .text_color(t.text.secondary)
                .child(style::observed_text(status.profile.clone())),
        )
        .when_some(reasoning, |row, reasoning| {
            row.child(
                div()
                    .id("status-reasoning")
                    .test_support()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(t.text.secondary)
                    .child(style::observed_text(reasoning)),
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
                    .px(px(TIER_INSET))
                    .py(px(1.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text.secondary)
                    .child(style::observed_text(tier.clone())),
            )
        })
        .when_some(transport, |row, label| {
            row.child(
                div()
                    .id("status-transport")
                    .test_support()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(t.text.secondary)
                    .child(style::observed_text(label)),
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
    window
        .text_system()
        .shape_line(
            text.to_owned().into(),
            px(style::META.size),
            &[text_style.to_run(text.len())],
            None,
        )
        .width
        .ceil()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ContextDisplay {
    Full,
    Compact,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CacheDisplay {
    Hidden,
    Compact,
    Full,
}

struct StatusMetrics {
    mode_w: Pixels,
    activity_full_w: Pixels,
    activity_thinking_w: Pixels,
    activity_ready_w: Pixels,
    jobs_chip_w: Pixels,
    side_chat_chip_w: Pixels,
    subtasks_chip_w: Pixels,
    cache_full_w: Pixels,
    cache_compact_w: Pixels,
    context_full_w: Pixels,
    context_compact_w: Pixels,
}

impl StatusMetrics {
    fn measure(window: &Window) -> Self {
        let text = |label| status_text_width(window, label, FontWeight::NORMAL);
        let chip = |label| text(label) + px(2. * CHIP_INSET + 2. + CHIP_DOT + CHIP_CONTENT_GAP);
        Self {
            mode_w: ["Build", "Plan", "Review", "Explore"]
                .into_iter()
                .map(|mode| status_text_width(window, mode, FontWeight::MEDIUM))
                .max()
                .unwrap_or_default(),
            activity_full_w: text("Waiting for the model"),
            activity_thinking_w: text("Thinking"),
            activity_ready_w: text("Ready"),
            jobs_chip_w: chip("99 jobs"),
            side_chat_chip_w: chip("Side Chat 9"),
            subtasks_chip_w: chip("99 subtasks"),
            cache_full_w: text("Cache 100.0% (999.9k/999.9k)"),
            cache_compact_w: text("Cache 100.0%"),
            context_full_w: text("Ctx 999.9k/200k (100.0%)"),
            context_compact_w: text("Ctx 100.0%"),
        }
    }
}

// A tier chooses a measured sample, not the current activity text: a change
// from Ready to Thinking must not move the rest of the bar.
struct StatusTier {
    activity_sample: Pixels,
    activity_slack: f32,
    min_status_width: f32,
    model_width: f32,
    divider_margin: f32,
    chip_gap: f32,
}

impl StatusTier {
    fn select(main_width: f32, metrics: &StatusMetrics) -> Self {
        // At full density the gaps and sample stay fixed. Wider tiers only
        // increase the two slot widths and breathing room after the activity.
        let full = Self {
            activity_sample: metrics.activity_full_w,
            activity_slack: 0.,
            min_status_width: 180.,
            model_width: 204.,
            divider_margin: style::SPACE_M,
            chip_gap: style::SPACE_S,
        };
        let compact = Self {
            activity_sample: metrics.activity_thinking_w,
            activity_slack: 16.,
            min_status_width: 124.,
            model_width: 124.,
            divider_margin: 5.,
            chip_gap: style::SPACE_XS,
        };
        if main_width >= 1400. {
            Self {
                activity_slack: 24.,
                min_status_width: 220.,
                model_width: 340.,
                ..full
            }
        } else if main_width >= 1040. {
            Self {
                activity_slack: 8.,
                min_status_width: 196.,
                model_width: 264.,
                ..full
            }
        } else if main_width >= 760. {
            full
        } else if main_width >= 700. {
            Self {
                activity_slack: 24.,
                min_status_width: 132.,
                model_width: 152.,
                ..compact
            }
        } else if main_width >= 560. {
            compact
        } else {
            Self {
                activity_sample: metrics.activity_ready_w,
                activity_slack: 8.,
                min_status_width: 100.,
                model_width: 96.,
                divider_margin: style::SPACE_XS,
                chip_gap: style::SPACE_XS,
            }
        }
    }
}

struct StatusBarLayout {
    inner_w: Pixels,
    status_w: Pixels,
    model_w: Pixels,
    divider_margin: Pixels,
    chip_gap: Pixels,
}

impl StatusBarLayout {
    fn compute(main_width: f32, metrics: &StatusMetrics) -> Self {
        let prefix = px(INDICATOR_W + 2. * STATUS_GAP) + metrics.mode_w;
        let tier = StatusTier::select(main_width, metrics);
        let status_w = (prefix + tier.activity_sample + px(tier.activity_slack))
            .max(px(tier.min_status_width));
        Self {
            inner_w: px(main_width - 2. * style::COLUMN_INSET),
            status_w,
            model_w: px(tier.model_width),
            divider_margin: px(tier.divider_margin),
            chip_gap: px(tier.chip_gap),
        }
    }

    fn divider_w(&self) -> Pixels {
        px(1.) + self.divider_margin * 2.
    }

    fn remaining_before_telemetry(&self) -> Pixels {
        self.inner_w - self.status_w - self.model_w - self.divider_w() * 2. - px(TELEMETRY_GAP)
    }

    fn context_display(&self, metrics: &StatusMetrics) -> ContextDisplay {
        let min_middle = (px(PANEL_COUNT as f32 * MIN_CHIP_W)
            + self.chip_gap * (PANEL_COUNT - 1) as f32
            + px(NETWORK_MIN_W))
        .max(metrics.side_chat_chip_w + px(NETWORK_MIN_W));
        if self.remaining_before_telemetry() - metrics.context_full_w >= min_middle {
            ContextDisplay::Full
        } else {
            ContextDisplay::Compact
        }
    }

    fn context_w(&self, metrics: &StatusMetrics) -> Pixels {
        match self.context_display(metrics) {
            ContextDisplay::Full => metrics.context_full_w,
            ContextDisplay::Compact => metrics.context_compact_w,
        }
    }

    fn middle_budget(&self, metrics: &StatusMetrics) -> Pixels {
        // Reserve Context even before the first usage snapshot. Its arrival must
        // not evict a chip that was just visible in the same width tier.
        self.remaining_before_telemetry() - self.context_w(metrics)
    }

    fn panel_widths(
        &self,
        metrics: &StatusMetrics,
        present: [bool; PANEL_COUNT],
    ) -> ([Pixels; PANEL_COUNT], Pixels) {
        // Preserve whole click targets at narrow widths or with wider system
        // fonts. Only the set of available panels affects this fit, never
        // their labels or whether the running dot is painted.
        let preferred = [
            metrics.jobs_chip_w,
            metrics.side_chat_chip_w,
            metrics.subtasks_chip_w,
        ];
        let min = px(MIN_CHIP_W);
        let mut room = self.middle_budget(metrics) - px(NETWORK_MIN_W);
        let mut gaps = px(0.);
        let mut any = false;
        let mut extra = px(0.);
        let fitted = std::array::from_fn(|index| {
            let gap = if any { self.chip_gap } else { px(0.) };
            if !present[index] || room < min + gap {
                return None;
            }
            room -= min + gap;
            gaps += gap;
            any = true;
            let additional = (preferred[index] - min).max(px(0.));
            extra += additional;
            Some(additional)
        });
        let scale = if extra > room && extra > px(0.) {
            f32::from(room) / f32::from(extra)
        } else {
            1.
        };
        let widths =
            fitted.map(|additional| additional.map_or(px(0.), |w| min + (w * scale).floor()));
        let total = widths.iter().fold(gaps, |used, &width| used + width);
        (widths, total)
    }

    fn cache_display(
        &self,
        metrics: &StatusMetrics,
        chips_w: Pixels,
        has_network: bool,
    ) -> CacheDisplay {
        if self.context_display(metrics) != ContextDisplay::Full {
            return CacheDisplay::Hidden;
        }
        let network_w = if has_network {
            px(NETWORK_RESERVE_W)
                + if chips_w > px(0.) {
                    self.chip_gap
                } else {
                    px(0.)
                }
        } else {
            px(0.)
        };
        let mut budget = self.middle_budget(metrics);
        if chips_w == px(0.) && !has_network {
            // An empty middle has no divider before it.
            budget += self.divider_w();
        }
        let used = chips_w + network_w + self.divider_w();
        if used + metrics.cache_full_w <= budget {
            CacheDisplay::Full
        } else if used + metrics.cache_compact_w <= budget {
            CacheDisplay::Compact
        } else {
            CacheDisplay::Hidden
        }
    }
}

fn zone_divider(margin: Pixels, cx: &App) -> Div {
    div()
        .h(px(12.))
        .w(px(1.))
        .mx(margin)
        .flex_shrink_0()
        .bg(palette(cx).surfaces.border)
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
    let operation = model.session.operation_kind();
    match operation {
        Some(OperationKind::ModelManagement) => return "Choosing a model".into(),
        Some(OperationKind::ModeManagement) => return "Switching mode".into(),
        _ => {}
    }
    if cancelling {
        return "Stopping".into();
    }
    if let Some(task) = model.session.pending_opening() {
        return format!("Starting {task}");
    }
    let streamed = match model.tail(Instant::now()) {
        ConversationTail::Compacting { .. } => return "Compacting".into(),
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
            message: zevria_foundation::message::Message::Assistant(message),
            ..
        } => message.content.iter().rev().find_map(|part| match part {
            zevria_foundation::message::AssistantContent::Reasoning(reasoning)
                if zevria_content::reasoning::readable_parts(reasoning)
                    .next()
                    .is_some() =>
            {
                Some("Thinking")
            }
            zevria_foundation::message::AssistantContent::Text(text)
                if !text.text.trim().is_empty() =>
            {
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
    let waiting = match operation {
        Some(OperationKind::AuthoritativeImplementationReview) => "Reviewing implementation",
        Some(OperationKind::AuthoritativeImplementationFix) => "Fixing implementation",
        Some(OperationKind::ImplementationReviewRequest) => "Checking linked Plan session",
        Some(OperationKind::ImplementationFixRequest) => "Checking fix authorization",
        _ => "Waiting for the model",
    };
    streamed.unwrap_or(waiting).into()
}

pub fn compact_number(n: u64) -> String {
    zevria_presentation::status::compact_token_count(n)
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
) -> impl IntoElement + ParentElement {
    let t = palette(cx);
    let indicator = if animate {
        div()
            .id((ElementId::from(id), "spinner"))
            .test_support()
            .flex()
            .child(style::running_spinner(px(INDICATOR_W), active_ink, cx))
    } else {
        style::active_dot(px(INDICATOR_W), active_ink)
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
        .pl(px(style::SPACE_XS))
        .gap(px(style::SPACE_M))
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
    (id, name): (&'static str, &str),
    label: String,
    width: Pixels,
    running_ink: Option<Hsla>,
    selected: bool,
    shortcut: Shortcut,
    cx: &App,
) -> Button {
    let t = palette(cx);
    let action = if selected { "Hide" } else { "Show" };
    let mut tooltip = format!("{action} {name} ({})", shortcut.label());
    if !label.eq_ignore_ascii_case(name) {
        tooltip.push('\n');
        tooltip.push_str(&label);
    }
    Button::new(id)
        .ghost()
        .small()
        .h(px(CHIP_HEIGHT))
        .w(width)
        .flex_shrink_0()
        .justify_center()
        .overflow_hidden()
        .px(px(CHIP_INSET))
        .rounded(px(style::RADIUS_S))
        .bg(if selected {
            tones(cx).list_selected
        } else {
            t.surfaces.overlay
        })
        .aria_expanded(selected)
        .tooltip(tooltip)
        .accessibility_label(format!("{action} {name}: {label}"))
        .when_some(running_ink, |button, ink| {
            button.child(
                style::active_dot(px(CHIP_DOT), ink)
                    .flex_shrink_0()
                    .id("panel-chip-active")
                    .test_support(),
            )
        })
        .child(
            style::meta()
                .font_weight(FontWeight::NORMAL)
                .min_w_0()
                .truncate()
                .text_color(if running_ink.is_some() {
                    t.text.secondary
                } else {
                    t.text.muted
                })
                .child(label),
        )
}

fn activity_slot(
    status: &StatusLine,
    width: Pixels,
    mode_w: Pixels,
    ink: Hsla,
    cx: &App,
) -> impl IntoElement + use<> {
    let t = palette(cx);
    let detail = if status.persistence_failed {
        status.activity.clone()
    } else {
        format!("{} {}", status.mode, status.activity)
    };
    div()
        .id("status-activity")
        .test_support()
        .w(width)
        .flex_shrink_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(STATUS_GAP))
        .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
        .child(
            div()
                .w(px(INDICATOR_W))
                .flex_shrink_0()
                .flex()
                .items_center()
                .when(status.status == StatusIcon::Running, |d| {
                    d.child(
                        style::active_dot(px(INDICATOR_W), ink)
                            .id("status-active-dot")
                            .test_support(),
                    )
                })
                .when(status.status == StatusIcon::Failed, |d| {
                    d.child(style::status_icon(status.status, px(INDICATOR_W), ink, cx))
                }),
        )
        .when(!status.persistence_failed, |d| {
            d.child(
                div()
                    .id("status-mode")
                    .test_support()
                    .w(mode_w)
                    .flex_shrink_0()
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .child(style::observed_text(status.mode.clone())),
            )
        })
        .child(
            div()
                .id("status-activity-text")
                .test_support()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(if status.persistence_failed {
                    t.feedback.error
                } else {
                    t.text.secondary
                })
                .child(style::observed_text(status.activity.clone())),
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
        let cancelling = root && controller.active().is_some_and(|slot| slot.cancelling);
        let animate = !controller.capturing_dialog();
        let id = "turn-live-activity";
        let strip = match model.tail(model.session.observed_at()) {
            ConversationTail::Compacting { trigger, elapsed } if !cancelling => {
                let t = palette(cx);
                // Keep the dock at its normal height: trim the explanation before
                // the status or clock when the conversation column narrows.
                live_activity_row(
                    id,
                    compaction::COMPACTING.into(),
                    t.feedback.info,
                    animate,
                    cx,
                )
                .child(
                    style::LABEL
                        .apply(div())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text.muted)
                        .child(style::observed_text(compaction::activity_hint(trigger))),
                )
                .child(
                    style::step_icon(gpui_kit::assets::IconName::FoldHorizontal, t.feedback.info)
                        .flex_shrink_0(),
                )
                .child(style::step_badge(
                    format!("{}s", elapsed.as_secs()),
                    t.text.secondary,
                ))
            }
            _ => live_activity_row(
                id,
                working_activity(model, cancelling),
                accent(model, cx),
                animate,
                cx,
            ),
        };
        Some(
            div()
                .flex_shrink_0()
                .w_full()
                .bg(palette(cx).surfaces.canvas)
                .px(px(style::COLUMN_INSET))
                .pt(px(style::SPACE_S))
                .when(!has_bottom_dock, |d| d.pb(px(style::SPACE_M)))
                .child(style::Measure::column().child(strip))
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
        let picker = &controller.model().controls.models;
        let next_model = root.then(|| picker.deferred_status()).flatten();
        if picker.is_open() && !picker.turn_bound() && !status.persistence_failed {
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
        let ink = accent(model, cx);
        let metrics = StatusMetrics::measure(window);
        let layout = StatusBarLayout::compute(main_width, &metrics);
        let label = status.model_label();
        let pending_label = next_model.map(|next| format!("Current: {label} · {next}"));
        let model_segments = model_segments(&status, layout.model_w, window, cx);
        let model_slot = div()
            .id("status-model-slot")
            .test_support()
            .w(layout.model_w)
            .flex_shrink_0()
            .flex()
            .items_center()
            .overflow_hidden();
        let model_slot = if root {
            let unavailable = controller.model_selection_available().err();
            let tooltip = format!(
                "{label}\nChange model, thinking effort and optional service tier for this session only ({}).{}",
                Shortcut::OPEN_MODELS.label(),
                unavailable.map_or_else(String::new, |reason| format!("\n{reason}"))
            );
            model_slot.child(
                Button::new("status-model")
                    .ghost()
                    .small()
                    .h(px(CHIP_HEIGHT))
                    .px(px(CHIP_INSET))
                    .w_full()
                    .min_w(px(MIN_CHIP_W))
                    .justify_start()
                    .overflow_hidden()
                    .accessibility_label(format!("Change session model settings: {label}"))
                    .tooltip(tooltip)
                    .disabled(unavailable.is_some())
                    .child(model_segments)
                    .on_click(cx.listener(|this, _, _, cx| this.open_models(cx))),
            )
        } else {
            model_slot.child(
                div()
                    .id("status-child-model")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(label.clone())
                    .px(px(CHIP_INSET))
                    .w_full()
                    .overflow_hidden()
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                    .child(model_segments),
            )
        };

        let mut chips = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(layout.chip_gap);
        let jobs = controller.model().root.jobs_inspector();
        let ([jobs_w, side_chat_w, subtasks_w], chips_w) = layout.panel_widths(
            &metrics,
            [
                root && !jobs.entries().is_empty(),
                *controller.phase() == crate::controller::Phase::Live
                    && !controller.model().side_chats.is_empty(),
                !controller.model().children.is_empty(),
            ],
        );
        let plan_open = controller.model().root.workflow.dialog().is_some();
        if jobs_w > px(0.) {
            let running = jobs.running_count();
            let label = if running == 0 {
                "Jobs".to_owned()
            } else if running == 1 {
                "1 job".to_owned()
            } else {
                format!("{running} jobs")
            };
            chips = chips.child(
                panel_chip(
                    ("status-jobs", "jobs"),
                    label,
                    jobs_w,
                    (running != 0).then_some(ink),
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
        if side_chat_w > px(0.) {
            let running = controller
                .model()
                .side_chats
                .iter()
                .filter(|pane| pane.is_running() || pane.queue.is_running_nonempty())
                .count();
            let label = format!("Side Chat {}", controller.model().side_chats.len());
            chips = chips.child(
                panel_chip(
                    ("status-side-chat", "side chat"),
                    label,
                    side_chat_w,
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
        if subtasks_w > px(0.) {
            let running = subtasks::active_count(
                controller
                    .model()
                    .children
                    .iter()
                    .map(|child| child.state.status),
            );
            let label = subtasks::chip_label(running);
            chips = chips.child(
                panel_chip(
                    ("status-subtasks", "subtasks"),
                    label,
                    subtasks_w,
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
        let has_network = status.network.is_some();
        let has_middle = chips_w > px(0.) || has_network;
        let context_display = layout.context_display(&metrics);
        let cache_display = layout.cache_display(&metrics, chips_w, has_network);
        let activity = activity_slot(&status, layout.status_w, metrics.mode_w, ink, cx);
        let mut middle = div()
            .id("status-middle")
            .test_support()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .child(chips);
        if let Some(network) = status.network {
            use gpui_kit::assets::IconName;
            let detail = network.clone();
            // Leave a gap from the chips unless only the glyph fits.
            let gap = (layout.middle_budget(&metrics) - chips_w - px(NETWORK_MIN_W))
                .max(px(0.))
                .min(layout.chip_gap);
            middle = middle.when(chips_w > px(0.), |d| d.gap(gap)).child(
                div()
                    .id("status-network")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(network.clone())
                    .ml_auto()
                    .min_w(px(NETWORK_MIN_W))
                    .max_w(px(NETWORK_MAX_W))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(style::SPACE_S))
                    .text_color(t.feedback.warning)
                    .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .child(Icon::new(IconName::TriangleAlert).size(px(style::ICON_SMALL))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(style::observed_text(network)),
                    ),
            );
        }
        let mut row = style::meta()
            .id("status-bar")
            .test_support()
            .h(px(HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px(px(style::COLUMN_INSET))
            .bg(t.surfaces.panel)
            .border_t_1()
            .border_color(t.surfaces.border)
            .overflow_hidden()
            .child(activity)
            .child(zone_divider(layout.divider_margin, cx))
            .child(model_slot)
            .when(has_middle, |row| {
                row.child(
                    zone_divider(layout.divider_margin, cx)
                        .id("status-middle-divider")
                        .test_support(),
                )
            })
            .child(middle);
        if let Some(context) = status.context {
            row = row.child(div().w(px(TELEMETRY_GAP)).flex_shrink_0());
            if let Some(cache) = status.cache
                && let Some((cache_label, cache_w)) = match cache_display {
                    CacheDisplay::Full => Some((cache.full_label, metrics.cache_full_w)),
                    CacheDisplay::Compact => Some((cache.compact_label, metrics.cache_compact_w)),
                    CacheDisplay::Hidden => None,
                }
            {
                let cache_detail = cache.detail;
                row = row
                    .child(
                        div()
                            .id("status-cache-hit")
                            .test_support()
                            .role(Role::Group)
                            .aria_label(format!("{cache_label}\n{cache_detail}"))
                            .min_w(cache_w)
                            .flex_shrink_0()
                            .text_right()
                            .whitespace_nowrap()
                            .text_color(t.text.muted)
                            .tooltip(move |window, cx| {
                                Tooltip::new(cache_detail.clone()).build(window, cx)
                            })
                            .child(style::observed_text(cache_label)),
                    )
                    .child(zone_divider(layout.divider_margin, cx));
            }
            let (context_label, context_w) = match context_display {
                ContextDisplay::Full => (context.full_label, metrics.context_full_w),
                ContextDisplay::Compact => (context.compact_label, metrics.context_compact_w),
            };
            row = row.child(
                div()
                    .id("status-context")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(format!("{context_label}\n{}", context.detail))
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .text_color(if context.warning {
                        t.feedback.warning
                    } else {
                        t.text.muted
                    })
                    .tooltip(move |window, cx| {
                        Tooltip::new(context.detail.clone()).build(window, cx)
                    })
                    .child(
                        div()
                            .id("status-context-label")
                            .test_support()
                            .min_w(context_w)
                            .flex_shrink_0()
                            .text_right()
                            .whitespace_nowrap()
                            .child(style::observed_text(context_label)),
                    ),
            );
        }
        if let Some(state) = pending_label {
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .child(row)
                .child(
                    Button::new("status-next-model")
                        .ghost()
                        .small()
                        .w_full()
                        .h(px(24.))
                        .justify_start()
                        .px(px(style::COLUMN_INSET))
                        .overflow_hidden()
                        .accessibility_label(state.clone())
                        .tooltip(state.clone())
                        .disabled(controller.model_selection_available().is_err())
                        .child(style::meta().truncate().child(style::observed_text(state)))
                        .on_click(cx.listener(|this, _, _, cx| this.open_models(cx))),
                )
                .into_any_element()
        } else {
            row.into_any_element()
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use zevria_foundation::message::Message;
    use zevria_foundation::{ModelProfileRef, SessionMode, TurnId};
    use zevria_model::{ContextTokenSnapshot, ContextTokenSource, TokenUsage};
    use zevria_session_api::SessionEvent as E;

    const TURN: TurnId = TurnId::new(1);

    #[::core::prelude::v1::test]
    fn status_layout_tiers_preserve_width_budgets() {
        let metrics = StatusMetrics {
            mode_w: px(36.),
            activity_full_w: px(107.),
            activity_thinking_w: px(42.),
            activity_ready_w: px(28.),
            jobs_chip_w: px(67.),
            side_chat_chip_w: px(82.),
            subtasks_chip_w: px(83.),
            cache_full_w: px(158.),
            cache_compact_w: px(68.),
            context_full_w: px(132.),
            context_compact_w: px(56.),
        };
        // Check both sides of every transition, including fonts for which
        // measured activity plus slack, not the slot minimum, controls width.
        let large = StatusMetrics {
            activity_ready_w: px(50.),
            activity_thinking_w: px(90.),
            activity_full_w: px(210.),
            ..metrics
        };
        for (width, min, measured, model, margin, gap) in [
            (559., 100., 122., 96., 4., 4.),
            (560., 124., 170., 124., 5., 4.),
            (699., 124., 170., 124., 5., 4.),
            (700., 132., 178., 152., 5., 4.),
            (759., 132., 178., 152., 5., 4.),
            (760., 180., 274., 204., 8., 6.),
            (1039., 180., 274., 204., 8., 6.),
            (1040., 196., 282., 264., 8., 6.),
            (1399., 196., 282., 264., 8., 6.),
            (1400., 220., 298., 340., 8., 6.),
        ] {
            let layout = StatusBarLayout::compute(width, &metrics);
            assert_eq!(layout.status_w, px(min), "{width}");
            assert_eq!(
                StatusBarLayout::compute(width, &large).status_w,
                px(measured),
                "{width}"
            );
            assert_eq!(layout.model_w, px(model));
            assert_eq!(layout.divider_margin, px(margin));
            assert_eq!(layout.chip_gap, px(gap));
        }
        let mut previous = StatusBarLayout::compute(440., &metrics);
        for width in [
            440., 484., 560., 665.6, 700., 710.4, 720., 760., 984., 1040., 1184., 1400., 1664.,
        ] {
            let layout = StatusBarLayout::compute(width, &metrics);
            assert!(layout.status_w >= previous.status_w, "{width}: status");
            assert!(layout.model_w >= previous.model_w, "{width}: model");
            assert!(
                layout.status_w
                    >= px(INDICATOR_W + 2. * STATUS_GAP)
                        + metrics.mode_w
                        + metrics.activity_ready_w
            );
            assert!(
                layout.middle_budget(&metrics) >= metrics.side_chat_chip_w + px(NETWORK_MIN_W),
                "{width}: at least one chip plus an alert glyph"
            );
            previous = layout;
        }
        // Narrow panes fall back to compact Context and hide Cache.
        let narrow = StatusBarLayout::compute(440., &metrics);
        assert_eq!(narrow.context_display(&metrics), ContextDisplay::Compact);
        assert_eq!(
            narrow.cache_display(&metrics, px(0.), false),
            CacheDisplay::Hidden
        );

        let docked = StatusBarLayout::compute(665.6, &metrics);
        assert_eq!(docked.context_display(&metrics), ContextDisplay::Full);
        let chips = metrics.jobs_chip_w
            + metrics.side_chat_chip_w
            + metrics.subtasks_chip_w
            + docked.chip_gap * 2.;
        assert_eq!(
            docked.cache_display(&metrics, px(0.), false),
            CacheDisplay::Full
        );
        assert_eq!(
            docked.cache_display(&metrics, metrics.subtasks_chip_w, false),
            CacheDisplay::Compact
        );
        assert_eq!(
            docked.cache_display(&metrics, chips, true),
            CacheDisplay::Hidden
        );

        let wide = StatusBarLayout::compute(1400., &metrics);
        assert_eq!(wide.context_display(&metrics), ContextDisplay::Full);
        assert_eq!(
            wide.cache_display(&metrics, chips, true),
            CacheDisplay::Full
        );
        assert_eq!(
            wide.panel_widths(&metrics, [true; 3]).0,
            [
                metrics.jobs_chip_w,
                metrics.side_chat_chip_w,
                metrics.subtasks_chip_w
            ]
        );

        let compact = StatusBarLayout::compute(560., &metrics);
        assert_eq!(compact.context_display(&metrics), ContextDisplay::Compact);
        let (widths, used) = compact.panel_widths(&metrics, [true; 3]);
        assert!(widths.iter().all(|&width| width >= px(MIN_CHIP_W)));
        assert!(used < chips);
        assert!(used + px(NETWORK_MIN_W) <= compact.middle_budget(&metrics));
    }

    fn running_model() -> SessionModel {
        let mut model = SessionModel::default();
        model.reduce(E::Turn(TurnEvent::Started {
            turn_id: TURN,
            mode: SessionMode::Build,
            message: Message::user("Check cache usage"),
            file_selections: Default::default(),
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
    fn working_activity_tracks_review_and_fix_in_their_execution_sessions() {
        use zevria_session_api::PlanEvent;
        use zevria_workflow::{PlanFixId, PlanImplementationId, PlanReviewId};

        let review_id = PlanReviewId::new();
        let implementation_id = PlanImplementationId::new();
        let mut review = SessionModel::default();
        review.reduce(E::Plan(PlanEvent::ImplementationReviewStarted {
            turn_id: TURN,
            review_id,
            implementation_id,
            build_session_id: "build-session".into(),
            prompt: zevria_workflow::IMPLEMENTATION_REVIEW_PROMPT.into(),
        }));
        assert_eq!(working_activity(&review, false), "Reviewing implementation");
        review.reduce(E::Turn(TurnEvent::ModelCallStarted {
            turn_id: TURN,
            call: 1,
        }));
        assert_eq!(working_activity(&review, false), "Reviewing implementation");

        let mut fix = SessionModel::default();
        let fix_id = PlanFixId::new();
        fix.reduce(E::Plan(PlanEvent::ImplementationFixStarted {
            turn_id: TURN,
            fix_id,
            review_id,
            implementation_id,
            build_session_id: "build-session".into(),
            prompt: "# Fix
Review comments"
                .into(),
        }));
        assert_eq!(working_activity(&fix, false), "Fixing implementation");
        fix.reduce(E::Turn(TurnEvent::ModelCallStarted {
            turn_id: TURN,
            call: 1,
        }));
        assert_eq!(working_activity(&fix, false), "Fixing implementation");
        assert_eq!(working_activity(&fix, true), "Stopping");
    }

    #[::core::prelude::v1::test]
    fn working_activity_tracks_search_until_sources_are_summarized() {
        use zevria_content::{HostedActivity, HostedActivityKind, HostedActivityStatus};
        use zevria_foundation::WEB_SEARCH_TOOL_NAME;
        use zevria_foundation::message::{
            AssistantContent, AssistantMessage, CallId, ToolCall, ToolFunction, ToolName,
        };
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
        use zevria_foundation::message::{
            AssistantContent, CallId, ToolCall, ToolFunction, ToolName,
        };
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
        for (input, cached, expected_full, expected_compact, expected_tooltip, expected_total) in [
            (
                403_000,
                399_300,
                "Cache 99.1% (399.3k/403k)",
                "Cache 99.1%",
                "cached 399.3k/403k (99.1%)",
                "total 405.1k",
            ),
            (
                12_300,
                10_200,
                "Cache 82.9% (10.2k/12.3k)",
                "Cache 82.9%",
                "cached 10.2k/12.3k (82.9%)",
                "total 14.4k",
            ),
            (
                1_000,
                124,
                "Cache 12.4% (124/1k)",
                "Cache 12.4%",
                "cached 124/1k (12.4%)",
                "total 3.1k",
            ),
            (
                12_300,
                0,
                "Cache 0.0% (0/12.3k)",
                "Cache 0.0%",
                "cached 0/12.3k (0.0%)",
                "total 14.4k",
            ),
            (
                12_300,
                12_300,
                "Cache 100.0% (12.3k/12.3k)",
                "Cache 100.0%",
                "cached 12.3k/12.3k (100.0%)",
                "total 14.4k",
            ),
            (
                0,
                0,
                "Cache 0.0% (0/0)",
                "Cache 0.0%",
                "cached 0/0 (0.0%)",
                "total 2.1k",
            ),
            (
                0,
                100,
                "Cache 0.0% (100/0)",
                "Cache 0.0%",
                "cached 100/0 (0.0%)",
                "total 2.1k",
            ),
            // Preserve the shared helper's semantics, including no clamping.
            (
                1_000,
                1_200,
                "Cache 120.0% (1.2k/1k)",
                "Cache 120.0%",
                "cached 1.2k/1k (120.0%)",
                "total 3.1k",
            ),
        ] {
            model.reduce(response_event(input, cached, 2_100));
            let status = StatusLine::new(&model, false);
            assert_eq!(usage_details(&status), [expected_tooltip, expected_total]);
            let cache = status.cache.expect("even a real zero is usage");
            assert_eq!(cache.full_label, expected_full);
            assert_eq!(cache.compact_label, expected_compact);
            assert_eq!(status.context.unwrap().full_label, "Ctx —");
        }
    }

    #[::core::prelude::v1::test]
    fn absent_response_usage_has_no_cache_or_total_in_tooltip() {
        let mut model = running_model();
        let empty = StatusLine::new(&model, false);
        assert!(empty.context.is_none());
        assert_eq!(empty.cache, None);
        model.reduce(context_event(
            ModelProfileRef::new("test", "model"),
            ModelRole::Build,
            12_300,
        ));
        let status = StatusLine::new(&model, false);
        assert!(status.context.is_some());
        assert_eq!(status.cache, None);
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
            ["cached 10.2k/12.3k (82.9%)", "total 14.4k"]
        );
        assert_eq!(
            status.cache.as_ref().map(|c| c.percent),
            Some(10_200. / 12_300. * 100.)
        );
        let context = status.context.unwrap();
        assert_eq!(context.detail.lines().next(), Some("next 41k of 128k"));
        assert_eq!(context.full_label, "Ctx 41k/128k (32.0%)");
        assert_eq!(context.compact_label, "Ctx 32.0%");

        model.reduce(response_event(20_000, 10_000, 3_000));
        let status = StatusLine::new(&model, false);
        assert_eq!(
            usage_details(&status),
            ["cached 10k/20k (50.0%)", "total 23k"]
        );
        model.reduce(E::Turn(TurnEvent::Completed {
            turn_id: TURN,
            message: Message::assistant("Done"),
            attempt_id: None,
        }));
        // Late usage cannot replace the most recently accepted response.
        model.reduce(response_event(1_000, 0, 1));
        assert_eq!(
            usage_details(&StatusLine::new(&model, false)),
            ["cached 10k/20k (50.0%)", "total 23k"]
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
            ["cached 10.2k/12.3k (82.9%)", "total 14.4k"]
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
        assert_eq!(status.cache, None);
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
        assert_eq!(status.cache, None);
        assert!(usage_details(&status).is_empty());
    }

    #[::core::prelude::v1::test]
    fn numbers_and_warning_threshold() {
        for (n, expected) in [
            (0, "0"),
            (999, "999"),
            (1_200, "1.2k"),
            (41_000, "41k"),
            (200_000, "200k"),
            (1_000_000, "1M"),
            (1_250_000, "1.2M"),
        ] {
            assert_eq!(compact_number(n), expected);
        }
        assert!(!ContextStatus::new(80, 100).warning);
        assert!(ContextStatus::new(81, 100).warning);
        assert_eq!(
            ContextStatus::new(150, 100).full_label,
            "Ctx 150/100 (150.0%)"
        );
        assert_eq!(ContextStatus::new(10, 0).full_label, "Ctx 10/0");
        assert_eq!(ContextStatus::new(10, 0).compact_label, "Ctx 10/0");
        assert!(!ContextStatus::new(10, 0).warning);
        let ctx = ContextStatus::new(41_000, 200_000);
        assert_eq!(ctx.detail, "41k of 200k");
        assert_eq!(ctx.full_label, "Ctx 41k/200k (20.5%)");
        assert_eq!(ctx.compact_label, "Ctx 20.5%");
        assert_eq!(
            ContextStatus::new(400_200, 1_000_000).full_label,
            "Ctx 400.2k/1M (40.0%)"
        );
    }

    #[::core::prelude::v1::test]
    fn context_labels_only_mark_estimates_in_tooltip_detail() {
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
            let status = ContextStatus::from_snapshot(&context);
            assert_eq!(status.detail, expected, "{source:?}");
            assert_eq!(status.full_label, "Ctx 17.8k/128k (13.9%)");
            assert_eq!(status.compact_label, "Ctx 13.9%");
            assert!(!status.warning);
        }
    }

    #[::core::prelude::v1::test]
    fn incomplete_context_has_no_percentage_or_threshold_warning() {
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
        let status = ContextStatus::from_snapshot(&context);
        assert!(!status.warning);
        assert_eq!(status.full_label, "Ctx known 90k");
        assert_eq!(status.compact_label, "Ctx —");
        assert_eq!(
            status.detail,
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
