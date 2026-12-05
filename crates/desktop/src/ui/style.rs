//! Desktop design primitives. Geometry and typography are shared by the log and its next line.
use super::theme::{palette, tones};
use crate::actions::Shortcut;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::{TestTextExt, text::TextViewStyle};
use gpui_kit::component::{
    Icon, IconName, Sizable, Size as KitSize,
    button::{Button, ButtonCustomVariant, ButtonVariants},
    input::{Textarea, TextareaState},
    resolve_icon_path,
};
use gpui_kit::{prelude::*, *};
use std::{sync::Arc, time::Duration};
use zevria_presentation::{shell::ShellToken, status_icon::StatusIcon};
use zevria_theme::ZevriaTheme;

pub const SIDEBAR: f32 = 256.;
pub const TITLE_BAR: f32 = 40.;
pub const COLUMN: f32 = 800.;
pub const COLUMN_INSET: f32 = 16.;
pub const THREAD_RAIL: f32 = 20.;
pub const THREAD_CONTENT_GAP: f32 = 8.;
pub const ROW_HEADER: f32 = 32.;
pub const RADIUS_S: f32 = 4.;
pub const RADIUS_M: f32 = 8.;
pub const RADIUS_L: f32 = 12.;
pub const UI_FONT: &str = ".SystemUIFont";
#[cfg(windows)]
const CJK_FALLBACKS: &[&str] = &[
    "Microsoft YaHei UI",
    "Microsoft JhengHei UI",
    "Yu Gothic UI",
    "Malgun Gothic",
];
#[cfg(target_os = "macos")]
const CJK_FALLBACKS: &[&str] = &["PingFang SC", "Hiragino Sans", "Apple SD Gothic Neo"];
#[cfg(target_os = "macos")]
pub const MONO_FONT: &str = "Menlo";
#[cfg(windows)]
pub const MONO_FONT: &str = "Consolas";
#[cfg(target_os = "macos")]
pub const DOCUMENT_FONT: &str = "Charter";
#[cfg(windows)]
pub const DOCUMENT_FONT: &str = "Georgia";

pub fn ui_font() -> Font {
    static FALLBACKS: std::sync::LazyLock<FontFallbacks> = std::sync::LazyLock::new(|| {
        FontFallbacks::from_fonts(CJK_FALLBACKS.iter().map(|name| (*name).into()).collect())
    });
    Font {
        fallbacks: Some(FALLBACKS.clone()),
        ..font(UI_FONT)
    }
}

/// Desktop typography in pixels; Kit also uses the chrome size as its rem base.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Type {
    pub size: f32,
    pub leading: f32,
}
impl Type {
    pub fn apply<E: Styled>(self, element: E) -> E {
        element
            .text_size(px(self.size))
            .line_height(px(self.leading))
    }
}
pub const CHROME: Type = Type {
    size: 14.,
    leading: 20.,
};
pub const DISPLAY: Type = Type {
    size: 24.,
    leading: 30.,
};
pub const READING: Type = Type {
    size: 14.,
    leading: 23.,
};
pub const DOCUMENT: Type = Type {
    size: 15.,
    leading: 24.,
};
pub const PENCIL: Type = Type {
    size: 13.,
    leading: 21.,
};
pub const CODE: Type = Type {
    size: 12.,
    leading: 18.,
};
pub const SECONDARY: Type = Type {
    size: 13.,
    leading: 20.,
};
pub const HEADINGS: [Type; 3] = [
    Type {
        size: 18.,
        leading: 24.,
    },
    Type {
        size: 16.,
        leading: 22.,
    },
    Type {
        size: 15.,
        leading: 21.,
    },
];
pub const LABEL: Type = Type {
    size: 12.,
    leading: 16.,
};
pub const META: Type = Type {
    size: 11.,
    leading: 14.,
};
pub fn kind_label(kind: zevria_foundation::SubtaskKind) -> &'static str {
    match kind {
        zevria_foundation::SubtaskKind::Explore => "Explore",
        zevria_foundation::SubtaskKind::Build => "Build",
    }
}

/// The transcript, composer, and question dock share exactly one reading axis.
pub struct Measure;
impl Measure {
    pub fn column() -> Div {
        div().w_full().max_w(px(COLUMN)).mx_auto().min_w_0()
    }
}
pub fn body() -> Div {
    READING.apply(div())
}
pub fn label() -> Div {
    LABEL.apply(div()).font_weight(FontWeight::MEDIUM)
}
pub fn meta() -> Div {
    META.apply(div()).font_features(tnum())
}
pub fn mono() -> Div {
    CODE.apply(div()).font_family(MONO_FONT)
}
pub fn pencil(cx: &App) -> Div {
    PENCIL
        .apply(div())
        .font_family(DOCUMENT_FONT)
        .text_color(tones(cx).pencil)
}
pub fn focus_ring(radius: f32, cx: &App) -> Div {
    div()
        .absolute()
        .top(px(-4.))
        .bottom(px(-4.))
        .left(px(-4.))
        .right(px(-4.))
        .border_2()
        .border_color(tones(cx).focus)
        .rounded(px(radius + 4.))
}
/// Paint an explicit keyboard ring without changing the control's measured size.
pub(super) fn control_focus_ring(
    id: &'static str,
    radius: f32,
    outset: f32,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .id(id)
        .test_support()
        .absolute()
        .top(px(-outset))
        .bottom(px(-outset))
        .left(px(-outset))
        .right(px(-outset))
        .rounded(px(radius + outset))
        .border_2()
        .border_color(tones(cx).focus)
}

pub fn step_icon(icon: Lucide, ink: Hsla) -> Icon {
    Icon::new(icon).size(px(14.)).text_color(ink)
}

pub const SPINNER_PERIOD: Duration = Duration::from_millis(750);

pub fn spinner_transformation() -> TimedTransformation {
    TimedTransformation::rotation(SPINNER_PERIOD, Transformation::default())
}

/// GPUI rotates the SVG on its shared scene clock and freezes it under Reduce Motion.
pub fn running_spinner(size: Pixels, ink: Hsla, cx: &App) -> Svg {
    svg()
        .flex_shrink_0()
        .size(size)
        .text_color(ink)
        .path(resolve_icon_path(Lucide::LoaderCircle.path(), cx))
        .with_timed_transformation(spinner_transformation())
}

/// Static active indicator centered in the same box as a status icon.
pub fn active_dot(size: Pixels, ink: Hsla) -> Div {
    let dot = if size <= px(12.) { px(5.) } else { px(6.) };
    div()
        .flex_shrink_0()
        .size(size)
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(dot).rounded_full().bg(ink))
}

/// Semantic status is static by default; focal motion opts in via `running_spinner`.
pub fn status_icon(status: StatusIcon, size: Pixels, ink: Hsla, cx: &App) -> AnyElement {
    let color = status_color(status, ink, cx);
    let icon = match status {
        StatusIcon::Running => return active_dot(size, color).into_any_element(),
        StatusIcon::Done | StatusIcon::Updated => Lucide::Check,
        StatusIcon::Failed => Lucide::CircleX,
        StatusIcon::Denied | StatusIcon::Interrupted => Lucide::TriangleAlert,
        StatusIcon::Pending => Lucide::Clock,
        _ => Lucide::CircleMinus,
    };
    Icon::new(icon)
        .size(size)
        .text_color(color)
        .into_any_element()
}

pub fn step_status(status: StatusIcon, ink: Hsla, cx: &App) -> AnyElement {
    status_icon(status, px(14.), ink, cx)
}

pub(super) fn inspector_status(status: StatusIcon, ink: Hsla, cx: &App) -> AnyElement {
    let glyph = match status {
        StatusIcon::Done | StatusIcon::Updated => Lucide::CircleCheck,
        StatusIcon::Interrupted | StatusIcon::Dismissed => Lucide::CircleMinus,
        _ => return status_icon(status, px(12.), ink, cx),
    };
    Icon::new(glyph)
        .size(px(12.))
        .text_color(status_color(status, ink, cx))
        .into_any_element()
}

pub fn observed_text(text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    text.clone().test_text(text)
}

pub fn step_badge(text: impl Into<SharedString>, ink: Hsla) -> Div {
    meta()
        .whitespace_nowrap()
        .flex_shrink_0()
        .text_color(ink)
        .child(observed_text(text))
}

pub(super) fn key_hint(shortcut: Shortcut, label: &'static str, cx: &App) -> Div {
    meta()
        .flex()
        .items_center()
        .gap(px(4.))
        .text_color(palette(cx).text.muted)
        .child(
            META.apply(gpui_kit::component::kbd::Kbd::new(shortcut.keystroke()))
                .rounded(px(RADIUS_S)),
        )
        .when(!label.is_empty(), |hint| hint.child(label))
}
pub fn document() -> Div {
    DOCUMENT.apply(div()).font_family(DOCUMENT_FONT)
}
pub fn tnum() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}
pub fn group_label(text: impl Into<SharedString>, cx: &App) -> Div {
    LABEL
        .apply(div())
        .text_color(palette(cx).text.muted)
        .px(px(10.))
        .pt(px(2.))
        .pb(px(3.))
        .child(observed_text(text))
}

/// A straight marker, independent of the list row's rounded fill.
pub(super) fn selection_marker(id: impl Into<ElementId>, ink: Hsla) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .flex()
        .items_center()
        .child(
            div()
                .id(id)
                .test_support()
                .w(px(2.))
                .h(px(16.))
                .rounded_full()
                .bg(ink),
        )
}

pub fn tag(text: impl Into<SharedString>, ink: Hsla, cx: &App) -> Div {
    label()
        .text_color(ink)
        .bg(palette(cx).surfaces.panel)
        .px(px(6.))
        .py(px(2.))
        .rounded(px(RADIUS_S))
        .child(text.into())
}
/// Icon controls always carry both a tooltip and an accessible name.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    name: impl Into<SharedString>,
) -> Button {
    let name = name.into();
    Button::new(id)
        .icon(icon.into())
        .ghost()
        .xsmall()
        .tooltip(name.clone())
        .accessibility_label(name)
}

/// Duration that a copy button shows its confirmation checkmark.
pub const COPY_FEEDBACK_DURATION: Duration = Duration::from_secs(2);

/// Ephemeral confirmation state for mutually exclusive copy targets.
pub struct CopyFeedback<T = ()> {
    active: Option<T>,
    generation: u64,
    reset: Option<Task<()>>,
}

impl<T> Default for CopyFeedback<T> {
    fn default() -> Self {
        Self {
            active: None,
            generation: 0,
            reset: None,
        }
    }
}

impl<T: Copy + PartialEq + 'static> CopyFeedback<T> {
    pub fn is_active(&self, target: T) -> bool {
        self.active == Some(target)
    }

    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.active = None;
        self.reset = None;
    }

    pub fn trigger<V: 'static>(
        &mut self,
        target: T,
        cx: &mut Context<V>,
        select: impl Fn(&mut V) -> &mut Self + 'static,
    ) {
        self.clear();
        self.active = Some(target);
        let generation = self.generation;
        self.reset = Some(cx.spawn(async move |owner, cx| {
            cx.background_executor().timer(COPY_FEEDBACK_DURATION).await;
            let _ = owner.update(cx, |this, cx| {
                let feedback = select(this);
                // A stale reset must not clear a newer copy or context.
                if feedback.generation == generation {
                    feedback.clear();
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

/// Icon button that keeps the same bounds when showing a success-tinted checkmark.
pub fn copy_button(
    id: impl Into<ElementId>,
    copied: bool,
    idle_label: impl Into<SharedString>,
    copied_label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    let (icon, name) = if copied {
        (
            Icon::new(IconName::Check).text_color(palette(cx).feedback.success),
            copied_label.into(),
        )
    } else {
        (Icon::new(IconName::Copy), idle_label.into())
    };
    Button::new(id)
        .icon(icon)
        .ghost()
        .xsmall()
        .tooltip(name.clone())
        .accessibility_label(name)
}

/// Copy button with state scoped to its enclosing element (e.g. a Markdown code block).
#[derive(IntoElement)]
pub struct KeyedCopyButton {
    id: &'static str,
    text: SharedString,
    idle_label: SharedString,
    copied_label: SharedString,
}

impl KeyedCopyButton {
    pub fn new(
        id: &'static str,
        text: impl Into<SharedString>,
        idle_label: impl Into<SharedString>,
        copied_label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id,
            text: text.into(),
            idle_label: idle_label.into(),
            copied_label: copied_label.into(),
        }
    }
}

impl RenderOnce for KeyedCopyButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // RenderOnce runs within the enclosing element's ID scope. Use a different
        // key from the button, which stores its focus handle under self.id.
        let feedback = window.use_keyed_state(
            SharedString::from(format!("{}-feedback", self.id)),
            cx,
            |_, _| CopyFeedback::default(),
        );
        let copied = feedback.read(cx).is_active(());
        let text = self.text;
        copy_button(self.id, copied, self.idle_label, self.copied_label, cx).on_click(
            move |_, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                feedback.update(cx, |this, cx| this.trigger((), cx, |this| this));
            },
        )
    }
}

pub(super) fn inspector_panel(
    id: &'static str,
    width: f32,
    overlay: bool,
    cx: &App,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .min_h_0()
        .when(overlay, |panel| {
            // Keep the status-bar chips accessible underneath the compact overlay.
            panel
                .absolute()
                .top_0()
                .right_0()
                .bottom(px(super::status::HEIGHT))
                .h_auto()
                .shadow_lg()
                .occlude()
        })
        .flex()
        .flex_col()
        .bg(palette(cx).surfaces.overlay)
        .rounded(px(RADIUS_L))
        .border_l_1()
        .border_color(palette(cx).surfaces.border)
}

pub(super) fn inspector_header(
    title: &'static str,
    summary: String,
    close: Button,
    cx: &App,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .flex_shrink_0()
        .px(px(20.))
        .py(px(12.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    HEADINGS[0]
                        .apply(div())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(meta().text_color(palette(cx).text.muted).child(summary)),
        )
        .child(close)
}

pub fn mode_button(mode: zevria_foundation::SessionMode, cx: &App) -> ButtonCustomVariant {
    let t = palette(cx);
    let tones = tones(cx);
    let (ink, interaction) = if mode == zevria_foundation::SessionMode::Build {
        (t.workflow.build, tones.build)
    } else {
        (t.workflow.plan, tones.plan)
    };
    ButtonCustomVariant::new(cx)
        .color(ink)
        .foreground(t.surfaces.canvas)
        .hover(interaction.hover)
        .active(interaction.active)
}
pub fn sheet(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .p(px(24.))
        .rounded(px(RADIUS_L))
        .bg(palette(cx).surfaces.overlay)
        .border_1()
        .border_color(tones(cx).hairline)
        .shadow_lg()
}
pub(super) fn sheet_search_field(
    search: &Entity<TextareaState>,
    label: &'static str,
    clear: Option<Button>,
    window: &Window,
    cx: &App,
) -> Div {
    let t = palette(cx);
    let focus = search.read(cx).focus_handle(cx);
    let size = KitSize::Medium;
    let padding = size.input_px();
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
        .pr(if clear.is_some() {
            px(10.)
        } else {
            px(16.) - padding
        })
        // The frameless editor still supplies its own input padding.
        .gap(px(12.) - padding)
        .bg(t.surfaces.panel)
        .rounded(px(RADIUS_M))
        .border_2()
        .border_color(border)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx)
        })
        .child(
            Icon::new(Lucide::Search)
                .size(px(16.))
                .flex_shrink_0()
                .text_color(t.text.secondary),
        )
        .child(
            CHROME
                .apply(Textarea::new(search).with_size(size).appearance(false))
                .aria_label(label)
                .flex_1()
                .min_w_0(),
        )
        .children(clear)
}

pub(super) fn keycap(label: impl Into<SharedString>, cx: &App) -> Div {
    let t = palette(cx);
    LABEL
        .apply(div())
        .min_w(px(26.))
        .px(px(6.))
        .py(px(2.))
        .text_center()
        .whitespace_nowrap()
        .rounded(px(RADIUS_S))
        .bg(t.surfaces.panel)
        .border_1()
        .border_color(tones(cx).hairline)
        .text_color(t.text.primary)
        .child(observed_text(label))
}

pub fn scrim(cx: &App) -> Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(tones(cx).scrim)
        .occlude()
}
pub fn status_color(status: StatusIcon, ink: Hsla, cx: &App) -> Hsla {
    let t = palette(cx);
    match status {
        StatusIcon::Running => ink,
        StatusIcon::Done => t.feedback.success,
        StatusIcon::Failed => t.feedback.error,
        StatusIcon::Denied | StatusIcon::Interrupted => t.feedback.warning,
        StatusIcon::Updated => t.feedback.info,
        _ => t.text.muted,
    }
}

/// Keep the first line below Kit's top-right actions (`top_2()` + an xsmall button).
pub const CODE_BLOCK_TOP_PADDING: f32 = 32.;
pub const CODE_BLOCK_PADDING: f32 = 12.;

fn code_block_style(bg: Hsla) -> StyleRefinement {
    CODE.apply(StyleRefinement::default())
        .bg(bg)
        .rounded(px(RADIUS_M))
        .px(px(CODE_BLOCK_PADDING))
        .pt(px(CODE_BLOCK_TOP_PADDING))
        .pb(px(CODE_BLOCK_PADDING))
        .font_family(MONO_FONT)
}

pub fn markdown(cx: &App, is_document: bool) -> TextViewStyle {
    let t = palette(cx);
    let tone = tones(cx);
    TextViewStyle::default()
        .with_dark(super::theme::mode_is_dark(cx))
        .with_foreground(t.text.primary)
        .with_muted_foreground(t.text.secondary)
        .with_link(t.content.link)
        .with_selection(tone.selection)
        .with_code_background(t.surfaces.panel)
        .with_border(tone.hairline)
        .with_paragraph_gap(rems(12. / CHROME.size))
        .with_heading(move |level| {
            HEADINGS[match level {
                1 => 0,
                2 => 1,
                _ => 2,
            }]
            .apply(StyleRefinement::default())
            .font_family(if is_document { DOCUMENT_FONT } else { UI_FONT })
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.content.heading)
        })
        .with_code_block(code_block_style(t.surfaces.panel))
        .with_inline_code_style(
            CODE.apply(StyleRefinement::default())
                .font_family(MONO_FONT)
                .text_color(t.content.code)
                .bg(t.surfaces.overlay)
                .rounded(px(RADIUS_S))
                .px(px(4.)),
        )
        .with_blockquote_style(
            StyleRefinement::default()
                .border_l_2()
                .border_color(tone.hairline)
                .text_color(t.text.secondary),
        )
        .with_table(
            StyleRefinement::default()
                .border_1()
                .border_color(tone.hairline),
        )
        .with_table_head(
            StyleRefinement::default()
                .bg(t.surfaces.panel)
                .text_color(t.text.secondary),
        )
        .with_table_cell(StyleRefinement::default().border_color(tone.hairline))
}

/// Reasoning is an indented graphite note, never answer-colored Markdown.
pub fn thought_markdown(cx: &App) -> TextViewStyle {
    let t = palette(cx);
    let tone = tones(cx);
    markdown(cx, true)
        .with_foreground(tone.pencil)
        .with_muted_foreground(tone.pencil)
        .with_heading(move |_| {
            PENCIL
                .apply(StyleRefinement::default())
                .font_family(DOCUMENT_FONT)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tone.pencil)
        })
        .with_inline_code_style(
            CODE.apply(StyleRefinement::default())
                .font_family(MONO_FONT)
                .text_color(tone.pencil)
                .bg(t.surfaces.panel)
                .rounded(px(RADIUS_S))
                .px(px(4.)),
        )
        .with_code_block(code_block_style(t.surfaces.panel).text_color(tone.pencil))
        .with_blockquote_style(
            StyleRefinement::default()
                .border_l_2()
                .border_color(tone.hairline)
                .text_color(tone.pencil),
        )
        .with_table_head(
            StyleRefinement::default()
                .bg(t.surfaces.panel)
                .text_color(tone.pencil),
        )
}

pub fn shell_ink(token: ShellToken, t: &ZevriaTheme<Hsla>) -> Hsla {
    match token {
        ShellToken::Program => t.syntax.function,
        ShellToken::Flag | ShellToken::Number | ShellToken::Variable => t.syntax.constant,
        ShellToken::String => t.syntax.string,
        ShellToken::Operator | ShellToken::Keyword => t.syntax.keyword,
        ShellToken::Comment | ShellToken::Routing => t.syntax.comment,
        ShellToken::Assignment => t.text.secondary,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CODE, CODE_BLOCK_PADDING, CODE_BLOCK_TOP_PADDING, DOCUMENT_FONT, HEADINGS, PENCIL,
        SPINNER_PERIOD, focus_ring, markdown, palette, pencil, shell_ink, spinner_transformation,
        status_color, thought_markdown, tones,
    };
    use gpui_kit::{
        Easing, FontWeight, Styled, TestAppContext, TimedTransformation, Transformation, px,
    };
    use std::time::Duration;
    use zevria_presentation::{shell::ShellToken, status_icon::StatusIcon};

    #[test]
    fn spinner_turns_linearly_every_750_ms() {
        let period = Duration::from_millis(750);
        assert_eq!(SPINNER_PERIOD, period);
        assert_eq!(
            spinner_transformation(),
            TimedTransformation::rotation(period, Transformation::default())
                .with_easing(Easing::Linear)
        );
    }

    #[gpui_kit::test]
    fn running_spinners_do_not_schedule_view_frame_callbacks(cx: &mut TestAppContext) {
        use super::{Lucide, running_spinner};
        use crate::ui::assets::AppAssets;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{
            AssetSource, Context, IntoElement, ParentElement, Render, Window, black, div,
        };
        use std::borrow::Cow;

        struct Spinners(Cow<'static, [u8]>);
        impl Render for Spinners {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().flex().children(
                    [12., 14., 24.]
                        .map(|size| running_spinner(px(size), black(), cx).data(&self.0)),
                )
            }
        }

        // Inject the same SVG bytes as production: the test app has no asset source.
        // Isolate spinners from unrelated frame callbacks (e.g. input and virtual lists).
        let bytes = AppAssets
            .load(&Lucide::LoaderCircle.path())
            .unwrap()
            .unwrap();
        for reduce_motion in [false, true] {
            cx.update(|cx| cx.set_reduce_motion(reduce_motion));
            let (_, visual) = cx.add_window_view(|_, _| Spinners(bytes.clone()));
            visual.update(|window, cx| {
                window.render_frame(cx);
                assert_eq!(
                    window.simulate_next_frame(cx),
                    0,
                    "Reduce Motion: {reduce_motion}"
                );
            });
        }
    }

    #[gpui_kit::test]
    fn running_status_icons_use_no_svg_or_frame_callbacks(cx: &mut TestAppContext) {
        use super::{status_icon, step_status};
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{Context, IntoElement, ParentElement, Render, Window, black, div};
        use std::{cell::Cell, rc::Rc};

        struct StatusDots;
        impl Render for StatusDots {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .child(status_icon(StatusIcon::Running, px(12.), black(), cx))
                    .child(step_status(StatusIcon::Running, black(), cx))
            }
        }

        let resolved = Rc::new(Cell::new(0));
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::super::theme::apply(zevria_theme::ZEVRIA_GRAPHITE, cx);
            let resolved = resolved.clone();
            gpui_kit::component::set_icon_resolver(cx, move |_, _| {
                resolved.set(resolved.get() + 1);
                None
            });
        });
        let (_, visual) = cx.add_window_view(|_, _| StatusDots);
        visual.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(resolved.get(), 0, "status dots do not load LoaderCircle");
            assert_eq!(window.simulate_next_frame(cx), 0);
        });
    }

    #[gpui_kit::test]
    fn markdown_voices_use_the_type_scale_and_semantic_inks(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::super::theme::apply(zevria_theme::ZEVRIA_GRAPHITE, cx);
            let t = palette(cx);
            let tone = tones(cx);
            let pencil_ink = tone.pencil;
            let mut preview = pencil(cx);
            let preview = &preview.style().text;
            assert_eq!(preview.color, Some(pencil_ink));
            assert_eq!(preview.font_family, Some(DOCUMENT_FONT.into()));
            assert_eq!(preview.font_size, Some(px(PENCIL.size).into()));
            assert_eq!(preview.line_height, Some(px(PENCIL.leading).into()));
            assert_eq!(preview.font_style, None);

            let answer = markdown(cx, false);
            let thought = thought_markdown(cx);
            assert_eq!(answer.foreground(), t.text.primary);
            assert_eq!(thought.foreground(), pencil_ink);
            assert_eq!(thought.muted_foreground(), pencil_ink);
            assert_eq!(thought.link(), t.content.link);
            for view in [&answer, &thought] {
                let table = view.table();
                let border = Some(px(1.).into());
                assert_eq!(table.border_widths.top, border);
                assert_eq!(table.border_widths.right, border);
                assert_eq!(table.border_widths.bottom, border);
                assert_eq!(table.border_widths.left, border);
                assert_eq!(table.border_color, Some(tone.hairline));
                assert_eq!(table.background, None);
                assert_eq!(view.table_cell().border_color, Some(tone.hairline));
            }
            for (style, ink) in [
                (answer.table_head(), t.text.secondary),
                (thought.table_head(), pencil_ink),
            ] {
                assert_eq!(style.text.color, Some(ink));
                assert_eq!(style.text.font_weight, None);
                assert_eq!(style.background, Some(t.surfaces.panel.into()));
            }
            for level in 1..=6 {
                let heading = answer.heading(level);
                assert_eq!(heading.text.color, Some(t.content.heading));
                assert_eq!(
                    heading.text.font_size,
                    Some(px(HEADINGS[(level as usize - 1).min(2)].size).into())
                );
                let note = thought.heading(level);
                assert_eq!(note.text.color, Some(pencil_ink));
                assert_eq!(note.text.font_size, Some(px(PENCIL.size).into()));
                assert_eq!(note.text.line_height, Some(px(PENCIL.leading).into()));
                assert_eq!(note.text.font_weight, Some(FontWeight::SEMIBOLD));
                assert_eq!(note.text.font_style, None);
            }
            for code in [answer.code_block(), thought.code_block()] {
                let pad = Some(px(CODE_BLOCK_PADDING).into());
                assert_eq!(code.padding.top, Some(px(CODE_BLOCK_TOP_PADDING).into()));
                assert_eq!(code.padding.bottom, pad);
                assert_eq!(code.padding.left, pad);
                assert_eq!(code.padding.right, pad);
            }
            for code in [thought.code_block(), thought.inline_code_style()] {
                assert_eq!(code.text.color, Some(pencil_ink));
                assert_eq!(code.text.font_size, Some(px(CODE.size).into()));
                assert_eq!(code.background, Some(t.surfaces.panel.into()));
            }
            assert_eq!(
                status_color(StatusIcon::Done, t.text.primary, cx),
                t.feedback.success
            );
            assert_eq!(shell_ink(ShellToken::Program, &t), t.syntax.function);
            assert_eq!(shell_ink(ShellToken::Routing, &t), t.syntax.comment);
            let mut ring = focus_ring(6., cx);
            assert_eq!(ring.style().corner_radii.top_left, Some(px(10.).into()));
        });
    }
}
