//! Semantic pane status views and an adaptive, two-zone footer.

use std::borrow::Cow;

use ratatui::{
    Frame,
    buffer::CellWidth,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation as _;
use zevria_foundation::{ModelProfileRef, ModelRole};
use zevria_model::{ContextTokenSnapshot, TokenUsage};
use zevria_presentation::status::StatusSnapshot;

use crate::theme::theme;

const SEPARATOR: &str = " · ";
const GROUP_GAP: &str = "  ";
const DOT: &str = "● ";
const MIN_MODEL_CELLS: usize = 3;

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

fn rendered_graphemes(text: &str) -> impl Iterator<Item = (&str, usize)> {
    // Match Buffer::set_line: measure per grapheme, use Ratatui's terminal
    // width adjustments, and don't charge cells for skipped controls.
    text.graphemes(true).map(|grapheme| {
        let cells = if grapheme.contains(char::is_control) {
            0
        } else {
            usize::from(grapheme.cell_width())
        };
        (grapheme, cells)
    })
}

fn rendered_width(text: &str) -> usize {
    rendered_graphemes(text)
        .map(|(_, cells)| cells)
        .fold(0, usize::saturating_add)
}

/// Shorten text already known to overflow, segmenting each styled part separately.
fn elide_to_fit<'a>(parts: impl IntoIterator<Item = &'a str>, width: usize) -> String {
    let ellipsis = "…";
    let Some(mut remaining) = width.checked_sub(usize::from(ellipsis.cell_width())) else {
        return String::new();
    };
    let mut shortened: String = parts
        .into_iter()
        .flat_map(rendered_graphemes)
        .map_while(|(grapheme, cells)| {
            remaining = remaining.checked_sub(cells)?;
            Some(grapheme)
        })
        .collect();
    shortened.push_str(ellipsis);
    shortened
}

struct Label<'a> {
    text: Cow<'a, str>,
    cells: usize,
}

impl<'a> Label<'a> {
    fn new(text: impl Into<Cow<'a, str>>) -> Self {
        let text = text.into();
        let cells = rendered_width(&text);
        Self { text, cells }
    }

    fn span(self, style: Style) -> Span<'a> {
        Span::styled(self.text, style)
    }
}

struct RowBudget {
    remaining: usize,
    left: bool,
    right: bool,
}

impl RowBudget {
    fn spend(&mut self, cells: usize) -> bool {
        let Some(remaining) = self.remaining.checked_sub(cells) else {
            return false;
        };
        self.remaining = remaining;
        true
    }

    fn add_left(&mut self, cells: usize, separator: usize) -> bool {
        let gap = if self.left {
            separator
        } else if self.right {
            GROUP_GAP.len()
        } else {
            0
        };
        let fits = cells > 0 && self.spend(cells.saturating_add(gap));
        self.left |= fits;
        fits
    }

    fn add_right(&mut self, cells: usize, separator: usize) -> bool {
        let gap = if self.right {
            separator
        } else if self.left {
            GROUP_GAP.len()
        } else {
            0
        };
        let fits = self.spend(cells.saturating_add(gap));
        self.right |= fits;
        fits
    }

    fn padding_before_telemetry(&self) -> usize {
        // The minimum center gap is already reserved when both zones exist.
        self.remaining.saturating_add(if self.left && self.right {
            GROUP_GAP.len()
        } else {
            0
        })
    }
}

struct ModelLabel<'a> {
    provider: Option<Label<'a>>,
    name: Label<'a>,
    reasoning: Option<Label<'static>>,
    tier: Option<Label<'static>>,
}

impl<'a> ModelLabel<'a> {
    fn new(view: &'a StatusBarView) -> Option<Self> {
        let profile = view.profile.as_ref()?;
        let name = Label::new(profile.model.as_str());
        (name.cells > 0).then(|| Self {
            provider: (!profile.provider.is_empty())
                .then(|| Label::new(format!("{}/", profile.provider))),
            name,
            reasoning: view.reasoning.map(|level| Label::new(level.as_str())),
            tier: view.service_tier.map(|tier| Label::new(tier.as_str())),
        })
    }

    fn has_settings(&self) -> bool {
        self.reasoning.is_some() || self.tier.is_some()
    }

    fn minimum_name_cells(&self) -> usize {
        self.name.cells.min(MIN_MODEL_CELLS)
    }

    fn minimum_cells(&self, separator: usize) -> usize {
        self.reasoning
            .iter()
            .chain(&self.tier)
            .fold(self.minimum_name_cells(), |cells, setting| {
                cells
                    .saturating_add(separator)
                    .saturating_add(setting.cells)
            })
    }

    fn expand(mut self, budget: &mut RowBudget) -> Self {
        let available = self.minimum_name_cells().saturating_add(budget.remaining);
        if self.name.cells > available {
            self.name = Label::new(elide_to_fit([self.name.text.as_ref()], available));
            self.provider = None;
        }
        // A wide grapheme at the truncation boundary may leave unused cells.
        budget.remaining = available.saturating_sub(self.name.cells);
        self.provider = self.provider.filter(|label| budget.spend(label.cells));
        self
    }
}

struct ContextLabel {
    prefix: Label<'static>,
    value: Label<'static>,
    warning: bool,
    media: Option<Label<'static>>,
}

impl ContextLabel {
    fn new(view: &StatusBarView) -> Option<Self> {
        if let Some(context) = view.external_context {
            return Some(Self::ratio("context ", context.used, context.size, false));
        }
        let context = view.context.as_ref()?;
        if let Some(used) = context.projected_input_tokens {
            // Native TUI telemetry uses the admission limit, not the physical window.
            let limit = if context.input_token_limit > 0 {
                context.input_token_limit
            } else {
                context.context_window_tokens
            };
            Some(Self::ratio(
                "next ",
                used,
                limit,
                context.source.is_estimated(),
            ))
        } else {
            Some(Self {
                prefix: Label::new("next known "),
                value: Label::new(format!(
                    "~{}",
                    format_token_count(context.known_input_tokens)
                )),
                warning: false,
                media: Some(Label::new(format!(
                    "; {}",
                    context.unresolved_media.description()
                ))),
            })
        }
    }

    fn ratio(prefix: &'static str, used: u64, limit: u64, estimated: bool) -> Self {
        let fraction = StatusSnapshot::context_fraction(used, limit);
        // Resolve an f32 tie from the raw counts so even very large limits are strict.
        let warning =
            fraction > 0.8 || (fraction == 0.8 && u128::from(used) * 5 > u128::from(limit) * 4);
        let marker = if estimated { "~" } else { "" };
        Self {
            prefix: Label::new(prefix),
            value: Label::new(format!(
                "{marker}{}/{}",
                format_token_count(used),
                format_token_count(limit)
            )),
            warning,
            media: None,
        }
    }

    fn cells(&self) -> usize {
        self.prefix.cells.saturating_add(self.value.cells)
    }
}

/// Draw exactly one line, fitting to the clipped inset row.
pub(crate) fn render_status_bar(frame: &mut Frame, area: Rect, view: &StatusBarView) {
    let row = Rect {
        height: area.height.min(1),
        ..area
    }
    .intersection(frame.area());
    if row.is_empty() {
        return;
    }
    let line = build_status(view, usize::from(row.width));
    let buffer = frame.buffer_mut();
    buffer.set_style(row, Style::new().fg(theme().text.primary));

    // Buffer::set_line resets wide-grapheme continuation cells. Clear only
    // their symbols so the footer leaves the existing background untouched.
    let mut x = row.x;
    for span in &line {
        let style = line.style.patch(span.style);
        for (grapheme, cells) in rendered_graphemes(&span.content) {
            if cells == 0 {
                continue;
            }
            if cells > usize::from(row.right() - x) {
                return;
            }
            let end = x + cells as u16;
            buffer[(x, row.y)].set_symbol(grapheme).set_style(style);
            for continuation in x + 1..end {
                buffer[(continuation, row.y)].set_symbol(" ");
            }
            x = end;
        }
    }
}

fn build_status(view: &StatusBarView, width: usize) -> Line<'_> {
    let primary = view.primary.as_str();
    let primary_parts = if view.tone == StatusTone::Normal
        && let Some((role, state)) = primary.split_once(SEPARATOR)
    {
        [role, SEPARATOR, state]
    } else {
        [primary, "", ""]
    };
    let primary_cells = primary_parts
        .into_iter()
        .map(rendered_width)
        .fold(0, usize::saturating_add);
    let mut spans = Vec::new();
    if primary_cells > width {
        let mut text = elide_to_fit(primary_parts, width);
        // Truncation can land within a state separator, just before the ellipsis.
        if let Some(end) = text.strip_suffix('…').and_then(|text| {
            text.strip_suffix(SEPARATOR)
                .or_else(|| text.strip_suffix(" ·"))
                .map(str::len)
        }) {
            text.truncate(end);
            text.push('…');
        }
        push_primary(&mut spans, text.into(), view, false);
        return Line::from(spans);
    }
    if width == 0 {
        return Line::default();
    }
    let mut budget = RowBudget {
        remaining: width.saturating_sub(primary_cells),
        left: primary_cells > 0,
        right: false,
    };
    let separator = rendered_width(SEPARATOR);
    let mut context = ContextLabel::new(view);
    let mut model = ModelLabel::new(view);
    let has_context = context.is_some();
    // Reserve the meaningful groups at their minimums before restoring any decoration.
    let warning =
        context.take_if(|label| label.warning && budget.add_right(label.cells(), separator));
    let configured = model.take_if(|label| {
        label.has_settings() && budget.add_left(label.minimum_cells(separator), GROUP_GAP.len())
    });
    let context = warning.or_else(|| {
        context.filter(|label| !label.warning && budget.add_right(label.cells(), separator))
    });
    let model = configured.or_else(|| {
        model.filter(|label| {
            !label.has_settings()
                && budget.add_left(label.minimum_cells(separator), GROUP_GAP.len())
        })
    });

    let mut counts = Vec::new();
    for (count, singular, plural) in [
        (view.jobs, "job", "jobs"),
        (view.subtasks, "subtask", "subtasks"),
        (view.side_chats, "side chat", "side chats"),
    ] {
        if count > 0 {
            let noun = if count == 1 { singular } else { plural };
            let label = Label::new(format!("{count} {noun}"));
            let gap = if counts.is_empty() {
                GROUP_GAP.len()
            } else {
                separator
            };
            if budget.add_left(label.cells, gap) {
                counts.push(label);
            }
        }
    }
    let cache = view
        .response
        .filter(|_| view.external_context.is_none() && (!has_context || context.is_some()))
        .map(|usage| Label::new(format!("cached {:.0}%", usage.cached_percent())))
        .filter(|label| budget.add_right(label.cells, separator));
    let detail = view
        .detail
        .as_deref()
        .filter(|_| view.tone == StatusTone::Warning)
        .map(Label::new)
        .filter(|label| budget.add_left(label.cells, GROUP_GAP.len()));

    let dot = primary_cells != 0 && budget.spend(rendered_width(DOT));
    let model = model.map(|label| label.expand(&mut budget));
    let show_media = context
        .as_ref()
        .and_then(|label| label.media.as_ref())
        .is_some_and(|media| budget.spend(media.cells));

    let muted = Style::new().fg(theme().text.muted);
    let secondary = Style::new().fg(theme().text.secondary);
    if primary_cells > 0 {
        push_primary(&mut spans, primary.into(), view, dot);
    }
    if let Some(detail) = detail {
        push_group_gap(&mut spans);
        spans.push(detail.span(muted));
    }
    if let Some(model) = model {
        push_group_gap(&mut spans);
        if let Some(provider) = model.provider {
            spans.push(provider.span(muted));
        }
        spans.push(model.name.span(secondary));
        let tier = Style::new()
            .fg(theme().text.primary)
            .add_modifier(Modifier::BOLD);
        for (setting, style) in [(model.reasoning, muted), (model.tier, tier)] {
            if let Some(setting) = setting {
                spans.push(Span::styled(SEPARATOR, muted));
                spans.push(setting.span(style));
            }
        }
    }
    if !counts.is_empty() {
        push_group_gap(&mut spans);
        for (i, count) in counts.into_iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(SEPARATOR, muted));
            }
            spans.push(count.span(secondary));
        }
    }
    if budget.right {
        spans.push(Span::raw(" ".repeat(budget.padding_before_telemetry())));
    }
    if let Some(cache) = cache {
        spans.push(cache.span(muted));
        if context.is_some() {
            spans.push(Span::styled(SEPARATOR, muted));
        }
    }
    if let Some(context) = context {
        let label_style = if context.warning {
            Style::new().fg(theme().feedback.warning)
        } else {
            muted
        };
        let value_style = if context.warning || context.media.is_some() {
            label_style
        } else {
            secondary
        };
        spans.push(context.prefix.span(label_style));
        spans.push(context.value.span(value_style));
        if show_media && let Some(media) = context.media {
            spans.push(media.span(muted));
        }
    }
    Line::from(spans)
}

fn push_group_gap(spans: &mut Vec<Span<'_>>) {
    if !spans.is_empty() {
        spans.push(Span::raw(GROUP_GAP));
    }
}

fn push_primary<'a>(
    spans: &mut Vec<Span<'a>>,
    text: Cow<'a, str>,
    view: &StatusBarView,
    dot: bool,
) {
    if text.is_empty() {
        return;
    }
    let color = match view.tone {
        StatusTone::Normal => view.accent.color(),
        StatusTone::Warning => theme().feedback.warning,
    };
    let headline = Style::new().fg(color).add_modifier(Modifier::BOLD);
    if dot {
        spans.push(Span::styled(DOT, headline));
    }
    if view.tone == StatusTone::Normal
        && let Some(separator) = text.find(SEPARATOR)
    {
        let state_start = separator.saturating_add(SEPARATOR.len());
        let (role, state) = match text {
            Cow::Borrowed(text) => (
                Cow::Borrowed(&text[..separator]),
                Cow::Borrowed(&text[state_start..]),
            ),
            Cow::Owned(mut text) => {
                let state = text.split_off(state_start);
                text.truncate(separator);
                (Cow::Owned(text), Cow::Owned(state))
            }
        };
        spans.push(Span::styled(role, headline));
        spans.push(Span::styled(SEPARATOR, Style::new().fg(theme().text.muted)));
        spans.push(Span::styled(state, Style::new().fg(theme().text.primary)));
    } else {
        spans.push(Span::styled(text, headline));
    }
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
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
    use zevria_foundation::{ReasoningLevel, ServiceTier};
    use zevria_model::ContextTokenSource;

    use super::*;
    use crate::frame_layout::{FrameLayout, LowerSurface};

    fn complete_view() -> StatusBarView {
        StatusBarView {
            primary: "Explore · running 🧭".into(),
            accent: StatusAccent::Explore,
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

    fn build_view() -> StatusBarView {
        StatusBarView {
            primary: "Build · Normal".into(),
            accent: StatusAccent::Build,
            profile: Some(ModelProfileRef::new("test", "model")),
            ..complete_view()
        }
    }

    fn render(view: &StatusBarView, width: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|frame| render_status_bar(frame, frame.area(), view))
            .unwrap()
            .buffer
            .clone()
    }

    fn row_text(buffer: &Buffer, row: Rect) -> String {
        let mut text = String::new();
        let mut x = row.x;
        while x < row.right() {
            let cell = &buffer[(x, row.y)];
            text.push_str(cell.symbol());
            x += cell.cell_width().max(1);
        }
        text
    }

    fn column(row: &str, text: &str) -> u16 {
        let (before, _) = row
            .split_once(text)
            .unwrap_or_else(|| panic!("missing {text:?} in {row:?}"));
        rendered_width(before) as u16
    }

    fn assert_style(buffer: &Buffer, row: &str, label: &str, color: Color, modifier: Modifier) {
        let start = column(row, label);
        for x in start..start + rendered_width(label) as u16 {
            let cell = &buffer[(x, 0)];
            assert_eq!(cell.fg, color, "{label:?} at {x} in {row:?}");
            assert_eq!(cell.modifier, modifier, "{label:?} at {x} in {row:?}");
            assert_eq!(cell.bg, Color::Reset);
        }
    }

    fn assert_context_style(buffer: &Buffer, row: &str, prefix: &str, value: &str, warning: bool) {
        let (label_fg, value_fg) = if warning {
            (theme().feedback.warning, theme().feedback.warning)
        } else {
            (theme().text.muted, theme().text.secondary)
        };
        assert!(row.ends_with(&format!("{prefix}{value}")), "{row}");
        assert_style(buffer, row, prefix, label_fg, Modifier::empty());
        assert_style(buffer, row, value, value_fg, Modifier::empty());
    }

    #[test]
    fn context_labels_only_mark_estimates() {
        let mut view = complete_view();
        for (source, value) in [
            (ContextTokenSource::Exact, "17.8k/100.0k"),
            (ContextTokenSource::UsagePlusDelta, "~17.8k/100.0k"),
            (ContextTokenSource::LocalEstimate, "~17.8k/100.0k"),
            (ContextTokenSource::ProviderEstimate, "~17.8k/100.0k"),
        ] {
            view.context.as_mut().unwrap().source = source;
            let buffer = render(&view, 90);
            let row = row_text(&buffer, buffer.area);
            assert_context_style(&buffer, &row, "next ", value, false);
        }
    }

    #[test]
    fn native_context_uses_the_displayed_limit_and_a_strict_warning_threshold() {
        let mut view = build_view();
        for (used, input_limit, window, value, warn) in [
            (80_000, 100_000, 128_000, "~80.0k/100.0k", false),
            (80_001, 100_000, 128_000, "~80.0k/100.0k", true),
            // Only the TUI's admission limit, not the desktop's window, warns at 85k.
            (85_000, 100_000, 128_000, "~85.0k/100.0k", true),
            (85_000, 0, 128_000, "~85.0k/128.0k", false),
            (102_401, 0, 128_000, "~102.4k/128.0k", true),
            (85_000, 0, 0, "~85.0k/0", false),
            (80_000_001, 100_000_000, 128_000_000, "~80.0M/100.0M", true),
        ] {
            let context = view.context.as_mut().unwrap();
            context.projected_input_tokens = Some(used);
            context.input_token_limit = input_limit;
            context.context_window_tokens = window;
            let buffer = render(&view, 90);
            let row = row_text(&buffer, buffer.area);
            assert_context_style(&buffer, &row, "next ", value, warn);
            assert_style(
                &buffer,
                &row,
                "cached 83% · ",
                theme().text.muted,
                Modifier::empty(),
            );
        }
    }

    #[test]
    fn acp_context_never_mixes_with_native_telemetry() {
        let mut view = build_view();
        view.primary = "ACP · Normal".into();
        view.accent = StatusAccent::Inspect;
        for (used, size, value, warn) in [
            (128_000, 200_000, "128.0k/200.0k", false),
            (80_000, 100_000, "80.0k/100.0k", false),
            (80_001, 100_000, "80.0k/100.0k", true),
            (85_000, 0, "85.0k/0", false),
        ] {
            view.external_context = Some(ExternalContextUsage { used, size });
            let buffer = render(&view, 60);
            let row = row_text(&buffer, buffer.area);
            assert_context_style(&buffer, &row, "context ", value, warn);
            assert!(!row.contains("cached") && !row.contains("next"), "{row}");
        }
        // Even when the ACP ratio cannot fit, do not substitute native cache data.
        view.external_context = Some(ExternalContextUsage {
            used: 128_000,
            size: 200_000,
        });
        let buffer = render(&view, 29);
        let row = row_text(&buffer, buffer.area);
        assert!(!row.contains("cached") && !row.contains("context"), "{row}");
    }

    #[test]
    fn incomplete_context_borrows_only_remaining_cells_and_never_looks_like_a_total() {
        let mut view = build_view();
        view.jobs = 1;
        let context = view.context.as_mut().unwrap();
        context.projected_input_tokens = None;
        context.source = ContextTokenSource::IncompleteEstimate;
        context.input_token_limit = 15_000;
        context.unresolved_media.images = 3;
        for (width, label) in [
            (70, "next known ~17.8k"),
            (100, "next known ~17.8k; 3 unmeasured images"),
        ] {
            let buffer = render(&view, width);
            let row = row_text(&buffer, buffer.area);
            assert!(
                row.starts_with("● Build · Normal  test/model  1 job"),
                "{row}"
            );
            let telemetry = format!("cached 83% · {label}");
            assert!(row.ends_with(&telemetry), "{row}");
            assert_style(
                &buffer,
                &row,
                &telemetry,
                theme().text.muted,
                Modifier::empty(),
            );
        }
    }

    #[test]
    fn request_settings_stay_with_model_including_the_compact_label() {
        let mut view = complete_view();
        view.reasoning = Some(ReasoningLevel::High);
        view.service_tier = Some(ServiceTier::Priority);
        for (width, model) in [
            (55, "model-wide · high · priority"),
            (62, "provider/model-wide · high · priority"),
            (114, "provider/model-wide · high · priority"),
            (150, "provider/model-wide · high · priority"),
        ] {
            let buffer = render(&view, width);
            let row = row_text(&buffer, buffer.area);
            assert!(
                row.starts_with(&format!("● Explore · running 🧭  {model}")),
                "{width}: {row}"
            );
            assert_style(
                &buffer,
                &row,
                "priority",
                theme().text.primary,
                Modifier::BOLD,
            );
        }
        view.service_tier = None;
        let buffer = render(&view, 100);
        let row = row_text(&buffer, buffer.area);
        assert!(row.contains("provider/model-wide · high"), "{row}");
        assert!(!row.contains("priority") && !row.contains("unset"));
    }

    #[test]
    fn long_model_names_leave_room_for_an_emphasized_tier_at_narrow_widths() {
        let mut view = build_view();
        view.primary = "Build · idle".into();
        view.profile = Some(ModelProfileRef::new(
            "configured-provider",
            "model-界-with-a-long-configured-profile-name",
        ));
        view.reasoning = Some(ReasoningLevel::High);
        view.service_tier = Some(ServiceTier::Priority);
        for (width, prefix) in [
            (35, "Build · idle  mo…"),
            (36, "Build · idle  mod…"),
            (37, "● Build · idle  mo…"),
            (38, "● Build · idle  mod…"),
            (48, "● Build · idle  model-界"),
            (62, "● Build · idle  model-…"),
        ] {
            let buffer = render(&view, width);
            let row = row_text(&buffer, buffer.area);
            assert!(row.starts_with(prefix), "{width}: {row}");
            assert!(row.contains("… · high · priority"), "{width}: {row}");
            assert!(!row.contains("configured-provider/"), "{row}");
            assert_style(
                &buffer,
                &row,
                " · high · ",
                theme().text.muted,
                Modifier::empty(),
            );
            assert_style(
                &buffer,
                &row,
                "priority",
                theme().text.primary,
                Modifier::BOLD,
            );
            if width == 62 {
                assert_context_style(&buffer, &row, "next ", "~17.8k/100.0k", false);
            } else {
                assert!(!row.contains("next") && !row.contains("cached"), "{row}");
            }
        }
        view.context.as_mut().unwrap().projected_input_tokens = Some(85_000);
        let buffer = render(&view, 36);
        let row = row_text(&buffer, buffer.area);
        assert_eq!(row, "● Build · idle    next ~85.0k/100.0k");
        assert_context_style(&buffer, &row, "next ", "~85.0k/100.0k", true);
    }

    #[test]
    fn halfwidth_katakana_model_and_provider_do_not_clip_telemetry() {
        let mut view = build_view();
        view.profile = Some(ModelProfileRef::new("ﾊﾟ", "ｶﾞﾊﾟx"));
        view.reasoning = Some(ReasoningLevel::High);
        view.service_tier = Some(ServiceTier::Priority);
        view.context.as_mut().unwrap().projected_input_tokens = Some(85_000);

        for (width, model, gap) in [
            (77, "ﾊﾟ/ｶﾞﾊﾟx", "  "),
            (74, "ｶﾞﾊﾟx", "  "),
            (73, "ｶﾞ…", "   "),
            (72, "ｶﾞ…", "  "),
        ] {
            let buffer = render(&view, width);
            let row = row_text(&buffer, buffer.area);
            assert_eq!(
                row,
                format!(
                    "● Build · Normal  {model} · high · priority{gap}cached 83% · next ~85.0k/100.0k"
                ),
                "{width} cells"
            );
            assert_eq!(buffer[(width - 1, 0)].symbol(), "k");
            assert_context_style(&buffer, &row, "next ", "~85.0k/100.0k", true);
        }
    }

    #[test]
    fn halfwidth_katakana_primary_is_elided_only_when_it_cannot_fit() {
        let view = StatusBarView {
            primary: "Build · ｶﾞﾊﾟ".into(),
            ..StatusBarView::default()
        };
        for (width, headline) in [(14, "● Build · ｶﾞﾊﾟ"), (12, "Build · ｶﾞﾊﾟ"), (11, "Build · ｶﾞ…")]
        {
            let buffer = render(&view, width);
            assert_eq!(row_text(&buffer, buffer.area), headline, "{width} cells");
        }
    }

    #[test]
    fn provider_drops_before_the_full_name_at_the_exact_fit_boundaries() {
        let view = StatusBarView {
            primary: "Plan · Insert".into(),
            accent: StatusAccent::Plan,
            profile: Some(ModelProfileRef::new("openai", "gpt-6.3-astra")),
            reasoning: Some(ReasoningLevel::Max),
            service_tier: Some(ServiceTier::Fast),
            context: Some(ContextTokenSnapshot {
                projected_input_tokens: Some(11_700),
                input_token_limit: 500_000,
                ..complete_view().context.unwrap()
            }),
            ..complete_view()
        };
        let left = "● Plan · Insert  gpt-6.3-astra · max · fast";
        let buffer = render(&view, 43);
        let row = row_text(&buffer, buffer.area);
        assert_eq!(row, left);
        assert_style(
            &buffer,
            &row,
            "● Plan",
            theme().workflow.plan,
            Modifier::BOLD,
        );
        assert_style(
            &buffer,
            &row,
            "Insert",
            theme().text.primary,
            Modifier::empty(),
        );
        assert_style(&buffer, &row, "fast", theme().text.primary, Modifier::BOLD);

        let telemetry = "cached 83% · next ~11.7k/500.0k";
        let full_left = "● Plan · Insert  openai/gpt-6.3-astra · max · fast";
        for (width, height, cells, expected_left, gap) in [
            (80, 24, 76, left, "  "),
            (80, 20, 78, left, "    "),
            (87, 24, 83, full_left, "  "),
        ] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let mut status = Rect::default();
            let buffer = terminal
                .draw(|frame| {
                    status =
                        FrameLayout::compute(frame.area(), false, LowerSurface::None, false).status;
                    render_status_bar(frame, status, &view);
                })
                .unwrap()
                .buffer;
            assert_eq!(status.width, cells);
            assert_eq!(
                row_text(buffer, status),
                format!("{expected_left}{gap}{telemetry}")
            );
            assert_eq!(
                buffer[(status.right() - 1, status.y)].fg,
                theme().text.secondary
            );
        }
    }

    #[test]
    fn cache_arrival_and_departure_never_displace_context() {
        let mut view = build_view();
        view.primary = "Plan · Insert".into();
        view.accent = StatusAccent::Plan;
        let usage = view.response;
        for (used, value, warn) in [
            (85_000, "~85.0k/100.0k", true),
            (17_800, "~17.8k/100.0k", false),
        ] {
            view.context.as_mut().unwrap().projected_input_tokens = Some(used);
            for width in [50, 53, 54] {
                let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
                for response in [None, usage, None] {
                    view.response = response;
                    let buffer = terminal
                        .draw(|frame| render_status_bar(frame, frame.area(), &view))
                        .unwrap()
                        .buffer;
                    let row = row_text(buffer, buffer.area);
                    assert_context_style(buffer, &row, "next ", value, warn);
                    let expect_cache = response.is_some() && width != 50;
                    assert_eq!(row.contains("cached 83% · next "), expect_cache, "{row}");
                    let name = match (expect_cache, width) {
                        (true, 53) => "mo…",
                        (true, _) => "mod…",
                        _ => "test/model",
                    };
                    assert!(
                        row.starts_with(&format!("● Plan · Insert  {name}  ")),
                        "{row}"
                    );
                }
            }
        }
    }

    #[test]
    fn role_state_transitions_keep_both_metrics_anchored_to_the_right_inset() {
        let mut view = build_view();
        view.jobs = 1;
        let telemetry = "cached 83% · next ~17.8k/100.0k";
        for width in [80, 96] {
            let area = Rect::new(2, 1, width, 1);
            let mut terminal = Terminal::new(TestBackend::new(width + 4, 3)).unwrap();
            for state in [
                "Normal",
                "Insert",
                "Waiting",
                "Streaming",
                "Reconnecting · attempt 10",
            ] {
                view.primary = format!("Build · {state}");
                let buffer = terminal
                    .draw(|frame| render_status_bar(frame, area, &view))
                    .unwrap()
                    .buffer;
                let row = row_text(buffer, area);
                assert!(row.ends_with(telemetry), "{width}: {row}");
                assert_eq!(buffer[(area.right() - 1, area.y)].symbol(), "k");
                assert_eq!(
                    buffer[(area.right() - 1, area.y)].fg,
                    theme().text.secondary
                );
                let name = if width == 80 && state.starts_with("Reconnecting") {
                    "mo…"
                } else {
                    "test/model"
                };
                assert!(
                    row.starts_with(&format!("● Build · {state}  {name}  1 job  ")),
                    "{row}"
                );
                let state_x = area.x + column(&row, state);
                for x in state_x..state_x + rendered_width(state) as u16 {
                    assert_eq!(buffer[(x, area.y)].fg, theme().text.primary);
                    assert_eq!(buffer[(x, area.y)].modifier, Modifier::empty());
                }
            }
        }
    }

    #[test]
    fn work_counts_are_whole_ordered_and_prioritized_before_cache() {
        let mut view = StatusBarView {
            primary: "Build".into(),
            jobs: 1,
            subtasks: 2,
            side_chats: 1,
            response: complete_view().response,
            ..StatusBarView::default()
        };
        for (width, expected) in [
            (37, "Build  1 job · 2 subtasks  cached 83%"),
            (39, "Build  1 job · 2 subtasks · 1 side chat"),
        ] {
            let buffer = render(&view, width);
            assert_eq!(row_text(&buffer, buffer.area), expected);
        }
        view.response = None;
        view.jobs = 2;
        view.subtasks = 1;
        view.side_chats = 2;
        let buffer = render(&view, 60);
        let row = row_text(&buffer, buffer.area);
        assert_eq!(row.trim_end(), "● Build  2 jobs · 1 subtask · 2 side chats");
        for label in ["2 jobs", "1 subtask", "2 side chats"] {
            assert_style(
                &buffer,
                &row,
                label,
                theme().text.secondary,
                Modifier::empty(),
            );
        }
        assert_style(&buffer, &row, " · ", theme().text.muted, Modifier::empty());

        view.jobs = usize::MAX;
        view.side_chats = 0;
        let buffer = render(&view, 16);
        assert_eq!(row_text(&buffer, buffer.area), "Build  1 subtask");
        view.jobs = 0;
        view.subtasks = 0;
        let buffer = render(&view, 60);
        assert_eq!(row_text(&buffer, buffer.area).trim_end(), "● Build");
    }

    #[test]
    fn cache_only_fits_when_there_is_no_context_snapshot() {
        let mut view = build_view();
        // At 31 cells cache alone could fit, but the context ratio cannot.
        let buffer = render(&view, 31);
        let row = row_text(&buffer, buffer.area);
        assert_eq!(row.trim_end(), "● Build · Normal  test/model");
        view.context = None;
        let buffer = render(&view, 31);
        let row = row_text(&buffer, buffer.area);
        assert!(row.ends_with("cached 83%"), "{row}");
        assert_style(
            &buffer,
            &row,
            "cached 83%",
            theme().text.muted,
            Modifier::empty(),
        );
    }

    #[test]
    fn warning_detail_is_selected_last_but_follows_the_headline() {
        let view = StatusBarView {
            primary: "Persistence degraded".into(),
            tone: StatusTone::Warning,
            detail: Some("Build · Normal".into()),
            jobs: 1,
            ..build_view()
        };
        let buffer = render(&view, 65);
        let row = row_text(&buffer, buffer.area);
        assert_eq!(
            row,
            "Persistence degraded  mo…  1 job  cached 83% · next ~17.8k/100.0k"
        );
        let buffer = render(&view, 100);
        let row = row_text(&buffer, buffer.area);
        assert!(
            row.starts_with("● Persistence degraded  Build · Normal  test/model  1 job"),
            "{row}"
        );
        assert_style(
            &buffer,
            &row,
            "● Persistence degraded",
            theme().feedback.warning,
            Modifier::BOLD,
        );
        assert_style(
            &buffer,
            &row,
            "Build · Normal",
            theme().text.muted,
            Modifier::empty(),
        );
    }

    #[test]
    fn single_part_primaries_use_the_semantic_accents() {
        for (accent, expected) in [
            (StatusAccent::Build, theme().workflow.build),
            (StatusAccent::Plan, theme().workflow.plan),
            (StatusAccent::Review, theme().workflow.review),
            (StatusAccent::Explore, theme().workflow.explore),
            (StatusAccent::Inspect, theme().roles.tools),
        ] {
            let view = StatusBarView {
                primary: "State".into(),
                accent,
                ..StatusBarView::default()
            };
            let buffer = render(&view, 10);
            let row = row_text(&buffer, buffer.area);
            assert_eq!(row, "● State   ");
            assert_style(&buffer, &row, "● State", expected, Modifier::BOLD);
            assert_style(
                &buffer,
                &row,
                "   ",
                theme().text.primary,
                Modifier::empty(),
            );
        }
    }

    #[test]
    fn role_separator_and_model_components_have_independent_styles() {
        let view = StatusBarView {
            profile: Some(ModelProfileRef::new("proxy/vendor", "owner/model")),
            reasoning: Some(ReasoningLevel::High),
            service_tier: Some(ServiceTier::Priority),
            ..build_view()
        };
        let buffer = render(&view, 120);
        let row = row_text(&buffer, buffer.area);
        assert!(
            row.starts_with("● Build · Normal  proxy/vendor/owner/model · high · priority"),
            "{row}"
        );
        for (label, color, modifier) in [
            ("● Build", theme().workflow.build, Modifier::BOLD),
            (" · ", theme().text.muted, Modifier::empty()),
            ("Normal", theme().text.primary, Modifier::empty()),
            ("proxy/vendor/", theme().text.muted, Modifier::empty()),
            ("owner/model", theme().text.secondary, Modifier::empty()),
            (" · high · ", theme().text.muted, Modifier::empty()),
            ("priority", theme().text.primary, Modifier::BOLD),
        ] {
            assert_style(&buffer, &row, label, color, modifier);
        }
    }

    #[test]
    fn a_model_free_idle_pane_has_no_separators_between_groups() {
        let view = StatusBarView {
            primary: "ACP · Normal".into(),
            accent: StatusAccent::Inspect,
            ..StatusBarView::default()
        };
        let buffer = render(&view, 160);
        assert_eq!(row_text(&buffer, buffer.area).trim_end(), "● ACP · Normal");
    }

    #[test]
    fn zero_to_wide_rows_fit_unicode_without_changing_backgrounds_or_writing_outside() {
        let mut view = StatusBarView {
            profile: Some(ModelProfileRef::new("provider", "e\u{301}界🧑🏽‍💻model")),
            reasoning: Some(ReasoningLevel::High),
            service_tier: Some(ServiceTier::Priority),
            jobs: usize::MAX,
            subtasks: 99,
            side_chats: 12,
            ..build_view()
        };
        let mut terminal = Terminal::new(TestBackend::new(166, 3)).unwrap();
        let sentinel = Style::new()
            .fg(Color::Yellow)
            .bg(Color::Blue)
            .add_modifier(Modifier::ITALIC);
        for (primary, tone) in [
            ("", StatusTone::Normal),
            ("Plan ready", StatusTone::Normal),
            ("e\u{301}界🧑🏽‍💻 pane", StatusTone::Normal),
            ("Build · Reconnecting · attempt 10", StatusTone::Normal),
            ("Persistence degraded", StatusTone::Warning),
        ] {
            view.primary = primary.into();
            view.tone = tone;
            view.detail = (tone == StatusTone::Warning).then(|| "Build · Normal".into());
            for width in 0..=160 {
                let area = Rect::new(3, 1, width, 1);
                let sentinels = [(2, 1), (area.right(), 1), (3, 0), (3, 2)];
                let buffer = terminal
                    .draw(|frame| {
                        frame
                            .buffer_mut()
                            .set_style(area, Style::new().bg(Color::Magenta));
                        for position in sentinels {
                            frame.buffer_mut()[position]
                                .set_symbol("X")
                                .set_style(sentinel);
                        }
                        render_status_bar(frame, area, &view);
                    })
                    .unwrap()
                    .buffer;
                let row = row_text(buffer, area);
                let fitted: String = build_status(&view, width as usize)
                    .spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect();
                assert_eq!(row.trim_end(), fitted.trim_end(), "{width}: {row:?}");
                assert_eq!(rendered_width(&row), width as usize);
                assert!(!row.contains(['│', '|']));
                assert!(!row.trim_start().starts_with('·') && !row.trim_end().ends_with('·'));
                assert!(!row.contains("·…") && !row.contains("· …") && !row.contains(" ·  · "));
                assert_eq!(
                    row.contains(" · high"),
                    row.contains(" · priority"),
                    "{row}"
                );
                if row.contains("next ") {
                    assert!(row.ends_with("next ~17.8k/100.0k"), "{row}");
                }
                if primary.is_empty() {
                    assert!(!row.contains('●'), "{row}");
                } else if rendered_width(primary) <= width as usize {
                    assert!(
                        row.strip_prefix(DOT).unwrap_or(&row).starts_with(primary),
                        "{row}"
                    );
                } else {
                    assert!(
                        !row.contains('●') && !row.contains("priority") && !row.contains("next "),
                        "{row}"
                    );
                    if width == 1 {
                        assert_eq!(row, "…");
                    }
                }
                for x in area.x..area.right() {
                    let cell = &buffer[(x, area.y)];
                    assert_eq!(cell.bg, Color::Magenta, "{width}: {row:?} at {x}");
                    assert!(!cell.modifier.contains(Modifier::REVERSED));
                }
                for position in sentinels {
                    let cell = &buffer[position];
                    assert_eq!(cell.symbol(), "X");
                    assert_eq!(cell.fg, Color::Yellow);
                    assert_eq!(cell.bg, Color::Blue);
                    assert_eq!(cell.modifier, Modifier::ITALIC);
                }
            }
        }
    }

    #[test]
    fn only_one_row_is_drawn_and_fitting_uses_its_clipped_width() {
        let view = build_view();
        let mut terminal = Terminal::new(TestBackend::new(50, 3)).unwrap();
        let area = Rect::new(5, 1, 60, 2);
        let buffer = terminal
            .draw(|frame| render_status_bar(frame, area, &view))
            .unwrap()
            .buffer;
        let row = row_text(buffer, Rect::new(5, 1, 45, 1));
        assert_eq!(row, "● Build · Normal  model    next ~17.8k/100.0k");
        assert_eq!(buffer[(49, 1)].symbol(), "k");
        assert_eq!(buffer[(4, 1)].bg, Color::Reset);
        assert!((0..50).all(|x| buffer[(x, 2)].bg == Color::Reset));
    }

    #[test]
    fn empty_and_out_of_bounds_render_areas_are_ignored() {
        let view = build_view();
        let mut terminal = Terminal::new(TestBackend::new(3, 2)).unwrap();
        terminal
            .draw(|frame| {
                frame.buffer_mut()[(1, 1)].set_symbol("X");
                for area in [
                    Rect::new(1, 1, 0, 1),
                    Rect::new(1, 1, 1, 0),
                    Rect::new(3, 2, 5, 1),
                ] {
                    render_status_bar(frame, area, &view);
                }
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(1, 1)].symbol(), "X");
        assert!(buffer.content().iter().all(|cell| cell.bg == Color::Reset));
    }
}
