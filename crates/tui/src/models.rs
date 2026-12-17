//! Configured-model picker and correlated conversion confirmation.
use crate::text::{display_width, truncate_display_width};
use crate::viewport::render_scrollbar;
use ratatui::{
    Frame,
    crossterm::event::KeyEvent,
    layout::Rect,
    text::{Line, Span},
    widgets::{List, ListItem, Paragraph, Wrap},
};
use std::ops::{Deref, DerefMut};
use zevria_foundation::SessionMode;
#[cfg(test)]
use zevria_model::models::ModelManagementRequest as Request;
use zevria_model::models::ModelManagementResult as Result;
#[cfg(test)]
use zevria_model::models::ModelSelectionPreview;
use zevria_model::models::ModelSelectionScope;
#[cfg(test)]
use zevria_model::models::mode_role;
#[cfg(test)]
use zevria_model::models::{ModelCandidate, ModelSelection};
use zevria_presentation::models::{
    ModelPhase, ModelPicker as PickerState, StagedSelection, service_tier_label,
};
#[cfg(test)]
use zevria_session_api::SessionCommand;

use crate::hints::{Eligibility, hint_line};
use crate::input::{Action, ChordState, KeyContext};
use zevria_tui_widgets::overlay::{ListNav, modal};

#[cfg(test)]
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;

#[derive(Default)]
pub(crate) struct ModelPicker {
    state: PickerState,
    filter: crate::composer::ComposerState,
    nav: ListNav,
    details: ListNav,
    keys: ChordState,
    filtering: bool,
}

impl Deref for ModelPicker {
    type Target = PickerState;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}
impl DerefMut for ModelPicker {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}
impl ModelPicker {
    pub(crate) fn invalidate_geometry(&mut self) {
        self.nav.invalidate_geometry();
        self.details.invalidate_geometry();
    }

    #[cfg(test)]
    pub fn show(&mut self, mode: SessionMode, scope: ModelSelectionScope) {
        self.show_at(mode, scope, None);
    }
    pub fn show_at(
        &mut self,
        mode: SessionMode,
        scope: ModelSelectionScope,
        turn: Option<zevria_foundation::TurnId>,
    ) {
        if self.state.is_settled() {
            *self = Self::default();
            self.state.show_at(mode, scope, turn);
        }
    }
    pub fn accept(&mut self, request_id: &str, result: &Result) -> bool {
        if !self.state.accept(request_id, result) {
            return false;
        }
        match result {
            Result::Catalog { .. } => {
                self.nav.selected = self
                    .state
                    .staged()
                    .and_then(|staged| {
                        self.filtered()
                            .iter()
                            .position(|&index| index == staged.profile)
                    })
                    .unwrap_or(0);
            }
            Result::ConfirmationRequired(_) => self.details = ListNav::default(),
            _ => {}
        }
        true
    }
    fn filtered(&self) -> Vec<usize> {
        self.state.filter_indices(self.filter.text())
    }
    fn highlighted(&self, filtered: &[usize]) -> Option<StagedSelection> {
        let profile = *filtered.get(self.nav.selected)?;
        self.state
            .staged()
            .filter(|staged| staged.profile == profile)
    }
    fn stage_highlighted(&mut self, filtered: &[usize]) {
        if let Some(&profile) = filtered.get(self.nav.selected)
            && self.highlighted(filtered).is_none()
        {
            self.state.choose_model(profile);
        }
    }
    fn filter_changed(&mut self) {
        self.nav.selected = 0;
        self.stage_highlighted(&self.filtered());
    }
    pub(crate) fn context(&self) -> KeyContext {
        if self.filtering {
            KeyContext::TextEntry
        } else if self.preview().is_some() {
            KeyContext::ModelConfirm
        } else {
            KeyContext::ModelList
        }
    }

    pub(crate) fn hint_eligibility(&self) -> Eligibility {
        let mut hints = Eligibility::default();
        let context = self.context();
        if self.pending() {
            hints.disabled = zevria_tui_input::keymap::bindings(context)
                .map(|binding| binding.action)
                .filter(|action| !matches!(action, Action::Close | Action::Cancel | Action::Help))
                .collect();
        } else if context == KeyContext::ModelList {
            let profile = self
                .highlighted(&self.filtered())
                .map(|staged| &self.profiles[staged.profile]);
            if profile.is_none() {
                hints.disabled.push(Action::Confirm);
            }
            if profile.is_none_or(|model| model.reasoning_levels.len() <= 1) {
                hints
                    .disabled
                    .extend([Action::EffortPrevious, Action::EffortNext]);
            }
            if profile.is_none_or(|model| !model.supports_service_tier()) {
                hints
                    .disabled
                    .extend([Action::ServiceTierPrevious, Action::ServiceTierNext]);
            }
        }
        if !self.can_continue_with_current() {
            hints.disabled.push(Action::ContinueCurrentModel);
        }
        if self.turn_bound() && self.deferred_status().is_some() {
            hints.labels.push((Action::Close, "hide"));
            hints.labels.push((
                Action::Cancel,
                if self.preview().is_some() {
                    "decline conversion"
                } else {
                    "withdraw"
                },
            ));
            if !self.can_withdraw() {
                hints.disabled.push(Action::Cancel);
            }
            if self.can_continue_with_current() {
                hints.promoted.push((Action::ContinueCurrentModel, 2));
            }
        }
        hints.labels.push((
            Action::Confirm,
            match context {
                KeyContext::TextEntry => "done",
                KeyContext::ModelConfirm => "convert",
                _ if self.can_continue_with_current() => "retry / apply",
                _ if self.turn_bound() => "next turn",
                _ => "apply",
            },
        ));
        match context {
            KeyContext::ModelList => hints.labels.push((Action::Down, "model")),
            KeyContext::ModelConfirm => hints
                .labels
                .extend([(Action::Up, "scroll up"), (Action::Down, "scroll down")]),
            _ => {}
        }
        hints
    }

    pub fn handle_input(&mut self, key: KeyEvent) {
        let action = self.keys.resolve(self.context(), key);
        if action == Some(Action::Cancel) {
            self.cancel();
            return;
        }
        if self.filtering {
            match action {
                Some(Action::Close | Action::Confirm) => self.filtering = false,
                Some(Action::Backspace) => {
                    self.filter.backspace();
                    self.filter_changed();
                }
                Some(Action::Type(ch)) if self.filter.text().chars().count() < 256 => {
                    self.filter.insert_character(ch);
                    self.filter_changed();
                }
                _ => {}
            }
            return;
        }
        if let Some(action) = action {
            self.handle_action(action);
        }
    }

    pub fn paste(&mut self, text: &str) {
        if matches!(
            self.state.phase,
            ModelPhase::Selecting(_) | ModelPhase::Error { .. }
        ) {
            let text: String = text
                .chars()
                .filter(|ch| !ch.is_control())
                .take(256usize.saturating_sub(self.filter.text().chars().count()))
                .collect();
            if !text.is_empty() {
                self.filter.insert_text(&text);
                self.filter_changed();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn handle_key(&mut self, key: KeyCode) {
        self.handle_input(KeyEvent::new(key, KeyModifiers::NONE));
    }

    fn handle_action(&mut self, action: Action) {
        if action == Action::Close {
            self.close();
            return;
        }
        if action == Action::ContinueCurrentModel {
            self.continue_with_current();
            return;
        }
        if self.pending() || !self.is_open() {
            return;
        }
        if self.preview().is_some() {
            if action == Action::Confirm {
                self.state.confirm_conversion();
            } else if let Some(action) = action.list_action() {
                self.details.pan(action);
            }
            return;
        }
        let filtered = self.filtered();
        let highlighted = self.highlighted(&filtered).is_some();
        match action {
            Action::Filter => self.filtering = true,
            Action::Confirm if highlighted => {
                self.state.apply();
            }
            Action::EffortPrevious if highlighted => {
                self.state.step_effort(-1);
            }
            Action::EffortNext if highlighted => {
                self.state.step_effort(1);
            }
            Action::ServiceTierPrevious if highlighted => {
                self.state.step_service_tier(-1);
            }
            Action::ServiceTierNext if highlighted => {
                self.state.step_service_tier(1);
            }
            _ => {
                if let Some(action) = action.list_action() {
                    self.nav.handle(action, filtered.len());
                    self.stage_highlighted(&filtered);
                }
            }
        }
    }
    pub fn render(&mut self, frame: &mut Frame, body: Rect) {
        let width = body.width.saturating_sub(4).min(100);
        let height = body.height.min(18);
        let area = Rect::new(
            body.x + body.width.saturating_sub(width) / 2,
            body.y + body.height.saturating_sub(height) / 2,
            width,
            height,
        );
        let style = crate::chrome::overlay_style();
        let title = format!(
            " {} — {} ",
            self.state
                .scope
                .map_or("Model", ModelSelectionScope::command),
            self.state.mode.map_or("", |mode| match mode {
                SessionMode::Build => "Build role",
                SessionMode::Plan => "Plan role",
            })
        );
        let hints = hint_line(
            self.context(),
            &self.hint_eligibility(),
            usize::from(area.width.saturating_sub(2)),
        );
        let inner = modal(frame, area, title, hints);
        if inner.is_empty() {
            return;
        }
        if self.pending() {
            frame.render_widget(
                Paragraph::new(match self.state.phase {
                    ModelPhase::Cancelling { .. } => "Cancelling model maintenance…".into(),
                    ModelPhase::ContinuingWithCurrent => "Continuing with the current model…".into(),
                    ModelPhase::Registered { .. } => format!("{}\nThe current turn finishes on its original model. Esc hides this picker; Ctrl+C withdraws the selection before application.", self.deferred_status().unwrap_or_default()),
                    _ => "Preparing model selection…".into(),
                })
                .style(style)
                .wrap(Wrap { trim: false }),
                inner,
            );
            return;
        }
        if let Some(preview) = self.preview() {
            let text = format!(
                "Convert {} → {}?\n{}\n\n{}\n\nConfirmation makes a source-model call.",
                preview.source,
                preview.target,
                self.scope_label(),
                preview.reason
            );
            let paragraph = Paragraph::new(text).style(style).wrap(Wrap { trim: false });
            self.details
                .viewport
                .reconcile(paragraph.line_count(inner.width), usize::from(inner.height));
            frame.render_widget(
                paragraph.scroll((crate::viewport::rows_to_u16(self.details.viewport.top()), 0)),
                inner,
            );
            render_scrollbar(frame, inner, &self.details.viewport);
            return;
        }
        self.render_selection(frame, inner);
    }

    fn render_selection(&mut self, frame: &mut Frame, inner: Rect) {
        let mut list_area = inner;
        let error = self.error().map(|error| {
            Paragraph::new(error.to_owned())
                .style(crate::chrome::error_style())
                .wrap(Wrap { trim: false })
        });
        // Reserve the controls before allocating list/header space; switching to
        // a model without tiers must not change the list's measured page size.
        let settings_height = inner
            .height
            .saturating_sub(u16::from(error.is_some()))
            .min(2);
        list_area.height -= settings_height;
        let settings = Rect::new(inner.x, list_area.bottom(), inner.width, settings_height);
        let show_filter = self.filtering || !self.filter.text().is_empty();
        let filter_height = u16::from(show_filter && list_area.height > u16::from(error.is_some()));
        let error_height = error.as_ref().map_or(0, |paragraph| {
            // Preserve one list row where possible, even for a long rejection.
            let limit = list_area
                .height
                .saturating_sub(filter_height + 1)
                .max(1)
                .min(list_area.height)
                .min(4);
            paragraph.line_count(inner.width).min(usize::from(limit)) as u16
        });
        list_area.height -= error_height;
        let error_area = Rect::new(inner.x, list_area.bottom(), inner.width, error_height);
        if let Some(error) = error {
            frame.render_widget(error, error_area);
        }

        let style = crate::chrome::overlay_style();
        let header_room = list_area.height.saturating_sub(filter_height + 1);
        if header_room >= 2 {
            frame.render_widget(
                Paragraph::new(self.scope_label()).style(style),
                take_rows(&mut list_area, 1),
            );
        }
        if header_room >= 1 {
            let current = self
                .current
                .as_ref()
                .map_or_else(|| "unavailable".into(), ToString::to_string);
            frame.render_widget(
                Paragraph::new(format!("Current: {current}")).style(style),
                take_rows(&mut list_area, 1),
            );
        }
        let divider = || {
            Paragraph::new("─".repeat(usize::from(inner.width))).style(
                ratatui::style::Style::new().fg(crate::theme::theme().surfaces.border_strong),
            )
        };
        if header_room >= 6 {
            frame.render_widget(divider(), take_rows(&mut list_area, 1));
            list_area.height -= 1;
            frame.render_widget(
                divider(),
                Rect::new(inner.x, list_area.bottom(), inner.width, 1),
            );
        }
        if filter_height != 0 {
            let cursor = if self.filtering { "_" } else { "" };
            let query = truncate_display_width(
                self.filter.text(),
                usize::from(inner.width).saturating_sub(8 + cursor.len()),
            );
            frame.render_widget(
                Paragraph::new(format!("Filter: {query}{cursor}")).style(style),
                take_rows(&mut list_area, 1),
            );
        }

        let filtered = self.filtered();
        self.nav
            .reconcile(filtered.len(), usize::from(list_area.height));
        self.render_settings(frame, settings, self.highlighted(&filtered));
        if list_area.is_empty() {
            return;
        }
        if filtered.is_empty() {
            let label = if show_filter {
                "No matching models"
            } else {
                "No selectable models"
            };
            frame.render_widget(
                Paragraph::new(label).style(crate::chrome::secondary_style()),
                list_area,
            );
            return;
        }
        let visible = self.nav.viewport.visible_range();
        let items = visible.start()..visible.end();
        let items = items
            .map(|index| {
                let profile = &self.state.profiles[filtered[index]].context;
                let current = self
                    .current
                    .as_ref()
                    .is_some_and(|current| current.profile == profile.profile);
                let selected = index == self.nav.selected;
                let pointer = if selected { '▸' } else { ' ' };
                let active = if current { '*' } else { ' ' };
                ListItem::new(format!(
                    "{pointer} {active} {} · input {} / context {} · retain {}",
                    profile.profile,
                    profile.input_token_limit,
                    profile.context_window_tokens,
                    profile.retained_user_tokens,
                ))
                .style(if selected {
                    crate::chrome::selection_style()
                } else {
                    style
                })
            })
            .collect::<Vec<_>>();
        frame.render_widget(List::new(items).style(style), list_area);
        self.nav.paint_selected(frame, list_area);
        render_scrollbar(frame, list_area, &self.nav.viewport);
    }

    fn render_settings(&self, frame: &mut Frame, mut area: Rect, staged: Option<StagedSelection>) {
        if area.is_empty() {
            return;
        }
        let muted = crate::chrome::secondary_style();
        let Some(staged) = staged else {
            frame.render_widget(Paragraph::new("Effort / Tier: —").style(muted), area);
            return;
        };
        let model = &self.profiles[staged.profile];
        let current = self
            .current
            .as_ref()
            .filter(|current| current.profile == model.context.profile);
        let width = usize::from(area.width);
        let tiers = self.service_tier_options(staged.profile);
        if area.height == 1 {
            let effort = format!("[{}]", model.reasoning_levels[staged.reasoning]);
            let tier = format!("[{}]", service_tier_label(staged.service_tier));
            let show_labels =
                tiers.is_empty() || width >= display_width(&effort) + display_width(&tier) + 13;
            let mut spans = Vec::new();
            if show_labels {
                spans.push(Span::styled("Effort ", muted));
            }
            spans.push(selected_pill(effort));
            if !tiers.is_empty() {
                spans.extend([
                    Span::styled(if show_labels { " Tier " } else { " " }, muted),
                    selected_pill(tier),
                ]);
            }
            frame.render_widget(Paragraph::new(Line::from(spans)), area);
            return;
        }
        let efforts = model.reasoning_levels.iter().map(|level| {
            (
                level.as_str(),
                current.is_some_and(|current| current.reasoning_level == *level),
            )
        });
        frame.render_widget(
            Paragraph::new(option_strip(
                "Effort",
                "h/l",
                efforts,
                staged.reasoning,
                width,
            )),
            take_rows(&mut area, 1),
        );
        let tier_line =
            if let Some(selected) = tiers.iter().position(|tier| *tier == staged.service_tier) {
                let choices = tiers.iter().map(|tier| {
                    (
                        service_tier_label(*tier),
                        current.is_some_and(|current| current.service_tier == *tier),
                    )
                });
                option_strip("Tier", "H/L", choices, selected, width)
            } else {
                let full = format!("{}not supported", setting_heading("Tier", "H/L"));
                let label = if width >= full.len() {
                    Span::styled(full, muted)
                } else {
                    Span::styled("Tier  not supported", muted)
                };
                Line::from(label)
            };
        frame.render_widget(Paragraph::new(tier_line), area);
    }
}

fn take_rows(area: &mut Rect, height: u16) -> Rect {
    let top = Rect { height, ..*area };
    area.y = top.bottom();
    area.height -= height;
    top
}

fn selected_pill(text: String) -> Span<'static> {
    Span::styled(text, crate::chrome::selection_style())
}

fn setting_heading(title: &str, keys: &str) -> String {
    format!("{title:<6} [{keys}]  ")
}

/// Fit a contiguous option window around the selected pill. The arrows tell
/// readers there are more options even when none of those pills fit.
fn option_strip<'a>(
    title: &str,
    keys: &str,
    choices: impl Iterator<Item = (&'a str, bool)>,
    selected: usize,
    width: usize,
) -> Line<'static> {
    let pills: Vec<_> = choices
        .enumerate()
        .map(|(index, (label, current))| {
            let marker = if current { "*" } else { "" };
            if index == selected {
                format!("[{marker}{label}]")
            } else {
                format!("{marker}{label}")
            }
        })
        .collect();
    let mut start = selected;
    let mut end = selected + 1;
    let window_width = |start: usize, end: usize| {
        pills[start..end]
            .iter()
            .map(|pill| display_width(pill))
            .sum::<usize>()
            + (end - start - 1) * 2
            + usize::from(start > 0) * 2
            + usize::from(end < pills.len()) * 2
    };
    let minimum = window_width(start, end);
    let prefix = [
        setting_heading(title, keys),
        format!("{title} "),
        String::new(),
    ]
    .into_iter()
    .find(|prefix| display_width(prefix) + minimum <= width)
    .unwrap_or_default();
    let budget = width - display_width(&prefix);
    if minimum > budget {
        return Line::from(selected_pill(truncate_display_width(
            &pills[selected],
            width,
        )));
    }
    loop {
        if start > 0 && window_width(start - 1, end) <= budget {
            start -= 1;
        } else if end < pills.len() && window_width(start, end + 1) <= budget {
            end += 1;
        } else {
            break;
        }
    }
    let muted = crate::chrome::secondary_style();
    let mut spans = vec![Span::styled(prefix, muted)];
    if start > 0 {
        spans.push(Span::styled("‹ ", muted));
    }
    let more_after = end < pills.len();
    for (index, pill) in pills.into_iter().enumerate().skip(start).take(end - start) {
        if index != start {
            spans.push(Span::raw("  "));
        }
        spans.push(if index == selected {
            selected_pill(pill)
        } else {
            Span::raw(pill)
        });
    }
    if more_after {
        spans.push(Span::styled(" ›", muted));
    }
    Line::from(spans)
}
