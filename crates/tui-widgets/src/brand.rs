use ratatui::{
    style::{Modifier, Style},
    text::Span,
};

use crate::theme::theme;

pub(crate) const PROMPT_Z_WIDTH: u16 = 2;

/// Two ASCII cells preserve the Z and its horizontal cursor, without requiring
/// a special terminal font. Use the theme's contrasting text and mint inks.
pub(crate) fn prompt_z() -> [Span<'static>; 2] {
    let palette = theme();
    let bold = Style::new().add_modifier(Modifier::BOLD);
    [
        Span::styled("Z", bold.fg(palette.text.primary)),
        Span::styled("_", bold.fg(palette.workflow.build)),
    ]
}
