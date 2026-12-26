//! Semantic desktop action buttons built directly on `gpui_kit::base::Button`.
//!
//! Unlike `gpui_component::button::ButtonCustomVariant` (which dilutes resting
//! fills to 20% opacity) and hardcoded Kit disabled/outline styles, every role
//! here renders opaque, contrast-verified surfaces from `tones(cx).buttons`.
use super::{
    style,
    theme::{ButtonColors, tones},
};
use gpui_kit::base::{Button as BaseButton, GlobalState};
use gpui_kit::component::{Icon, Sizable, Size as KitSize, tooltip::Tooltip};
use gpui_kit::{prelude::*, *};
use std::rc::Rc;
use zevria_foundation::SessionMode;

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonRole {
    /// Mode-colored primary CTA: Build mint/emerald or Plan blue.
    Mode(SessionMode),
    /// Generic primary CTA (Build palette).
    Primary,
    /// High-contrast neutral ink CTA for mode-neutral surfaces (Side Chat Send).
    NeutralPrimary,
    /// Destructive confirmation CTA (Stop and quit).
    Danger,
    /// Elevated bordered neutral button (Try again, Close, Retry, Quote selection).
    Secondary,
    /// Elevated stop control with a subtle danger cue on hover/press.
    Stop,
    /// Calm recessed surface for inactive primary slots (empty-draft Send).
    Quiet,
}

impl ButtonRole {
    pub fn colors(self, cx: &App) -> ButtonColors {
        let b = tones(cx).buttons;
        match self {
            Self::Mode(SessionMode::Build) | Self::Primary => b.build,
            Self::Mode(SessionMode::Plan) => b.plan,
            Self::NeutralPrimary => b.neutral_primary,
            Self::Danger => b.danger,
            Self::Secondary => b.secondary,
            Self::Stop => b.stop,
            Self::Quiet => b.quiet,
        }
    }

    fn is_filled_cta(self) -> bool {
        matches!(
            self,
            Self::Mode(_) | Self::Primary | Self::NeutralPrimary | Self::Danger
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonSize {
    /// Compact control for toolbars and inline action rows.
    Compact,
    /// Standard action control for composers and docks.
    #[default]
    Action,
    /// Prominent control for sheets, dialogs, and full-screen actions.
    Medium,
}

struct ButtonSpec {
    height: Pixels,
    padding_x: Pixels,
    text: style::Type,
    gap: Pixels,
    icon: KitSize,
}

impl ButtonSize {
    fn spec(self) -> ButtonSpec {
        match self {
            Self::Compact => ButtonSpec {
                height: px(24.),
                padding_x: px(style::SPACE_M),
                text: style::LABEL,
                gap: px(style::SPACE_XS),
                icon: KitSize::XSmall,
            },
            Self::Action | Self::Medium => ButtonSpec {
                height: px(if self == Self::Action { 30. } else { 32. }),
                padding_x: px(style::SPACE_L),
                text: style::SECONDARY,
                gap: px(style::SPACE_S),
                icon: KitSize::Small,
            },
        }
    }
}

#[derive(IntoElement)]
pub struct ActionButton {
    id: ElementId,
    role: ButtonRole,
    size: ButtonSize,
    style: StyleRefinement,
    label: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    tooltip: Option<SharedString>,
    icon: Option<Icon>,
    children: Vec<AnyElement>,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    focus_ring_enabled: bool,
    tab_index: isize,
    tab_stop: bool,
    on_click: Option<ClickHandler>,
}

impl ActionButton {
    pub fn new(id: impl Into<ElementId>, role: ButtonRole) -> Self {
        Self {
            id: id.into(),
            role,
            size: ButtonSize::default(),
            style: StyleRefinement::default(),
            label: None,
            accessibility_label: None,
            tooltip: None,
            icon: None,
            children: Vec::new(),
            disabled: false,
            focus_handle: None,
            focus_ring_enabled: true,
            tab_index: 0,
            tab_stop: true,
            on_click: None,
        }
    }

    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle.clone());
        self
    }

    pub fn focus_ring(mut self, enabled: bool) -> Self {
        self.focus_ring_enabled = enabled;
        self
    }

    pub fn tab_index(mut self, tab_index: isize) -> Self {
        self.tab_index = tab_index;
        self
    }

    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl Styled for ActionButton {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for ActionButton {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ActionButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = self.role.colors(cx);
        let disabled = self.disabled;
        let has_border = colors.border.a > 0.0;
        let normal_border = if has_border { colors.border } else { colors.bg };
        let hover_border = if has_border {
            colors.border_hover
        } else {
            colors.bg_hover
        };
        let active_border = if has_border {
            colors.border_hover
        } else {
            colors.bg_active
        };

        let focus_handle = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let show_focus_ring = self.focus_ring_enabled
            && !disabled
            && focus_handle.is_focused(window)
            && window.last_input_was_keyboard();

        let spec = self.size.spec();
        let weight = if self.role.is_filled_cta() {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        };

        let accessibility_label = self.accessibility_label.or_else(|| self.label.clone());
        let content = spec
            .text
            .apply(div())
            .flex()
            .items_center()
            .justify_center()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .gap(spec.gap)
            .font_weight(weight)
            .when_some(self.icon, |row, icon| {
                row.child(icon.with_size(spec.icon).flex_shrink_0())
            })
            .when_some(self.label, |row, label| {
                row.child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                )
            })
            .children(self.children);

        let mut button = BaseButton::new(self.id)
            .role(Role::Button)
            .disabled(disabled)
            .track_focus(&focus_handle)
            .tab_index(self.tab_index)
            .tab_stop(self.tab_stop)
            .relative()
            .flex_shrink_0()
            .cursor_default()
            .h(spec.height)
            .px(spec.padding_x)
            .rounded(px(style::RADIUS_M))
            .border_1()
            .bg(colors.bg)
            .border_color(normal_border)
            .text_color(colors.fg)
            .hover(move |s| {
                s.bg(colors.bg_hover)
                    .border_color(hover_border)
                    .text_color(colors.fg)
            })
            .active(move |s| {
                s.bg(colors.bg_active)
                    .border_color(active_border)
                    .text_color(colors.fg)
            })
            .styles(move |styles| {
                styles.disabled(move |s| {
                    s.bg(colors.disabled_bg)
                        .border_color(colors.disabled_border)
                        .text_color(colors.disabled_fg)
                })
            })
            .when_some(accessibility_label, |b, name| b.accessibility_label(name))
            .when_some(self.on_click, |b, on_click| {
                b.on_click(move |event, window, cx| on_click(event, window, cx))
            })
            .when(!disabled, |b| {
                b.on_any_mouse_down(|event, window, cx| {
                    window.prevent_default();
                    if event.button == MouseButton::Left {
                        GlobalState::suppress_text_selection(cx);
                    }
                })
            })
            .when_some(self.tooltip, |b, tip| {
                let desc = tip.clone();
                b.aria_description(desc)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .child(content)
            .when(show_focus_ring, |b| {
                b.child(style::focus_outline(
                    style::RADIUS_M,
                    style::CONTROL_FOCUS_OUTSET,
                    cx,
                ))
            });

        button.style().refine(&self.style);
        button
    }
}

#[cfg(test)]
mod tests {
    use super::{ActionButton, ButtonRole};
    use crate::ui::theme;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, Styled,
        TestAppContext, Window, div, px,
    };
    use std::{cell::Cell, rc::Rc};
    use zevria_foundation::SessionMode;

    struct Harness {
        disabled: bool,
        clicks: Rc<Cell<usize>>,
        focus: FocusHandle,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            div().tab_group().p(px(16.)).child(
                ActionButton::new("probe-send", ButtonRole::Mode(SessionMode::Build))
                    .label("Send")
                    .tooltip("Send message")
                    .disabled(self.disabled)
                    .track_focus(&self.focus)
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
            )
        }
    }

    #[gpui_kit::test]
    fn action_button_exposes_label_tooltip_focus_and_activation(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::apply(zevria_theme::ZEVRIA_GRAPHITE, cx);
        });
        let clicks = Rc::new(Cell::new(0));
        let (view, visual) = cx.add_window_view({
            let clicks = clicks.clone();
            move |_, cx| Harness {
                disabled: false,
                clicks,
                focus: cx.focus_handle(),
            }
        });
        visual.update(|window, cx| {
            window.render_frame(cx);
            let btn = window.find("probe-send");
            assert_eq!(btn.label(), Some("Send"));
            assert_eq!(btn.description(), Some("Send message"));
            assert_ne!(btn.disabled(), Some(true));
            window.click("probe-send", cx);
            // Pointer click should not move keyboard focus onto the button.
            assert_eq!(window.find("probe-send").focused(), Some(false));
        });
        assert_eq!(clicks.get(), 1);

        visual.update(|window, cx| {
            window.focus_next(cx);
            window.render_frame(cx);
            assert_eq!(window.find("probe-send").focused(), Some(true));
            window.press("enter", cx);
            window.press("space", cx);
        });
        assert_eq!(clicks.get(), 3);

        visual.update(|window, cx| {
            view.update(cx, |h, cx| {
                h.disabled = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(window.find("probe-send").disabled(), Some(true));
            window.click("probe-send", cx);
        });
        assert_eq!(clicks.get(), 3);
    }
}
