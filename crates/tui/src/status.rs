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

use crate::theme::{chrome_colors, theme};

const SEPARATOR: &str = " · ";
const GROUP_GAP: &str = "  ";
const MODEL_GAP: &str = "   ";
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
    pub(crate) stopped_jobs: Option<String>,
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
    pub(crate) transport: Option<&'static str>,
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
            tier: view
                .service_tier
                .filter(|tier| {
                    !matches!(
                        tier,
                        zevria_foundation::ServiceTier::Auto
                            | zevria_foundation::ServiceTier::Default
                    )
                })
                .map(|tier| Label::new(tier.as_str())),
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
    full_value: Label<'static>,
    compact_value: Option<Label<'static>>,
    warning: bool,
    media: Option<Label<'static>>,
}

struct FittedContext {
    prefix: Label<'static>,
    value: Label<'static>,
    warning: bool,
    media: Option<Label<'static>>,
    is_full: bool,
}

impl ContextLabel {
    fn new(view: &StatusBarView) -> Option<Self> {
        if let Some(context) = view.external_context {
            return Some(Self::ratio(context.used, context.size));
        }
        let context = view.context.as_ref()?;
        if let Some(used) = context.projected_input_tokens {
            let limit = StatusSnapshot::context_limit(context);
            Some(Self::ratio(used, limit))
        } else {
            Some(Self {
                prefix: Label::new("Ctx known "),
                full_value: Label::new(format_token_count(context.known_input_tokens)),
                compact_value: None,
                warning: false,
                media: Some(Label::new(format!(
                    "; {}",
                    context.unresolved_media.description()
                ))),
            })
        }
    }

    fn ratio(used: u64, limit: u64) -> Self {
        let (full, compact) = zevria_presentation::status::format_context_value(used, limit);
        Self {
            prefix: Label::new("Ctx "),
            full_value: Label::new(full),
            compact_value: compact.map(Label::new),
            warning: StatusSnapshot::context_warning(used, limit),
            media: None,
        }
    }

    fn fit(self, budget: &mut RowBudget, separator: usize) -> Option<FittedContext> {
        let full_cells = self.prefix.cells.saturating_add(self.full_value.cells);
        if budget.add_right(full_cells, separator) {
            return Some(FittedContext {
                prefix: self.prefix,
                value: self.full_value,
                warning: self.warning,
                media: self.media,
                is_full: true,
            });
        }
        let compact = self.compact_value?;
        let compact_cells = self.prefix.cells.saturating_add(compact.cells);
        budget
            .add_right(compact_cells, separator)
            .then_some(FittedContext {
                prefix: self.prefix,
                value: compact,
                warning: self.warning,
                media: None,
                is_full: false,
            })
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
    if let Some(feedback) = &view.stopped_jobs
        && view.tone == StatusTone::Normal
    {
        let full = format!("{feedback} · Alt+J");
        let short = format!("Stopped · {} running · Alt+J", view.jobs);
        let label = if rendered_width(&full) <= width {
            full
        } else if rendered_width(&short) <= width {
            short
        } else {
            format!("Alt+J · {} running", view.jobs)
        };
        return Line::styled(label, Style::new().fg(theme().text.primary));
    }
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
    let warning = context
        .take_if(|label| label.warning)
        .and_then(|label| label.fit(&mut budget, separator));
    let configured = model.take_if(|label| {
        label.has_settings() && budget.add_left(label.minimum_cells(separator), GROUP_GAP.len())
    });
    let context = warning.or_else(|| {
        context
            .filter(|label| !label.warning)
            .and_then(|label| label.fit(&mut budget, separator))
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
    // Fit the whole suffix only after the model and context have their space.
    let transport = view
        .transport
        .filter(|_| model.is_some())
        .map(Label::new)
        .filter(|label| budget.spend(separator + label.cells));
    let cache = view
        .response
        .filter(|_| {
            view.external_context.is_none()
                && (!has_context || context.as_ref().is_some_and(|label| label.is_full))
        })
        .and_then(|usage| {
            let (full, compact) = zevria_presentation::status::format_cache_value(usage);
            let full = Label::new(format!("Cache {full}"));
            if budget.add_right(full.cells, separator) {
                Some(full)
            } else {
                let compact = Label::new(format!("Cache {compact}"));
                budget
                    .add_right(compact.cells, separator)
                    .then_some(compact)
            }
        });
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

    let colors = chrome_colors().footer;
    let metadata = Style::new().fg(colors.metadata);
    if primary_cells > 0 {
        push_primary(&mut spans, primary.into(), view, dot);
    }
    if let Some(detail) = detail {
        push_group_gap(&mut spans);
        spans.push(detail.span(metadata));
    }
    if let Some(model) = model {
        // Widen the model break only with cells left after fitting all data.
        if !spans.is_empty() && budget.spend(MODEL_GAP.len() - GROUP_GAP.len()) {
            spans.push(Span::raw(MODEL_GAP));
        } else {
            push_group_gap(&mut spans);
        }
        let model_style = Style::new().fg(colors.model);
        let secondary_style = Style::new().fg(theme().text.secondary);
        if let Some(provider) = model.provider {
            spans.push(provider.span(metadata));
        }
        spans.push(model.name.span(model_style));
        if let Some(reasoning) = model.reasoning {
            spans.push(Span::styled(SEPARATOR, metadata));
            spans.push(reasoning.span(secondary_style));
        }
        if let Some(tier) = model.tier {
            spans.push(Span::styled(SEPARATOR, metadata));
            spans.push(tier.span(Style::new().fg(colors.tier)));
        }
        if let Some(transport) = transport {
            spans.push(Span::styled(SEPARATOR, metadata));
            spans.push(transport.span(secondary_style));
        }
    }
    if !counts.is_empty() {
        push_group_gap(&mut spans);
        let activity = Style::new().fg(colors.activity);
        for (i, count) in counts.into_iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(SEPARATOR, activity));
            }
            spans.push(count.span(activity));
        }
    }
    if budget.right {
        spans.push(Span::raw(" ".repeat(budget.padding_before_telemetry())));
    }
    if let Some(cache) = cache {
        spans.push(cache.span(metadata));
        if context.is_some() {
            spans.push(Span::styled(SEPARATOR, metadata));
        }
    }
    if let Some(context) = context {
        let style = if context.warning {
            Style::new().fg(theme().feedback.warning)
        } else {
            metadata
        };
        spans.push(context.prefix.span(style));
        spans.push(context.value.span(style));
        if show_media && let Some(media) = context.media {
            spans.push(media.span(metadata));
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
    let headline = match view.tone {
        StatusTone::Normal => Style::new().fg(view.accent.color()),
        StatusTone::Warning => Style::new()
            .fg(theme().feedback.warning)
            .add_modifier(Modifier::BOLD),
    };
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
        let metadata = Style::new().fg(chrome_colors().footer.metadata);
        spans.push(Span::styled(role, headline));
        spans.push(Span::styled(SEPARATOR, metadata));
        spans.push(Span::styled(state, metadata));
    } else {
        spans.push(Span::styled(text, headline));
    }
}

/// Compact token count: raw below one thousand, then trimmed 1-decimal `k` / `M`.
pub(crate) fn format_token_count(count: u64) -> String {
    zevria_presentation::status::compact_token_count(count)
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
        let color = if warning {
            theme().feedback.warning
        } else {
            chrome_colors().footer.metadata
        };
        let context = format!("{prefix}{value}");
        assert!(row.ends_with(&context), "{row}");
        assert_style(buffer, row, &context, color, Modifier::empty());
    }

    #[test]
    fn context_labels_omit_estimate_marker_and_use_context_window() {
        let mut view = complete_view();
        for source in [
            ContextTokenSource::Exact,
            ContextTokenSource::UsagePlusDelta,
            ContextTokenSource::LocalEstimate,
            ContextTokenSource::ProviderEstimate,
        ] {
            view.context.as_mut().unwrap().source = source;
            let buffer = render(&view, 110);
            let row = row_text(&buffer, buffer.area);
            assert_context_style(&buffer, &row, "Ctx ", "17.8k/128k (13.9%)", false);
            assert!(!row.contains('~'), "{row}");
        }
    }

    #[test]
    fn native_context_uses_context_window_and_a_strict_warning_threshold() {
        let mut view = build_view();
        for (used, input_limit, window, value, warn) in [
            (102_400, 100_000, 128_000, "102.4k/128k (80.0%)", false),
            (102_401, 100_000, 128_000, "102.4k/128k (80.0%)", true),
            (85_000, 100_000, 128_000, "85k/128k (66.4%)", false),
            (85_000, 100_000, 0, "85k/100k (85.0%)", true),
            (85_000, 0, 0, "85k/0", false),
            (
                80_000_001,
                100_000_000,
                100_000_000,
                "80M/100M (80.0%)",
                true,
            ),
            (400_200, 936_000, 1_000_000, "400.2k/1M (40.0%)", false),
        ] {
            let context = view.context.as_mut().unwrap();
            context.projected_input_tokens = Some(used);
            context.input_token_limit = input_limit;
            context.context_window_tokens = window;
            let buffer = render(&view, 110);
            let row = row_text(&buffer, buffer.area);
            assert_context_style(&buffer, &row, "Ctx ", value, warn);
            assert_style(
                &buffer,
                &row,
                "Cache 82.9% (10.2k/12.3k) · ",
                chrome_colors().footer.metadata,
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
            (128_000, 200_000, "128k/200k (64.0%)", false),
            (80_000, 100_000, "80k/100k (80.0%)", false),
            (80_001, 100_000, "80k/100k (80.0%)", true),
            (85_000, 0, "85k/0", false),
        ] {
            view.external_context = Some(ExternalContextUsage { used, size });
            let buffer = render(&view, 60);
            let row = row_text(&buffer, buffer.area);
            assert_context_style(&buffer, &row, "Ctx ", value, warn);
            assert!(!row.contains("Cache"), "{row}");
        }
        // Even when ACP context cannot fit, do not substitute native cache data.
        view.external_context = Some(ExternalContextUsage {
            used: 128_000,
            size: 200_000,
        });
        let buffer = render(&view, 22);
        let row = row_text(&buffer, buffer.area);
        assert!(!row.contains("Cache") && !row.contains("Ctx"), "{row}");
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
            (85, "Ctx known 17.8k"),
            (115, "Ctx known 17.8k; 3 unmeasured images"),
        ] {
            let buffer = render(&view, width);
            let row = row_text(&buffer, buffer.area);
            assert!(
                row.starts_with("● Build · Normal   test/model  1 job"),
                "{row}"
            );
            let telemetry = format!("Cache 82.9% (10.2k/12.3k) · {label}");
            assert!(row.ends_with(&telemetry), "{row}");
            assert_style(
                &buffer,
                &row,
                &telemetry,
                chrome_colors().footer.metadata,
                Modifier::empty(),
            );
        }
    }

    #[test]
    fn request_settings_stay_with_model_including_the_compact_label() {
        let mut view = complete_view();
        view.reasoning = Some(ReasoningLevel::High);
        view.service_tier = Some(ServiceTier::Priority);
        for (width, gap, model) in [
            (76, "  ", "model-wide · high · priority"),
            (77, "   ", "model-wide · high · priority"),
            (94, "   ", "model-wide · high · priority"),
            (104, "  ", "model-wide · high · priority"),
            (105, "   ", "model-wide · high · priority"),
            (113, "  ", "provider/model-wide · high · priority"),
            (114, "   ", "provider/model-wide · high · priority"),
            (150, "   ", "provider/model-wide · high · priority"),
        ] {
            let buffer = render(&view, width);
            let row = row_text(&buffer, buffer.area);
            assert!(
                row.starts_with(&format!("● Explore · running 🧭{gap}{model}")),
                "{width}: {row}"
            );
            assert_style(
                &buffer,
                &row,
                "priority",
                chrome_colors().footer.tier,
                Modifier::empty(),
            );
        }
        for hidden_tier in [None, Some(ServiceTier::Auto), Some(ServiceTier::Default)] {
            view.service_tier = hidden_tier;
            let buffer = render(&view, 120);
            let row = row_text(&buffer, buffer.area);
            assert!(row.contains("provider/model-wide · high"), "{row}");
            assert!(
                !row.contains("priority")
                    && !row.contains("auto")
                    && !row.contains("default")
                    && !row.contains("unset"),
                "{hidden_tier:?}: {row}"
            );
        }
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
        for (width, prefix, expected_ctx) in [
            (35, "Build · idle  mo…", None),
            (36, "Build · idle  mod…", None),
            (37, "● Build · idle  mo…", None),
            (38, "● Build · idle  mod…", None),
            (48, "● Build · idle  mo…", Some("13.9%")),
            (62, "● Build · idle  mod…", Some("17.8k/128k (13.9%)")),
        ] {
            let buffer = render(&view, width);
            let row = row_text(&buffer, buffer.area);
            assert!(row.starts_with(prefix), "{width}: {row}");
            assert!(row.contains("… · high · priority"), "{width}: {row}");
            assert!(!row.contains("configured-provider/"), "{row}");
            assert_style(
                &buffer,
                &row,
                "…",
                chrome_colors().footer.model,
                Modifier::empty(),
            );
            assert_style(
                &buffer,
                &row,
                "high",
                theme().text.secondary,
                Modifier::empty(),
            );
            assert_style(
                &buffer,
                &row,
                "priority",
                chrome_colors().footer.tier,
                Modifier::empty(),
            );
            if let Some(value) = expected_ctx {
                assert_context_style(&buffer, &row, "Ctx ", value, false);
            } else {
                assert!(!row.contains("Ctx") && !row.contains("Cache"), "{row}");
            }
        }
        view.context.as_mut().unwrap().projected_input_tokens = Some(108_800);
        let buffer = render(&view, 39);
        let row = row_text(&buffer, buffer.area);
        assert_eq!(row, "● Build · idle  Ctx 108.8k/128k (85.0%)");
        assert_context_style(&buffer, &row, "Ctx ", "108.8k/128k (85.0%)", true);
    }

    #[test]
    fn halfwidth_katakana_model_and_provider_do_not_clip_telemetry() {
        let mut view = build_view();
        view.profile = Some(ModelProfileRef::new("ﾊﾟ", "ｶﾞﾊﾟx"));
        view.reasoning = Some(ReasoningLevel::High);
        view.service_tier = Some(ServiceTier::Priority);
        view.context.as_mut().unwrap().projected_input_tokens = Some(108_800);

        for (width, left_gap, model, gap) in [
            (97, "  ", "ﾊﾟ/ｶﾞﾊﾟx", "  "),
            (94, "  ", "ｶﾞﾊﾟx", "  "),
            (93, "   ", "ｶﾞ…", "  "),
            (92, "  ", "ｶﾞ…", "  "),
        ] {
            let buffer = render(&view, width);
            let row = row_text(&buffer, buffer.area);
            assert_eq!(
                row,
                format!(
                    "● Build · Normal{left_gap}{model} · high · priority{gap}Cache 82.9% (10.2k/12.3k) · Ctx 108.8k/128k (85.0%)"
                ),
                "{width} cells"
            );
            assert_eq!(buffer[(width - 1, 0)].symbol(), ")");
            assert_context_style(&buffer, &row, "Ctx ", "108.8k/128k (85.0%)", true);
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
    fn transport_suffix_fits_as_a_unit_without_displacing_a_context_warning() {
        let mut view = StatusBarView {
            profile: Some(ModelProfileRef::new("provider", "長いモデル名".repeat(8))),
            reasoning: Some(ReasoningLevel::High),
            service_tier: Some(ServiceTier::Priority),
            ..build_view()
        };
        view.context.as_mut().unwrap().projected_input_tokens = Some(108_800);
        for label in ["WS", "HTTP", "Last: WS", "Last: HTTP"] {
            let mut seen = false;
            for width in 1..=140 {
                view.transport = None;
                let plain = render(&view, width);
                view.transport = Some(label);
                let buffer = render(&view, width);
                let row = row_text(&buffer, buffer.area);
                if !row.contains(&format!(" · {label}")) {
                    assert_eq!(buffer, plain, "{width}: {row}");
                    continue;
                }
                seen = true;
                assert!(row.contains("Build · Normal"), "{row}");
                assert!(
                    row.contains(&format!(" · high · priority · {label}  ")),
                    "{row}"
                );
                let baseline = row_text(&plain, plain.area);
                let (_, value) = baseline.split_once("Ctx ").unwrap();
                assert_context_style(&buffer, &row, "Ctx ", value, true);
            }
            assert!(seen, "missing {label}");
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
                context_window_tokens: 500_000,
                ..complete_view().context.unwrap()
            }),
            ..complete_view()
        };
        let left = "● Plan · Insert  gpt-6.3-astra · max · fast";
        let buffer = render(&view, 43);
        let row = row_text(&buffer, buffer.area);
        assert_eq!(row, "● Plan · Insert  gp… · max · fast  Ctx 2.3%");
        assert_style(
            &buffer,
            &row,
            "● Plan",
            theme().workflow.plan,
            Modifier::empty(),
        );
        assert_style(
            &buffer,
            &row,
            "Insert",
            chrome_colors().footer.metadata,
            Modifier::empty(),
        );
        assert_style(
            &buffer,
            &row,
            "fast",
            chrome_colors().footer.tier,
            Modifier::empty(),
        );

        let telemetry = "Cache 82.9% (10.2k/12.3k) · Ctx 11.7k/500k (2.3%)";
        let roomy_left = "● Plan · Insert   gpt-6.3-astra · max · fast";
        let full_left = "● Plan · Insert  openai/gpt-6.3-astra · max · fast";
        for (width, height, cells, expected_left, gap) in [
            (98, 24, 94, left, "  "),
            (98, 20, 96, roomy_left, "   "),
            (105, 24, 101, full_left, "  "),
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
                chrome_colors().footer.metadata
            );
        }
    }

    #[test]
    fn progressive_telemetry_degradation_follows_four_step_ladder() {
        let mut view = build_view();
        view.context.as_mut().unwrap().projected_input_tokens = Some(400_200);
        view.context.as_mut().unwrap().context_window_tokens = 1_000_000;
        view.response = Some(TokenUsage {
            input_tokens: 403_000,
            cached_tokens: 399_300,
            output_tokens: 2_000,
            total_tokens: 405_000,
        });
        for (width, suffix) in [
            (85, "Cache 99.1% (399.3k/403k) · Ctx 400.2k/1M (40.0%)"),
            (65, "Cache 99.1% · Ctx 400.2k/1M (40.0%)"),
            (46, "Ctx 400.2k/1M (40.0%)"),
            (32, "Ctx 40.0%"),
        ] {
            let buffer = render(&view, width);
            let row = row_text(&buffer, buffer.area);
            assert!(row.ends_with(suffix), "{width}: {row}");
            if width <= 46 {
                assert!(!row.contains("Cache"), "{width}: {row}");
            }
        }
        let buffer = render(&view, 22);
        let row = row_text(&buffer, buffer.area);
        assert!(!row.contains("Ctx") && !row.contains("Cache"), "{row}");
    }

    #[test]
    fn cache_arrival_and_departure_never_displace_context() {
        let mut view = build_view();
        view.primary = "Plan · Insert".into();
        view.accent = StatusAccent::Plan;
        let usage = view.response;
        for (used, value, warn) in [
            (108_800, "108.8k/128k (85.0%)", true),
            (17_800, "17.8k/128k (13.9%)", false),
        ] {
            view.context.as_mut().unwrap().projected_input_tokens = Some(used);
            for width in [55, 62, 76] {
                let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
                for response in [None, usage, None] {
                    view.response = response;
                    let buffer = terminal
                        .draw(|frame| render_status_bar(frame, frame.area(), &view))
                        .unwrap()
                        .buffer;
                    let row = row_text(buffer, buffer.area);
                    assert_context_style(buffer, &row, "Ctx ", value, warn);
                    match (response.is_some(), width) {
                        (true, 76) => assert!(
                            row.contains("Cache 82.9% (10.2k/12.3k) · Ctx "),
                            "{width}: {row}"
                        ),
                        (true, 62) => assert!(row.contains("Cache 82.9% · Ctx "), "{width}: {row}"),
                        _ => assert!(!row.contains("Cache"), "{width}: {row}"),
                    }
                }
            }
        }
    }

    #[test]
    fn role_state_transitions_keep_both_metrics_anchored_to_the_right_inset() {
        let mut view = build_view();
        view.jobs = 1;
        let telemetry = "Cache 82.9% (10.2k/12.3k) · Ctx 17.8k/128k (13.9%)";
        for width in [102, 116] {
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
                assert_eq!(buffer[(area.right() - 1, area.y)].symbol(), ")");
                assert_eq!(
                    buffer[(area.right() - 1, area.y)].fg,
                    chrome_colors().footer.metadata
                );
                let model_group = if width == 102 && state.starts_with("Reconnecting") {
                    "   model"
                } else {
                    "   test/model"
                };
                assert!(
                    row.starts_with(&format!("● Build · {state}{model_group}  1 job  ")),
                    "{row}"
                );
                let state_x = area.x + column(&row, state);
                for x in state_x..state_x + rendered_width(state) as u16 {
                    assert_eq!(buffer[(x, area.y)].fg, chrome_colors().footer.metadata);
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
            (38, "Build  1 job · 2 subtasks  Cache 82.9%"),
            (39, "Build  1 job · 2 subtasks · 1 side chat"),
            (52, "Build  1 job · 2 subtasks · 1 side chat  Cache 82.9%"),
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
        assert_style(
            &buffer,
            &row,
            "2 jobs · 1 subtask · 2 side chats",
            chrome_colors().footer.activity,
            Modifier::empty(),
        );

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
    fn cache_only_fits_when_there_is_no_context_snapshot_or_full_context_fits() {
        let mut view = build_view();
        // When context only fits in compact form, cache must not appear.
        let buffer = render(&view, 35);
        let row = row_text(&buffer, buffer.area);
        assert!(row.ends_with("Ctx 13.9%"), "{row}");
        assert!(!row.contains("Cache"), "{row}");

        // Without any context snapshot, cache can appear alone (compact or full).
        view.context = None;
        let buffer = render(&view, 32);
        let row = row_text(&buffer, buffer.area);
        assert!(row.ends_with("Cache 82.9%"), "{row}");
        assert_style(
            &buffer,
            &row,
            "Cache 82.9%",
            chrome_colors().footer.metadata,
            Modifier::empty(),
        );
        let buffer = render(&view, 60);
        let row = row_text(&buffer, buffer.area);
        assert!(row.ends_with("Cache 82.9% (10.2k/12.3k)"), "{row}");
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
        let buffer = render(&view, 84);
        let row = row_text(&buffer, buffer.area);
        assert_eq!(
            row,
            "Persistence degraded  mo…  1 job  Cache 82.9% (10.2k/12.3k) · Ctx 17.8k/128k (13.9%)"
        );
        let buffer = render(&view, 120);
        let row = row_text(&buffer, buffer.area);
        assert!(
            row.starts_with("● Persistence degraded  Build · Normal   test/model  1 job"),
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
            chrome_colors().footer.metadata,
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
            assert_style(&buffer, &row, "● State", expected, Modifier::empty());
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
    fn footer_groups_match_copper_signal_in_normal_and_select() {
        let mut view = StatusBarView {
            profile: Some(ModelProfileRef::new("openai", "gpt-6.2-astra")),
            reasoning: Some(ReasoningLevel::High),
            service_tier: Some(ServiceTier::Priority),
            jobs: 1,
            subtasks: 1,
            ..build_view()
        };
        let azure = Color::Rgb(0x59, 0xbf, 0xf8);
        let amber = Color::Rgb(0xf0, 0xc2, 0x5f);
        let metadata = Color::Rgb(0x9c, 0xa5, 0xb3);
        let secondary = Color::Rgb(0xbd, 0xc5, 0xd2);
        let model = "openai/gpt-6.2-astra · high · ";
        let counts = "1 job · 1 subtask";
        let telemetry = "Cache 82.9% (10.2k/12.3k) · Ctx 17.8k/128k (13.9%)";
        for state in ["Normal", "Select"] {
            view.primary = format!("Build · {state}");
            let state_label = format!(" · {state}");
            let buffer = render(&view, 140);
            let row = row_text(&buffer, buffer.area);
            assert!(row.starts_with(&format!("● Build{state_label}   {model}priority  {counts}")));
            assert!(row.ends_with(telemetry));
            for (label, color, modifier) in [
                ("● Build", azure, Modifier::empty()),
                (state_label.as_str(), metadata, Modifier::empty()),
                ("openai/", metadata, Modifier::empty()),
                (
                    "gpt-6.2-astra",
                    Color::Rgb(0xe6, 0xec, 0xf5),
                    Modifier::empty(),
                ),
                ("high", secondary, Modifier::empty()),
                ("priority", Color::Rgb(0x7c, 0xd7, 0x91), Modifier::empty()),
                (counts, amber, Modifier::empty()),
                (telemetry, metadata, Modifier::empty()),
            ] {
                assert_style(&buffer, &row, label, color, modifier);
            }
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
                if row.contains("Ctx ") {
                    assert!(
                        row.ends_with("Ctx 17.8k/128k (13.9%)") || row.ends_with("Ctx 13.9%"),
                        "{row}"
                    );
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
                        !row.contains('●') && !row.contains("priority") && !row.contains("Ctx "),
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
        assert_eq!(row, "● Build · Normal  mo…  Ctx 17.8k/128k (13.9%)");
        assert_eq!(buffer[(49, 1)].symbol(), ")");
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
