//! Shared Diff parsing, rendering primitives, status formatting, and timestamp helpers
//! used by both the Changes (`git_diff`) and Commit History (`git_graph`) Git views.
use super::{
    style,
    theme::{palette, tones},
    time,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Disableable, Selectable, Sizable,
    button::{Button, ButtonVariants},
    diff::{
        Diff, DiffChangeIndicator, DiffFile, DiffHoverHighlight, DiffHunkSeparator, DiffMode,
        DiffState,
    },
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

pub(super) fn render_diff_surface(
    id: &'static str,
    state: &Entity<DiffState>,
    full_context: bool,
    soft_wrap: bool,
    cx: &App,
) -> AnyElement {
    let t = palette(cx);
    div()
        .id(id)
        .test_support()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(
            Diff::new(state)
                .header_visible(false)
                .hunk_separator(if full_context {
                    DiffHunkSeparator::LineInfo
                } else {
                    DiffHunkSeparator::Metadata
                })
                .soft_wrap(soft_wrap)
                .line_number(true)
                .syntax_highlight(true)
                .change_indicator(DiffChangeIndicator::Signs)
                .hover_highlight(DiffHoverHighlight::Line)
                .border_0()
                .bg(t.surfaces.panel)
                .size_full(),
        )
        .into_any_element()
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
