//! Search and platform preview are view-local; the active bindings never change.
use super::{
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions::{self, SHORTCUT_GROUPS, Shortcut, ShortcutEntry, ShortcutGroup, ShortcutPlatform},
    controller::Phase,
};
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{
    Icon, Selectable, Sizable, Size as KitSize,
    button::{Button, ButtonVariants},
    input::{InputEvent, Textarea, TextareaState},
};
use gpui_kit::{assets::IconName, prelude::*, *};

pub(super) struct ShortcutsView {
    search: Entity<TextareaState>,
    platform: ShortcutPlatform,
    scroll: ScrollHandle,
    focus: FocusHandle,
    macos_focus: FocusHandle,
    windows_focus: FocusHandle,
    close_focus: FocusHandle,
    pub(super) return_focus: Option<WeakFocusHandle>,
    _search: Subscription,
}

impl DesktopWindow {
    pub(super) fn shortcuts_open(&self) -> bool {
        self.shortcuts_ui.is_some()
    }

    pub(super) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts_open()
            || self.pending_replace.is_some()
            || self.controller.read(cx).capturing_dialog()
        {
            return;
        }
        let return_focus = window.focused(cx).map(|focus| focus.downgrade());
        let search = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Filter shortcuts by action, section, or key")
                .submit_on_enter(true)
        });
        let scroll = ScrollHandle::new();
        let reset_scroll = scroll.clone();
        let subscription = cx.subscribe(&search, move |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                reset_scroll.set_offset(Point::default());
                cx.notify();
            }
        });
        search.update(cx, |input, cx| input.focus(window, cx));
        self.selection.cancel_pending();
        self.shortcuts_ui = Some(ShortcutsView {
            search,
            platform: ShortcutPlatform::current(),
            scroll,
            focus: cx.focus_handle(),
            macos_focus: cx.focus_handle(),
            windows_focus: cx.focus_handle(),
            close_focus: cx.focus_handle(),
            return_focus,
            _search: subscription,
        });
        cx.notify();
    }

    pub(super) fn close_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.shortcuts_ui.take() else {
            return;
        };
        let controller = self.controller.read(cx);
        let live_root =
            controller.phase == Phase::Live && controller.model.controls.selected_child.is_none();
        if let Some(focus) = view
            .return_focus
            .and_then(|focus| focus.upgrade())
            .filter(|focus| self.window_focus.contains(focus, window))
            // Startup may have made the composer available while the window
            // itself was saved as the fallback focus.
            .filter(|focus| !live_root || focus != &self.window_focus)
            .filter(|focus| {
                self.model_ui
                    .as_ref()
                    .is_none_or(|model| model.contains_focus(focus, window))
            })
        {
            window.focus(&focus, cx);
        } else if let Some(model) = &self.model_ui {
            window.focus(&model.preferred_focus(cx), cx);
        } else if live_root {
            if controller.model.controls.question.is_some() {
                window.focus(&self.question_focus, cx);
            } else {
                self.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            }
        } else {
            window.focus(&self.window_focus, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts_open() {
            self.close_shortcuts(window, cx);
        } else {
            self.open_shortcuts(window, cx);
        }
    }

    fn focus_shortcuts_control(&self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.shortcuts_ui else {
            return;
        };
        let controls = [
            view.search.focus_handle(cx),
            view.macos_focus.clone(),
            view.windows_focus.clone(),
            view.close_focus.clone(),
        ];
        let len = controls.len();
        let current = controls.iter().position(|focus| focus.is_focused(window));
        let index = match (current, next) {
            (Some(i), true) => (i + 1) % len,
            (Some(i), false) => (i + len - 1) % len,
            (None, true) => 0,
            (None, false) => len - 1,
        };
        window.focus(&controls[index], cx);
        cx.stop_propagation();
    }

    fn shortcuts_sheet_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = &self.shortcuts_ui else {
            return;
        };
        let key = &event.keystroke;
        if view.search.focus_handle(cx).contains_focused(window, cx) {
            return;
        }
        let page = (view.scroll.bounds().size.height - px(40.)).max(px(40.));
        let delta = match key.key.as_str() {
            _ if Shortcut::UP.is_pressed(key) => px(40.),
            _ if Shortcut::DOWN.is_pressed(key) => px(-40.),
            // Local scrolling only, not app/window keybindings.
            "pageup" if key.modifiers == Modifiers::none() => page,
            "pagedown" if key.modifiers == Modifiers::none() => -page,
            _ => return,
        };
        let mut offset = view.scroll.offset();
        offset.y = (offset.y + delta).clamp(-view.scroll.max_offset().y, px(0.));
        view.scroll.set_offset(offset);
        cx.stop_propagation();
        cx.notify();
    }

    fn shortcuts_platform_button(
        view: &ShortcutsView,
        platform: ShortcutPlatform,
        cx: &Context<Self>,
    ) -> Button {
        let (id, focus) = match platform {
            ShortcutPlatform::MacOs => ("shortcuts-platform-macos", &view.macos_focus),
            ShortcutPlatform::Windows => ("shortcuts-platform-windows", &view.windows_focus),
        };
        let selected = view.platform == platform;
        Button::new(id)
            .ghost()
            .small()
            .label(platform.label())
            .selected(selected)
            .when(selected, |button| button.bg(tones(cx).list_active))
            .toggled(selected)
            .track_focus(focus)
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(view) = &mut this.shortcuts_ui
                    && view.platform != platform
                {
                    view.platform = platform;
                    view.scroll.set_offset(Point::default());
                    cx.notify();
                }
            }))
    }

    pub(super) fn shortcuts_sheet(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.shortcuts_ui.as_ref()?;
        let t = palette(cx);
        let tone = tones(cx);
        let active_platform = ShortcutPlatform::current();
        let previewing = view.platform != active_platform;
        let toggle = Shortcut::TOGGLE_SHORTCUTS.label_for(view.platform);
        let subtitle = if previewing {
            format!(
                "On {}, press {toggle} to open or close",
                view.platform.label()
            )
        } else {
            format!("Press {toggle} anytime to open or close")
        };
        let query = view.search.read(cx).value();
        let groups = filter_shortcut_groups(query.as_ref(), view.platform);
        let count: usize = groups.iter().map(|(_, entries)| entries.len()).sum();
        let summary = if query.trim().is_empty() {
            format!("{count} shortcuts")
        } else if count == 1 {
            "1 match".into()
        } else {
            format!("{count} matches")
        };
        let header = div()
            .flex()
            .items_start()
            .gap(px(12.))
            .flex_shrink_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(style::HEADINGS[0].apply(div()).child("Keyboard shortcuts"))
                    .child(
                        style::CHROME
                            .apply(div())
                            .text_color(t.text.secondary)
                            .child(style::observed_text(subtitle)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("shortcuts-platform")
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .p(px(3.))
                            .rounded(px(style::RADIUS_M))
                            .bg(t.surfaces.panel)
                            .role(Role::Group)
                            .aria_label("Shortcut platform")
                            .child(Self::shortcuts_platform_button(
                                view,
                                ShortcutPlatform::MacOs,
                                cx,
                            ))
                            .child(Self::shortcuts_platform_button(
                                view,
                                ShortcutPlatform::Windows,
                                cx,
                            )),
                    )
                    .child(
                        style::icon_button(
                            "shortcuts-close",
                            IconName::X,
                            "Close keyboard shortcuts",
                        )
                        .tab_stop(false)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.close_shortcuts(window, cx)),
                        ),
                    ),
            );

        let body = div()
            .id("shortcuts-body")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&view.scroll)
            .pr(Scrollbar::width() + px(8.))
            .border_t_1()
            .border_b_1()
            .border_color(tone.hairline)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if let Some(view) = &this.shortcuts_ui {
                        window.focus(&view.focus, cx);
                    }
                }),
            )
            .children(
                groups
                    .into_iter()
                    .map(|(group, entries)| shortcut_group(group, entries, view.platform, cx)),
            )
            .when(count == 0, |body| {
                body.child(
                    style::CHROME
                        .apply(div())
                        .py(px(20.))
                        .text_color(t.text.secondary)
                        .child(style::observed_text(
                            "No shortcuts match. Try another action, section, or key.",
                        )),
                )
            });
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(body)
            .child(Scrollbar::vertical(&view.scroll).mode(ScrollbarMode::Always));
        let footer = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_shrink_0()
            .gap(px(12.))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        style::label()
                            .text_color(t.text.secondary)
                            .child(style::observed_text(summary)),
                    )
                    .when(previewing, |info| {
                        info.child(style::LABEL.apply(div()).text_color(t.text.muted).child(
                            style::observed_text(format!(
                                "Previewing {} bindings · Active: {}",
                                view.platform.label(),
                                active_platform.label()
                            )),
                        ))
                    }),
            )
            .child(
                Button::new("shortcuts-done")
                    .outline()
                    .small()
                    .label("Close")
                    .track_focus(&view.close_focus)
                    .on_click(cx.listener(|this, _, window, cx| this.close_shortcuts(window, cx))),
            );
        let sheet = style::sheet(cx)
            .id("shortcuts-sheet")
            .test_support()
            .role(Role::Dialog)
            .aria_label("Keyboard shortcuts")
            .key_context("ZevriaShortcuts")
            .track_focus(&view.focus)
            .tab_group()
            .w(px(680.))
            .max_w(relative(0.92))
            .h(px(696.))
            .max_h((window.viewport_size().height - px(36.)).max(px(0.)))
            .min_h_0()
            .pb(px(20.))
            .relative()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(Self::shortcuts_sheet_key))
            .on_action(
                cx.listener(|this, _: &actions::ShortcutsFocusNext, window, cx| {
                    this.focus_shortcuts_control(true, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::ShortcutsFocusPrevious, window, cx| {
                    this.focus_shortcuts_control(false, window, cx);
                }),
            )
            .child(header)
            .child(self.shortcuts_search_field(view, window, cx))
            .child(body)
            .child(footer)
            .when(view.focus.is_focused(window), |sheet| {
                sheet.child(style::focus_ring(style::RADIUS_L, cx))
            });
        Some(
            style::scrim(cx)
                .id("shortcuts-sheet-scrim")
                .test_support()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_shortcuts(window, cx);
                    }),
                )
                .child(sheet)
                .into_any_element(),
        )
    }

    fn shortcuts_search_field(
        &self,
        view: &ShortcutsView,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let t = palette(cx);
        let focus = view.search.focus_handle(cx);
        let editor_size = KitSize::Medium;
        let padding = editor_size.input_px();
        let has_query = !view.search.read(cx).value().is_empty();
        let border = if focus.is_focused(window) {
            tones(cx).focus
        } else {
            t.surfaces.panel
        };
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(40.))
            .pl(px(16.))
            .pr(if has_query {
                px(10.)
            } else {
                px(16.) - padding
            })
            .gap(px(12.) - padding)
            .bg(t.surfaces.panel)
            .rounded(px(style::RADIUS_M))
            .border_2()
            .border_color(border)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus, cx)
            })
            .child(
                Icon::new(IconName::Search)
                    .size(px(16.))
                    .flex_shrink_0()
                    .text_color(t.text.secondary),
            )
            .child(
                style::CHROME
                    .apply(
                        Textarea::new(&view.search)
                            .with_size(editor_size)
                            .appearance(false),
                    )
                    .aria_label("Filter keyboard shortcuts")
                    .flex_1()
                    .min_w_0(),
            )
            .when(has_query, |field| {
                field.child(
                    style::icon_button(
                        "shortcuts-clear-search",
                        IconName::X,
                        "Clear shortcut search",
                    )
                    .tab_stop(false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(view) = &this.shortcuts_ui {
                            view.search.update(cx, |input, cx| {
                                input.set_value("", window, cx);
                                input.focus(window, cx);
                            });
                            view.scroll.set_offset(Point::default());
                            cx.notify();
                        }
                    })),
                )
            })
    }
}

fn shortcut_group(
    group: &'static ShortcutGroup,
    entries: Vec<&'static ShortcutEntry>,
    platform: ShortcutPlatform,
    cx: &App,
) -> Stateful<Div> {
    let t = palette(cx);
    let hairline = tones(cx).hairline;
    div()
        .id(group.title)
        .role(Role::Group)
        .aria_label(group.title)
        .child(
            style::label()
                .pt(px(12.))
                .pb(px(4.))
                .text_color(t.text.muted)
                .child(style::observed_text(group.title)),
        )
        .children(entries.into_iter().map(|entry| {
            let mut keys = div().flex().items_center().gap(px(5.)).flex_shrink_0();
            for (index, shortcut) in entry.shortcuts.iter().enumerate() {
                if index > 0 {
                    keys = keys.child(
                        style::LABEL
                            .apply(div())
                            .text_color(t.text.muted)
                            .child("/"),
                    );
                }
                keys = keys.child(shortcut_keycap(shortcut.label_for(platform), cx));
            }
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .py(px(7.))
                .border_b_1()
                .border_color(hairline)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            style::CHROME
                                .apply(div())
                                .font_weight(FontWeight::MEDIUM)
                                .child(style::observed_text(entry.title)),
                        )
                        .child(
                            style::LABEL
                                .apply(div())
                                .text_color(t.text.secondary)
                                .child(style::observed_text(entry.description)),
                        ),
                )
                .child(keys)
        }))
}

fn shortcut_keycap(label: String, cx: &App) -> Div {
    let t = palette(cx);
    style::LABEL
        .apply(div())
        .min_w(px(26.))
        .px(px(6.))
        .py(px(2.))
        .text_center()
        .whitespace_nowrap()
        .rounded(px(style::RADIUS_S))
        .bg(t.surfaces.panel)
        .border_1()
        .border_color(tones(cx).hairline)
        .text_color(t.text.primary)
        .child(style::observed_text(label))
}

pub(super) fn filter_shortcut_groups(
    query: &str,
    platform: ShortcutPlatform,
) -> Vec<(&'static ShortcutGroup, Vec<&'static ShortcutEntry>)> {
    let query = query.to_lowercase();
    let tokens: Vec<&str> = query.split_whitespace().collect();
    SHORTCUT_GROUPS
        .iter()
        .filter_map(|group| {
            let entries: Vec<_> = group
                .entries
                .iter()
                .filter(|entry| {
                    if tokens.is_empty() {
                        return true;
                    }
                    let mut text = format!(
                        "{} {} {} {}",
                        group.title, entry.title, entry.description, entry.keywords
                    );
                    for &shortcut in entry.shortcuts {
                        text.push(' ');
                        text.push_str(shortcut.spec(platform));
                        text.push(' ');
                        text.push_str(&shortcut.label_for(platform));
                    }
                    let text = text.to_lowercase();
                    tokens.iter().all(|token| text.contains(token))
                })
                .collect();
            (!entries.is_empty()).then_some((group, entries))
        })
        .collect()
}
