//! Native `svg` fenced code block renderer for the Markdown file viewer.
use super::diagram_rasters::{self, MAX_SVG_BYTES, Raster, SvgKey};
use crate::ui::{
    style,
    svg_preview::svg_accessibility,
    theme::{color, palette, tones},
};
use gpui_kit::{
    accesskit::Role,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};
use std::sync::Arc;

#[derive(Default)]
struct BlockState {
    show_source: bool,
    resident: Option<(SvgKey, Entity<Raster>)>,
}

pub(super) fn render(
    source: Arc<str>,
    range_start: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    div()
        .id(("svg-fence", range_start))
        .test_support()
        .w_full()
        .min_w_0()
        .child({
            let state = window.use_keyed_state(("preview-svg-block", range_start), cx, |_, _| {
                BlockState::default()
            });
            let show_source = state.read(cx).show_source;
            let scale = window.scale_factor();
            let mut can_switch = false;

            let body = if source.len() > MAX_SVG_BYTES {
                source_body(
                    &source,
                    Some("SVG is too large to preview. Showing source."),
                    cx,
                )
            } else if show_source {
                can_switch = true;
                source_body(&source, None, cx)
            } else {
                let key = SvgKey::new(source.clone(), scale);
                let cached = state
                    .read(cx)
                    .resident
                    .as_ref()
                    .filter(|(current, _)| current == &key)
                    .map(|(_, raster)| raster.clone());
                let resolved = if let Some(raster) = cached {
                    Some(Some(raster))
                } else {
                    let result = diagram_rasters::request_svg_refresh(key.clone(), cx);
                    if let Some(Some(raster)) = &result {
                        state.update(cx, |s, _| {
                            s.resident = Some((key, raster.clone()));
                        });
                    }
                    result
                };
                match resolved {
                    Some(Some(raster)) => {
                        can_switch = true;
                        let raster_ref = raster.read(cx);
                        let size = raster_ref.image.size(0);
                        let w = i32::from(size.width).max(1) as f32;
                        let h = i32::from(size.height).max(1) as f32;
                        let (label, description) = svg_accessibility(raster_ref, "SVG diagram");
                        div()
                            .flex()
                            .w_full()
                            .min_w_0()
                            .items_start()
                            .justify_center()
                            .px(px(style::CODE_BLOCK_PADDING))
                            .pt(px(2.))
                            .pb(px(style::CODE_BLOCK_PADDING))
                            .child(
                                div()
                                    .id("svg-preview")
                                    .test_support()
                                    .w(px(w / scale))
                                    .max_w_full()
                                    .aspect_ratio(w / h)
                                    .bg(color(zevria_theme::ZEVRIA_GRAPHITE_LIGHT.surfaces.canvas))
                                    .role(Role::Image)
                                    .aria_label(label)
                                    .when_some(description, |el, desc| el.aria_description(desc))
                                    .child(
                                        img(raster_ref.image.clone())
                                            .size_full()
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            )
                            .into_any_element()
                    }
                    Some(None) => source_body(
                        &source,
                        Some("SVG preview unavailable. Showing source."),
                        cx,
                    ),
                    None => {
                        can_switch = true;
                        status(
                            "svg-rendering",
                            "Rendering SVG…",
                            palette(cx).text.secondary,
                        )
                        .into_any_element()
                    }
                }
            };

            let p = palette(cx);
            div()
                .w_full()
                .min_w_0()
                .rounded(px(style::RADIUS_M))
                .border_1()
                .border_color(tones(cx).hairline)
                .bg(p.surfaces.panel)
                .child(
                    div()
                        .id("svg-toolbar")
                        .test_support()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(4.))
                        .font_family(style::UI_FONT)
                        .child(style::meta().text_color(p.text.muted).child("svg"))
                        .when(can_switch, |bar| {
                            let state = state.clone();
                            bar.child(
                                style::LABEL
                                    .apply(Button::new("svg-mode").ghost().xsmall())
                                    .w(px(60.))
                                    .label(if show_source { "Preview" } else { "Source" })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        state.update(cx, |s, cx| {
                                            s.show_source = !s.show_source;
                                            if s.show_source {
                                                s.resident = None;
                                            }
                                            cx.notify();
                                        });
                                    }),
                            )
                        })
                        .child(style::KeyedCopyButton::new(
                            "copy-svg",
                            SharedString::from(source.clone()),
                            "Copy SVG source",
                            "Copied SVG source",
                        )),
                )
                .child(body)
        })
        .into_any_element()
}

fn status(id: &'static str, text: &'static str, ink: Hsla) -> impl IntoElement {
    style::meta()
        .id(id)
        .test_support()
        .font_family(style::UI_FONT)
        .text_color(ink)
        .px(px(style::CODE_BLOCK_PADDING))
        .pb(px(style::CODE_BLOCK_PADDING))
        .child(text)
}

fn source_body(source: &Arc<str>, warning: Option<&'static str>, cx: &App) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .children(warning.map(|text| status("svg-unavailable", text, palette(cx).feedback.warning)))
        .child(
            div()
                .id("svg-source")
                .test_support()
                .min_w_0()
                .w_full()
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .px(px(style::CODE_BLOCK_PADDING))
                .pb(px(style::CODE_BLOCK_PADDING))
                .child(
                    style::mono()
                        .whitespace_nowrap()
                        .child(SharedString::from(source.clone())),
                ),
        )
        .into_any_element()
}
