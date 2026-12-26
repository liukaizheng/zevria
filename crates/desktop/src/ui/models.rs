//! Native model sheet. Only view-local search, navigation and focus live here.
use super::{
    button::{ActionButton, ButtonRole, ButtonSize},
    status::compact_number,
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions::{self, Shortcut},
    controller::Phase,
};
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{
    Disableable, FocusableExt, Icon, Selectable, Sizable,
    button::{Button, ButtonRounded, ButtonVariants},
    input::{InputEvent, TextareaState},
};
use gpui_kit::{assets::IconName, prelude::*, *};
use zevria_foundation::SessionMode;
use zevria_model::models::{ModelCandidate, ModelSelection, ModelSelectionScope};
use zevria_presentation::models::{ModelPhase, ModelPicker, service_tier_label};

const EFFORT_LABEL: &str = "Thinking effort";
const TIER_LABEL: &str = "Service tier";
const SEARCH_LABEL: &str = "Search configured models";
const SHEET_WIDTH: f32 = 620.;
const SETTING_HEIGHT: f32 = 32.;
const SHEET_INSET: f32 = 20.;
const ROW_HEIGHT: f32 = 48.;
const ROW_INSET: f32 = 12.;
const ROW_GAP: f32 = 10.;
const RADIO_SIZE: f32 = 14.;
const LIST_INSET: f32 = 3.; // Room for Kit's row focus outline inside the scroll clip.

pub(super) struct ModelPickerView {
    key: (crate::controller::SlotId, String),
    search: Entity<TextareaState>,
    // A staged profile may be absent from the search results. Do not use a
    // separate visible highlight: the staged profile is the only selection.
    selected: Option<usize>,
    catalog_loaded: bool,
    suspended: bool,
    scroll: ScrollHandle,
    focus: FocusHandle,
    settings_focus: FocusHandle,
    continue_focus: FocusHandle,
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
    fn close_models(&mut self, cx: &mut Context<Self>) {
        self.controller
            .update(cx, |this, cx| this.close_model_picker(cx));
    }

    pub(super) fn sync_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        let question_open = controller.model().controls.question.is_some();
        let can_focus = !self.shortcuts_open() && !controller.capturing_dialog() && !question_open;
        let picker = &controller.model().controls.models;
        let slot = controller.active_slot_id();
        let Some(slot) = slot.filter(|_| picker.is_open() && !question_open) else {
            if let Some(view) = self.model_ui.take()
                && can_focus
                && *controller.phase() == Phase::Live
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
        };
        let suspended = picker.pending() || picker.preview().is_some();
        let catalog_loaded = picker.current.is_some();
        if let Some(view) = &mut self.model_ui
            && view.key.0 == slot
            && view.key.1 == picker.request_id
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
                .placeholder(SEARCH_LABEL)
                .submit_on_enter(true)
        });
        let subscription = cx.subscribe_in(&search, window, |this, search, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                let picker = &this.controller.read(cx).model().controls.models;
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
            key: (slot, request_id),
            search,
            selected,
            catalog_loaded,
            suspended,
            scroll: ScrollHandle::new(),
            focus,
            settings_focus: cx.focus_handle(),
            continue_focus: cx.focus_handle(),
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
        let picker = &self.controller.read(cx).model().controls.models;
        let can_search = !picker.pending() && picker.preview().is_none();
        let can_cancel = !matches!(picker.phase, ModelPhase::Cancelling { .. });
        let can_apply =
            !picker.pending() && (picker.preview().is_some() || picker.staged().is_some());
        let first = if can_search {
            view.search.focus_handle(cx)
        } else if picker.can_continue_with_current() {
            view.continue_focus.clone()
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
            .model()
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
        let picker = &self.controller.read(cx).model().controls.models;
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
        let picker = &self.controller.read(cx).model().controls.models;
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
        let controls = &self.controller.read(cx).model().controls;
        let picker = &controls.models;
        if !picker.is_open() || controls.question.is_some() {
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
                "Changes this session and sets the default for this mode."
            }
            _ => "Changes this session only. Your default stays the same.",
        };
        let browsing = !pending && preview.is_none();
        let filtered = if browsing {
            self.filtered_models(cx)
        } else {
            Vec::new()
        };
        let title = if preview.is_some() {
            "Convert conversation context?".into()
        } else {
            format!("Change {role} model")
        };
        let mut sheet = style::search_sheet(window, cx)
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
            .w(px(SHEET_WIDTH))
            .relative()
            .p_0()
            .gap_0()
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
                    .items_start()
                    .gap(px(style::SPACE_L))
                    .flex_shrink_0()
                    .px(px(SHEET_INSET))
                    .pt(px(style::SPACE_XL))
                    .pb(px(style::SPACE_L))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(style::SPACE_XS))
                            .child(
                                style::HEADINGS[0]
                                    .apply(div())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                style::LABEL
                                    .apply(div())
                                    .id("model-picker-scope")
                                    .test_support()
                                    .text_color(t.text.secondary)
                                    .child(style::observed_text(scope_description)),
                            ),
                    )
                    .child(
                        style::icon_button("model-close", IconName::X, "Close model picker")
                            .disabled(cancelling)
                            .tab_stop(false)
                            .on_click(cx.listener(|this, _, _, cx| this.close_models(cx))),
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
            .px(px(SHEET_INSET))
            .pb(px(style::SPACE_L))
            .gap(px(style::SPACE_L));
        if let Some(preview) = preview {
            body = body
                .child(model_comparison(picker, &preview.source, &preview.target, cx))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .gap(px(10.))
                        .p(px(style::SPACE_L))
                        .bg(t.surfaces.panel)
                        .rounded(px(style::RADIUS_M))
                        .border_1()
                        .border_color(tones(cx).hairline)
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
                                .gap(px(style::SPACE_XS))
                                .text_color(t.text.secondary)
                                .child(style::SECONDARY.apply(div())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text.primary)
                                    .child("Source-model call required"))
                                .child(div().child("Conversion uses tokens and may lose detail. Nothing switches until you confirm."))
                                .child(div().child(preview.reason.clone())),
                        ),
                );
        } else if pending {
            let message = match picker.phase {
                ModelPhase::Loading => "Loading configured models…".into(),
                ModelPhase::Cancelling { .. } => "Cancelling model selection…".into(),
                ModelPhase::ContinuingWithCurrent => "Continuing with the current model…".into(),
                ModelPhase::Registered { .. } => format!(
                    "{}. The current turn finishes on its original model.",
                    picker.deferred_status().unwrap_or_default()
                ),
                _ => "Applying model selection…".into(),
            };
            body = body.child(
                style::CHROME
                    .apply(div())
                    .flex()
                    .items_center()
                    .gap(px(style::SPACE_M))
                    .p(px(style::SPACE_L))
                    .rounded(px(style::RADIUS_M))
                    .bg(t.surfaces.panel)
                    .text_color(t.text.secondary)
                    .child(style::active_dot(px(style::ICON_SMALL), mode_ink(mode, cx)))
                    .child(style::observed_text(message)),
            );
        } else {
            body = body
                .child(self.model_search_field(view, window, cx))
                .child(self.model_options(picker, view, &filtered, window, cx));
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
                    .gap(px(style::SPACE_M))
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
                    body.child(
                        style::LABEL
                            .apply(div())
                            .id("model-context-hint")
                            .test_support()
                            .flex()
                            .gap(px(style::SPACE_S))
                            .flex_shrink_0()
                            .text_color(t.text.secondary)
                            .child(style::step_icon(IconName::Info, t.text.muted).flex_shrink_0())
                            .child(style::observed_text("Switching models may require a source-model call to convert context.")),
                    )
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
                    .mx(px(SHEET_INSET))
                    .mb(px(style::SPACE_L))
                    .p(px(style::SPACE_M))
                    .rounded(px(style::RADIUS_M))
                    .bg(t.surfaces.panel)
                    .max_h(px(64.))
                    .overflow_y_scroll()
                    .text_color(t.feedback.error)
                    .child(error.to_owned()),
            );
        }
        sheet = sheet.child(
            div()
                .id("model-picker-footer")
                .test_support()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_end()
                .gap(px(style::SPACE_M))
                .px(px(SHEET_INSET))
                .py(px(10.))
                .rounded_bl(px(style::RADIUS_L - 1.))
                .rounded_br(px(style::RADIUS_L - 1.))
                .bg(t.surfaces.panel)
                .border_t_1()
                .border_color(tones(cx).hairline)
                .when(!filtered.is_empty(), |footer| {
                    footer.child(
                        div()
                            .id("model-shortcut-hint")
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(style::SPACE_XS))
                            .mr_auto()
                            .child(style::keycap("↑", cx))
                            .child(style::keycap("↓", cx))
                            .child(
                                style::META
                                    .apply(div())
                                    .ml(px(style::SPACE_XS))
                                    .text_color(t.text.secondary)
                                    .child(style::observed_text("Select model")),
                            ),
                    )
                })
                .when(picker.can_continue_with_current(), |footer| {
                    footer.child(
                        model_action("model-continue-current")
                            .ghost()
                            .track_focus(&view.continue_focus)
                            .label("Continue with current model")
                            .tab_stop(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controller
                                    .update(cx, |c, cx| c.continue_with_current_model(cx))
                            })),
                    )
                })
                .child(
                    model_action("model-cancel")
                        .ghost()
                        .track_focus(&view.cancel_focus)
                        .label(if !picker.turn_bound() {
                            "Cancel"
                        } else if preview.is_some() {
                            "Decline conversion"
                        } else if picker.can_withdraw() {
                            "Withdraw"
                        } else {
                            "Close"
                        })
                        .disabled(cancelling)
                        .tab_stop(!cancelling)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller
                                .update(cx, |c, cx| c.cancel_model_selection(cx))
                        })),
                )
                .child(
                    ActionButton::new(
                        "model-apply",
                        if can_apply && (preview.is_some() || changed) {
                            ButtonRole::Mode(mode)
                        } else if can_apply {
                            ButtonRole::Secondary
                        } else {
                            ButtonRole::Quiet
                        },
                    )
                    .size(ButtonSize::Medium)
                    .track_focus(&view.apply_focus)
                    .label(if preview.is_some() {
                        "Convert"
                    } else if picker.can_continue_with_current() {
                        "Retry / Apply"
                    } else if picker.turn_bound() {
                        "Apply next turn"
                    } else {
                        "Apply"
                    })
                    .disabled(!can_apply)
                    .tab_stop(can_apply)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |this, cx| {
                            if this.model().controls.models.preview().is_some() {
                                this.confirm_model_conversion(cx);
                            } else {
                                this.apply_model_selection(cx);
                            }
                        });
                    })),
                ),
        );
        if view.focus.is_focused(window) {
            sheet = sheet.child(style::focus_ring(style::RADIUS_L, cx));
        }
        Some(
            style::scrim(cx)
                .id("model-picker-scrim")
                .test_support()
                .child(sheet)
                .into_any_element(),
        )
    }

    fn model_search_field(
        &self,
        view: &ModelPickerView,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let clear = (!view.search.read(cx).value().is_empty()).then(|| {
            style::icon_button("model-clear-search", IconName::X, "Clear model search")
                .tab_stop(false)
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(view) = &this.model_ui {
                        view.search.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                    }
                }))
        });
        style::sheet_search_field(&view.search, SEARCH_LABEL, clear, window, cx)
    }

    fn model_options(
        &self,
        picker: &ModelPicker,
        view: &ModelPickerView,
        filtered: &[usize],
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let t = palette(cx);
        let hairline = tones(cx).hairline;
        let mode = picker.mode.unwrap_or(SessionMode::Build);
        let list_height = |rows| px(ROW_HEIGHT * rows + LIST_INSET * 2.);
        // Keep two full rows at the minimum window size and grow the list,
        // not the settings or footer, when there is more vertical room.
        const NON_LIST_HEIGHT: f32 = 420.;
        const MIN_VISIBLE_ROWS: f32 = 2.;
        const MAX_VISIBLE_ROWS: f32 = 4.;
        let height = (window.viewport_size().height - px(NON_LIST_HEIGHT))
            .clamp(list_height(MIN_VISIBLE_ROWS), list_height(MAX_VISIBLE_ROWS));
        let overflow = list_height(filtered.len() as f32) > height;
        let right_inset = px(LIST_INSET) + if overflow { Scrollbar::width() } else { px(0.) };
        let mut list = div()
            .id("model-options")
            .test_support()
            .track_scroll(&view.scroll)
            .role(Role::ListBox)
            .aria_label("Configured models")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .py(px(LIST_INSET))
            .pl(px(LIST_INSET))
            .pr(right_inset)
            .max_h(height)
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
        if filtered.is_empty() {
            let message = if view.search.read(cx).value().is_empty() {
                "No selectable models. Check your model configuration, then reopen this picker."
            } else {
                "No models match. Try another search or clear the filter."
            };
            list = list.child(
                style::SECONDARY
                    .apply(div())
                    .id("model-options-empty")
                    .test_support()
                    .px(px(ROW_INSET))
                    .py(px(style::SPACE_L))
                    .text_color(t.text.secondary)
                    .child(style::observed_text(message)),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .rounded(px(style::RADIUS_M))
            .bg(t.surfaces.panel)
            .border_1()
            .border_color(hairline)
            .child(
                style::META
                    .apply(div())
                    .id("model-list-heading")
                    .test_support()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(26.))
                    .pl(px(LIST_INSET + ROW_INSET + RADIO_SIZE + ROW_GAP))
                    .pr(right_inset + px(ROW_INSET))
                    .border_b_1()
                    .border_color(hairline)
                    .text_color(t.text.muted)
                    .child(style::observed_text("Model"))
                    .child(style::observed_text("Context")),
            )
            .child(div().relative().child(list).when(overflow, |region| {
                region.child(Scrollbar::vertical(&view.scroll).mode(ScrollbarMode::Always))
            }))
    }
}

fn staged_position(picker: &ModelPicker, query: &str) -> Option<usize> {
    let staged = picker.staged()?;
    picker
        .filter_indices(query)
        .iter()
        .position(|&index| index == staged.profile)
}

fn mode_ink(mode: SessionMode, cx: &App) -> Hsla {
    match mode {
        SessionMode::Build => palette(cx).workflow.build,
        SessionMode::Plan => palette(cx).workflow.plan,
    }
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
            .items_center()
            .min_w_0()
            .gap(px(style::SPACE_L))
            .px(px(style::SPACE_L))
            .py(px(style::SPACE_M))
            .text_color(t.text.secondary)
            .child(
                style::label()
                    .w(px(80.))
                    .flex_shrink_0()
                    .child(style::observed_text(title)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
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
                            .text_color(t.text.muted)
                            .child(style::observed_text(selection.profile.provider.clone())),
                    ),
            )
            .child(
                style::LABEL
                    .apply(div())
                    .flex_shrink_0()
                    .child(style::observed_text(settings)),
            )
    };
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .rounded(px(style::RADIUS_M))
        .bg(t.surfaces.panel)
        .border_1()
        .border_color(hairline)
        .child(row("model-summary-current", "Current", current, target))
        .child(
            row("model-summary-target", "Switching to", target, current)
                .border_t_1()
                .border_color(hairline)
                .rounded_bl(px(style::RADIUS_M - 1.))
                .rounded_br(px(style::RADIUS_M - 1.))
                .bg(tones(cx).list_selected),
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
    let ink = mode_ink(mode, cx);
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
        .gap(px(ROW_GAP))
        .child(
            div()
                .size(px(RADIO_SIZE))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(if chosen {
                    ink
                } else {
                    t.surfaces.border_strong
                })
                .when(chosen, |radio| {
                    radio.child(div().size(px(6.)).rounded_full().bg(ink))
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
                        .text_color(t.text.muted)
                        .child(style::observed_text(profile.provider.clone())),
                ),
        )
        .when(current, |this| {
            this.child(
                style::META
                    .apply(div())
                    .id(("model-option-badge", index))
                    .test_support()
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .px(px(style::SPACE_S))
                    .py(px(style::SPACE_XXS))
                    .rounded(px(style::RADIUS_S))
                    .border_1()
                    .border_color(tones(cx).hairline)
                    .bg(t.surfaces.overlay)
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
        .child(
            Button::new(("choose-model", index))
                .ghost()
                .selected(chosen)
                .when(chosen, |button| button.bg(tones(cx).list_selected))
                .rounded(ButtonRounded::Size(px(style::RADIUS_S)))
                .w_full()
                .h(px(ROW_HEIGHT))
                .px(px(ROW_INSET))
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
        .gap(px(style::SPACE_XS))
        .child(style::label().text_color(t.text.secondary).child(label))
        .child(
            div()
                .id(id)
                .test_support()
                .role(Role::Group)
                .aria_label(label)
                .flex()
                .h(px(SETTING_HEIGHT))
                .rounded(px(style::RADIUS_M))
                .bg(t.surfaces.panel)
                .border_1()
                .border_color(tones(cx).hairline)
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
                segment.border_l_1().border_color(tones(cx).hairline)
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
        .small()
        .rounded(ButtonRounded::Size(px(style::RADIUS_M)))
        .h(px(SETTING_HEIGHT))
        .px(px(style::SPACE_L))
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
    let ink = mode_ink(mode, cx);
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
        .px(px(style::SPACE_S))
        .accessibility_label(format!("{label}{suffix}"))
        .tooltip(format!("{group}: {label} ({keys})"))
        .toggled(selected)
        // Kit does not apply hover or pressed fills to a selected button.
        .selected(selected)
        .when(selected, |button| {
            button
                .bg(tones(cx).list_selected)
                .icon(style::step_icon(IconName::Check, ink))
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
