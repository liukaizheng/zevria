//! Shared Diff parsing, rendering primitives, status formatting, and timestamp helpers
//! used by both the Changes (`git_diff`) and Commit History (`git_graph`) Git views.
use super::{
    style,
    theme::{palette, tones},
    time,
    window::DesktopWindow,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::{GlobalState, InteractiveElementExt as _};
use gpui_kit::component::{
    Disableable, Selectable, Sizable,
    button::{Button, ButtonVariants},
    diff::{
        Diff, DiffChangeIndicator, DiffFile, DiffFileStatus, DiffHoverHighlight, DiffHunkSeparator,
        DiffMode, DiffState,
    },
    resizable::resize_handle,
};
use gpui_kit::{prelude::*, *};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zevria_presentation::git_diff::{FileLineStats, GitFileStatus, LoadedFileDiff};

pub(super) enum ParsedFileDiff {
    Files {
        files: Vec<DiffFile>,
        full_context: bool,
    },
    Empty(String),
    Notice(String),
}

pub(super) fn parse_loaded_file_diff(loaded: LoadedFileDiff) -> anyhow::Result<ParsedFileDiff> {
    match loaded {
        LoadedFileDiff::Patch {
            patch,
            full_context,
        } => {
            let files = DiffFile::parse(&patch)
                .map_err(|err| anyhow::anyhow!("Failed to parse diff: {err}"))?;
            if files.is_empty() {
                Ok(ParsedFileDiff::Empty(
                    "No differences to display in this scope.".into(),
                ))
            } else {
                Ok(ParsedFileDiff::Files {
                    files,
                    full_context,
                })
            }
        }
        LoadedFileDiff::Empty(message) => Ok(ParsedFileDiff::Empty(message)),
        LoadedFileDiff::Binary(message) => Ok(ParsedFileDiff::Notice(message)),
        LoadedFileDiff::TooLarge { limit_bytes } => Ok(ParsedFileDiff::Notice(format!(
            "This diff exceeds the {} MiB display limit.",
            limit_bytes / (1024 * 1024)
        ))),
    }
}

pub(super) fn status_color(status: GitFileStatus, cx: &App) -> Hsla {
    let t = palette(cx);
    match status {
        GitFileStatus::Added | GitFileStatus::Untracked => t.feedback.success,
        GitFileStatus::Deleted | GitFileStatus::Conflicted => t.feedback.error,
        GitFileStatus::Modified | GitFileStatus::TypeChanged => t.feedback.warning,
        GitFileStatus::Renamed | GitFileStatus::Copied => t.feedback.info,
    }
}

pub(super) fn split_display_path(path: &str) -> (Option<&str>, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) if !name.is_empty() => (Some(dir), name),
        _ => (None, path),
    }
}

pub(super) fn line_stats_view(stats: Option<FileLineStats>, cx: &App) -> Div {
    let t = palette(cx);
    let mut el = style::meta()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(4.));
    if let Some(FileLineStats {
        additions,
        deletions,
        binary,
    }) = stats
    {
        if binary {
            el = el.child(div().text_color(t.text.muted).child("BIN"));
        } else {
            if additions > 0 {
                el = el.child(
                    div()
                        .text_color(t.feedback.success)
                        .child(format!("+{additions}")),
                );
            }
            if deletions > 0 {
                el = el.child(
                    div()
                        .text_color(t.feedback.error)
                        .child(format!("−{deletions}")),
                );
            }
        }
    }
    el
}

pub(super) const DIFF_SPLIT_DEFAULT_RATIO: f32 = 0.5;
pub(super) const DIFF_SPLIT_MIN_RATIO: f32 = 0.1;
pub(super) const DIFF_SPLIT_MAX_RATIO: f32 = 0.9;
pub(super) const DIFF_SPLIT_MIN_PANE_WIDTH: f32 = 120.;

#[derive(Clone, Copy)]
pub(super) enum DiffSplitTarget {
    Changes,
    Graph,
}

#[derive(Clone)]
struct DiffSplitResize;

impl Render for DiffSplitResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Default)]
pub(super) struct DiffSplitState {
    ratio: Option<f32>,
    drag_grab: Pixels,
}

impl DiffSplitState {
    pub(super) fn ratio_bounds(surface_width: f32) -> (f32, f32) {
        if !surface_width.is_finite() || surface_width <= 0. {
            return (DIFF_SPLIT_DEFAULT_RATIO, DIFF_SPLIT_DEFAULT_RATIO);
        }
        let min_w = (surface_width * DIFF_SPLIT_MIN_RATIO).max(DIFF_SPLIT_MIN_PANE_WIDTH);
        let max_w =
            (surface_width * DIFF_SPLIT_MAX_RATIO).min(surface_width - DIFF_SPLIT_MIN_PANE_WIDTH);
        if min_w >= max_w {
            return (DIFF_SPLIT_DEFAULT_RATIO, DIFF_SPLIT_DEFAULT_RATIO);
        }
        let min_r = (min_w / surface_width).clamp(DIFF_SPLIT_MIN_RATIO, DIFF_SPLIT_DEFAULT_RATIO);
        let max_r = (max_w / surface_width).clamp(DIFF_SPLIT_DEFAULT_RATIO, DIFF_SPLIT_MAX_RATIO);
        (min_r, max_r)
    }

    pub(super) fn effective_ratio(&self, surface_width: f32) -> f32 {
        let (min_r, max_r) = Self::ratio_bounds(surface_width);
        self.ratio
            .unwrap_or(DIFF_SPLIT_DEFAULT_RATIO)
            .clamp(min_r, max_r)
    }

    pub(super) fn start_drag(
        &mut self,
        pointer_x: Pixels,
        surface_left: Pixels,
        surface_width: f32,
    ) {
        let seam_x = surface_left + px(surface_width * self.effective_ratio(surface_width));
        self.drag_grab = pointer_x - seam_x;
    }

    pub(super) fn resize(&mut self, pointer_from_left: Pixels, surface_width: f32) -> bool {
        if !surface_width.is_finite() || surface_width <= 0. {
            return false;
        }
        let (min_r, max_r) = Self::ratio_bounds(surface_width);
        let min_w = surface_width * min_r;
        let max_w = surface_width * max_r;
        let desired = f32::from(pointer_from_left - self.drag_grab);
        let clamped = desired.clamp(min_w, max_w);
        let next_ratio = (clamped / surface_width).clamp(min_r, max_r);
        let prev_w = surface_width * self.effective_ratio(surface_width);
        if (prev_w - clamped).abs() > 0.25 {
            self.ratio = Some(next_ratio);
            true
        } else {
            false
        }
    }

    pub(super) fn reset(&mut self) -> bool {
        self.ratio.take().is_some()
    }

    #[cfg(test)]
    pub(super) fn stored_ratio(&self) -> Option<f32> {
        self.ratio
    }
}

fn supports_split_divider(state: &Entity<DiffState>, cx: &App) -> bool {
    let diff = state.read(cx);
    diff.mode() == DiffMode::Split
        && diff.files().iter().any(|file| {
            !file.is_binary()
                && !matches!(
                    file.status(),
                    DiffFileStatus::Unchanged | DiffFileStatus::Conflicted
                )
        })
}

impl DesktopWindow {
    fn diff_split(&self, target: DiffSplitTarget) -> &DiffSplitState {
        match target {
            DiffSplitTarget::Changes => &self.git_diff.diff_split,
            DiffSplitTarget::Graph => &self.git_graph.diff_split,
        }
    }

    fn diff_split_mut(&mut self, target: DiffSplitTarget) -> &mut DiffSplitState {
        match target {
            DiffSplitTarget::Changes => &mut self.git_diff.diff_split,
            DiffSplitTarget::Graph => &mut self.git_graph.diff_split,
        }
    }

    fn diff_surface_horizontal_bounds(
        &self,
        target: DiffSplitTarget,
        viewport_width: f32,
    ) -> (Pixels, f32) {
        match target {
            DiffSplitTarget::Changes => {
                let sidebar_w = if self.sidebar_visible(viewport_width) {
                    style::SIDEBAR
                } else {
                    0.
                };
                (px(sidebar_w), (viewport_width - sidebar_w).max(0.))
            }
            DiffSplitTarget::Graph => self
                .git_graph
                .file_diff_layout(viewport_width)
                .code_bounds(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_diff_surface(
        &self,
        id: &'static str,
        split_handle_id: &'static str,
        target: DiffSplitTarget,
        state: &Entity<DiffState>,
        full_context: bool,
        soft_wrap: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let viewport_width = f32::from(window.viewport_size().width);
        let (_, surface_width) = self.diff_surface_horizontal_bounds(target, viewport_width);
        let effective_ratio = self.diff_split(target).effective_ratio(surface_width);
        let show_split_handle =
            supports_split_divider(state, cx) && surface_width > DIFF_SPLIT_MIN_PANE_WIDTH * 2.;

        let split_handle = show_split_handle.then(|| {
            let view = cx.entity().downgrade();
            let handle = resize_handle(split_handle_id, Axis::Horizontal)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        GlobalState::suppress_text_selection(cx);
                        let vw = f32::from(window.viewport_size().width);
                        let (left, width) = this.diff_surface_horizontal_bounds(target, vw);
                        this.diff_split_mut(target)
                            .start_drag(event.position.x, left, width);
                    }),
                )
                .on_drag(DiffSplitResize, move |_, _, window, cx| {
                    let vw = f32::from(window.viewport_size().width);
                    let mouse_x = window.mouse_position().x;
                    let _ = view.update(cx, |this, cx| {
                        let (left, width) = this.diff_surface_horizontal_bounds(target, vw);
                        if this.diff_split_mut(target).resize(mouse_x - left, width) {
                            cx.notify();
                        }
                    });
                    cx.new(|_| DiffSplitResize)
                })
                .on_double_click(cx.listener(move |this, _, _, cx| {
                    if this.diff_split_mut(target).reset() {
                        cx.notify();
                    }
                }));
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(effective_ratio))
                .ml(px(-1.))
                .w(px(0.))
                .child(handle)
        });

        div()
            .id(id)
            .test_support()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .w_full()
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<DiffSplitResize>, window, cx| {
                    let (left, width) = match target {
                        DiffSplitTarget::Changes => {
                            (event.bounds.left(), f32::from(event.bounds.size.width))
                        }
                        DiffSplitTarget::Graph => this.diff_surface_horizontal_bounds(
                            target,
                            f32::from(window.viewport_size().width),
                        ),
                    };
                    let pointer_from_left = event.event.position.x - left;
                    if this.diff_split_mut(target).resize(pointer_from_left, width) {
                        cx.notify();
                    }
                },
            ))
            .child(
                Diff::new(state)
                    .header_visible(false)
                    .hunk_separator(if full_context {
                        DiffHunkSeparator::LineInfo
                    } else {
                        DiffHunkSeparator::Metadata
                    })
                    .soft_wrap(soft_wrap)
                    .split_ratio(effective_ratio)
                    .line_number(true)
                    .syntax_highlight(true)
                    .change_indicator(DiffChangeIndicator::Signs)
                    .hover_highlight(DiffHoverHighlight::Line)
                    .border_0()
                    .bg(t.surfaces.panel)
                    .size_full(),
            )
            .children(split_handle)
            .into_any_element()
    }
}

pub(super) struct DiffControlIds {
    pub prev: &'static str,
    pub next: &'static str,
    pub context: &'static str,
    pub wrap: &'static str,
    pub split: &'static str,
    pub unified: &'static str,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_diff_controls(
    ids: DiffControlIds,
    has_loaded_diff: bool,
    can_toggle_context: bool,
    context_expanded: bool,
    soft_wrap: bool,
    mode: DiffMode,
    on_prev: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_next: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_context: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_wrap: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_split: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_unified: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let t = palette(cx);
    let tone = tones(cx);
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(
                    style::icon_button(ids.prev, Lucide::ChevronUp, "Previous change")
                        .disabled(!has_loaded_diff)
                        .on_click(on_prev),
                )
                .child(
                    style::icon_button(ids.next, Lucide::ChevronDown, "Next change")
                        .disabled(!has_loaded_diff)
                        .on_click(on_next),
                )
                .child(
                    style::icon_button(
                        ids.context,
                        if context_expanded {
                            Lucide::FoldVertical
                        } else {
                            Lucide::UnfoldVertical
                        },
                        if !can_toggle_context {
                            "Full-file context is unavailable for this diff"
                        } else if context_expanded {
                            "Collapse unchanged lines"
                        } else {
                            "Expand all unchanged lines"
                        },
                    )
                    .disabled(!can_toggle_context)
                    .selected(context_expanded)
                    .on_click(on_context),
                )
                .child(
                    style::icon_button(
                        ids.wrap,
                        Lucide::TextWrap,
                        if soft_wrap {
                            "Disable soft wrap"
                        } else {
                            "Enable soft wrap"
                        },
                    )
                    .disabled(!has_loaded_diff)
                    .selected(soft_wrap)
                    .on_click(on_wrap),
                ),
        )
        .child(
            div()
                .flex()
                .p(px(2.))
                .gap(px(2.))
                .flex_shrink_0()
                .rounded(px(style::RADIUS_M))
                .bg(t.surfaces.panel)
                .border_1()
                .border_color(tone.hairline)
                .child(
                    Button::new(ids.split)
                        .ghost()
                        .xsmall()
                        .label("Split")
                        .selected(mode == DiffMode::Split)
                        .when(mode == DiffMode::Split, |b| b.bg(tone.list_selected))
                        .on_click(on_split),
                )
                .child(
                    Button::new(ids.unified)
                        .ghost()
                        .xsmall()
                        .label("Unified")
                        .selected(mode == DiffMode::Unified)
                        .when(mode == DiffMode::Unified, |b| b.bg(tone.list_selected))
                        .on_click(on_unified),
                ),
        )
}

pub(super) fn centered_state(
    id: &'static str,
    title: impl Into<SharedString>,
    detail: Option<&str>,
    action: Option<Button>,
    cx: &App,
) -> AnyElement {
    let t = palette(cx);
    div()
        .id(id)
        .test_support()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .px(px(24.))
        .child(
            style::HEADINGS[1]
                .apply(div())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text.primary)
                .child(style::observed_text(title)),
        )
        .children(detail.map(|text| {
            style::SECONDARY
                .apply(div())
                .max_w(px(460.))
                .text_center()
                .text_color(t.text.muted)
                .child(style::observed_text(text.to_owned()))
        }))
        .children(action)
        .into_any_element()
}

pub(super) fn relative_unix_time(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return "—".into();
    }
    let ts = UNIX_EPOCH + Duration::from_secs(unix_secs as u64);
    time::relative(SystemTime::now(), ts)
}

/// Format Unix timestamp (seconds) as `YYYY-MM-DD HH:MM UTC` without external date crates.
/// Civil-from-days algorithm by Howard Hinnant.
pub(super) fn format_unix_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}
