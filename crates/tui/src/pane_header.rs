//! One-row child context header. Identity and lifecycle live here, not in the footer.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use zevria_foundation::{SideChatStatus, subtask::SubtaskKind};
use zevria_presentation::blocks::subtask_icon;

use crate::{
    app::PaneIdentity,
    status_icon::{StatusIcon, StatusIconColor},
    text::{display_width, truncate_display_width, truncate_leading_display_width},
    theme::theme,
};

const SEPARATOR: &str = " · ";
const SEPARATOR_WIDTH: usize = 3;
const MIN_PATH_WIDTH: usize = 8;
const PREFERRED_TITLE_WIDTH: usize = 32;
const MIN_TITLE_WIDTH: usize = 12;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BadgeTone {
    Muted,
    Emphasis,
    Warning,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct HeaderBadge {
    label: String,
    tone: BadgeTone,
    // 1: access/safety, 2: history or review details, 3: scope or attention.
    priority: u8,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Detail {
    Path(String),
    Badge(HeaderBadge),
    Lifecycle { icon: StatusIcon, label: String },
}

/// Derived from the current worker binding, never stored in pane identity.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WorkerHeaderBadges {
    pub(crate) proposal_revision: Option<u64>,
    pub(crate) queued_inputs: usize,
    pub(crate) disconnected: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PaneHeaderView {
    pub(crate) kind: &'static str,
    pub(crate) title: String,
    accent: Color,
    details: Vec<Detail>,
}

impl PaneHeaderView {
    pub(crate) fn from_identity(
        identity: &PaneIdentity,
        accent: Color,
        can_compose: bool,
        worker: WorkerHeaderBadges,
    ) -> Self {
        let (kind, title) = match identity {
            PaneIdentity::Subtask { kind, title, .. } => (
                match kind {
                    SubtaskKind::Build => "Build",
                    SubtaskKind::Explore => "Explore",
                },
                title,
            ),
            PaneIdentity::SideChat { title, .. } => ("Side Chat", title),
            PaneIdentity::Agent(agent) => ("ACP", &agent.label),
        };
        let mut view = Self {
            kind,
            title: single_line(title),
            accent,
            details: Vec::new(),
        };
        match identity {
            PaneIdentity::Subtask {
                workspace,
                status,
                historical,
                ..
            } => {
                if let Some(path) = workspace
                    .as_deref()
                    .map(single_line)
                    .filter(|s| !s.is_empty())
                {
                    view.details.push(Detail::Path(path));
                }
                if let Some(status) = status {
                    view.lifecycle(subtask_icon(*status), status.to_string());
                }
                if *historical {
                    view.badge("historical", BadgeTone::Muted, 2);
                }
            }
            PaneIdentity::SideChat {
                short_id, status, ..
            } => {
                view.badge(single_line(short_id), BadgeTone::Emphasis, 3);
                match status {
                    SideChatStatus::Idle => {}
                    SideChatStatus::Running => view.lifecycle(StatusIcon::Running, "running"),
                    SideChatStatus::Failed => view.lifecycle(StatusIcon::Failed, "failed"),
                }
                view.badge("read-only", BadgeTone::Muted, 1);
            }
            PaneIdentity::Agent(agent) => {
                if let Some(safe_mode) = &agent.safe_mode {
                    view.badge(single_line(safe_mode), BadgeTone::Muted, 1);
                }
                if let Some(revision) = worker.proposal_revision {
                    view.badge(format!("proposal r{revision}"), BadgeTone::Emphasis, 2);
                }
                if worker.queued_inputs > 0 {
                    view.badge(
                        format!("{} queued", worker.queued_inputs),
                        BadgeTone::Emphasis,
                        2,
                    );
                }
                if agent.baseline {
                    view.badge("baseline", BadgeTone::Emphasis, 3);
                }
                if worker.disconnected {
                    view.badge("disconnected", BadgeTone::Warning, 3);
                }
                if let Some(status) = agent.status {
                    view.lifecycle(StatusIcon::agent(status), status.to_string());
                }
                if agent.historical {
                    view.badge("historical", BadgeTone::Muted, 2);
                }
            }
        }
        if !can_compose {
            view.badge("inspect", BadgeTone::Muted, 1);
        }
        view
    }

    fn badge(&mut self, label: impl Into<String>, tone: BadgeTone, priority: u8) {
        let label = label.into();
        if !label.is_empty() {
            self.details.push(Detail::Badge(HeaderBadge {
                label,
                tone,
                priority,
            }));
        }
    }

    fn lifecycle(&mut self, icon: StatusIcon, label: impl Into<String>) {
        self.details.push(Detail::Lifecycle {
            icon,
            label: label.into(),
        });
    }

    #[cfg(test)]
    pub(crate) fn has_badge(&self, label: &str) -> bool {
        self.details
            .iter()
            .any(|detail| matches!(detail, Detail::Badge(badge) if badge.label == label))
    }

    #[cfg(test)]
    pub(crate) fn lifecycle_label(&self) -> Option<&str> {
        self.details.iter().find_map(|detail| match detail {
            Detail::Lifecycle { label, .. } => Some(label.as_str()),
            _ => None,
        })
    }
}

fn single_line(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                ch
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

impl Detail {
    fn width(&self) -> usize {
        match self {
            Self::Path(path) => display_width(path),
            Self::Badge(badge) => display_width(&badge.label),
            Self::Lifecycle { icon, label } => {
                display_width(icon.glyph(0)) + usize::from(!label.is_empty()) + display_width(label)
            }
        }
    }
}

fn reserved_right_width(details: &[Detail]) -> usize {
    if details.is_empty() {
        return 0;
    }
    // Leave a clear column between the left group and the right-aligned metadata.
    1 + (details.len() - 1) * SEPARATOR_WIDTH + details.iter().map(Detail::width).sum::<usize>()
}

fn fit_details(
    mut details: Vec<Detail>,
    width: usize,
    full_left: usize,
    preferred_left: usize,
    min_left: usize,
) -> Vec<Detail> {
    let overflow = (full_left + reserved_right_width(&details)).saturating_sub(width);
    if overflow == 0 {
        return details;
    }
    if let Some(Detail::Path(path)) = details.first_mut() {
        let path_width = display_width(path);
        if path_width > MIN_PATH_WIDTH {
            let budget = path_width.saturating_sub(overflow).max(MIN_PATH_WIDTH);
            *path = truncate_leading_display_width(path, budget);
        }
    }
    // Long titles can yield to the preferred width before access badges or scope disappear.
    if preferred_left + reserved_right_width(&details) <= width {
        return details;
    }
    drop_badges(&mut details, 1);
    if preferred_left + reserved_right_width(&details) <= width {
        return details;
    }
    details.retain(|detail| !matches!(detail, Detail::Path(_)));

    // Below that width, keep a shorter readable prefix while showing higher-priority metadata.
    for priority in [2, 3] {
        if min_left + reserved_right_width(&details) <= width {
            return details;
        }
        drop_badges(&mut details, priority);
    }
    if min_left + reserved_right_width(&details) <= width {
        return details;
    }
    for detail in &mut details {
        if let Detail::Lifecycle { label, .. } = detail {
            label.clear();
        }
    }
    if min_left + reserved_right_width(&details) <= width {
        details
    } else {
        Vec::new()
    }
}

fn drop_badges(details: &mut Vec<Detail>, priority: u8) {
    details.retain(|detail| !matches!(detail, Detail::Badge(badge) if badge.priority == priority));
}

/// Draw exactly one row, using the clipped buffer width for both fitting and alignment.
pub(crate) fn render_pane_header(buffer: &mut Buffer, area: Rect, view: &PaneHeaderView) {
    let area = area.intersection(buffer.area);
    if area.is_empty() {
        return;
    }
    let row = Rect { height: 1, ..area };
    let width = usize::from(row.width);
    let prefix = format!("◂ {}", view.kind);
    let prefix_width = display_width(&prefix);
    let title_width = display_width(&view.title);
    let left_width = |title_width| {
        prefix_width
            + if title_width == 0 {
                0
            } else {
                SEPARATOR_WIDTH + title_width
            }
    };
    let details = fit_details(
        view.details.clone(),
        width,
        left_width(title_width),
        left_width(title_width.min(PREFERRED_TITLE_WIDTH)),
        left_width(title_width.min(MIN_TITLE_WIDTH)),
    );
    let left_budget = width - reserved_right_width(&details);

    let accent = Style::new().fg(view.accent).add_modifier(Modifier::BOLD);
    let primary = Style::new().fg(theme().text.primary);
    let muted = Style::new().fg(theme().text.muted);
    let canvas = Style::new().bg(theme().surfaces.canvas);
    buffer.set_style(row, primary.patch(canvas));

    let mut left = vec![Span::styled(
        truncate_display_width(&prefix, left_budget),
        accent,
    )];
    if title_width > 0 && left_budget > prefix_width + SEPARATOR_WIDTH {
        left.push(Span::styled(SEPARATOR, muted));
        left.push(Span::styled(
            truncate_display_width(&view.title, left_budget - prefix_width - SEPARATOR_WIDTH),
            primary,
        ));
    }
    buffer.set_line(row.x, row.y, &Line::from(left), left_budget as u16);

    if !details.is_empty() {
        let mut right = Vec::new();
        for detail in details {
            if !right.is_empty() {
                right.push(Span::styled(SEPARATOR, muted));
            }
            match detail {
                Detail::Path(path) => right.push(Span::styled(path, muted)),
                Detail::Badge(badge) => {
                    let style = match badge.tone {
                        BadgeTone::Muted => muted,
                        BadgeTone::Emphasis => primary,
                        BadgeTone::Warning => Style::new().fg(theme().feedback.warning),
                    };
                    right.push(Span::styled(badge.label, style));
                }
                Detail::Lifecycle { icon, label } => {
                    right.push(Span::styled(icon.glyph(0), Style::new().fg(icon.color())));
                    if !label.is_empty() {
                        right.push(Span::styled(format!(" {label}"), muted));
                    }
                }
            }
        }
        let line = Line::from(right);
        let right_width = line.width() as u16; // Fitted to the clipped row.
        buffer.set_line(row.right() - right_width, row.y, &line, right_width);
    }
    // Wide graphemes reset their continuation cells, including the background.
    buffer.set_style(row, canvas);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AgentIdentity;
    use unicode_segmentation::UnicodeSegmentation as _;
    use zevria_foundation::subtask::SubtaskStatus;
    use zevria_workflow::AgentRunStatus;

    fn render(view: &PaneHeaderView, width: u16) -> Buffer {
        let area = Rect::new(0, 0, width, 1);
        let mut buffer = Buffer::empty(area);
        render_pane_header(&mut buffer, area, view);
        buffer
    }

    fn row_text(buffer: &Buffer) -> String {
        buffer.content.iter().map(|cell| cell.symbol()).collect()
    }

    #[test]
    fn all_child_headers_show_pane_identity_and_access_without_a_second_row() {
        let explore = PaneHeaderView::from_identity(
            &PaneIdentity::Subtask {
                kind: SubtaskKind::Explore,
                title: "Map config\nloading\t".into(),
                workspace: Some("ut/子目录".into()),
                status: Some(SubtaskStatus::Completed),
                historical: true,
            },
            theme().workflow.explore,
            false,
            WorkerHeaderBadges::default(),
        );
        let rendered = render(&explore, 120);
        let text = row_text(&rendered);
        assert!(text.starts_with("◂ Explore · Map config loading"), "{text}");
        assert!(
            text.ends_with("✓ completed · historical · inspect"),
            "{text}"
        );
        let completion_x = (0..120)
            .find(|x| rendered[(*x, 0)].symbol() == "✓")
            .unwrap();
        assert_eq!(rendered[(0, 0)].fg, theme().workflow.explore);
        assert!(rendered[(0, 0)].modifier.contains(Modifier::BOLD));
        assert_eq!(rendered[(10, 0)].fg, theme().text.muted);
        assert_eq!(rendered[(12, 0)].fg, theme().text.primary);
        assert_eq!(rendered[(completion_x, 0)].fg, theme().feedback.success);
        assert_eq!(rendered[(completion_x + 2, 0)].fg, theme().text.muted);

        for (status, suffix) in [
            (SideChatStatus::Idle, "abc123 · read-only"),
            (SideChatStatus::Running, "abc123 · ◐ running · read-only"),
            (SideChatStatus::Failed, "abc123 · ✗ failed · read-only"),
        ] {
            let chat = PaneHeaderView::from_identity(
                &PaneIdentity::SideChat {
                    short_id: "abc123".into(),
                    title: "Why is this cached?".into(),
                    status,
                },
                theme().workflow.plan,
                true,
                WorkerHeaderBadges::default(),
            );
            let rendered = render(&chat, 90);
            let text = row_text(&rendered);
            assert!(text.starts_with("◂ Side Chat · Why is this cached?"));
            assert!(text.ends_with(suffix), "{text}");
            assert!(!text.contains('|'));
            assert_eq!(rendered[(0, 0)].fg, theme().workflow.plan);
        }

        let mut agent = AgentIdentity {
            label: "Claude Code".into(),
            safe_mode: Some("read-only".into()),
            status: Some(AgentRunStatus::Running),
            baseline: true,
            ..AgentIdentity::default()
        };
        let worker = WorkerHeaderBadges {
            proposal_revision: Some(2),
            queued_inputs: 1,
            disconnected: true,
        };
        let live = PaneHeaderView::from_identity(
            &PaneIdentity::Agent(agent.clone()),
            theme().roles.tools,
            true,
            worker,
        );
        let rendered = render(&live, 120);
        let text = row_text(&rendered);
        assert!(text.starts_with("◂ ACP · Claude Code"));
        assert!(
            text.ends_with(
                "read-only · proposal r2 · 1 queued · baseline · disconnected · ◐ running"
            ),
            "{text}"
        );
        assert_eq!(rendered[(0, 0)].fg, theme().roles.tools);
        let warning_x = display_width(text.split_once("disconnected").unwrap().0);
        assert_eq!(rendered[(warning_x as u16, 0)].fg, theme().feedback.warning);
        assert!(!live.has_badge("inspect"));
        let narrow = row_text(&render(&live, 56));
        for kept in ["Claude Code", "baseline", "disconnected", "◐ running"] {
            assert!(narrow.contains(kept), "{narrow}");
        }
        for dropped in ["read-only", "proposal", "queued"] {
            assert!(!narrow.contains(dropped), "{narrow}");
        }

        agent.status = Some(AgentRunStatus::Completed);
        agent.historical = true;
        let frozen = PaneHeaderView::from_identity(
            &PaneIdentity::Agent(agent),
            theme().roles.tools,
            false,
            WorkerHeaderBadges {
                proposal_revision: worker.proposal_revision,
                ..WorkerHeaderBadges::default()
            },
        );
        let text = row_text(&render(&frozen, 120));
        assert!(text.ends_with("baseline · ✓ completed · historical · inspect"));
        assert_eq!(text.matches("read-only").count(), 1);
    }

    #[test]
    fn narrowing_keeps_title_and_lifecycle_ahead_of_path_and_badges() {
        let view = PaneHeaderView::from_identity(
            &PaneIdentity::Subtask {
                kind: SubtaskKind::Build,
                title: "Create the landing page".into(),
                workspace: Some("projects/pages/book-1".into()),
                status: Some(SubtaskStatus::Completed),
                historical: true,
            },
            theme().workflow.build,
            false,
            WorkerHeaderBadges::default(),
        );
        let sample = |width| row_text(&render(&view, width));
        let full_title = "◂ Build · Create the landing page";
        let full_right = "projects/pages/book-1 · ✓ completed · historical · inspect";
        let full_width = display_width(full_title) + 1 + display_width(full_right);
        assert_eq!(
            sample(full_width as u16),
            format!("{full_title} {full_right}")
        );
        let shortened = "…/book-1 · ✓ completed · historical · inspect";
        let short_width = display_width(full_title) + 1 + display_width(shortened);
        assert_eq!(
            sample(short_width as u16),
            format!("{full_title} {shortened}")
        );
        let no_inspect = sample(short_width as u16 - 1);
        assert!(no_inspect.starts_with(full_title));
        assert!(no_inspect.ends_with("…/book-1 · ✓ completed · historical"));
        let no_path = sample(short_width as u16 - 12);
        assert!(no_path.starts_with(full_title));
        assert!(no_path.ends_with("✓ completed · historical"));
        assert!(!no_path.contains("book-1"));
        let title_truncated = sample(48);
        assert!(title_truncated.starts_with("◂ Build · Create the l"));
        assert!(title_truncated.ends_with("… ✓ completed · historical"));
        assert!(sample(34).ends_with("✓ completed"));
        assert!(sample(24).ends_with(" ✓"));
        assert!(!sample(23).contains('✓'));
        assert_eq!(sample(7), "◂ Build");
        assert_eq!(sample(1), "…");
        assert_eq!(sample(0), "");
    }

    #[test]
    fn long_side_chat_titles_shrink_before_losing_the_read_only_badge() {
        let title =
            "Why does a restored Side Chat miss the cache when the request looks identical?";
        let view = PaneHeaderView::from_identity(
            &PaneIdentity::SideChat {
                short_id: "abc123".into(),
                title: title.into(),
                status: SideChatStatus::Idle,
            },
            theme().workflow.plan,
            true,
            WorkerHeaderBadges::default(),
        );
        let prefix = "◂ Side Chat · ";
        let access = "abc123 · read-only";
        let width = (display_width(prefix) + 32 + 1 + display_width(access)) as u16;
        assert_eq!(
            row_text(&render(&view, width)),
            format!("{prefix}{} {access}", truncate_display_width(title, 32)),
        );
        assert!(row_text(&render(&view, width - 1)).ends_with("abc123"));
    }

    #[test]
    fn long_subtask_titles_shrink_before_losing_scope_and_inspect() {
        let title =
            "Create the landing page with the matching typography, layout, and illustrations";
        let view = PaneHeaderView::from_identity(
            &PaneIdentity::Subtask {
                kind: SubtaskKind::Build,
                title: title.into(),
                workspace: Some("projects/pages/book-1".into()),
                status: Some(SubtaskStatus::Running),
                historical: false,
            },
            theme().workflow.build,
            false,
            WorkerHeaderBadges::default(),
        );
        let prefix = "◂ Build · ";
        let scope = "…/book-1 · ◐ running";
        let with_inspect = format!("{scope} · inspect");
        let preferred_left = display_width(prefix) + 32;
        let width = (preferred_left + 1 + display_width(&with_inspect)) as u16;
        assert_eq!(
            row_text(&render(&view, width)),
            format!(
                "{prefix}{} {with_inspect}",
                truncate_display_width(title, 32)
            ),
        );
        assert!(row_text(&render(&view, width - 1)).ends_with(scope));
        let too_narrow_for_scope = (preferred_left + display_width(scope)) as u16;
        let narrow = row_text(&render(&view, too_narrow_for_scope));
        assert!(narrow.ends_with("◐ running"));
        assert!(!narrow.contains("book-1"));
    }

    #[test]
    fn unicode_headers_stay_on_one_row_inside_offset_and_clipped_rects() {
        let identity = PaneIdentity::Subtask {
            kind: SubtaskKind::Build,
            title: "用户 e\u{301} 🧑🏽‍💻 detailed title".into(),
            workspace: Some("projects/e\u{301}/🧑🏽‍💻/用户".into()),
            status: Some(SubtaskStatus::Running),
            historical: true,
        };
        let view = PaneHeaderView::from_identity(
            &identity,
            theme().workflow.build,
            false,
            WorkerHeaderBadges::default(),
        );
        let source = "◂ Build · 用户 e\u{301} 🧑🏽‍💻 detailed title projects/e\u{301}/🧑🏽‍💻/用户 ◐ running · historical · inspect … □";
        let graphemes = source.graphemes(true).collect::<Vec<_>>();
        let bounds = Rect::new(5, 7, 165, 3);
        let mut original = Buffer::empty(bounds);
        for cell in &mut original.content {
            cell.set_symbol("□").set_bg(Color::Magenta);
        }
        for x in [2, 8, bounds.right()] {
            for width in 0..=180 {
                let requested = Rect::new(x, 8, width, 3);
                let clipped = bounds.intersection(requested);
                let mut buffer = original.clone();
                render_pane_header(&mut buffer, requested, &view);
                for y in bounds.y..bounds.bottom() {
                    for x in bounds.x..bounds.right() {
                        let cell = &buffer[(x, y)];
                        if y == clipped.y && (clipped.x..clipped.right()).contains(&x) {
                            assert!(
                                graphemes.contains(&cell.symbol()),
                                "width {width}, cell {x}: {cell:?}"
                            );
                            assert_eq!(cell.bg, theme().surfaces.canvas);
                        } else {
                            assert_eq!(cell, &original[(x, y)], "width {width}, cell ({x}, {y})");
                        }
                    }
                }
            }
        }
        let wide = render(&view, 120);
        for cluster in ["用", "户", "e\u{301}", "🧑🏽‍💻"] {
            assert_eq!(
                wide.content
                    .iter()
                    .filter(|cell| cell.symbol() == cluster)
                    .count(),
                2,
                "{cluster}"
            );
        }
    }
}
