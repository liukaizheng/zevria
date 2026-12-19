//! Terminal completion menu and file-search UI state.
use crate::command::MatchEntry;
pub use zevria_presentation::completion::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionAcceptance {
    /// May execute an exactly classified built-in on Enter.
    Builtin,
    /// Skills and files only insert text, irrespective of resulting classification.
    Text,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileQueryIdentity {
    pub generation: u64,
    pub cursor: usize,
    pub query: CompletionQuery,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileCompletionRequest {
    pub activation: u64,
    pub request: u64,
    pub identity: FileQueryIdentity,
}

pub use zevria_presentation::workspace_files::FileSearchStatus;
#[derive(Debug, Default)]
pub(crate) struct FileCompletionState {
    pub active: Option<FileCompletionRequest>,
    pub query: Option<FileQueryIdentity>,
    pub dismissed: Option<FileQueryIdentity>,
    pub next_request: u64,
    pub next_activation: u64,
    pub paths: Vec<String>,
    pub status: FileSearchStatus,
}

/// Prepared rows. File matching and discovery never run while painting.
pub struct CompletionView<'a> {
    pub kind: CompletionKind,
    pub entries: Vec<CompletionEntry<'a>>,
    pub status: FileSearchStatus,
}

pub enum CompletionEntry<'a> {
    Command(MatchEntry<'a>),
    File(&'a str),
}

impl CompletionEntry<'_> {
    fn label(&self) -> String {
        match self {
            Self::Command(entry) => format!("{}{}", entry.sigil(), entry.name()),
            Self::File(path) => (*path).to_owned(),
        }
    }

    fn description(&self) -> &str {
        match self {
            Self::Command(entry) => entry.description(),
            Self::File(_) => "",
        }
    }
}

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::{
    chrome::{list_focus_style, paint_surface},
    theme::theme,
    viewport::{RowRange, Viewport, render_scrollbar, rows_to_u16},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MenuGeometry {
    pub prompt: Rect,
    pub modal_body: Rect,
}

/// Draw the completion menu above the whole composer, including its top gap.
pub fn render_menu(
    frame: &mut Frame,
    geometry: MenuGeometry,
    menu: &CompletionMenu,
    data: &CompletionView<'_>,
    viewport: &mut Viewport,
    eligibility: &crate::hints::Eligibility,
) {
    let matches = &data.entries;
    let muted = crate::chrome::dim_style();
    let mut rows: Vec<Line<'static>> = matches
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let focused = index == menu.selected.min(matches.len().saturating_sub(1));
            let mut row = Line::from(vec![
                zevria_tui_widgets::overlay::focus_marker(focused),
                Span::styled(
                    entry.label(),
                    Style::default()
                        .fg(theme().roles.tools)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {}", entry.description()), muted),
            ]);
            if focused {
                row.style = list_focus_style();
            }
            row
        })
        .collect();
    if matches.is_empty() && !data.status.loading && !data.status.unavailable {
        rows.push(Line::styled(
            match data.kind {
                CompletionKind::Command => "no matching command",
                CompletionKind::Skill => "no matching skill",
                CompletionKind::File => "no matching file",
            },
            muted,
        ));
    }
    let mut diagnostics = Vec::new();
    if data.status.incomplete || data.status.omitted > 0 || data.status.errors > 0 {
        diagnostics.push(format!(
            "Partial index · {} omitted · {} unreadable{}",
            data.status.omitted,
            data.status.errors,
            if data.status.incomplete {
                " · limit reached"
            } else {
                ""
            },
        ));
    }
    if data.status.loading {
        diagnostics.push(
            if matches.is_empty() {
                "Loading workspace files…"
            } else {
                "Refreshing workspace files…"
            }
            .into(),
        );
    }
    if data.status.unavailable {
        diagnostics.push("Workspace unavailable — reopen to retry".into());
    }
    // Pin diagnostics below the list, so a partial index is visible even when
    // fifty selectable results fill a short popup. Diagnostics are never rows.
    let status = (!diagnostics.is_empty()).then(|| Line::styled(diagnostics.join(" · "), muted));
    let input_area = geometry.prompt;
    let desired_height = rows
        .len()
        .saturating_add(usize::from(status.is_some()))
        .saturating_add(2);
    let anchor = input_area.y;
    let available_height = anchor.saturating_sub(geometry.modal_body.y);
    let popup_height = rows_to_u16(desired_height.min(usize::from(available_height)));
    if popup_height < 3 {
        // No room above the composer inside the padded body.
        return;
    }
    let popup_area = Rect {
        x: input_area.x,
        y: anchor.saturating_sub(popup_height),
        width: input_area.width,
        height: popup_height,
    };
    let kind = match data.kind {
        CompletionKind::Command => "Commands",
        CompletionKind::Skill => "Skills",
        CompletionKind::File => "Files",
    };
    let footer = crate::hints::hint_line(
        crate::keymap::KeyContext::Completion,
        eligibility,
        usize::from(popup_area.width.saturating_sub(2)),
    );
    let mut inner_area =
        zevria_tui_widgets::overlay::modal(frame, popup_area, format!(" {kind} "), footer);
    let status_area = if status.is_some() && inner_area.height > 0 {
        inner_area.height -= 1;
        Some(Rect {
            x: inner_area.x,
            y: inner_area.bottom(),
            width: inner_area.width,
            height: 1,
        })
    } else {
        None
    };
    let visible_rows = usize::from(inner_area.height);
    viewport.reconcile(rows.len(), visible_rows);
    if !matches.is_empty() {
        let highlighted_index = menu.selected.min(matches.len() - 1);
        viewport.reveal(RowRange::from_start_len(highlighted_index, 1));
    }
    let visible = viewport.visible_range();
    let visible_rows = rows[visible.start()..visible.end()].to_vec();

    frame.render_widget(Paragraph::new(visible_rows), inner_area);
    if let (Some(status), Some(area)) = (status, status_area) {
        frame.render_widget(Paragraph::new(status), area);
    }
    if !matches.is_empty() {
        let highlighted_index = menu.selected.min(matches.len() - 1);
        if highlighted_index >= visible.start() && highlighted_index < visible.end() {
            let y = inner_area
                .y
                .saturating_add(rows_to_u16(highlighted_index - visible.start()));
            paint_surface(
                frame.buffer_mut(),
                Rect::new(inner_area.x, y, inner_area.width, 1),
                list_focus_style(),
            );
        }
    }
    render_scrollbar(frame, popup_area, viewport);
}

/// Highlighted-row state for the completion menu.
#[derive(Debug, Default)]
pub struct CompletionMenu {
    pub(crate) selected: usize,
}

impl CompletionMenu {
    /// Selected completion row; mutation is owned by the composer.
    pub const fn selected(&self) -> usize {
        self.selected
    }

    pub const fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn move_down(&mut self, match_count: usize) {
        self.selected = self
            .selected
            .saturating_add(1)
            .min(match_count.saturating_sub(1));
    }
}

#[cfg(test)]
mod tests;
