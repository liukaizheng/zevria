//! Semantic pane status views and fixed-column one-row rendering.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use zevria_foundation::{ModelProfileRef, ModelRole};
use zevria_model::{ContextTokenSnapshot, TokenUsage};

use crate::text::{display_width, truncate_display_width};
use crate::theme::theme;

const DIVIDER: &str = " │ ";
const DIV_W: usize = 3;
const SEPARATOR: &str = " · ";
const JOBS_W: usize = 7;
const SUBTASKS_W: usize = 11;
const SIDE_CHATS_W: usize = 12;
const COUNT_GAP: usize = 2;
const TELEMETRY_GAP: usize = 1;
const CACHE_W: usize = 11;
const CONTEXT_W: usize = 20;
const ACP_CONTEXT_W: usize = 21; // "context 128.0k/200.0k"

/// Provider-neutral context accounting supplied by an external ACP worker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ExternalContextUsage {
    pub(crate) used: u64,
    pub(crate) size: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum StatusAccent {
    #[default]
    Build,
    Plan,
    Review,
    Explore,
    Inspect,
}

impl StatusAccent {
    pub(crate) const fn for_role(role: Option<ModelRole>) -> Self {
        match role {
            Some(ModelRole::Build | ModelRole::Builder) => Self::Build,
            Some(ModelRole::Plan) => Self::Plan,
            Some(ModelRole::Review) => Self::Review,
            Some(ModelRole::Explore) => Self::Explore,
            None => Self::Inspect,
        }
    }

    pub(crate) fn color(self) -> Color {
        match self {
            Self::Build => theme().workflow.build,
            Self::Plan => theme().workflow.plan,
            Self::Review => theme().workflow.review,
            Self::Explore => theme().workflow.explore,
            Self::Inspect => theme().roles.tools,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum StatusTone {
    #[default]
    Normal,
    Warning,
}

/// One semantic status snapshot. Rendering owns all adaptive compression.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StatusBarView {
    pub(crate) jobs: usize,
    pub(crate) subtasks: usize,
    pub(crate) side_chats: usize,
    pub(crate) primary: String,
    pub(crate) accent: StatusAccent,
    pub(crate) tone: StatusTone,
    /// The ordinary pane state when a warning takes over the primary segment.
    pub(crate) detail: Option<String>,
    pub(crate) profile: Option<ModelProfileRef>,
    pub(crate) reasoning: Option<zevria_foundation::ReasoningLevel>,
    pub(crate) service_tier: Option<zevria_foundation::ServiceTier>,
    pub(crate) context: Option<ContextTokenSnapshot>,
    pub(crate) response: Option<TokenUsage>,
    pub(crate) external_context: Option<ExternalContextUsage>,
}

struct TuiStatusLayout {
    status_w: usize,
    model_w: usize,
    context_w: usize,
    allow_cached: bool,
}

impl TuiStatusLayout {
    fn compute(width: usize) -> Self {
        let (status_w, model_w, context_w, allow_cached) = match width {
            150.. => (26, 40, CONTEXT_W, true),
            114.. => (22, 32, CONTEXT_W, true),
            92.. => (20, 26, CONTEXT_W, true),
            76.. => (18, 22, CONTEXT_W, true),
            60.. => (14, 22, CONTEXT_W, false),
            34.. => (12, width - 12 - DIV_W, 0, false),
            _ => (width, 0, 0, false),
        };
        Self {
            status_w,
            model_w,
            context_w,
            allow_cached,
        }
    }
}

#[derive(Default)]
struct RenderedStatus {
    spans: Vec<Span<'static>>,
    column: usize,
}

impl RenderedStatus {
    fn push(&mut self, text: impl Into<std::borrow::Cow<'static, str>>, style: Style) {
        let text = text.into();
        if !text.is_empty() {
            self.column += display_width(&text);
            self.spans.push(Span::styled(text, style));
        }
    }

    fn pad_to(&mut self, column: usize) {
        if column > self.column {
            self.push(" ".repeat(column - self.column), Style::default());
        }
    }

    fn divider(&mut self) {
        self.push(DIVIDER, Style::new().fg(theme().surfaces.border));
    }

    fn push_right_aligned(&mut self, label: &str, end: usize, style: Style) {
        let text = truncate_display_width(label, end - self.column);
        self.pad_to(end - display_width(&text));
        self.push(text, style);
    }
}

/// Draw a compact status line on Zevria's explicit canvas without wrapping.
pub(crate) fn render_status_bar(frame: &mut Frame, area: Rect, view: &StatusBarView) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let rendered = build_status(view, usize::from(area.width));
    frame.render_widget(
        Paragraph::new(Line::from(rendered.spans)).style(
            Style::new()
                .fg(theme().text.primary)
                .bg(theme().surfaces.canvas),
        ),
        area,
    );
}

fn build_status(view: &StatusBarView, width: usize) -> RenderedStatus {
    let layout = TuiStatusLayout::compute(width);
    let primary_color = match view.tone {
        StatusTone::Normal => view.accent.color(),
        StatusTone::Warning => theme().feedback.warning,
    };
    let primary = Style::new().fg(primary_color).add_modifier(Modifier::BOLD);
    let secondary = Style::new().fg(theme().text.muted);
    let mut rendered = RenderedStatus::default();
    rendered.push(
        truncate_display_width(&view.primary, layout.status_w),
        primary,
    );
    rendered.pad_to(layout.status_w);
    let model_end = if view.profile.is_some() && layout.model_w > 0 {
        if let Some((label, tier)) = format_model_slot(view, layout.model_w) {
            rendered.divider();
            rendered.push(label, secondary);
            if let Some(tier) = tier {
                rendered.push(
                    tier,
                    Style::new()
                        .fg(theme().text.primary)
                        .add_modifier(Modifier::BOLD),
                );
            }
        }
        // Even if the settings need too many cells to show the model, keep
        // its column reserved so they can't shift the work counts.
        layout.status_w + DIV_W + layout.model_w
    } else {
        layout.status_w
    };
    rendered.pad_to(model_end);

    let context_slot_w = if layout.context_w > 0 && view.external_context.is_some() {
        ACP_CONTEXT_W
    } else {
        layout.context_w
    };
    let counts = [
        (view.jobs, JOBS_W, "job", "jobs"),
        (view.subtasks, SUBTASKS_W, "subtask", "subtasks"),
        (view.side_chats, SIDE_CHATS_W, "side chat", "side chats"),
    ]
    .into_iter()
    .filter(|&(count, ..)| count > 0);
    // Fit counts before deciding whether to show cache. Reserve Context
    // even before the first snapshot, so its arrival can't evict a count.
    let counts_end = if context_slot_w > 0 {
        width - context_slot_w - TELEMETRY_GAP
    } else {
        width
    };
    for (count, cells, singular, plural) in counts {
        let first = rendered.column == model_end;
        let start = rendered.column + if first { DIV_W } else { COUNT_GAP };
        if start + cells > counts_end {
            break;
        }
        if first {
            rendered.divider();
        } else {
            rendered.pad_to(start);
        }
        let noun = if count == 1 { singular } else { plural };
        rendered.push(
            truncate_display_width(&format!("{count} {noun}"), cells),
            secondary,
        );
        rendered.pad_to(start + cells);
    }

    let context = (context_slot_w > 0)
        .then(|| context_summary(view))
        .flatten();
    let context_w = if context.is_some() { context_slot_w } else { 0 };
    let cached_w = CACHE_W + if context_w > 0 { DIV_W } else { 0 };
    let cache = view.response.filter(|_| {
        layout.allow_cached && rendered.column + TELEMETRY_GAP + cached_w + context_w <= width
    });
    let telemetry_start = width - context_w - if cache.is_some() { cached_w } else { 0 };
    let middle_end = if telemetry_start < width {
        telemetry_start - TELEMETRY_GAP
    } else {
        width
    };
    if let Some(detail) = view.detail.as_deref().filter(|detail| !detail.is_empty()) {
        let no_counts = rendered.column == model_end;
        let gap = if no_counts { DIV_W } else { COUNT_GAP };
        if rendered.column + gap + 3 <= middle_end {
            if no_counts {
                rendered.divider();
            } else {
                rendered.pad_to(rendered.column + gap);
            }
            rendered.push_right_aligned(detail, middle_end, secondary);
        }
    }

    if let Some(usage) = cache {
        rendered.pad_to(telemetry_start);
        rendered.push_right_aligned(
            &format!("cached {:.0}%", usage.cached_percent()),
            telemetry_start + CACHE_W,
            secondary,
        );
        if context_w > 0 {
            rendered.divider();
        }
    }
    if let Some(context) = context {
        let incomplete = view.external_context.is_none()
            && view
                .context
                .as_ref()
                .is_some_and(|ctx| ctx.projected_input_tokens.is_none());
        if cache.is_none() && incomplete {
            // Only unoccupied middle cells can be borrowed; never displace a
            // warning, a count, or the cache slot to fit a media description.
            let extra = display_width(&context)
                .saturating_sub(context_w)
                .min(middle_end - rendered.column);
            rendered.pad_to(telemetry_start - extra);
        } else {
            rendered.pad_to(width - context_w);
        }
        rendered.push_right_aligned(&context, width, secondary);
    }
    rendered.pad_to(width);
    rendered
}

/// Preserve explicit request settings as a unit. Drop the provider prefix,
/// then elide the model name; if even that won't fit, omit the whole label.
fn format_model_slot(view: &StatusBarView, width: usize) -> Option<(String, Option<&'static str>)> {
    let profile = view.profile.as_ref()?;
    let reasoning = view.reasoning.map(|level| level.as_str());
    let tier = view.service_tier.map(|tier| tier.as_str());
    let settings_w: usize = reasoning
        .into_iter()
        .chain(tier)
        .map(|setting| display_width(SEPARATOR) + display_width(setting))
        .sum();
    let available = width.checked_sub(settings_w)?;
    if available < display_width(&profile.model).min(3) {
        return None;
    }
    let full = profile.to_string();
    let mut label = if display_width(&full) <= available {
        full
    } else {
        truncate_display_width(&profile.model, available)
    };
    if let Some(reasoning) = reasoning {
        label.push_str(SEPARATOR);
        label.push_str(reasoning);
    }
    if tier.is_some() {
        label.push_str(SEPARATOR);
    }
    Some((label, tier))
}

fn context_summary(view: &StatusBarView) -> Option<String> {
    if let Some(context) = view.external_context {
        return Some(format!(
            "context {}/{}",
            format_token_count(context.used),
            format_token_count(context.size)
        ));
    }
    let context = view.context.as_ref()?;
    Some(match context.projected_input_tokens {
        Some(tokens) => format!(
            "next {}{}/{}",
            if context.source.is_estimated() {
                "~"
            } else {
                ""
            },
            format_token_count(tokens),
            format_token_count(context.input_token_limit)
        ),
        None => format!(
            "next known ~{}; {}",
            format_token_count(context.known_input_tokens),
            context.unresolved_media.description()
        ),
    })
}

/// Compact token count: raw below one thousand, then `12.3k`, then `1.2M`.
pub(crate) fn format_token_count(count: u64) -> String {
    if count < 1_000 {
        count.to_string()
    } else if count < 1_000_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend};
    use zevria_foundation::{ReasoningLevel, ServiceTier};
    use zevria_model::ContextTokenSource;

    use super::*;

    fn complete_view() -> StatusBarView {
        StatusBarView {
            primary: "Explore · running 🧭".to_string(),
            accent: StatusAccent::Explore,
            detail: Some("secondary".to_string()),
            profile: Some(ModelProfileRef::new("provider", "model-wide")),
            context: Some(ContextTokenSnapshot {
                profile: ModelProfileRef::new("provider", "model-wide"),
                model_role: ModelRole::Explore,
                projected_input_tokens: Some(17_800),
                known_input_tokens: 17_800,
                unresolved_media: Default::default(),
                source: ContextTokenSource::UsagePlusDelta,
                automatic_trigger: 90_000,
                input_token_limit: 100_000,
                context_window_tokens: 128_000,
            }),
            response: Some(TokenUsage {
                input_tokens: 12_300,
                cached_tokens: 10_200,
                output_tokens: 1_400,
                total_tokens: 13_700,
            }),
            ..StatusBarView::default()
        }
    }

    fn status_text(view: &StatusBarView, width: usize) -> String {
        build_status(view, width)
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn column(row: &str, text: &str) -> usize {
        let index = row
            .find(text)
            .unwrap_or_else(|| panic!("missing {text:?} in {row:?}"));
        display_width(&row[..index])
    }

    #[test]
    fn layout_tiers_fit_the_minimum_width_of_each_tier() {
        for (width, expected) in [
            (0, (0, 0, 0, false)),
            (33, (33, 0, 0, false)),
            (34, (12, 19, 0, false)),
            (59, (12, 44, 0, false)),
            (60, (14, 22, 20, false)),
            (76, (18, 22, 20, true)),
            (92, (20, 26, 20, true)),
            (114, (22, 32, 20, true)),
            (150, (26, 40, 20, true)),
        ] {
            let l = TuiStatusLayout::compute(width);
            assert_eq!(
                (l.status_w, l.model_w, l.context_w, l.allow_cached),
                expected
            );
            assert!(
                l.status_w
                    + l.model_w
                    + DIV_W * usize::from(l.model_w > 0)
                    + l.context_w
                    + TELEMETRY_GAP * usize::from(l.context_w > 0)
                    <= width
            );
        }
    }

    #[test]
    fn context_labels_only_mark_estimates() {
        let mut view = complete_view();
        view.response = None;
        for (source, expected) in [
            (ContextTokenSource::Exact, "next 17.8k/100.0k"),
            (ContextTokenSource::UsagePlusDelta, "next ~17.8k/100.0k"),
            (ContextTokenSource::LocalEstimate, "next ~17.8k/100.0k"),
            (ContextTokenSource::ProviderEstimate, "next ~17.8k/100.0k"),
        ] {
            view.context.as_mut().unwrap().source = source;
            assert!(status_text(&view, 90).ends_with(expected), "{source:?}");
        }
    }

    #[test]
    fn acp_context_fits_both_token_counts_without_truncation() {
        let view = StatusBarView {
            primary: "ACP · Normal".into(),
            accent: StatusAccent::Inspect,
            external_context: Some(ExternalContextUsage {
                used: 128_000,
                size: 200_000,
            }),
            ..StatusBarView::default()
        };
        for width in [60, 78, 98] {
            let row = status_text(&view, width);
            assert_eq!(display_width(&row), width);
            assert!(row.ends_with("context 128.0k/200.0k"), "{row}");
        }
    }

    #[test]
    fn incomplete_context_borrows_only_empty_middle_cells_and_never_looks_like_a_total() {
        let mut view = complete_view();
        view.detail = None;
        view.jobs = 1;
        let complete = status_text(&view, 150);
        let context = view.context.as_mut().unwrap();
        context.projected_input_tokens = None;
        context.source = ContextTokenSource::IncompleteEstimate;
        context.unresolved_media.images = 3;
        let with_cache = status_text(&view, 150);
        assert_eq!(
            column(&with_cache, "cached 83%"),
            column(&complete, "cached 83%")
        );
        assert!(with_cache.contains("next known ~17.8k"));
        assert!(!with_cache.contains("17.8k/100.0k"));

        view.response = None;
        let without_cache = status_text(&view, 150);
        let label = "next known ~17.8k; 3 unmeasured images";
        assert_eq!(column(&without_cache, "1 job"), column(&complete, "1 job"));
        assert_eq!(column(&without_cache, label), 150 - display_width(label));
        assert!(without_cache.ends_with(label));
    }

    #[test]
    fn request_settings_stay_with_model_including_the_compact_label() {
        let mut view = complete_view();
        view.reasoning = Some(ReasoningLevel::High);
        view.service_tier = Some(ServiceTier::Priority);
        for (width, expected) in [
            (150, "provider/model-wide · high · priority"),
            (114, "model-wide · high · priority"),
            (62, "mod… · high · priority"),
        ] {
            let text = status_text(&view, width);
            assert!(text.contains(expected), "{width}: {text}");
        }
        for width in 1..160 {
            let text = status_text(&view, width);
            assert_eq!(
                text.contains(" · high"),
                text.contains(" · priority"),
                "{width}: {text}"
            );
        }
        view.service_tier = None;
        let text = status_text(&view, 100);
        assert!(!text.contains("priority") && !text.contains("unset"));
    }

    #[test]
    fn long_model_names_leave_room_for_an_emphasized_tier_at_narrow_widths() {
        let mut view = complete_view();
        view.primary = "Build · idle".into();
        view.profile = Some(ModelProfileRef::new(
            "configured-provider",
            "model-界-with-a-long-configured-profile-name",
        ));
        view.reasoning = Some(ReasoningLevel::High);
        view.service_tier = Some(ServiceTier::Priority);
        for width in [36, 38, 48, 62] {
            let text = status_text(&view, width);
            assert!(text.contains("… · high · priority"), "{width}: {text}");
            let start = column(&text, "priority") as u16;
            let mut terminal = Terminal::new(TestBackend::new(width as u16, 1)).unwrap();
            terminal
                .draw(|frame| render_status_bar(frame, frame.area(), &view))
                .unwrap();
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(start - 1, 0)].fg, theme().text.muted);
            for (offset, ch) in "priority".char_indices() {
                let cell = &buffer[(start + offset as u16, 0)];
                assert_eq!(cell.symbol(), ch.to_string());
                assert_eq!(cell.fg, theme().text.primary);
                assert!(cell.modifier.contains(Modifier::BOLD));
            }
        }
    }

    #[test]
    fn work_counts_use_singular_plural_and_omit_zero() {
        let mut view = complete_view();
        view.jobs = 1;
        view.subtasks = 1;
        view.side_chats = 1;
        let singular = status_text(&view, 150);
        view.jobs = 2;
        view.subtasks = 2;
        view.side_chats = 2;
        let plural = status_text(&view, 150);
        for noun in ["job", "subtask", "side chat"] {
            assert!(singular.contains(&format!("1 {noun} ")), "{singular}");
            assert!(plural.contains(&format!("2 {noun}s")), "{plural}");
        }
        view.jobs = 0;
        view.subtasks = 0;
        view.side_chats = 0;
        let row = status_text(&view, 150);
        for noun in ["job", "subtask", "side chat"] {
            assert!(!row.contains(noun), "{row}");
        }
    }

    #[test]
    fn cache_rate_does_not_require_a_context_snapshot() {
        let mut view = complete_view();
        view.context = None;
        let row = status_text(&view, 78);
        assert!(row.ends_with("cached 83%"), "{row}");
    }

    #[test]
    fn an_unfitted_count_does_not_hide_cache_at_eighty_columns() {
        let width = 78; // An 80-column terminal minus the two pane insets.
        let mut view = complete_view();
        view.detail = None;
        let without_counts = status_text(&view, width);
        assert!(without_counts.contains("cached 83% │"), "{without_counts}");

        view.side_chats = 1;
        assert_eq!(status_text(&view, width), without_counts);

        view.jobs = 1;
        let with_fitted_count = status_text(&view, width);
        assert!(with_fitted_count.contains("1 job"), "{with_fitted_count}");
        assert!(!with_fitted_count.contains("cached"), "{with_fitted_count}");
        assert!(with_fitted_count.ends_with("next ~17.8k/100.0k"));
    }

    #[test]
    fn status_bar_columns_stay_anchored_across_state_changes() {
        let width = 160;
        let mut view = complete_view();
        view.detail = None;
        view.jobs = 1;
        view.subtasks = 1;
        view.side_chats = 1;
        let model_start = 29;
        let jobs_start = 72;
        let subtasks_start = 81;
        let side_chats_start = 94;
        let cache_end = 137;
        let cache_divider = 138;
        for (i, primary) in [
            "Build · Normal",
            "Build · Waiting",
            "Plan · Streaming",
            "Explore · Compacting",
            "Build · Reconnecting · attempt 10",
            "Persistence degraded",
        ]
        .into_iter()
        .enumerate()
        {
            view.primary = primary.into();
            let provider = if i % 2 == 0 { "fixture" } else { "provider" };
            view.profile = Some(ModelProfileRef::new(
                provider,
                if i == 0 {
                    "short"
                } else {
                    "much-longer-profile"
                },
            ));
            view.reasoning = (i % 2 == 0).then_some(ReasoningLevel::High);
            view.service_tier = (i == 0).then_some(ServiceTier::Priority);
            view.jobs = if i == 0 { 1 } else { 99 };
            view.subtasks = if i == 0 { 1 } else { 12 };
            view.side_chats = if i == 0 { 1 } else { 9 };
            let cached = [0, 10_200, 12_300][i % 3];
            view.response.as_mut().unwrap().cached_tokens = cached;
            let cache = format!("cached {:.0}%", view.response.unwrap().cached_percent());
            let context = view.context.as_mut().unwrap();
            context.projected_input_tokens = Some([980, 17_800, 128_000][i % 3]);
            context.source = if i == 0 {
                ContextTokenSource::Exact
            } else {
                ContextTokenSource::UsagePlusDelta
            };
            view.detail = (i == 5).then(|| "Build · Normal".into());
            let row = status_text(&view, width);
            assert_eq!(display_width(&row), width);
            assert_eq!(column(&row, provider), model_start);
            assert_eq!(column(&row, &format!("{} job", view.jobs)), jobs_start);
            assert_eq!(
                column(&row, &format!("{} subtask", view.subtasks)),
                subtasks_start
            );
            assert_eq!(
                column(&row, &format!("{} side chat", view.side_chats)),
                side_chats_start
            );
            assert_eq!(column(&row, &cache) + display_width(&cache), cache_end);
            assert_eq!(
                column(&row, &format!("{cache} │")) + display_width(&cache) + 1,
                cache_divider
            );
            let context = context_summary(&view).unwrap();
            assert_eq!(column(&row, &context) + display_width(&context), width);
            if let Some(detail) = &view.detail {
                assert_eq!(
                    column(&row, detail) + display_width(detail),
                    width - CONTEXT_W - DIV_W - CACHE_W - TELEMETRY_GAP
                );
                assert!(column(&row, detail) >= side_chats_start + SIDE_CHATS_W + COUNT_GAP);
            }
        }
        view.response = None;
        let context = context_summary(&view).unwrap();
        let row = status_text(&view, width);
        assert!(row.ends_with(&context));
        assert_eq!(column(&row, "provider"), model_start);
        assert_eq!(column(&row, "9 side chats"), side_chats_start);
        view.context = None;
        view.jobs = 0;
        view.subtasks = 0;
        view.side_chats = 0;
        let row = status_text(&view, width);
        assert_eq!(column(&row, "provider"), model_start);
        assert!(!row.contains("cached") && !row.contains("next"));
    }

    #[test]
    fn cache_yields_to_fixed_work_count_reserves_not_primary_length() {
        let mut view = complete_view();
        view.detail = None;
        let width = 98;
        let context = "next ~17.8k/100.0k";
        for primary in ["Build · Normal", "Build · Reconnecting · attempt 10"] {
            view.primary = primary.into();
            view.jobs = 0;
            view.subtasks = 0;
            let no_counts = status_text(&view, width);
            assert!(no_counts.ends_with(context) && no_counts.contains("cached 83% │"));
            assert_eq!(no_counts.matches('│').count(), 2, "{no_counts}");
            view.jobs = 99;
            view.subtasks = 12;
            let with_counts = status_text(&view, width);
            assert!(!with_counts.contains("cached"), "{with_counts}");
            assert_eq!(column(&with_counts, "provider/"), 23);
            assert_eq!(column(&with_counts, "99 jobs"), 52);
            assert_eq!(column(&with_counts, "12 subtasks"), 61);
            assert!(with_counts.ends_with(context));
        }
    }

    #[test]
    fn zero_one_cell_and_unicode_rows_never_overflow() {
        let mut view = complete_view();
        view.primary = "e\u{301}界🧑🏽‍💻 pane".to_string();
        view.profile = Some(ModelProfileRef::new("configured", "界🧑🏽‍💻model"));
        view.reasoning = Some(ReasoningLevel::High);
        view.service_tier = Some(ServiceTier::Priority);
        view.jobs = 101;
        view.subtasks = 99;
        view.side_chats = 12;
        for width in 0..=160 {
            let row = status_text(&view, width);
            assert_eq!(display_width(&row), width, "width {width}");
        }
        assert_eq!(status_text(&view, 0), "");
        assert_eq!(status_text(&view, 1), "…");
        assert!(status_text(&view, 6).starts_with("e\u{301}界"));
    }

    #[test]
    fn primary_uses_semantic_accents_and_warning_override_without_reverse() {
        for (accent, expected) in [
            (StatusAccent::Build, theme().workflow.build),
            (StatusAccent::Plan, theme().workflow.plan),
            (StatusAccent::Review, theme().workflow.review),
            (StatusAccent::Explore, theme().workflow.explore),
            (StatusAccent::Inspect, theme().roles.tools),
        ] {
            let view = StatusBarView {
                primary: "State".to_string(),
                accent,
                ..StatusBarView::default()
            };
            let mut terminal = Terminal::new(TestBackend::new(10, 1)).expect("terminal");
            terminal
                .draw(|frame| render_status_bar(frame, frame.area(), &view))
                .expect("render status");
            let buffer = terminal.backend().buffer();
            for x in 0..5 {
                let cell = &buffer[(x, 0)];
                assert_eq!(cell.fg, expected, "accent {accent:?} at {x}");
                assert_eq!(cell.bg, theme().surfaces.canvas);
                assert!(cell.modifier.contains(Modifier::BOLD));
                assert!(!cell.modifier.contains(Modifier::REVERSED));
            }
            for x in 5..10 {
                let cell = &buffer[(x, 0)];
                assert_eq!(cell.symbol(), " ");
                assert_eq!(cell.fg, theme().text.primary);
                assert_eq!(cell.bg, theme().surfaces.canvas);
                assert_eq!(cell.modifier, Modifier::empty());
            }
        }

        let warning = StatusBarView {
            primary: "Warning".to_string(),
            accent: StatusAccent::Plan,
            tone: StatusTone::Warning,
            ..StatusBarView::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(12, 1)).expect("terminal");
        terminal
            .draw(|frame| render_status_bar(frame, frame.area(), &warning))
            .expect("render warning status");
        let cell = &terminal.backend().buffer()[(0, 0)];
        assert_eq!(cell.fg, theme().feedback.warning);
        assert_eq!(cell.bg, theme().surfaces.canvas);
        assert!(cell.modifier.contains(Modifier::BOLD));
        assert!(!cell.modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn a_model_free_idle_pane_has_no_dividers() {
        let view = StatusBarView {
            primary: "ACP · Normal".into(),
            accent: StatusAccent::Inspect,
            ..StatusBarView::default()
        };
        assert_eq!(status_text(&view, 160).trim_end(), "ACP · Normal");
    }

    #[test]
    fn fixed_slots_keep_semantic_styles_within_the_status_row() {
        let mut view = complete_view();
        view.primary = "Explore running".to_string();
        view.jobs = 1;
        let area = Rect::new(3, 1, 150, 1);
        let sentinels = [
            (area.x - 1, area.y),
            (area.right(), area.y),
            (area.x, area.y - 1),
            (area.x, area.bottom()),
        ];
        let sentinel = Style::new()
            .fg(Color::Yellow)
            .bg(Color::Blue)
            .add_modifier(Modifier::ITALIC);
        let mut terminal = Terminal::new(TestBackend::new(area.width + 6, 3)).expect("terminal");
        terminal
            .draw(|frame| {
                for position in sentinels {
                    frame
                        .buffer_mut()
                        .cell_mut(position)
                        .unwrap()
                        .set_symbol("X")
                        .set_style(sentinel);
                }
                render_status_bar(frame, area, &view);
            })
            .expect("render offset status");
        let buffer = terminal.backend().buffer();
        for (x, symbol, color, modifier) in [
            (0, "E", theme().workflow.explore, Modifier::BOLD),
            (20, " ", theme().text.primary, Modifier::empty()),
            (27, "│", theme().surfaces.border, Modifier::empty()),
            (29, "p", theme().text.muted, Modifier::empty()),
            (70, "│", theme().surfaces.border, Modifier::empty()),
            (72, "1", theme().text.muted, Modifier::empty()),
            (95, " ", theme().text.primary, Modifier::empty()),
            (114, "y", theme().text.muted, Modifier::empty()),
            (116, " ", theme().text.primary, Modifier::empty()),
            (117, "c", theme().text.muted, Modifier::empty()),
            (128, "│", theme().surfaces.border, Modifier::empty()),
            (149, "k", theme().text.muted, Modifier::empty()),
        ] {
            let cell = &buffer[(area.x + x, area.y)];
            assert_eq!(cell.symbol(), symbol, "column {x}");
            assert_eq!(cell.fg, color, "column {x}");
            assert_eq!(cell.modifier, modifier, "column {x}");
            assert_eq!(cell.bg, theme().surfaces.canvas, "column {x}");
        }
        for position in sentinels {
            let cell = &buffer[position];
            assert_eq!(cell.symbol(), "X");
            assert_eq!(cell.fg, Color::Yellow);
            assert_eq!(cell.bg, Color::Blue);
            assert!(cell.modifier.contains(Modifier::ITALIC));
        }
    }

    #[test]
    fn zero_sized_render_areas_are_ignored() {
        let view = complete_view();
        let mut terminal = Terminal::new(TestBackend::new(3, 2)).expect("terminal");
        terminal
            .draw(|frame| {
                frame
                    .buffer_mut()
                    .cell_mut((1, 1))
                    .expect("sentinel cell")
                    .set_symbol("X");
                render_status_bar(frame, Rect::new(1, 1, 0, 1), &view);
                render_status_bar(frame, Rect::new(1, 1, 1, 0), &view);
            })
            .expect("render zero-sized status");
        assert_eq!(terminal.backend().buffer()[(1, 1)].symbol(), "X");
    }
}
