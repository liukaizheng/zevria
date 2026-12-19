//! Configured-model picker and correlated conversion confirmation.
use crate::text::{display_width, truncate_display_width};
use crate::viewport::render_scrollbar;
use ratatui::{
    Frame,
    crossterm::event::KeyEvent,
    layout::Rect,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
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
use zevria_tui_widgets::overlay::{ListNav, centered_dialog, focus_marker, modal};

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
        let height = if self.pending() || self.preview().is_some() {
            16
        } else {
            (self.filtered().len().max(1) + 13).min(16) as u16
        };
        let area = centered_dialog(body, 92, height);
        let style = crate::chrome::overlay_style();
        let title = format!(
            " {} — {} ",
            self.state
                .scope
                .map_or("Model", ModelSelectionScope::command),
            self.state.mode.map_or("", |mode| match mode {
                SessionMode::Build => "Build",
                SessionMode::Plan => "Plan",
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
        let filtered = self.filtered();
        let staged = self.highlighted(&filtered);
        let show_filter = self.filtering || !self.filter.text().is_empty();
        let filter_height = u16::from(show_filter && list_area.height > 0);
        let error_rows = self
            .error()
            .map(|error| {
                crate::text::wrap_lines(
                    &error
                        .lines()
                        .map(|line| Line::styled(line.to_owned(), crate::chrome::error_style()))
                        .collect::<Vec<_>>(),
                    inner.width,
                )
            })
            .unwrap_or_default();
        let list_min = u16::from(list_area.height > 3 || error_rows.is_empty());
        let error_min = u16::from(!error_rows.is_empty() && list_area.height > filter_height);
        let settings_height = list_area
            .height
            .saturating_sub(filter_height + error_min + list_min)
            .min(2);
        let error_height = crate::viewport::rows_to_u16(error_rows.len()).min(4).min(
            list_area
                .height
                .saturating_sub(settings_height + list_min + filter_height),
        );
        list_area.height -= settings_height + error_height;
        let settings = Rect::new(inner.x, list_area.bottom(), inner.width, settings_height);
        if error_height > 0 {
            frame.render_widget(
                Paragraph::new(error_rows),
                Rect::new(inner.x, settings.bottom(), inner.width, error_height),
            );
        }
        let muted = crate::chrome::dim_style();
        let room = list_area.height.saturating_sub(filter_height);
        if room >= 7 {
            frame.render_widget(
                Line::styled(self.scope_label(), muted),
                take_rows(&mut list_area, 1),
            );
        }
        if room >= 5 {
            let current = self
                .current
                .as_ref()
                .map_or_else(|| "unavailable".into(), ToString::to_string);
            frame.render_widget(
                Line::from(vec![Span::styled("Current  ", muted), Span::raw(current)]),
                take_rows(&mut list_area, 1),
            );
        }
        if room >= 4
            && let Some(staged) = staged
        {
            let model = &self.profiles[staged.profile];
            let text = format!(
                "{} · {} · {}",
                model.context.profile,
                model.reasoning_levels[staged.reasoning],
                service_tier_label(staged.service_tier)
            );
            frame.render_widget(
                Line::from(vec![
                    Span::styled("Staged   ", muted),
                    Span::styled(
                        text,
                        ratatui::style::Style::new().fg(crate::theme::theme().feedback.warning),
                    ),
                ]),
                take_rows(&mut list_area, 1),
            );
        }
        if room >= 9 {
            crate::chrome::paint_rule(
                frame.buffer_mut(),
                take_rows(&mut list_area, 1),
                ratatui::style::Style::new().fg(crate::theme::chrome_colors().rule),
            );
        }
        if filter_height > 0 {
            let cursor = if self.filtering { "_" } else { "" };
            let query = truncate_display_width(
                self.filter.text(),
                usize::from(inner.width).saturating_sub(8 + cursor.len()),
            );
            frame.render_widget(
                Line::styled(format!("Filter: {query}{cursor}"), muted),
                take_rows(&mut list_area, 1),
            );
        }
        let metrics = inner.width >= 50;
        if metrics && room >= 7 {
            let header = format!(
                "{:<name$}{:>11}{:>9}{:>8}",
                "Model",
                "Input max",
                "Context",
                "Retain",
                name = usize::from(inner.width) - 28
            );
            frame.render_widget(Line::styled(header, muted), take_rows(&mut list_area, 1));
        }
        self.nav
            .reconcile(filtered.len(), usize::from(list_area.height));
        self.render_settings(frame, settings, staged);
        if list_area.is_empty() {
            return;
        }
        if filtered.is_empty() {
            let label = if show_filter {
                "No matching models"
            } else {
                "No selectable models"
            };
            frame.render_widget(Line::styled(label, muted), list_area);
            return;
        }
        let visible = self.nav.viewport.visible_range();
        let rows = (visible.start()..visible.end())
            .map(|index| {
                let profile = &self.state.profiles[filtered[index]].context;
                let current = self
                    .current
                    .as_ref()
                    .is_some_and(|current| current.profile == profile.profile);
                let active = if current {
                    Span::styled(
                        "* ",
                        ratatui::style::Style::new().fg(crate::theme::theme().feedback.success),
                    )
                } else {
                    Span::raw("  ")
                };
                let name_width =
                    usize::from(inner.width).saturating_sub(4 + if metrics { 28 } else { 0 });
                let name = truncate_display_width(&profile.profile.to_string(), name_width);
                let mut spans = vec![
                    focus_marker(index == self.nav.selected),
                    active,
                    Span::raw(name.clone()),
                ];
                if metrics {
                    spans.push(Span::styled(
                        format!(
                            "{}{:>11}{:>9}{:>8}",
                            " ".repeat(name_width - display_width(&name)),
                            crate::status::format_token_count(profile.input_token_limit),
                            crate::status::format_token_count(profile.context_window_tokens),
                            crate::status::format_token_count(profile.retained_user_tokens)
                        ),
                        muted,
                    ));
                }
                Line::from(spans)
            })
            .collect::<Vec<_>>();
        frame.render_widget(Paragraph::new(rows), list_area);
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
    Span::styled(
        text,
        ratatui::style::Style::new()
            .fg(crate::theme::theme().feedback.warning)
            .add_modifier(ratatui::style::Modifier::BOLD),
    )
}

fn setting_heading(title: &str, keys: &str) -> String {
    format!("{title:<6} ({keys})  ")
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
