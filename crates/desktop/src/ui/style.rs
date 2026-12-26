//! Desktop design primitives. Geometry and typography are shared by the log and its next line.
use super::theme::{palette, tones};
use crate::actions::Shortcut;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::{TestTextExt, text::TextViewStyle};
use gpui_kit::component::{
    Icon, IconName, Sizable, Size as KitSize,
    button::{Button, ButtonVariants},
    input::{Textarea, TextareaState},
    resolve_icon_path,
};
use gpui_kit::{prelude::*, *};
use std::{f32::consts::TAU, sync::Arc, time::Duration};
use zevria_presentation::{shell::ShellToken, status_icon::StatusIcon};

// Shared chrome dimensions in logical pixels. Keep pane budgets and hit
// targets separate from this spacing scale even when the values coincide.
pub const SPACE_XXS: f32 = 2.;
pub const SPACE_XS: f32 = 4.;
pub const SPACE_S: f32 = 6.;
pub const SPACE_M: f32 = 8.;
pub const SPACE_L: f32 = 12.;
pub const SPACE_XL: f32 = 16.;
pub const ICON_SMALL: f32 = 12.;
pub const ICON_INLINE: f32 = 14.;
pub const ICON_ACTION: f32 = 16.;
pub const CONTROL_FOCUS_OUTSET: f32 = 2.;
const SHEET_FOCUS_OUTSET: f32 = 4.;
pub const INSPECTOR_INSET: f32 = 20.;
pub const SIDE_COLUMN_INSET: f32 = 12.;

pub const SIDEBAR: f32 = 256.;
pub const SIDEBAR_MIN: f32 = 220.;
pub const SIDEBAR_MAX: f32 = 480.;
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
/// Paint outside the bounds without changing the measured size.
pub(super) fn focus_outline(radius: f32, outset: f32, cx: &App) -> Div {
    div()
        .absolute()
        .inset(px(-outset))
        .rounded(px(radius + outset))
        .border_2()
        .border_color(tones(cx).focus)
}

pub(super) fn focus_ring(radius: f32, cx: &App) -> Div {
    focus_outline(radius, SHEET_FOCUS_OUTSET, cx)
}

pub(super) fn control_focus_ring(
    id: &'static str,
    radius: f32,
    outset: f32,
    cx: &App,
) -> impl IntoElement + use<> {
    focus_outline(radius, outset, cx).id(id).test_support()
}

/// Geometry shared by the explorer and Git trees. Each guide runs through
/// the center of the ancestor disclosure slot, including on leaf rows.
#[derive(Clone, Copy)]
pub(super) struct TreeIndent {
    pub step: f32,
}

impl TreeIndent {
    pub const COMPACT: Self = Self { step: 12. };
    pub const ROW_HEIGHT: f32 = 24.;
    pub const INSET: f32 = 6.;
    pub const DISCLOSURE: f32 = 12.;
    pub const FILE_ICON: f32 = 13.;
    pub const ICON_GAP: f32 = 3.;

    pub fn width(self, depth: usize) -> f32 {
        depth as f32 * self.step
    }

    fn guide_x(self, level: usize) -> f32 {
        Self::INSET + self.width(level) + Self::DISCLOSURE / 2.
    }

    pub fn guides(self, depth: usize, color: Hsla) -> impl Iterator<Item = Div> {
        (0..depth).map(move |level| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(self.guide_x(level)))
                .w(px(1.))
                .bg(color)
        })
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn tree_guides_center_on_ancestor_disclosures() {
    assert_eq!(TreeIndent::COMPACT.guide_x(0), 12.);
    assert_eq!(TreeIndent::COMPACT.guide_x(2), 36.);
    assert_eq!(TreeIndent { step: 16. }.guide_x(2), 44.);
}

pub fn step_icon(icon: Lucide, ink: Hsla) -> Icon {
    Icon::new(icon).size(px(ICON_INLINE)).text_color(ink)
}

pub const SPINNER_PERIOD: Duration = Duration::from_millis(750);

/// Linear 750 ms rotation locked to GPUI's shared synced animation clock.
pub fn spinner_animation() -> Animation {
    Animation::new(SPINNER_PERIOD).repeat_synced()
}

#[derive(Clone, PartialEq)]
struct SpinnerSpec {
    path: SharedString,
    data: Option<Arc<[u8]>>,
    size: DefiniteLength,
    ink: Hsla,
}

struct SpinnerView {
    spec: SpinnerSpec,
}

impl Render for SpinnerView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut icon = svg()
            .flex_shrink_0()
            .size(self.spec.size)
            .text_color(self.spec.ink);
        if let Some(data) = &self.spec.data {
            icon = icon.data(data);
        } else {
            icon = icon.path(self.spec.path.clone());
        }
        icon.with_animation("spin", spinner_animation(), |icon, delta| {
            icon.with_transformation(Transformation::rotate(Radians(delta.clamp(0., 1.) * TAU)))
        })
    }
}

struct SpinnerElementState {
    view: Entity<SpinnerView>,
    spec: SpinnerSpec,
}

/// Phase-locked SVG spinner isolated in its own child view so `gpui-fast`
/// splices only the SVG on animation ticks without re-rendering the host view.
///
/// Using per-frame `with_animation` rather than `Svg::with_timed_transformation`
/// avoids a `gpui-fast 0.1.24` bug where `rounded_clip_scene::compile` clears
/// `Scene.animations` whenever any rounded `overflow_hidden` clip is present in
/// the window.
pub struct SyncedSpinner {
    id: ElementId,
    spec: SpinnerSpec,
}

impl SyncedSpinner {
    fn new(
        id: impl Into<ElementId>,
        path: SharedString,
        size: impl Into<DefiniteLength>,
        ink: Hsla,
    ) -> Self {
        Self {
            id: id.into(),
            spec: SpinnerSpec {
                path,
                data: None,
                size: size.into(),
                ink,
            },
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn data(mut self, data: &[u8]) -> Self {
        self.spec.data = Some(Arc::from(data));
        self
    }
}

impl Element for SyncedSpinner {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let global_id = global_id.expect("SyncedSpinner always has an element id");
        let spec = self.spec.clone();
        window.with_element_state(global_id, |state: Option<SpinnerElementState>, window| {
            let state = match state {
                Some(mut state) => {
                    if state.spec != spec {
                        state.spec = spec.clone();
                        state.view.update(cx, |view, cx| {
                            view.spec = spec;
                            cx.notify();
                        });
                    }
                    state
                }
                None => SpinnerElementState {
                    view: cx.new(|_| SpinnerView { spec: spec.clone() }),
                    spec,
                },
            };
            let mut element = state.view.clone().into_any_element();
            let layout_id = element.request_layout(window, cx);
            ((layout_id, element), state)
        })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Rotates `LoaderCircle` in an isolated child view on GPUI's shared synced
/// animation clock and freezes it at `0°` under Reduce Motion.
pub fn running_spinner(size: Pixels, ink: Hsla, cx: &App) -> SyncedSpinner {
    SyncedSpinner::new(
        "running-spinner",
        resolve_icon_path(Lucide::LoaderCircle.path(), cx),
        size,
        ink,
    )
}

/// Static active indicator centered in the same box as a status icon.
pub fn active_dot(size: Pixels, ink: Hsla) -> Div {
    let dot = if size <= px(ICON_SMALL) {
        px(5.)
    } else {
        px(6.)
    };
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
    status_icon(status, px(ICON_INLINE), ink, cx)
}

pub(super) fn inspector_status(status: StatusIcon, ink: Hsla, cx: &App) -> AnyElement {
    let glyph = match status {
        StatusIcon::Done | StatusIcon::Updated => Lucide::CircleCheck,
        StatusIcon::Interrupted | StatusIcon::Dismissed => Lucide::CircleMinus,
        _ => return status_icon(status, px(ICON_SMALL), ink, cx),
    };
    Icon::new(glyph)
        .size(px(ICON_SMALL))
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
        .gap(px(SPACE_XS))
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
    const TNUM: FontFeatureTag = FontFeatureTag::expect_valid(*b"tnum");
    FontFeatures::new([(TNUM, 1)])
}
pub fn group_label(text: impl Into<SharedString>, cx: &App) -> Div {
    LABEL
        .apply(div())
        .text_color(palette(cx).text.muted)
        .px(px(10.))
        .pt(px(SPACE_XXS))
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
        .px(px(SPACE_S))
        .py(px(SPACE_XXS))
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

/// Minimum visible spin duration after manually clicking a refresh button, so
/// even fast local refreshes give unmistakable feedback that the click ran.
pub const REFRESH_FEEDBACK_MIN_DURATION: Duration = Duration::from_millis(600);

/// Ephemeral minimum-duration spin state for a manual refresh click.
#[derive(Default)]
pub struct RefreshFeedback {
    active: bool,
    generation: u64,
    reset: Option<Task<()>>,
}

impl RefreshFeedback {
    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.active = false;
        self.reset = None;
    }

    pub fn trigger<V: 'static>(
        &mut self,
        cx: &mut Context<V>,
        select: impl Fn(&mut V) -> &mut Self + 'static,
    ) {
        self.clear();
        self.active = true;
        let generation = self.generation;
        self.reset = Some(cx.spawn(async move |owner, cx| {
            cx.background_executor()
                .timer(REFRESH_FEEDBACK_MIN_DURATION)
                .await;
            let _ = owner.update(cx, |this, cx| {
                let feedback = select(this);
                if feedback.generation == generation {
                    feedback.clear();
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

/// Icon-only refresh button that rotates its `RotateCw` glyph in an isolated
/// child view on GPUI's shared synced animation clock while `refreshing` is
/// true, without shifting button bounds or re-rendering the host view.
pub fn refresh_icon_button(
    id: impl Into<ElementId>,
    refreshing: bool,
    idle_label: impl Into<SharedString>,
    refreshing_label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    build_refresh_icon_button(id, refreshing, idle_label, refreshing_label, None, cx)
}

fn build_refresh_icon_button(
    id: impl Into<ElementId>,
    refreshing: bool,
    idle_label: impl Into<SharedString>,
    refreshing_label: impl Into<SharedString>,
    svg_data: Option<&[u8]>,
    cx: &App,
) -> Button {
    if !refreshing {
        return icon_button(id, Lucide::RotateCw, idle_label);
    }
    let name = refreshing_label.into();
    let mut spinner = SyncedSpinner::new(
        "refresh-spinner",
        resolve_icon_path(Lucide::RotateCw.path(), cx),
        rems(0.75),
        palette(cx).text.primary,
    );
    if let Some(bytes) = svg_data {
        spinner = spinner.data(bytes);
    }
    Button::new(id)
        .ghost()
        .xsmall()
        .size_5()
        .p_0()
        .tooltip(name.clone())
        .accessibility_label(name)
        .child(spinner)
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
        .px(px(INSPECTOR_INSET))
        .py(px(SPACE_L))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_XXS))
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

pub(super) fn button_key_hint(shortcut: Shortcut, fg: Hsla) -> Div {
    META.apply(div())
        .font_features(tnum())
        .px(px(5.))
        .py(px(1.))
        .rounded(px(RADIUS_S))
        .bg(fg.alpha(0.16))
        .text_color(fg)
        .child(shortcut.label())
}
pub fn sheet(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_XL))
        .p(px(24.))
        .rounded(px(RADIUS_L))
        .bg(palette(cx).surfaces.overlay)
        .border_1()
        .border_color(tones(cx).hairline)
        .shadow_lg()
}
/// Centered search sheets leave headroom for the focus ring and shadow.
pub(super) fn search_sheet(window: &Window, cx: &App) -> Div {
    const MAX_WIDTH_RATIO: f32 = 0.92;
    const VERTICAL_MARGIN: f32 = 18.;
    sheet(cx)
        .max_w(relative(MAX_WIDTH_RATIO))
        .max_h((window.viewport_size().height - px(2. * VERTICAL_MARGIN)).max(px(0.)))
        .min_h_0()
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
        .pl(px(SPACE_XL))
        .pr(if clear.is_some() {
            px(10.)
        } else {
            px(SPACE_XL) - padding
        })
        // The frameless editor still supplies its own input padding.
        .gap(px(SPACE_L) - padding)
        .bg(t.surfaces.panel)
        .rounded(px(RADIUS_M))
        .border_2()
        .border_color(border)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx)
        })
        .child(
            Icon::new(Lucide::Search)
                .size(px(ICON_ACTION))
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
        .px(px(SPACE_S))
        .py(px(SPACE_XXS))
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
                .px(px(SPACE_XS)),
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
                .px(px(SPACE_XS)),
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

pub fn shell_ink(token: ShellToken, cx: &App) -> Hsla {
    let t = palette(cx);
    let s = tones(cx).syntax;
    match token {
        ShellToken::Program => s.function,
        ShellToken::Flag | ShellToken::Number | ShellToken::Variable => s.constant,
        ShellToken::String => s.string,
        ShellToken::Operator | ShellToken::Keyword => s.keyword,
        ShellToken::Comment | ShellToken::Routing => s.comment,
        ShellToken::Assignment => t.text.secondary,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CODE, CODE_BLOCK_PADDING, CODE_BLOCK_TOP_PADDING, DOCUMENT_FONT, HEADINGS, PENCIL,
        SPINNER_PERIOD, focus_ring, markdown, palette, pencil, shell_ink, spinner_animation,
        status_color, thought_markdown, tones,
    };
    use gpui_kit::{FontWeight, MonochromeSprite, Scene, Styled, TestAppContext, px};
    use std::time::Duration;
    use zevria_presentation::{shell::ShellToken, status_icon::StatusIcon};

    fn collect_scene_sprites(scene: &Scene, out: &mut Vec<MonochromeSprite>) {
        out.extend(scene.monochrome_sprites.iter().copied());
        for frame in &scene.layers.frames {
            if let Some(child) = frame.content.scene() {
                collect_scene_sprites(child, out);
            }
        }
    }

    fn assert_rotation_matrix_close(actual: [[f32; 2]; 2], expected: [[f32; 2]; 2], context: &str) {
        for (row_idx, (actual_row, expected_row)) in actual.iter().zip(expected.iter()).enumerate()
        {
            for (col_idx, (&a, &e)) in actual_row.iter().zip(expected_row.iter()).enumerate() {
                assert!(
                    (a - e).abs() < 1e-3,
                    "{context}: rotation_scale[{row_idx}][{col_idx}] = {a}, expected {e} (actual={actual:?})"
                );
            }
        }
    }

    #[test]
    fn spinner_turns_linearly_every_750_ms() {
        let period = Duration::from_millis(750);
        let animation = spinner_animation();
        assert_eq!(SPINNER_PERIOD, period);
        assert_eq!(animation.duration, period);
        assert!(!animation.oneshot);
        assert!(animation.synced);
        for delta in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
            assert!(((animation.easing)(delta) - delta).abs() < 1e-6);
        }
    }

    #[gpui_kit::test]
    fn running_spinners_rotate_alongside_rounded_clips_without_rerendering_host(
        cx: &mut TestAppContext,
    ) {
        use super::{Lucide, running_spinner};
        use crate::ui::assets::AppAssets;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{
            AssetSource, Context, IntoElement, ParentElement, Render, Window, black, div,
        };
        use std::{borrow::Cow, cell::Cell, rc::Rc};

        struct Spinners {
            bytes: Cow<'static, [u8]>,
            host_renders: Rc<Cell<usize>>,
        }
        impl Render for Spinners {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.host_renders.set(self.host_renders.get() + 1);
                div()
                    .flex()
                    .gap_2()
                    // A sibling rounded overflow_hidden container triggers
                    // `gpui-fast`'s `rounded_clip_scene::compile`.
                    .child(
                        div()
                            .size(px(24.))
                            .rounded(px(8.))
                            .overflow_hidden()
                            .bg(black()),
                    )
                    .children([12., 14., 24.].into_iter().enumerate().map(|(ix, size)| {
                        running_spinner(px(size), black(), cx)
                            .id(("spinner", ix))
                            .data(&self.bytes)
                    }))
            }
        }

        let bytes = AppAssets
            .load(&Lucide::LoaderCircle.path())
            .unwrap()
            .unwrap();

        // Reduce Motion off: spinners rotate in phase without re-rendering the host view.
        cx.update(|cx| cx.set_reduce_motion(false));
        let host_renders = Rc::new(Cell::new(0));
        let (_, visual) = cx.add_window_view({
            let bytes = bytes.clone();
            let host_renders = host_renders.clone();
            move |_, _| Spinners {
                bytes,
                host_renders,
            }
        });
        let initial_renders = visual.update(|window, _cx| {
            let mut sprites = Vec::new();
            collect_scene_sprites(window.painted_scene(), &mut sprites);
            assert_eq!(sprites.len(), 3, "expected 3 painted spinner sprites");
            host_renders.get()
        });

        for (step, expected) in [
            ("quarter turn", [[0.0, -1.0], [1.0, 0.0]]),
            ("half turn", [[-1.0, 0.0], [0.0, -1.0]]),
        ] {
            visual.executor().advance_clock(SPINNER_PERIOD / 4);
            visual.update(|window, cx| {
                assert_eq!(
                    window.simulate_next_frame(cx),
                    3,
                    "{step}: each mounted spinner view schedules exactly one frame callback"
                );
                // Draw without `window.refresh()` to mirror real vsync ticks so
                // `gpui-fast`'s `fast::splice` path is exercised.
                window.draw(cx).clear(cx);
                assert_eq!(
                    host_renders.get(),
                    initial_renders,
                    "{step}: spliced spinner animation ticks must not re-render the host view"
                );
                let mut sprites = Vec::new();
                collect_scene_sprites(window.painted_scene(), &mut sprites);
                assert_eq!(sprites.len(), 3);
                for (ix, sprite) in sprites.iter().enumerate() {
                    assert_rotation_matrix_close(
                        sprite.transformation.rotation_scale,
                        expected,
                        &format!("{step} sprite {ix}"),
                    );
                }
            });
        }

        // Reduce Motion on: spinners freeze at 0° and schedule no frame callbacks.
        cx.update(|cx| cx.set_reduce_motion(true));
        let (_, reduced_visual) = cx.add_window_view({
            let bytes = bytes.clone();
            move |_, _| Spinners {
                bytes,
                host_renders: Rc::new(Cell::new(0)),
            }
        });
        reduced_visual.executor().advance_clock(SPINNER_PERIOD / 4);
        reduced_visual.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "Reduce Motion must schedule zero spinner frame callbacks"
            );
            let mut sprites = Vec::new();
            collect_scene_sprites(window.painted_scene(), &mut sprites);
            assert_eq!(sprites.len(), 3);
            let identity = [[1.0, 0.0], [0.0, 1.0]];
            for (ix, sprite) in sprites.iter().enumerate() {
                assert_rotation_matrix_close(
                    sprite.transformation.rotation_scale,
                    identity,
                    &format!("reduced motion sprite {ix}"),
                );
            }
        });
    }

    #[gpui_kit::test]
    fn refresh_icon_button_rotates_inside_rounded_button_without_rerendering_host(
        cx: &mut TestAppContext,
    ) {
        use super::{Lucide, build_refresh_icon_button};
        use crate::ui::assets::AppAssets;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AssetSource, Context, IntoElement, ParentElement, Render, Window, div};
        use std::{borrow::Cow, cell::Cell, rc::Rc};

        cx.update(gpui_kit::init);
        cx.update(|cx| super::super::theme::apply(zevria_theme::ZEVRIA_GRAPHITE, cx));

        let bytes = AppAssets.load(&Lucide::RotateCw.path()).unwrap().unwrap();

        struct RefreshButtons {
            bytes: Cow<'static, [u8]>,
            spinning: bool,
            host_renders: Rc<Cell<usize>>,
        }
        impl Render for RefreshButtons {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.host_renders.set(self.host_renders.get() + 1);
                div()
                    .flex()
                    .child(build_refresh_icon_button(
                        "refresh-idle",
                        false,
                        "Refresh",
                        "Refreshing…",
                        Some(&self.bytes),
                        cx,
                    ))
                    .child(build_refresh_icon_button(
                        "refresh-spinning",
                        self.spinning,
                        "Refresh",
                        "Refreshing…",
                        Some(&self.bytes),
                        cx,
                    ))
            }
        }

        cx.update(|cx| cx.set_reduce_motion(false));
        let host_renders = Rc::new(Cell::new(0));
        let (view, visual) = cx.add_window_view({
            let bytes = bytes.clone();
            let host_renders = host_renders.clone();
            move |_, _| RefreshButtons {
                bytes,
                spinning: true,
                host_renders,
            }
        });
        let initial_renders = visual.update(|window, _cx| {
            let idle = window.find("refresh-idle").bounds().size;
            let spinning = window.find("refresh-spinning").bounds().size;
            assert_eq!(
                idle, spinning,
                "spinning refresh button must match idle bounds"
            );
            host_renders.get()
        });

        for (step, expected) in [
            ("quarter turn", [[0.0, -1.0], [1.0, 0.0]]),
            ("half turn", [[-1.0, 0.0], [0.0, -1.0]]),
        ] {
            visual.executor().advance_clock(SPINNER_PERIOD / 4);
            visual.update(|window, cx| {
                assert_eq!(window.simulate_next_frame(cx), 1, "{step}");
                window.draw(cx).clear(cx);
                assert_eq!(
                    host_renders.get(),
                    initial_renders,
                    "{step}: refresh button animation ticks must not re-render the host view"
                );
                let mut sprites = Vec::new();
                collect_scene_sprites(window.painted_scene(), &mut sprites);
                assert!(
                    sprites.iter().any(|sprite| {
                        let [[a, b], [c, d]] = sprite.transformation.rotation_scale;
                        (a - expected[0][0]).abs() < 1e-3
                            && (b - expected[0][1]).abs() < 1e-3
                            && (c - expected[1][0]).abs() < 1e-3
                            && (d - expected[1][1]).abs() < 1e-3
                    }),
                    "{step}: expected rotated RotateCw sprite inside Button's rounded clip, got: {sprites:?}"
                );
            });
        }

        // Stopping refresh unmounts the spinner view and stops scheduling future frames.
        visual.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.spinning = false;
                cx.notify();
            });
            window.draw(cx).clear(cx);
            // Drain the pending callback queued by the last spinning frame.
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);
        });

        // Reduce Motion freezes the refresh button spinner with zero frame callbacks.
        cx.update(|cx| cx.set_reduce_motion(true));
        let (_, reduced_visual) = cx.add_window_view({
            let bytes = bytes.clone();
            move |_, _| RefreshButtons {
                bytes,
                spinning: true,
                host_renders: Rc::new(Cell::new(0)),
            }
        });
        reduced_visual.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);
        });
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
            assert_eq!(shell_ink(ShellToken::Program, cx), tone.syntax.function);
            assert_eq!(shell_ink(ShellToken::Routing, cx), tone.syntax.comment);
            let mut ring = focus_ring(6., cx);
            assert_eq!(ring.style().corner_radii.top_left, Some(px(10.).into()));
        });
    }
}
