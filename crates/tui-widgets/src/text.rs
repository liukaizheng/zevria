//! Shared terminal text formatting and display-width helpers.

use std::time::Duration;

use ratatui::text::{Line, Span};

use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

/// Format completed whole-operation seconds, without rounding elapsed time up.
pub fn format_elapsed(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds >= 3600 {
        format!(
            "{}h {:02}m {:02}s",
            seconds / 3600,
            (seconds / 60) % 60,
            seconds % 60
        )
    } else if seconds >= 60 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

/// Return the number of terminal display cells occupied by `value`.
pub fn display_width(value: &str) -> usize {
    value.width()
}

/// Truncate to at most `max_width` terminal cells at a grapheme boundary.
///
/// Truncated values reserve one cell for an ellipsis. Combining sequences,
/// emoji ZWJ clusters, and double-width graphemes are never split.
pub fn truncate_display_width(value: &str, max_width: usize) -> String {
    if display_width(value) <= max_width {
        return value.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".to_string();
    }

    let content_width = max_width - 1;
    let mut width = 0_usize;
    let mut truncated = String::new();
    for grapheme in value.graphemes(true) {
        let grapheme_width = display_width(grapheme);
        if width.saturating_add(grapheme_width) > content_width {
            break;
        }
        truncated.push_str(grapheme);
        width = width.saturating_add(grapheme_width);
    }
    truncated.push('…');
    truncated
}

/// Truncate to at most `max_width` terminal cells while preserving the end.
///
/// Truncated values reserve one cell for a leading ellipsis. This is useful
/// for paths, whose trailing components are generally more informative than
/// their root or earliest ancestors.
pub fn truncate_leading_display_width(value: &str, max_width: usize) -> String {
    if display_width(value) <= max_width {
        return value.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".to_string();
    }

    let content_width = max_width - 1;
    let mut width = 0_usize;
    let mut suffix = Vec::new();
    for grapheme in value.graphemes(true).rev() {
        let grapheme_width = display_width(grapheme);
        if width.saturating_add(grapheme_width) > content_width {
            break;
        }
        suffix.push(grapheme);
        width = width.saturating_add(grapheme_width);
    }

    let mut truncated = String::from('…');
    for grapheme in suffix.into_iter().rev() {
        truncated.push_str(grapheme);
    }
    truncated
}

/// Reflow styled terminal lines into measured rows. A word that cannot fit
/// on an empty row is broken at grapheme boundaries, not byte offsets.
/// Leading whitespace is meaningful (code, lists and diff indentation).
pub fn wrap_lines(lines: &[Line<'static>], width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width.max(1));
    let mut rows = Vec::with_capacity(lines.len());
    for line in lines {
        if line.width() <= width {
            rows.push(line.clone());
        } else {
            visit_wrapped_rows(line, width, |_, glyphs| {
                let mut row = Line::default().style(line.style);
                row.alignment = line.alignment;
                for glyph in glyphs {
                    if let Some(last) = row.spans.last_mut()
                        && last.style == glyph.style
                    {
                        last.content.to_mut().push_str(glyph.symbol);
                    } else {
                        row.spans
                            .push(Span::styled(glyph.symbol.to_owned(), glyph.style));
                    }
                }
                rows.push(row);
            });
        }
    }
    rows
}

pub fn wrapped_rows(lines: &[Line<'static>], width: u16) -> usize {
    let width = usize::from(width.max(1));
    lines
        .iter()
        .map(|line| {
            if line.width() <= width {
                return 1;
            }
            let mut count = 0;
            visit_wrapped_rows(line, width, |_, _| count += 1);
            count
        })
        .sum()
}

/// Row containing a logical grapheme (including an end-of-line caret). Text
/// selection reveal uses the same word boundaries as the painted transcript.
pub fn visual_row_at_grapheme(line: &Line<'static>, width: u16, grapheme: usize) -> usize {
    let width = usize::from(width.max(1));
    if line.width() <= width {
        return 0;
    }
    let mut row = 0usize;
    let mut found = None;
    visit_wrapped_rows(line, width, |source, _| {
        if source.contains(&grapheme) {
            found = Some(row);
        }
        row += 1;
    });
    found.unwrap_or_else(|| row.saturating_sub(1))
}

struct Glyph<'a> {
    symbol: &'a str,
    columns: usize,
    style: ratatui::style::Style,
    space: bool,
}

fn visit_wrapped_rows(
    line: &Line<'_>,
    width: usize,
    mut visit: impl FnMut(std::ops::Range<usize>, &[Glyph<'_>]),
) {
    let glyphs: Vec<_> = line
        .spans
        .iter()
        .flat_map(|span| {
            span.content.graphemes(true).map(move |symbol| {
                let columns = display_width(symbol);
                let (symbol, columns) = if columns > width {
                    ("…", 1)
                } else {
                    (symbol, columns)
                };
                Glyph {
                    symbol,
                    columns,
                    style: span.style,
                    space: symbol.chars().all(char::is_whitespace),
                }
            })
        })
        .collect();
    let mut start = 0;
    while start < glyphs.len() {
        let mut end = start;
        let mut used = 0;
        let mut word_boundary = None;
        let mut seen_word = false;
        while let Some(glyph) = glyphs.get(end) {
            if used + glyph.columns > width {
                break;
            }
            if glyph.space && seen_word && !glyphs[end - 1].space {
                word_boundary = Some(end);
            }
            seen_word |= !glyph.space;
            used += glyph.columns;
            end += 1;
        }
        let mut next = end;
        if end < glyphs.len() {
            if !glyphs[end].space
                && let Some(boundary) = word_boundary
            {
                end = boundary;
            }
            next = end;
            if seen_word {
                while glyphs.get(next).is_some_and(|glyph| glyph.space) {
                    next += 1;
                }
            }
        }
        visit(start..next, &glyphs[start..end]);
        start = next;
    }
}

/// Lay out a semantic suffix (tool state, counters) without crowding the label.
pub fn with_right_tail(mut label: Line<'static>, tail: Span<'static>, width: u16) -> Line<'static> {
    let width = usize::from(width);
    let tail_width = tail.width().min(width);
    if tail_width == 0 {
        return label;
    }
    let head_width = width.saturating_sub(tail_width + 1);
    truncate_line(&mut label, head_width);
    let pad = width.saturating_sub(label.width() + tail_width);
    if pad > 0 {
        label.spans.push(Span::raw(" ".repeat(pad)));
    }
    label.spans.push(Span::styled(
        truncate_display_width(&tail.content, tail_width),
        tail.style,
    ));
    label
}

pub fn truncate_line(line: &mut Line<'static>, width: usize) {
    if line.width() <= width {
        return;
    }
    let mut remaining = width.saturating_sub(1);
    let mut truncated = Vec::with_capacity(line.spans.len());
    let mut style = line.style;
    for span in &line.spans {
        style = span.style;
        let mut len = 0;
        for grapheme in span.content.graphemes(true) {
            let columns = display_width(grapheme);
            if columns > remaining {
                break;
            }
            remaining -= columns;
            len += grapheme.len();
        }
        if len > 0 {
            truncated.push(Span::styled(span.content[..len].to_owned(), style));
        }
        if len < span.content.len() {
            break;
        }
    }
    if width > 0 {
        truncated.push(Span::styled("…", style));
    }
    line.spans = truncated;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_uses_completed_seconds_minutes_and_hours() {
        for (seconds, expected) in [
            (0, "0s"),
            (59, "59s"),
            (60, "1m 00s"),
            (65, "1m 05s"),
            (3599, "59m 59s"),
            (3600, "1h 00m 00s"),
            (3723, "1h 02m 03s"),
        ] {
            assert_eq!(format_elapsed(Duration::from_secs(seconds)), expected);
            assert_eq!(
                format_elapsed(Duration::from_secs(seconds) + Duration::from_millis(999)),
                expected
            );
        }
    }

    #[test]
    fn truncation_respects_terminal_cells_and_graphemes() {
        assert_eq!(truncate_display_width("plain", 4), "pla…");
        assert_eq!(truncate_display_width("e\u{301}cho", 3), "e\u{301}c…");
        assert_eq!(truncate_display_width("界面", 3), "界…");
        assert_eq!(truncate_display_width("🧑🏽‍💻x", 2), "…");
        assert_eq!(display_width(&truncate_display_width("界面", 3)), 3);
        assert_eq!(truncate_display_width("anything", 1), "…");
        assert_eq!(truncate_display_width("anything", 0), "");
    }

    #[test]
    fn leading_truncation_respects_terminal_cells_and_graphemes() {
        assert_eq!(truncate_leading_display_width("plain", 4), "…ain");
        assert_eq!(truncate_leading_display_width("e\u{301}cho", 3), "…ho");
        assert_eq!(truncate_leading_display_width("界面", 3), "…面");
        assert_eq!(truncate_leading_display_width("x🧑🏽‍💻", 2), "…");
        assert_eq!(display_width(&truncate_leading_display_width("界面", 3)), 3);
        assert_eq!(truncate_leading_display_width("anything", 1), "…");
        assert_eq!(truncate_leading_display_width("anything", 0), "");
    }
}
