//! Native model sheet. Only view-local search, navigation and focus live here.
use super::{
    status::compact_number,
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions::{self, Shortcut},
    controller::Phase,
};
use gpui_kit::component::{
    Disableable, FocusableExt, Icon, Selectable, Sizable, Size as KitSize,
    button::{Button, ButtonRounded, ButtonVariants},
    input::{InputEvent, Textarea, TextareaState},
};
use gpui_kit::{assets::IconName, prelude::*, *};
use zevria_foundation::SessionMode;
use zevria_model::models::{ModelCandidate, ModelSelection, ModelSelectionScope};
use zevria_presentation::models::{ModelPhase, ModelPicker, service_tier_label};

const EFFORT_LABEL: &str = "Thinking effort";
const TIER_LABEL: &str = "Service tier";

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
    pub(super) fn contains_focus(&self, focus: &FocusHandle, window: &Window) -> bool {
        self.focus.contains(focus, window)
    }

    pub(super) fn preferred_focus(&self, cx: &App) -> FocusHandle {
        if self.suspended {
            self.focus.clone()
        } else {
            self.search.focus_handle(cx)
        }
    }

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
        let can_focus = !self.shortcuts_open();
        let picker = &self.controller.read(cx).model.controls.models;
        if !picker.is_open() {
            if let Some(view) = self.model_ui.take()
                && can_focus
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
            if can_focus {
                if suspended && !view.suspended {
                    window.focus(&view.focus, cx);
                } else if !suspended && !view.catalog_loaded && catalog_loaded {
                    view.search.update(cx, |input, cx| input.focus(window, cx));
                }
            }
            view.catalog_loaded = catalog_loaded;
            view.suspended = suspended;
            return;
        }
        let request_id = picker.request_id.clone();
        let selected = staged_position(picker, "");
        let return_focus = if let Some(shortcuts) = &self.shortcuts_ui {
            shortcuts.return_focus.clone()
        } else {
            window.focused(cx).map(|f| f.downgrade())
        };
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
        if can_focus {
            if suspended {
                window.focus(&focus, cx);
            } else {
                search.update(cx, |input, cx| input.focus(window, cx));
            }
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
        let pressed = |shortcut: Shortcut| shortcut.is_pressed(key);
        if sheet_focused && pressed(Shortcut::ENTER) {
            // Native buttons own Enter/Space. Holding Enter on the sheet
            // must not confirm a conversion after an apply.
            if !event.is_held {
                self.accept_model_choice(window, cx);
            }
        } else if pressed(Shortcut::UP) || pressed(Shortcut::DOWN) {
            let from_settings = view.settings_focus.contains_focused(window, cx);
            if self.navigate_models(pressed(Shortcut::DOWN), cx)
                && from_settings
                && let Some(view) = &self.model_ui
            {
                // The destination model may not have the focused option.
                window.focus(&view.focus, cx);
            }
        } else if pressed(Shortcut::LEFT) || pressed(Shortcut::RIGHT) {
            let delta = if pressed(Shortcut::LEFT) { -1 } else { 1 };
            self.controller
                .update(cx, |this, cx| this.step_model_effort(delta, cx));
        } else if pressed(Shortcut::SHIFT_LEFT) || pressed(Shortcut::SHIFT_RIGHT) {
            let delta = if pressed(Shortcut::SHIFT_LEFT) { -1 } else { 1 };
            self.controller
                .update(cx, |this, cx| this.step_model_service_tier(delta, cx));
        } else {
            return;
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
        let changed = picker.has_changes();
        let mode = picker.mode.unwrap_or(SessionMode::Build);
        let role = match mode {
            SessionMode::Build => "Build",
            SessionMode::Plan => "Plan",
        };
        let scope_description = match picker.scope {
            Some(ModelSelectionScope::SessionAndDefault) => {
                "Applies to this session, including /new, fresh handoff and resume. Also saves as your default."
            }
            _ => {
                "Applies to this session, including /new, fresh handoff and resume. Config stays unchanged."
            }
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
            .text_color(t.text.primary)
            .w(px(620.))
            .max_w(relative(0.92))
            .max_h((window.viewport_size().height - px(36.)).max(px(0.)))
            .min_h_0()
            .rounded(px(style::RADIUS_L))
            .border_0()
            .p(px(24.))
            .pb(px(20.))
            .gap(px(16.))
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
                    .gap(px(4.))
                    .child(
                        style::HEADINGS[0]
                            .apply(div())
                            .font_weight(FontWeight::NORMAL)
                            .child(title),
                    )
                    .child(
                        style::CHROME
                            .apply(div())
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
            .gap(px(8.));
        if let Some(preview) = preview {
            body = body
                .gap(px(16.))
                .child(model_comparison(picker, &preview.source, &preview.target, cx))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .gap(px(12.))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px(18.))
                                .mt(px(1.))
                                .flex_shrink_0()
                                .text_color(t.feedback.warning),
                        )
                        .child(
                            style::CHROME.apply(div())
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(4.))
                                .text_color(t.text.secondary)
                                .child(style::SECONDARY.apply(div())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text.primary)
                                    .child("Source-model call required"))
                                .child(div().child(preview.reason.clone()))
                                .child(div().child("Conversion uses tokens and may lose detail. Nothing switches until you confirm.")),
                        ),
                );
        } else if pending {
            body = body.child(style::CHROME.apply(div()).child(if cancelling {
                "Cancelling model selection…"
            } else if matches!(picker.phase, ModelPhase::Loading) {
                "Loading configured models…"
            } else {
                "Applying model selection…"
            }));
        } else {
            // Reserve the viewport margin (36), sheet padding and gaps (44 + 32),
            // header with two supporting lines (76), search (40), body gaps (24),
            // both settings tracks (120), switching hint (20) and footer (40).
            let list_height = (f32::from(window.viewport_size().height) - 432.).clamp(86., 220.);
            body = body
                .child(model_search_field(view, mode, window, cx))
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
                            (EFFORT_LABEL, "← / →"),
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
                    .gap(px(8.))
                    .track_focus(&view.settings_focus)
                    .child(setting_track("model-efforts", EFFORT_LABEL, efforts, cx));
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
                                (TIER_LABEL, "Shift+← / →"),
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
                    settings =
                        settings.child(setting_track("model-service-tiers", TIER_LABEL, tiers, cx));
                }
                let switching = picker.current.is_some() && current.is_none();
                body = body.child(settings).when(switching, |body| {
                        body.child(style::SECONDARY.apply(div())
                            .id("model-context-hint")
                            .test_support()
                            .text_color(t.text.secondary)
                            .flex_shrink_0()
                            .child(style::observed_text("Switching models may require a source-model call to convert context.")))
                    });
            }
        }
        let can_apply = !pending && (preview.is_some() || picker.staged_selection().is_some());
        sheet = sheet.child(body);
        if let Some(error) = picker.error() {
            sheet = sheet.child(
                style::CHROME
                    .apply(div())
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
                    model_action("model-cancel")
                        .track_focus(&view.cancel_focus)
                        .label("Cancel")
                        .disabled(cancelling)
                        .tab_stop(!cancelling)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller
                                .update(cx, |this, cx| this.cancel_model_selection(cx));
                        })),
                )
                .child(
                    model_action("model-apply")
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
            sheet = sheet
                .relative()
                .child(style::focus_ring(style::RADIUS_L, cx));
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
            .flex_shrink_0()
            .gap(px(2.))
            // Leave room inside the clip for Kit's row focus outline.
            .p(px(3.))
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
        div().flex().flex_col().flex_shrink_0().child(list).when(filtered.is_empty(), |this| {
            this.child(style::CHROME.apply(div()).text_color(palette(cx).text.secondary).child(
                if view.search.read(cx).value().is_empty() { "No selectable models. Check your model configuration, then reopen this picker." } else { "No models match. Try another search." }
            ))
        })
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

fn model_search_field(view: &ModelPickerView, mode: SessionMode, window: &Window, cx: &App) -> Div {
    let t = palette(cx);
    let focus = view.search.read(cx).focus_handle(cx);
    // The editor contributes horizontal padding even without its own frame.
    let editor_size = KitSize::Medium;
    let editor_padding = editor_size.input_px();
    let border = if focus.is_focused(window) {
        mode_colors(mode, cx).0
    } else {
        t.surfaces.panel
    };
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(px(40.))
        .pl(px(16.))
        .pr(px(16.) - editor_padding)
        .gap(px(12.) - editor_padding)
        .bg(t.surfaces.panel)
        .rounded(px(style::RADIUS_M))
        .border_2()
        .border_color(border)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
        })
        .child(
            Icon::new(IconName::Search)
                .size(px(16.))
                .text_color(t.text.secondary)
                .flex_shrink_0(),
        )
        .child(
            style::CHROME
                .apply(
                    Textarea::new(&view.search)
                        .with_size(editor_size)
                        .appearance(false),
                )
                .aria_label("Search configured models")
                .flex_1()
                .min_w_0(),
        )
}

fn model_comparison(
    picker: &ModelPicker,
    current: &ModelSelection,
    target: &ModelSelection,
    cx: &App,
) -> Div {
    let t = palette(cx);
    let hairline = tones(cx).hairline;
    let row = |id, title: &'static str, selection: &ModelSelection, opposite: &ModelSelection| {
        let mut settings = selection.reasoning_level.to_string();
        // Show an unset tier when it's a choice for this profile or when
        // otherwise the comparison would hide that a tier is being removed/added.
        let show_tier = selection.service_tier.is_some()
            || opposite.service_tier.is_some()
            || picker.profiles.iter().any(|profile| {
                profile.context.profile == selection.profile && profile.supports_service_tier()
            });
        if show_tier {
            settings.push_str(" · ");
            settings.push_str(service_tier_label(selection.service_tier));
        }
        div()
            .id(id)
            .test_support()
            .role(Role::Group)
            .aria_label(format!("{title}: {} · {settings}", selection.profile))
            .flex()
            .flex_col()
            .min_w_0()
            .px(px(16.))
            .py(px(8.))
            .text_color(t.text.secondary)
            .child(style::LABEL.apply(div()).child(style::observed_text(title)))
            .child(
                style::CHROME
                    .apply(div())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text.primary)
                    .truncate()
                    .child(style::observed_text(selection.profile.model.clone())),
            )
            .child(
                style::LABEL
                    .apply(div())
                    .truncate()
                    .child(style::observed_text(selection.profile.provider.clone())),
            )
            .child(
                style::LABEL
                    .apply(div())
                    .child(style::observed_text(settings)),
            )
    };
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .rounded(px(style::RADIUS_M))
        .border_1()
        .border_color(hairline)
        .child(row("model-summary-current", "Current", current, target))
        .child(
            row("model-summary-target", "Switching to", target, current)
                .border_t_1()
                .border_color(hairline),
        )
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
        .gap(px(16.))
        .child(
            div()
                .size(px(20.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(if chosen { ink } else { t.surfaces.border })
                .when(chosen, |radio| {
                    radio.child(div().size(px(10.)).rounded_full().bg(ink))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .text_left()
                .child(
                    style::CHROME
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
                    style::LABEL
                        .apply(div())
                        .truncate()
                        .text_color(t.text.secondary)
                        .child(style::observed_text(profile.provider.clone())),
                ),
        )
        .when(current, |this| {
            this.child(
                style::LABEL
                    .apply(div())
                    .id(("model-option-badge", index))
                    .test_support()
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .text_color(t.text.secondary)
                    .child(style::observed_text("Current")),
            )
        })
        .child(
            style::LABEL
                .apply(div())
                .font_features(style::tnum())
                .whitespace_nowrap()
                .flex_shrink_0()
                .min_w(px(36.))
                .text_right()
                .text_color(t.text.secondary)
                .child(style::observed_text(compact_number(
                    candidate.context.context_window_tokens,
                ))),
        );
    div()
        .id(("model-option", index))
        .test_support()
        .role(Role::ListBoxOption)
        .aria_label(label.clone())
        .aria_selected(chosen)
        .flex_shrink_0()
        .rounded(px(style::RADIUS_M))
        .when(chosen, |row| row.bg(tint))
        .child(
            Button::new(("choose-model", index))
                .ghost()
                // Keep the chosen row's mode tint even on pointer hover.
                .when(chosen, |button| button.text())
                .rounded(ButtonRounded::Size(px(style::RADIUS_M)))
                .w_full()
                .h(px(52.))
                .px(px(16.))
                .accessibility_label(label.clone())
                .tooltip(label)
                .child(contents)
                .on_click(on_click),
        )
}

fn setting_track(
    id: &'static str,
    label: &'static str,
    items: impl ExactSizeIterator<Item = Button>,
    cx: &App,
) -> Div {
    let t = palette(cx);
    let len = items.len();
    let segments = items.enumerate().map(|(index, button)| ModelSegment {
        focus_key: (id, index),
        first: index == 0,
        last: index + 1 == len,
        button,
    });
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(4.))
        .child(
            style::SECONDARY
                .apply(div())
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text.primary)
                .child(label),
        )
        .child(
            div()
                .id(id)
                .test_support()
                .role(Role::Group)
                .aria_label(label)
                .flex()
                .h(px(32.))
                .rounded(px(style::RADIUS_M))
                .border_1()
                .border_color(t.surfaces.border)
                .overflow_hidden()
                .children(segments),
        )
}

#[derive(IntoElement)]
struct ModelSegment {
    focus_key: (&'static str, usize),
    first: bool,
    last: bool,
    button: Button,
}

impl RenderOnce for ModelSegment {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            focus_key,
            first,
            last,
            button,
        } = self;
        let focus = window
            .use_keyed_state(focus_key, cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        // GPUI clips overflow to a rectangle, so round the ends explicitly.
        // Kit's outside focus halo would also be clipped; draw it inside instead.
        let radius = px(style::RADIUS_M) - px(1.); // Inset from the track border.
        let button = button
            .track_focus(&focus)
            .focus_ring(false)
            .when(first, |button| button.rounded_tl(radius).rounded_bl(radius))
            .when(last, |button| button.rounded_tr(radius).rounded_br(radius));
        div()
            .flex()
            .flex_col()
            .h_full()
            // Equal shares when they fit; longer labels keep their intrinsic minimum.
            .flex_1()
            .relative()
            .when(!first, |segment| {
                segment
                    .border_l_1()
                    .border_color(palette(cx).surfaces.border)
            })
            .child(button)
            .when(focus.is_focused(window), |segment| {
                let inset = px(2.);
                let radius = radius - inset;
                segment.child(
                    div()
                        .absolute()
                        .inset(inset)
                        .border_2()
                        .border_color(tones(cx).focus)
                        .rounded(px(style::RADIUS_S))
                        .when(first, |ring| ring.rounded_tl(radius).rounded_bl(radius))
                        .when(last, |ring| ring.rounded_tr(radius).rounded_br(radius)),
                )
            })
    }
}

fn model_action(id: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .rounded(ButtonRounded::Size(px(style::RADIUS_M)))
        .h(px(40.))
        .px(px(12.))
}

fn model_primary_button(button: Button, mode: SessionMode, cx: &App) -> Button {
    // Use the opaque ink so the canvas foreground keeps its AA contrast.
    button
        .custom(style::mode_button(mode, cx))
        .bg(mode_colors(mode, cx).0)
}

fn model_setting(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    current: bool,
    (group, keys): (&str, &str),
    mode: SessionMode,
    cx: &App,
) -> Button {
    let t = palette(cx);
    let (ink, tint) = mode_colors(mode, cx);
    let suffix = match (selected, current) {
        (true, true) => " (selected, current)",
        (true, false) => " (selected)",
        (false, true) => " (current)",
        _ => "",
    };
    Button::new(id)
        .small()
        .ghost()
        .rounded(ButtonRounded::None)
        .h_full()
        // Even the full tier track needs room for a check and a current dot.
        .px(px(6.))
        .accessibility_label(format!("{label}{suffix}"))
        .tooltip(format!("{group}: {label} ({keys})"))
        .toggled(selected)
        // Kit does not apply hover or pressed fills to a selected button.
        .selected(selected)
        .when(selected, |button| {
            button.bg(tint).icon(style::step_icon(IconName::Check, ink))
        })
        .child(
            style::SECONDARY
                .apply(div())
                .font_weight(FontWeight::MEDIUM)
                .text_color(if selected {
                    t.text.primary
                } else {
                    t.text.secondary
                })
                .child(style::observed_text(label)),
        )
        .when(current && !selected, |button| {
            button.child(
                div()
                    .size(px(6.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(t.text.secondary),
            )
        })
}
