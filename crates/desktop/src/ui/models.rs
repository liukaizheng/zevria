//! Native model sheet. Only view-local search, navigation and focus live here.
use super::{
    status::compact_number,
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{actions, controller::Phase};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{InputEvent, Textarea, TextareaState},
};
use gpui_kit::{assets::IconName, prelude::*, *};
use zevria_foundation::SessionMode;
use zevria_model::models::{ModelCandidate, ModelSelection, ModelSelectionScope};
use zevria_presentation::models::{ModelPhase, ModelPicker, service_tier_label};

pub(super) struct ModelPickerView {
    request_id: String,
    search: Entity<TextareaState>,
    // A staged profile may be absent from the search results. Do not use a
    // separate visible highlight: the staged profile is the only selection.
    selected: Option<usize>,
    catalog_loaded: bool,
    suspended: bool,
    scroll: ScrollHandle,
    focus: FocusHandle,
    settings_focus: FocusHandle,
    cancel_focus: FocusHandle,
    apply_focus: FocusHandle,
    return_focus: Option<WeakFocusHandle>,
    _search: Subscription,
}

impl ModelPickerView {
    fn select_position(&mut self, position: Option<usize>) {
        self.selected = position;
        self.scroll.scroll_to_item(position.unwrap_or(0));
    }
}

impl DesktopWindow {
    pub(super) fn open_models(&mut self, cx: &mut Context<Self>) {
        self.controller.update(cx, |this, cx| {
            this.open_model_picker(ModelSelectionScope::SessionOnly, cx);
        });
    }
    pub(super) fn sync_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = &self.controller.read(cx).model.controls.models;
        if !picker.is_open() {
            if let Some(view) = self.model_ui.take()
                && self.controller.read(cx).phase == Phase::Live
            {
                if let Some(focus) = view
                    .return_focus
                    .and_then(|f| f.upgrade())
                    .filter(|f| self.window_focus.contains(f, window))
                {
                    window.focus(&focus, cx);
                } else {
                    self.composer
                        .update(cx, |input, cx| input.focus(window, cx));
                }
            }
            return;
        }
        let suspended = picker.pending() || picker.preview().is_some();
        let catalog_loaded = picker.current.is_some();
        if let Some(view) = &mut self.model_ui
            && view.request_id == picker.request_id
        {
            let cursor = staged_position(picker, view.search.read(cx).value().as_ref());
            if cursor != view.selected || (!view.catalog_loaded && catalog_loaded) {
                view.select_position(cursor);
            }
            if suspended && !view.suspended {
                window.focus(&view.focus, cx);
            } else if !suspended && !view.catalog_loaded && catalog_loaded {
                view.search.update(cx, |input, cx| input.focus(window, cx));
            }
            view.catalog_loaded = catalog_loaded;
            view.suspended = suspended;
            return;
        }
        let request_id = picker.request_id.clone();
        let selected = staged_position(picker, "");
        let return_focus = window.focused(cx).map(|f| f.downgrade());
        let search = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Search configured models")
                .submit_on_enter(true)
        });
        let subscription = cx.subscribe_in(&search, window, |this, search, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                let picker = &this.controller.read(cx).model.controls.models;
                if let Some(view) = &mut this.model_ui {
                    view.select_position(staged_position(picker, search.read(cx).value().as_ref()));
                }
                cx.notify();
            }
        });
        let focus = cx.focus_handle();
        if suspended {
            window.focus(&focus, cx);
        } else {
            search.update(cx, |input, cx| input.focus(window, cx));
        }
        let mut view = ModelPickerView {
            request_id,
            search,
            selected,
            catalog_loaded,
            suspended,
            scroll: ScrollHandle::new(),
            focus,
            settings_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            apply_focus: cx.focus_handle(),
            return_focus,
            _search: subscription,
        };
        view.select_position(selected);
        self.model_ui = Some(view);
    }
    fn focus_model_control(&self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.model_ui else {
            return;
        };
        let picker = &self.controller.read(cx).model.controls.models;
        let can_search = !picker.pending() && picker.preview().is_none();
        let can_cancel = !matches!(picker.phase, ModelPhase::Cancelling { .. });
        let can_apply =
            !picker.pending() && (picker.preview().is_some() || picker.staged().is_some());
        let first = if can_search {
            view.search.focus_handle(cx)
        } else if can_cancel {
            view.cancel_focus.clone()
        } else {
            view.focus.clone()
        };
        let last = if can_apply {
            view.apply_focus.clone()
        } else if can_cancel {
            view.cancel_focus.clone()
        } else {
            view.focus.clone()
        };
        // Wrap at the sheet's own endpoints without focusing the background.
        if !view.focus.contains_focused(window, cx)
            || (next && (last.is_focused(window) || view.focus.is_focused(window)))
            || (!next && (first.is_focused(window) || view.focus.is_focused(window)))
        {
            window.focus(if next { &first } else { &last }, cx);
        } else if next {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        cx.stop_propagation();
    }
    #[cfg(test)]
    pub(super) fn model_picker_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.model_ui
            .as_ref()
            .is_some_and(|v| v.focus.contains_focused(window, cx))
    }
    fn filtered_models(&self, cx: &App) -> Vec<usize> {
        let Some(view) = &self.model_ui else {
            return Vec::new();
        };
        self.controller
            .read(cx)
            .model
            .controls
            .models
            .filter_indices(view.search.read(cx).value().as_ref())
    }
    fn select_model_at(&mut self, position: usize, profile: usize, cx: &mut Context<Self>) {
        let Some(view) = &mut self.model_ui else {
            return;
        };
        view.select_position(Some(position));
        self.controller
            .update(cx, |this, cx| this.select_model(profile, cx));
    }
    fn navigate_models(&mut self, next: bool, cx: &mut Context<Self>) -> bool {
        let picker = &self.controller.read(cx).model.controls.models;
        if picker.pending() || picker.preview().is_some() {
            return false;
        }
        let filtered = self.filtered_models(cx);
        let Some(last) = filtered.len().checked_sub(1) else {
            return false;
        };
        let selected = self.model_ui.as_ref().and_then(|view| view.selected);
        let position = match (selected, next) {
            (Some(position), true) => (position + 1).min(last),
            (Some(position), false) => position.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        if Some(position) == selected {
            return false;
        }
        self.select_model_at(position, filtered[position], cx);
        true
    }
    fn accept_model_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = &self.controller.read(cx).model.controls.models;
        if picker.pending() {
            return;
        }
        if picker.preview().is_some() {
            self.controller
                .update(cx, |this, cx| this.confirm_model_conversion(cx));
        } else if let Some(view) = &self.model_ui
            && view.search.focus_handle(cx).contains_focused(window, cx)
        {
            let position = view.selected.unwrap_or(0);
            let focus = view.focus.clone();
            if let Some(profile) = self.filtered_models(cx).get(position).copied()
                && picker
                    .staged()
                    .is_none_or(|staged| staged.profile != profile)
            {
                self.select_model_at(position, profile, cx);
            }
            window.focus(&focus, cx);
        } else {
            self.controller
                .update(cx, |this, cx| this.apply_model_selection(cx));
        }
    }
    fn model_sheet_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Search uses its own Input-context bindings, including text arrows.
        let Some(view) = &self.model_ui else {
            return;
        };
        if !view.focus.contains_focused(window, cx)
            || view.search.focus_handle(cx).contains_focused(window, cx)
        {
            return;
        }
        let sheet_focused = view.focus.is_focused(window);
        let key = &event.keystroke;
        let modifiers = key.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        match (key.key.as_str(), modifiers.shift) {
            ("enter", false) if sheet_focused => {
                // Native buttons own Enter/Space. Holding Enter on the sheet
                // must not confirm a conversion after an apply.
                if !event.is_held {
                    self.accept_model_choice(window, cx);
                }
            }
            ("up" | "down", false) => {
                let from_settings = view.settings_focus.contains_focused(window, cx);
                if self.navigate_models(key.key == "down", cx)
                    && from_settings
                    && let Some(view) = &self.model_ui
                {
                    // The destination model may not have the focused option.
                    window.focus(&view.focus, cx);
                }
            }
            ("left" | "right", shift) => {
                let delta = if key.key == "left" { -1 } else { 1 };
                self.controller.update(cx, |this, cx| {
                    if shift {
                        this.step_model_service_tier(delta, cx);
                    } else {
                        this.step_model_effort(delta, cx);
                    }
                });
            }
            _ => return,
        }
        cx.stop_propagation();
    }
    fn focus_sheet_after_setting_click(
        &self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Kit preserves the previous focus on pointer clicks. Leave search
        // after a click on a setting, but keep button focus on Enter/Space.
        if !event.is_keyboard()
            && let Some(view) = &self.model_ui
        {
            window.focus(&view.focus, cx);
        }
    }
    pub(super) fn model_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.model_ui.as_ref()?;
        let picker = &self.controller.read(cx).model.controls.models;
        if !picker.is_open() {
            return None;
        }
        let t = palette(cx);
        let pending = picker.pending();
        let cancelling = matches!(picker.phase, ModelPhase::Cancelling { .. });
        let preview = picker.preview();
        let staged = picker.staged_selection();
        let changed = picker.has_changes();
        let mode = picker.mode.unwrap_or(SessionMode::Build);
        let role = match mode {
            SessionMode::Build => "Build",
            SessionMode::Plan => "Plan",
        };
        let (scope, scope_description) = match picker.scope {
            Some(ModelSelectionScope::SessionAndDefault) => (
                "Session + default",
                "Kept on /new, fresh handoff and resume; updates config.",
            ),
            _ => (
                "Session only",
                "Kept on /new, fresh handoff and resume; config unchanged.",
            ),
        };
        let title = if preview.is_some() {
            "Convert conversation context?".into()
        } else {
            format!("Change {role} model")
        };
        let mut sheet = style::sheet(cx)
            .id("model-picker")
            .test_support()
            .role(Role::Dialog)
            .aria_label(format!(
                "{title}: model, thinking effort and optional service tier"
            ))
            .key_context("ZevriaModels")
            .track_focus(&view.focus)
            .tab_group()
            .font_family(style::UI_FONT)
            .w(px(620.))
            .max_w(relative(0.92))
            .max_h((window.viewport_size().height - px(36.)).max(px(0.)))
            .min_h_0()
            .px(px(20.))
            .py(px(16.))
            .gap(px(8.))
            .on_key_down(cx.listener(Self::model_sheet_key))
            .on_action(cx.listener(|this, _: &actions::ModelPrevious, _, cx| {
                this.navigate_models(false, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::ModelNext, _, cx| {
                this.navigate_models(true, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::ModelAccept, window, cx| {
                this.accept_model_choice(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &actions::ModelFocusNext, window, cx| {
                    this.focus_model_control(true, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::ModelFocusPrevious, window, cx| {
                    this.focus_model_control(false, window, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                style::HEADINGS[0]
                                    .apply(div())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(style::tag(scope, t.text.secondary, cx).flex_shrink_0()),
                    )
                    .child(
                        style::label()
                            .text_color(t.text.secondary)
                            .child(scope_description),
                    ),
            );
        let mut body = div()
            .id(if preview.is_some() {
                "model-conversion-body"
            } else {
                "model-picker-body"
            })
            .test_support()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.));
        if let Some(preview) = preview {
            body = body
                .child(model_comparison(picker, Some(&preview.source), Some(&preview.target), true, mode, cx))
                .child(div().flex().flex_col().flex_shrink_0().gap(px(4.)).p(px(10.))
                    .bg(t.surfaces.panel).rounded(px(5.))
                    .border_l_2().border_color(t.feedback.warning)
                    .child(style::label().text_color(t.feedback.warning).child("Source-model call required"))
                    .child(style::body().text_color(t.text.secondary).child(preview.reason.clone()))
                    .child(style::body().text_color(t.text.secondary).child("Conversion uses tokens and may lose detail. Nothing switches until you confirm.")));
        } else {
            if picker.current.is_some() {
                body = body.child(model_comparison(
                    picker,
                    picker.current.as_ref(),
                    staged.as_ref(),
                    changed,
                    mode,
                    cx,
                ));
            }
            if pending {
                body = body.child(style::body().child(if cancelling {
                    "Cancelling model selection…"
                } else if matches!(picker.phase, ModelPhase::Loading) {
                    "Loading configured models…"
                } else {
                    "Applying model selection…"
                }));
            } else {
                let list_height =
                    (f32::from(window.viewport_size().height) - 434.).clamp(86., 192.);
                body = body
                    .child(
                        Textarea::new(&view.search)
                            .aria_label("Search configured models")
                            .text_size(px(style::SECONDARY.size))
                            .line_height(px(18.)),
                    )
                    .child(self.model_options(picker, view, mode, list_height, cx));
                if let Some(staged) = picker.staged() {
                    let candidate = &picker.profiles[staged.profile];
                    let current = picker
                        .current
                        .as_ref()
                        .filter(|current| current.profile == candidate.context.profile);
                    let efforts = candidate.reasoning_levels.iter().copied().enumerate().map(
                        |(index, effort)| {
                            model_setting(
                                ("model-effort", index),
                                effort.as_str(),
                                index == staged.reasoning,
                                current.is_some_and(|current| current.reasoning_level == effort),
                                mode,
                                cx,
                            )
                            .on_click(cx.listener(
                                move |this, event, window, cx| {
                                    this.controller
                                        .update(cx, |this, cx| this.select_model_effort(index, cx));
                                    this.focus_sheet_after_setting_click(event, window, cx);
                                },
                            ))
                        },
                    );
                    let mut settings = div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(6.))
                        .track_focus(&view.settings_focus)
                        .child(setting_track(
                            "model-efforts",
                            "Thinking effort",
                            "← / →",
                            efforts,
                            cx,
                        ));
                    if candidate.supports_service_tier() {
                        let tiers = picker
                            .service_tier_options(staged.profile)
                            .into_iter()
                            .enumerate()
                            .map(|(index, tier)| {
                                model_setting(
                                    ("model-service-tier", index),
                                    service_tier_label(tier),
                                    tier == staged.service_tier,
                                    current.is_some_and(|current| current.service_tier == tier),
                                    mode,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, event, window, cx| {
                                        this.controller.update(cx, |this, cx| {
                                            this.select_model_service_tier(tier, cx)
                                        });
                                        this.focus_sheet_after_setting_click(event, window, cx);
                                    },
                                ))
                            });
                        settings = settings.child(setting_track(
                            "model-service-tiers",
                            "Service tier",
                            "Shift+← / →",
                            tiers,
                            cx,
                        ));
                    }
                    let switching = picker.current.is_some() && current.is_none();
                    let hint = if switching {
                        "Switching models may require a source-model call to convert context."
                    } else {
                        "Effort or tier changes on the same model preserve context."
                    };
                    body = body.child(settings).child(
                        style::label()
                            .id("model-context-hint")
                            .test_support()
                            .text_color(t.text.secondary)
                            .flex_shrink_0()
                            .child(style::observed_text(hint)),
                    );
                }
            }
        }
        let can_apply = !pending && (preview.is_some() || staged.is_some());
        sheet = sheet.child(body);
        if let Some(error) = picker.error() {
            sheet = sheet.child(
                style::label()
                    .id("model-error")
                    .test_support()
                    .flex_shrink_0()
                    .max_h(px(64.))
                    .overflow_y_scroll()
                    .text_color(t.feedback.error)
                    .child(error.to_owned()),
            );
        }
        sheet = sheet.child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("model-cancel")
                        .track_focus(&view.cancel_focus)
                        .ghost()
                        .label("Cancel")
                        .disabled(cancelling)
                        .tab_stop(!cancelling)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller
                                .update(cx, |this, cx| this.cancel_model_selection(cx));
                        })),
                )
                .child(
                    Button::new("model-apply")
                        .track_focus(&view.apply_focus)
                        .label(if preview.is_some() {
                            "Convert"
                        } else {
                            "Apply"
                        })
                        .when(can_apply && (preview.is_some() || changed), |button| {
                            model_primary_button(button, mode, cx)
                        })
                        .disabled(!can_apply)
                        .tab_stop(can_apply)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller.update(cx, |this, cx| {
                                if this.model.controls.models.preview().is_some() {
                                    this.confirm_model_conversion(cx);
                                } else {
                                    this.apply_model_selection(cx);
                                }
                            });
                        })),
                ),
        );
        if view.focus.is_focused(window) {
            sheet = sheet.relative().child(style::focus_ring(14., cx));
        }
        Some(
            style::scrim(cx)
                .id("model-picker-scrim")
                .test_support()
                .child(sheet)
                .into_any_element(),
        )
    }

    fn model_options(
        &self,
        picker: &ModelPicker,
        view: &ModelPickerView,
        mode: SessionMode,
        height: f32,
        cx: &Context<Self>,
    ) -> Div {
        let filtered = self.filtered_models(cx);
        let mut list = div()
            .id("model-options")
            .test_support()
            .track_scroll(&view.scroll)
            .role(Role::ListBox)
            .aria_label("Configured models")
            .flex()
            .flex_col()
            .gap(px(4.))
            .max_h(px(height))
            .overflow_y_scroll();
        let staged = picker.staged();
        for (position, index) in filtered.iter().copied().enumerate() {
            let candidate = &picker.profiles[index];
            let current = picker
                .current
                .as_ref()
                .is_some_and(|current| current.profile == candidate.context.profile);
            let chosen = staged.is_some_and(|staged| staged.profile == index);
            list = list.child(model_option(
                candidate,
                index,
                current,
                chosen,
                mode,
                cx,
                cx.listener(move |this, _, window, cx| {
                    this.select_model_at(position, index, cx);
                    if let Some(view) = &this.model_ui {
                        window.focus(&view.focus, cx);
                    }
                }),
            ));
        }
        div().flex().flex_col().flex_shrink_0().gap(px(3.))
            .child(style::label().text_color(palette(cx).text.secondary).child(format!("Models ({})", filtered.len())))
            .child(list)
            .when(filtered.is_empty(), |this| this.child(style::body().text_color(palette(cx).text.secondary).child(
                if view.search.read(cx).value().is_empty() { "No selectable models. Check your model configuration, then reopen this picker." } else { "No models match. Try another search." }
            )))
    }
}

fn staged_position(picker: &ModelPicker, query: &str) -> Option<usize> {
    let staged = picker.staged()?;
    picker
        .filter_indices(query)
        .iter()
        .position(|&index| index == staged.profile)
}

fn mode_colors(mode: SessionMode, cx: &App) -> (Hsla, Hsla) {
    match mode {
        SessionMode::Build => (palette(cx).workflow.build, tones(cx).build_tint),
        SessionMode::Plan => (palette(cx).workflow.plan, tones(cx).plan_tint),
    }
}

fn current_dot(cx: &App) -> Div {
    style::meta()
        .flex_shrink_0()
        .text_color(palette(cx).text.secondary)
        .child("●")
}

fn model_comparison(
    picker: &ModelPicker,
    current: Option<&ModelSelection>,
    target: Option<&ModelSelection>,
    changed: bool,
    mode: SessionMode,
    cx: &App,
) -> Div {
    let t = palette(cx);
    let (ink, tint) = mode_colors(mode, cx);
    let card = |id,
                title: &'static str,
                selection: Option<&ModelSelection>,
                opposite: Option<&ModelSelection>,
                active,
                selected| {
        let summary = selection.map(|selection| {
            let mut settings = selection.reasoning_level.to_string();
            // Show an unset tier when it's a choice for this profile or when
            // otherwise the comparison would hide that a tier is being removed/added.
            let show_tier = selection.service_tier.is_some()
                || opposite.is_some_and(|other| other.service_tier.is_some())
                || picker.profiles.iter().any(|profile| {
                    profile.context.profile == selection.profile && profile.supports_service_tier()
                });
            if show_tier {
                settings.push_str(" · ");
                settings.push_str(service_tier_label(selection.service_tier));
            }
            (selection, settings)
        });
        let label = summary.as_ref().map_or_else(
            || title.to_owned(),
            |(selection, settings)| format!("{title}: {} · {settings}", selection.profile),
        );
        div()
            .id(id)
            .test_support()
            .role(Role::Group)
            .aria_label(label)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(1.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(7.))
            .border_1()
            .border_color(tones(cx).hairline)
            .bg(t.surfaces.panel)
            .when(selected, |card| card.bg(tint).border_color(ink))
            .child(
                style::label()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_color(if selected { ink } else { t.text.secondary })
                    .when(active, |heading| heading.child(current_dot(cx)))
                    .when(selected, |heading| {
                        heading.child(style::step_icon(IconName::Check, ink))
                    })
                    .child(style::observed_text(title)),
            )
            .when_some(summary, |card, (selection, settings)| {
                card.child(
                    style::HEADINGS[2]
                        .apply(div())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text.primary)
                        .min_w_0()
                        .truncate()
                        .child(style::observed_text(selection.profile.model.clone())),
                )
                .child(
                    style::meta()
                        .text_color(t.text.secondary)
                        .min_w_0()
                        .truncate()
                        .child(style::observed_text(selection.profile.provider.clone())),
                )
                .child(
                    style::label()
                        .text_color(t.text.secondary)
                        .whitespace_nowrap()
                        .child(style::observed_text(settings)),
                )
            })
    };
    let target_title = if target.is_none() {
        "No target"
    } else if changed {
        "Switching to"
    } else {
        "No changes"
    };
    div()
        .flex()
        .items_stretch()
        .flex_shrink_0()
        .gap(px(8.))
        .child(card(
            "model-summary-current",
            "Current",
            current,
            target,
            true,
            false,
        ))
        .child(
            style::label()
                .flex()
                .items_center()
                .flex_shrink_0()
                .text_color(if changed { ink } else { t.text.secondary })
                .child(if changed { "→" } else { "=" }),
        )
        .child(card(
            "model-summary-target",
            target_title,
            target,
            current,
            false,
            changed,
        ))
}

fn model_option(
    candidate: &ModelCandidate,
    index: usize,
    current: bool,
    chosen: bool,
    mode: SessionMode,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let t = palette(cx);
    let (ink, tint) = mode_colors(mode, cx);
    let profile = &candidate.context.profile;
    let suffix = match (current, chosen) {
        (true, true) => " (current, selected)",
        (true, false) => " (current)",
        (false, true) => " (selected)",
        _ => "",
    };
    let label = format!("{profile}{suffix}");
    let contents = div()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .gap(px(8.))
        .child(
            div()
                .w(px(14.))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .when(chosen, |this| {
                    this.child(style::step_icon(IconName::Check, ink))
                })
                .when(current && !chosen, |this| this.child(current_dot(cx))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .text_left()
                .child(
                    style::SECONDARY
                        .apply(div())
                        .truncate()
                        .text_color(t.text.primary)
                        .font_weight(if chosen {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .child(style::observed_text(profile.model.clone())),
                )
                .child(
                    style::meta()
                        .truncate()
                        .text_color(t.text.secondary)
                        .child(style::observed_text(profile.provider.clone())),
                ),
        )
        .when(current || chosen, |this| {
            let selected_badge = chosen && !current;
            this.child(
                style::meta()
                    .id(("model-option-badge", index))
                    .test_support()
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .rounded(px(4.))
                    .px(px(6.))
                    .py(px(2.))
                    .bg(if selected_badge {
                        ink
                    } else {
                        t.surfaces.panel
                    })
                    .border_1()
                    .border_color(if selected_badge {
                        ink
                    } else {
                        tones(cx).hairline
                    })
                    .text_color(if selected_badge {
                        t.surfaces.canvas
                    } else {
                        t.text.secondary
                    })
                    .child(style::observed_text(if selected_badge {
                        "Selected"
                    } else {
                        "Current"
                    })),
            )
        })
        .child(
            style::meta()
                .flex_shrink_0()
                .min_w(px(31.))
                .text_right()
                .text_color(t.text.secondary)
                .child(compact_number(candidate.context.context_window_tokens)),
        );
    div()
        .id(("model-option", index))
        .test_support()
        .role(Role::ListBoxOption)
        .aria_label(label.clone())
        .aria_selected(chosen)
        .relative()
        .flex_shrink_0()
        .rounded(px(6.))
        .border_1()
        .border_color(tones(cx).hairline)
        .bg(t.surfaces.overlay)
        .when(current && !chosen, |row| row.bg(t.surfaces.panel))
        .when(chosen, |row| row.bg(tint).border_color(ink))
        .child(
            Button::new(("choose-model", index))
                .ghost()
                // Keep the chosen row's mode tint even on pointer hover.
                .when(chosen, |button| button.text())
                .w_full()
                .h(px(38.))
                .px(px(10.))
                .accessibility_label(label.clone())
                .tooltip(label)
                .child(contents)
                .on_click(on_click),
        )
        .when(chosen, |row| {
            row.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(4.))
                    .bottom(px(4.))
                    .w(px(3.))
                    .rounded_full()
                    .bg(ink),
            )
        })
}

fn setting_track(
    id: &'static str,
    label: &'static str,
    keys: &'static str,
    items: impl IntoIterator<Item = Button>,
    cx: &App,
) -> Div {
    let t = palette(cx);
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(3.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(style::label().child(label))
                .child(style::meta().text_color(t.text.secondary).child(keys)),
        )
        .child(
            div()
                .id(id)
                .test_support()
                .role(Role::Group)
                .aria_label(label)
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .p(px(2.))
                .rounded(px(6.))
                .border_1()
                .border_color(tones(cx).hairline)
                .bg(t.surfaces.panel)
                .children(items),
        )
}

fn model_primary_button(button: Button, mode: SessionMode, cx: &App) -> Button {
    // Kit's custom variant defaults to a translucent resting fill. Use the
    // opaque ink so the canvas foreground has the same AA pair as the badge.
    button
        .custom(style::mode_button(mode, cx))
        .bg(mode_colors(mode, cx).0)
}

fn model_setting(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    current: bool,
    mode: SessionMode,
    cx: &App,
) -> Button {
    let t = palette(cx);
    let suffix = match (selected, current) {
        (true, true) => " (selected, current)",
        (true, false) => " (selected)",
        (false, true) => " (current)",
        _ => "",
    };
    Button::new(id)
        .small()
        .ghost()
        .h(px(24.))
        .px(px(8.))
        .accessibility_label(format!("{label}{suffix}"))
        .toggled(selected)
        .when(selected, |button| {
            model_primary_button(button, mode, cx)
                .icon(style::step_icon(IconName::Check, t.surfaces.canvas))
        })
        .when(current && !selected, |button| {
            button
                .bg(t.surfaces.overlay)
                .border_1()
                .border_color(tones(cx).hairline)
                .child(current_dot(cx))
        })
        .child(style::observed_text(label))
}
