//! Reusable direct chrome painters.

use ratatui::{buffer::Buffer, layout::Rect, style::Style};

use crate::text::{display_width, truncate_display_width};
use crate::theme::{chrome_colors, theme};

pub const BLOCK_PAD_LEFT: u16 = 2;
pub const BLOCK_PAD_RIGHT: u16 = 2;
pub const CHROME_PAD_LEFT: u16 = 2;
pub const CHROME_PAD_RIGHT: u16 = 2;
pub const PROMPT_PREFIX: &str = "› ";
pub const TRANSCRIPT_GUTTER: u16 = 2;
pub const PROMPT_PREFIX_WIDTH: u16 = 2;

/// Patch a rectangular region without replacing glyphs or unspecified styles.
pub fn paint_surface(buffer: &mut Buffer, area: Rect, style: Style) {
    let area = area.intersection(buffer.area);
    if area.width > 0 && area.height > 0 {
        buffer.set_style(area, style);
    }
}

/// Paint a single horizontal rule within the buffer bounds.
pub fn paint_rule(buffer: &mut Buffer, area: Rect, style: Style) {
    let area = area.intersection(buffer.area);
    if area.height == 0 {
        return;
    }
    for x in area.x..area.right() {
        paint_cell(buffer, x, area.y, '─', style);
    }
}

/// The open editor has one labelled rule. On narrow rows keep the state
/// rather than spend the last cells on a partial Message caption.
pub fn paint_message_header(buffer: &mut Buffer, area: Rect, flags: &str) {
    let area = area.intersection(buffer.area);
    if area.is_empty() {
        return;
    }
    let width = usize::from(area.width);
    let flags = truncate_display_width(flags, width);
    let right = area.right() - display_width(&flags) as u16;
    let rule_end = right.saturating_sub(u16::from(!flags.is_empty()));
    paint_rule(
        buffer,
        Rect::new(area.x, area.y, rule_end.saturating_sub(area.x), 1),
        Style::new().fg(chrome_colors().rule),
    );
    if !flags.is_empty() {
        buffer.set_string(right, area.y, flags, dim_style());
    }
}

pub fn dim_style() -> Style {
    Style::new().fg(theme().text.muted)
}

pub fn secondary_style() -> Style {
    Style::new().fg(theme().text.secondary)
}

pub fn hint_key_style() -> Style {
    Style::new().fg(theme().text.primary)
}

pub fn hint_description_style() -> Style {
    secondary_style()
}

pub fn error_style() -> Style {
    Style::new().fg(theme().feedback.error)
}

pub fn overlay_style() -> Style {
    Style::new()
        .fg(theme().text.primary)
        .bg(theme().surfaces.overlay)
}

/// Style a focused list row without replacing intermediate semantic colors.
pub fn list_focus_style() -> Style {
    Style::new().bg(chrome_colors().list_focus_fill)
}

fn paint_cell(buffer: &mut Buffer, x: u16, y: u16, symbol: char, style: Style) {
    if let Some(cell) = buffer.cell_mut((x, y)) {
        cell.set_char(symbol).set_style(style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{buffer::Buffer, layout::Rect};

    #[test]
    fn message_header_paints_a_clean_rule_with_right_aligned_state() {
        let area = Rect::new(2, 1, 18, 1);
        for (flags, expected, flag_x) in [
            ("", "──────────────────", None),
            ("busy", "───────────── busy", Some(16)),
            ("e\u{301}cho flag", "──────── e\u{301}cho flag", Some(11)),
            (
                "e\u{301}cho flag very long",
                "e\u{301}cho flag very lo…",
                Some(2),
            ),
        ] {
            let mut buffer = Buffer::empty(Rect::new(0, 0, 22, 3));
            paint_message_header(&mut buffer, area, flags);
            let row = (2..20).map(|x| buffer[(x, 1)].symbol()).collect::<String>();
            assert_eq!(row, expected);
            if let Some(x) = flag_x {
                assert_eq!(buffer[(x, 1)].fg, theme().text.muted);
                if x > 2 {
                    assert_eq!(buffer[(2, 1)].fg, chrome_colors().rule);
                }
            } else {
                assert_eq!(buffer[(2, 1)].fg, chrome_colors().rule);
            }
            for (x, y) in [(1, 1), (20, 1), (2, 0), (2, 2)] {
                assert_eq!(buffer[(x, y)], ratatui::buffer::Cell::default());
            }
        }
    }

    #[test]
    fn narrow_message_header_preserves_right_aligned_flags_without_splitting_graphemes() {
        for width in 0..24 {
            let mut buffer = Buffer::empty(Rect::new(0, 0, 30, 1));
            let area = Rect::new(2, 0, width, 1);
            paint_message_header(&mut buffer, area, "界面模式中");
            for x in area.right()..30 {
                assert_eq!(buffer[(x, 0)], ratatui::buffer::Cell::default());
            }
            if (1..10).contains(&width) {
                assert_eq!(buffer[(area.right() - 1, 0)].symbol(), "…");
            } else if width >= 10 {
                assert_eq!(buffer[(area.right() - 2, 0)].symbol(), "中");
            }
        }
    }

    #[test]
    fn rule_painter_clamps_to_the_buffer_and_touches_only_one_row() {
        let bounds = Rect::new(3, 2, 5, 3);
        let style = Style::new()
            .fg(theme().surfaces.border)
            .bg(theme().surfaces.canvas);
        for area in [
            Rect::new(4, 3, 2, 2),
            Rect::new(1, 1, 10, 5),
            Rect::new(4, 3, 0, 1),
            Rect::new(10, 8, 2, 1),
        ] {
            let mut buffer = Buffer::empty(bounds);
            let painted = area.intersection(bounds);
            paint_rule(&mut buffer, area, style);
            for y in bounds.y..bounds.bottom() {
                for x in bounds.x..bounds.right() {
                    let cell = &buffer[(x, y)];
                    if painted.height > 0
                        && y == painted.y
                        && (painted.x..painted.right()).contains(&x)
                    {
                        assert_eq!(cell.symbol(), "─");
                        assert_eq!(cell.fg, theme().surfaces.border);
                        assert_eq!(cell.bg, theme().surfaces.canvas);
                    } else {
                        assert_eq!(cell, &ratatui::buffer::Cell::default());
                    }
                }
            }
        }
    }

    #[test]
    fn surface_fill_covers_blanks_without_replacing_glyphs_or_ink() {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 5, 4));
        buffer[(2, 1)]
            .set_char('+')
            .set_fg(theme().content.diff_addition)
            .set_bg(theme().content.diff_addition_background);
        let original = buffer.clone();
        let area = Rect::new(1, 1, 3, 2);
        let fill = chrome_colors().selection_fill;
        paint_surface(&mut buffer, area, Style::new().bg(fill));
        for y in 0..4 {
            for x in 0..5 {
                let mut expected = original[(x, y)].clone();
                if area.contains((x, y).into()) {
                    expected.set_bg(fill);
                }
                assert_eq!(buffer[(x, y)], expected);
            }
        }
    }
}
