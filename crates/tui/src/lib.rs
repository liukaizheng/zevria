//! Ratatui frontend for Zevria's provider-neutral session engine.

pub(crate) use zevria_presentation::agents as agent_transcript;
mod app;
mod clipboard;
mod fold;
mod frame_layout;
mod helix;
mod hints;
mod input;
mod jobs;
mod layout;
mod mcp;
mod models;
mod pane_header;
mod picker;
pub(crate) use zevria_presentation::blocks as presentation;
mod render;
mod runtime;
mod side_chats;
mod skills;
mod status;
mod status_icon;
mod subtasks;
mod workspace;
mod workspace_files;
use zevria_tui_widgets::theme;
use zevria_tui_widgets::{chrome, diff_render, markdown, syntax, text, viewport, workspace_header};

pub use app::{App, RestorationInput, UiAction};
#[cfg(test)]
use app::{AppEffect, HistoryEntry, OperationKind, PlanChoice, Selection, ToolCallStatus};
#[cfg(test)]
use ratatui::crossterm::event::{Event, KeyCode};
#[cfg(test)]
use rig_core::message::{AssistantContent, Message, UserContent};
pub use runtime::{TerminalEvents, UiContext, UiOutcome, run_ui};
#[cfg(test)]
use status::format_token_count;
#[cfg(test)]
use theme::ZEVRIA_DARK;
pub use workspace::SessionViews;
#[cfg(test)]
use zevria_tui_input::SlashCommand;
use zevria_tui_input::{command, completion, composer, question};
#[cfg(test)]
const SELECTION_BG: ratatui::style::Color = ZEVRIA_DARK.surfaces.selection_background;
#[cfg(test)]
use viewport::RowRange;
#[cfg(test)]
use zevria_foundation::SessionMode;
#[cfg(test)]
use zevria_session_api::SessionEvent;
#[cfg(test)]
use zevria_transcript::transcript::TranscriptItem;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod theme_tests;
