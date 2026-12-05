//! Reusable terminal rendering, text, and viewport primitives.

mod brand;
pub mod chrome;
pub mod diff_render;
pub mod markdown;
pub mod overlay;
pub mod syntax;
pub mod text;
pub mod theme;
pub mod viewport;
pub mod workspace_header;

/// Draw the composition root's Connecting/Resuming frame with the same selected
/// Zevria canvas as the interactive TUI, without exposing internal tokens.
pub fn render_startup_frame(frame: &mut ratatui::Frame, status: &str) {
    use ratatui::{
        style::Style,
        text::{Line, Span},
        widgets::{Block, BorderType, Paragraph},
    };

    let area = frame.area();
    let canvas = Style::new()
        .fg(theme::theme().text.primary)
        .bg(theme::theme().surfaces.canvas);
    chrome::paint_surface(frame.buffer_mut(), area, canvas);
    const TITLE: &str = " Zevria ";
    // Reserve the leading space, two borders, and the complete mark.
    let title = if usize::from(area.width) >= TITLE.len() + usize::from(brand::PROMPT_Z_WIDTH) + 3 {
        let [z, cursor] = brand::prompt_z();
        Line::from(vec![Span::raw(" "), z, cursor, Span::raw(TITLE)])
    } else {
        Line::raw(TITLE)
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title)
        .style(canvas)
        .border_style(Style::new().fg(theme::theme().surfaces.border_strong));
    frame.render_widget(Paragraph::new(status).style(canvas).block(block), area);
}
