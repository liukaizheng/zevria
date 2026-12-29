//! The quote inspector owns no file handles. Reading history never opens a file.
use super::*;
use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::Rect,
    style::Style,
    widgets::{Block, Clear, Paragraph, Wrap},
};
use zevria_foundation::FileSelections;

#[derive(Default)]
pub(super) struct Inspector {
    history: Option<FileSelections>,
    quotes: bool,
    selected: usize,
    expanded: bool,
    offset: u16,
}

impl App {
    pub(super) fn show_quotes(&mut self, local_command: bool) {
        if self.composer.is_paste_pending() {
            return;
        }
        let history = if local_command {
            None
        } else {
            self.interaction.selection().and_then(|selection| {
                match self
                    .model
                    .conversation
                    .history()
                    .get(selection.history_index)?
                {
                    HistoryEntry::Conversation(entry) if !entry.selections.files().is_empty() => {
                        Some(entry.selections.files().clone())
                    }
                    _ => None,
                }
            })
        };
        self.quotes = Some(Inspector {
            quotes: history.is_some(),
            history,
            ..Default::default()
        });
        self.interaction.clear_chords();
        self.composer.close_edit_group();
    }
    pub(super) fn handle_quotes(&mut self, key: KeyCode) {
        let Some(mut inspector) = self.quotes.take() else {
            return;
        };
        if key == KeyCode::Esc {
            return;
        }
        if key == KeyCode::Tab && inspector.history.is_none() {
            inspector.quotes = !inspector.quotes;
        }
        if inspector.quotes {
            let len = inspector
                .history
                .as_ref()
                .unwrap_or(self.composer.file_selections())
                .len();
            let selected = inspector.selected;
            match key {
                KeyCode::Left | KeyCode::Up => inspector.selected = selected.saturating_sub(1),
                KeyCode::Right | KeyCode::Down => {
                    inspector.selected = (selected + 1).min(len.saturating_sub(1))
                }
                KeyCode::Enter if len > 0 => {
                    inspector.expanded = !inspector.expanded;
                    inspector.offset = 0;
                }
                KeyCode::PageDown => inspector.offset = inspector.offset.saturating_add(5),
                KeyCode::PageUp => inspector.offset = inspector.offset.saturating_sub(5),
                KeyCode::Delete if inspector.history.is_none() && self.can_edit_draft() => {
                    self.composer.remove_quote(selected);
                    inspector.selected = selected.min(len.saturating_sub(2));
                    inspector.expanded = false;
                }
                _ => (),
            }
            if inspector.selected != selected {
                inspector.offset = 0;
            }
        }
        self.quotes = Some(inspector);
    }
    pub(crate) fn quote_strip(&self) -> Option<String> {
        let files = self.composer.file_selections();
        Some(format!(
            "{} quote{} · {}  Ctrl+P Tab",
            files.len(),
            if files.len() == 1 { "" } else { "s" },
            files.first()?.label()
        ))
    }
}
impl Inspector {
    pub(super) fn render(&mut self, draft: &FileSelections, frame: &mut Frame, bounds: Rect) {
        let t = crate::theme::theme();
        let area = bounds.inner(ratatui::layout::Margin {
            horizontal: bounds.width.saturating_sub(96) / 2,
            vertical: bounds.height.saturating_sub(28) / 2,
        });
        let files = self.history.as_ref().unwrap_or(draft);
        let title = if self.history.is_some() {
            " Sent quotes "
        } else if self.quotes {
            " Draft quotes "
        } else {
            " Quick Open "
        };
        let panel = Block::bordered()
            .title(title)
            .style(Style::new().bg(t.surfaces.panel).fg(t.text.primary));
        let mut inner = panel.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(panel, area);
        if !self.quotes || files.is_empty() {
            let note = if self.quotes {
                "No quotes in this draft. Esc to return."
            } else {
                crate::helix::UNAVAILABLE
            };
            frame.render_widget(
                Paragraph::new(format!(
                    "{note}\n\nTab  Quotes ({})    Esc  Back",
                    files.len()
                ))
                .wrap(Wrap { trim: false }),
                inner,
            );
            return;
        }
        self.selected = self.selected.min(files.len() - 1);
        let item = &files[self.selected];
        let label = format!(
            "{}/{}  {} {}",
            self.selected + 1,
            files.len(),
            if self.expanded { "▾" } else { "▸" },
            item.label()
        );
        let remove = if self.history.is_none() {
            "  Del remove"
        } else {
            ""
        };
        frame.render_widget(
            Paragraph::new(label),
            Rect {
                height: inner.height.min(1),
                ..inner
            },
        );
        if inner.height < 2 {
            return;
        }
        let footer = format!("↑↓ choose  Enter preview{remove}  PgUp/PgDn scroll  Esc back");
        frame.render_widget(
            Paragraph::new(footer).style(Style::new().fg(t.text.muted)),
            Rect {
                y: inner.bottom() - 1,
                height: 1,
                ..inner
            },
        );
        inner.y += 1;
        inner.height -= 2;
        if self.expanded {
            let text = item
                .excerpt
                .chars()
                .map(|c| match c {
                    '\n' | '\t' => c,
                    c if c.is_control() => '�',
                    c => c,
                })
                .collect::<String>();
            let body = Paragraph::new(text).wrap(Wrap { trim: false });
            let max = body
                .line_count(inner.width)
                .saturating_sub(inner.height as usize)
                .min(u16::MAX as usize) as u16;
            self.offset = self.offset.min(max);
            frame.render_widget(body.scroll((self.offset, 0)), inner);
        } else {
            let labels = files
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    format!(
                        "{} {}",
                        if i == self.selected { "›" } else { " " },
                        item.label()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            frame.render_widget(Paragraph::new(labels), inner);
        }
    }
}
