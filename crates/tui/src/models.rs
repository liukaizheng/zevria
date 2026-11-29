//! Configured-model picker and correlated conversion confirmation.
use crate::viewport::render_scrollbar;
use ratatui::{
    Frame,
    crossterm::event::KeyEvent,
    layout::Rect,
    text::Line,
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
    ModelPhase, ModelPicker as PickerState, SelectionStep, service_tier_label,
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
    reasoning: ListNav,
    service_tier: ListNav,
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
        self.reasoning.invalidate_geometry();
        self.service_tier.invalidate_geometry();
        self.details.invalidate_geometry();
    }

    pub fn show(&mut self, mode: SessionMode, scope: ModelSelectionScope) {
        if self.state.is_open() {
            return;
        }
        *self = Self::default();
        self.state.show(mode, scope);
    }
    pub fn accept(&mut self, request_id: &str, result: &Result) -> bool {
        if !self.state.accept(request_id, result) {
            return false;
        }
        match result {
            Result::Catalog { current, .. } => {
                self.nav.selected = self
                    .state
                    .profiles
                    .iter()
                    .position(|p| p.context.profile == current.profile)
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
    pub(crate) fn context(&self) -> KeyContext {
        if self.filtering {
            KeyContext::TextEntry
        } else if self.preview().is_some() {
            KeyContext::ModelConfirm
        } else {
            match self.state.phase.step() {
                SelectionStep::Model => KeyContext::ModelList,
                SelectionStep::Reasoning { .. } => KeyContext::ModelReasoning,
                SelectionStep::ServiceTier { .. } => KeyContext::ModelServiceTier,
            }
        }
    }

    pub(crate) fn hint_eligibility(&self) -> Eligibility {
        let mut hints = Eligibility::default();
        if self.pending() {
            hints.disabled = zevria_tui_input::keymap::bindings(self.context())
                .map(|binding| binding.action)
                .filter(|action| !matches!(action, Action::Close | Action::Cancel | Action::Help))
                .collect();
        } else if self.context() == KeyContext::ModelList && self.filtered().is_empty() {
            hints.disabled.push(Action::Confirm);
        }
        hints.labels.push((
            Action::Confirm,
            match self.context() {
                KeyContext::ModelList | KeyContext::TextEntry => "next",
                KeyContext::ModelConfirm => "convert",
                KeyContext::ModelReasoning
                    if self
                        .state
                        .phase
                        .step()
                        .settings()
                        .is_some_and(|(profile, _, _)| {
                            self.state.profiles[profile].supports_service_tier()
                        }) =>
                {
                    "next"
                }
                _ => "confirm",
            },
        ));
        if self.context() == KeyContext::ModelConfirm {
            hints
                .labels
                .extend([(Action::Up, "scroll up"), (Action::Down, "scroll down")]);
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
                Some(Action::Close) => self.filtering = false,
                Some(Action::Confirm) => {
                    self.filtering = false;
                    self.handle_action(Action::Confirm);
                }
                Some(Action::Backspace) => {
                    self.filter.backspace();
                    self.nav.selected = 0;
                }
                Some(Action::Type(ch)) if self.filter.text().len() < 256 => {
                    self.filter.insert_character(ch);
                    self.nav.selected = 0;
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
            ModelPhase::Selecting(SelectionStep::Model)
                | ModelPhase::Error {
                    back: SelectionStep::Model,
                    ..
                }
        ) {
            let text: String = text
                .chars()
                .filter(|ch| !ch.is_control())
                .take(256usize.saturating_sub(self.filter.text().chars().count()))
                .collect();
            self.filter.insert_text(&text);
            self.nav.selected = 0;
        }
    }

    #[cfg(test)]
    pub(crate) fn handle_key(&mut self, key: KeyCode) {
        self.handle_input(KeyEvent::new(key, KeyModifiers::NONE));
    }

    fn handle_action(&mut self, action: Action) {
        if action == Action::Close {
            self.cancel();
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
        let step = self.state.phase.step();
        if let Some((profile, reasoning, service_tier)) = step.settings() {
            match action {
                Action::Back => self.state.back(),
                Action::Confirm => {
                    if self.state.advance_to_service_tier() {
                        self.service_tier = ListNav::default();
                        self.service_tier.selected = self
                            .state
                            .service_tier_options(profile)
                            .iter()
                            .position(|tier| *tier == service_tier)
                            .unwrap_or(0);
                    } else {
                        self.state.apply();
                    }
                }
                _ => {
                    if let Some(action) = action.list_action() {
                        if matches!(step, SelectionStep::ServiceTier { .. }) {
                            let options = self.state.service_tier_options(profile);
                            self.service_tier.selected = options
                                .iter()
                                .position(|tier| *tier == service_tier)
                                .unwrap_or(0);
                            self.service_tier.handle(action, options.len());
                            if let Some(&tier) = options.get(self.service_tier.selected) {
                                self.state.choose_service_tier(tier);
                            }
                        } else {
                            self.reasoning.selected = reasoning;
                            self.reasoning.handle(
                                action,
                                self.state.profiles[profile].reasoning_levels.len(),
                            );
                            self.state.choose_effort(self.reasoning.selected);
                        }
                    }
                }
            }
            return;
        }
        let filtered = self.filtered();
        match action {
            Action::Filter => self.filtering = true,
            Action::Confirm => {
                if let Some(index) = filtered.get(self.nav.selected) {
                    self.state.choose_model(*index);
                    self.reasoning = ListNav::default();
                    if let SelectionStep::Reasoning { reasoning, .. } = self.state.phase.step() {
                        self.reasoning.selected = reasoning;
                    }
                }
            }
            _ => {
                if let Some(action) = action.list_action() {
                    self.nav.handle(action, filtered.len());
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
        if self.pending() {
            frame.render_widget(
                Paragraph::new(
                    if matches!(self.state.phase, ModelPhase::Cancelling { .. }) {
                        "Cancelling model maintenance…"
                    } else {
                        "Preparing model selection…"
                    },
                )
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
        let step = self.state.phase.step();
        if let Some((profile, reasoning, service_tier)) = step.settings() {
            let candidate = &self.state.profiles[profile];
            let current = self
                .state
                .current
                .as_ref()
                .filter(|c| c.profile == candidate.context.profile);
            let (heading, nav, choices): (_, _, Vec<_>) =
                if matches!(step, SelectionStep::ServiceTier { .. }) {
                    let options = self.state.service_tier_options(profile);
                    self.service_tier.selected = options
                        .iter()
                        .position(|tier| *tier == service_tier)
                        .unwrap_or(0);
                    (
                        format!(
                            "Step 3/3 — {} · {} — choose service tier",
                            candidate.context.profile, candidate.reasoning_levels[reasoning]
                        ),
                        &mut self.service_tier,
                        options
                            .into_iter()
                            .map(|tier| {
                                (
                                    current.is_some_and(|c| c.service_tier == tier),
                                    service_tier_label(tier),
                                )
                            })
                            .collect(),
                    )
                } else {
                    let steps = if candidate.supports_service_tier() {
                        3
                    } else {
                        2
                    };
                    self.reasoning.selected = reasoning;
                    (
                        format!(
                            "Step 2/{steps} — {} — choose reasoning",
                            candidate.context.profile
                        ),
                        &mut self.reasoning,
                        candidate
                            .reasoning_levels
                            .iter()
                            .map(|&level| {
                                (
                                    current.is_some_and(|c| c.reasoning_level == level),
                                    level.as_str(),
                                )
                            })
                            .collect(),
                    )
                };
            // Give errors priority over the heading, but leave room for a choice.
            let available = inner.height.saturating_sub(1);
            let (paragraph, header_height) = if let Some(error) = self.state.error() {
                let paragraph = Paragraph::new(error)
                    .style(crate::chrome::error_style())
                    .wrap(Wrap { trim: false });
                let height = paragraph
                    .line_count(inner.width)
                    .min(usize::from(available));
                (paragraph, height as u16)
            } else {
                let paragraph = Paragraph::new(vec![
                    Line::from(heading),
                    Line::from(self.state.scope_label()),
                ])
                .style(style);
                (paragraph, available.min(2))
            };
            let header = Rect {
                height: header_height,
                ..inner
            };
            frame.render_widget(paragraph, header);
            let rows = Rect::new(
                inner.x,
                header.bottom(),
                inner.width,
                inner.height - header_height,
            );
            nav.reconcile(choices.len(), usize::from(rows.height));
            let visible = nav.viewport.visible_range();
            let items = choices
                .into_iter()
                .enumerate()
                .skip(visible.start())
                .take(visible.len())
                .map(|(index, (current, label))| {
                    let marker = if current { "*" } else { " " };
                    ListItem::new(format!("{marker} {label}")).style(if index == nav.selected {
                        crate::chrome::selection_style()
                    } else {
                        style
                    })
                })
                .collect::<Vec<_>>();
            frame.render_widget(List::new(items).style(style), rows);
            nav.paint_selected(frame, rows);
            render_scrollbar(frame, rows, &nav.viewport);
            return;
        }
        let header = Rect {
            height: inner.height.min(4),
            ..inner
        };
        let filtered = self.filtered();
        let highlighted = self.nav.selected.min(filtered.len().saturating_sub(1));
        let steps = if filtered
            .get(highlighted)
            .is_some_and(|&profile| self.state.profiles[profile].supports_service_tier())
        {
            3
        } else {
            2
        };
        frame.render_widget(
            Paragraph::new(format!(
                "{}\nCurrent: {}\nStep 1/{steps} — Filter: {}{}",
                self.scope_label(),
                self.state
                    .current
                    .as_ref()
                    .map_or_else(|| "unavailable".into(), ToString::to_string),
                self.filter.text(),
                if self.filtering { "_" } else { "" }
            ))
            .style(style)
            .wrap(Wrap { trim: false }),
            header,
        );
        let error_height = if self.error().is_some() {
            inner.height.saturating_sub(header.height).min(4)
        } else {
            0
        };
        let rows = Rect::new(
            inner.x,
            inner.y.saturating_add(header.height),
            inner.width,
            inner
                .height
                .saturating_sub(header.height)
                .saturating_sub(error_height),
        );
        self.nav.reconcile(filtered.len(), usize::from(rows.height));
        let visible = self.nav.viewport.visible_range();
        let items = filtered
            .iter()
            .enumerate()
            .skip(visible.start())
            .take(visible.len())
            .map(|(index, profile)| {
                let profile = &self.state.profiles[*profile].context;
                let marker = if self
                    .state
                    .current
                    .as_ref()
                    .is_some_and(|current| current.profile == profile.profile)
                {
                    "*"
                } else {
                    " "
                };
                let line = Line::from(format!(
                    "{marker} {} · input {} / context {} · retain {}",
                    profile.profile,
                    profile.input_token_limit,
                    profile.context_window_tokens,
                    profile.retained_user_tokens
                ));
                ListItem::new(line).style(if index == self.nav.selected {
                    crate::chrome::selection_style()
                } else {
                    style
                })
            })
            .collect::<Vec<_>>();
        frame.render_widget(List::new(items).style(style), rows);
        if !filtered.is_empty() {
            self.nav.paint_selected(frame, rows);
        }
        render_scrollbar(frame, rows, &self.nav.viewport);
        if let Some(error) = self.error() {
            frame.render_widget(
                Paragraph::new(error)
                    .style(crate::chrome::error_style())
                    .wrap(Wrap { trim: false }),
                Rect::new(inner.x, rows.bottom(), inner.width, error_height),
            );
        }
    }
}
