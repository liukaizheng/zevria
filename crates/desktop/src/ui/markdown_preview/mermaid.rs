//! In-process Mermaid layout and native, scale-aware SVG raster cache.
use super::svg;
use crate::ui::{style, theme::palette};
use gpui_kit::{
    component::Sizable,
    component::button::{Button, ButtonVariants},
    prelude::*,
    *,
};
use mermaid_rs_renderer::{LayoutConfig, Theme, compute_layout, parse_mermaid, render_svg};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

const MAX_SOURCE: usize = 32 * 1024;
const MAX_SVG: usize = 2 * 1024 * 1024;
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 128;
const MAX_PENDING: usize = 4;
const UNAVAILABLE: &str = "This diagram could not be rendered. Showing Mermaid source.";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    source: Arc<str>,
    colors: [u32; 7],
    scale: u32,
}

fn rgb(color: Hsla) -> u32 {
    let color = Rgba::from(color);
    let [r, g, b] = [color.r, color.g, color.b].map(|x| (x.clamp(0., 1.) * 255.).round() as u32);
    (r << 16) | (g << 8) | b
}

impl Key {
    fn new(source: Arc<str>, window: &Window, cx: &App) -> Self {
        let p = palette(cx);
        Self {
            source,
            colors: [
                p.surfaces.panel,
                p.surfaces.canvas,
                p.surfaces.border,
                p.text.primary,
                p.text.secondary,
                p.workflow.build,
                p.workflow.plan,
            ]
            .map(rgb),
            scale: window.scale_factor().to_bits(),
        }
    }

    fn theme(&self) -> Theme {
        let [panel, canvas, border, text, muted, build, plan] =
            self.colors.map(|c| format!("#{c:06x}"));
        Theme {
            font_family: "sans-serif".to_owned(),
            primary_color: panel.clone(),
            primary_border_color: muted.clone(),
            primary_text_color: text.clone(),
            text_color: text.clone(),
            line_color: muted.clone(),
            background: canvas.clone(),
            secondary_color: build.clone(),
            tertiary_color: plan.clone(),
            cluster_background: panel.clone(),
            cluster_border: border.clone(),
            edge_label_background: canvas.clone(),
            sequence_actor_fill: panel.clone(),
            sequence_actor_border: muted.clone(),
            sequence_actor_line: muted.clone(),
            sequence_note_fill: canvas.clone(),
            sequence_note_border: plan.clone(),
            sequence_activation_fill: panel,
            sequence_activation_border: build.clone(),
            pie_title_text_color: text.clone(),
            pie_section_text_color: text.clone(),
            pie_legend_text_color: text.clone(),
            pie_stroke_color: border.clone(),
            pie_outer_stroke_color: border.clone(),
            git_commit_label_color: text.clone(),
            git_commit_label_background: canvas.clone(),
            git_tag_label_color: text,
            git_tag_label_background: canvas,
            git_tag_label_border: border,
            ..Theme::modern()
        }
    }

    fn raster(&self, renderer: SvgRenderer) -> Option<Arc<RenderImage>> {
        if self.source.len() > MAX_SOURCE || self.source.lines().count() > 512 {
            return None;
        }
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let parsed = parse_mermaid(&self.source).ok()?;
            let graph = parsed.graph;
            // Dense graphs can cost much more to lay out than their source size suggests.
            if graph.nodes.len() > 192 || graph.edges.len() > 384 || graph.subgraphs.len() > 48 {
                return None;
            }
            let theme = self.theme();
            let config = LayoutConfig::default();
            let layout = compute_layout(&graph, &theme, &config);
            let svg = render_svg(&layout, &theme, &config);
            if svg.len() > MAX_SVG {
                return None;
            }
            svg::render(svg.as_bytes(), renderer, f32::from_bits(self.scale), false)
        }))
        .ok()
        .flatten()
    }
}

type Raster = Option<Arc<RenderImage>>; // Failures are cached too.

#[derive(Default)]
pub(super) struct MermaidRasters {
    entries: VecDeque<(Key, Raster, usize)>,
    pending: HashSet<Key>,
    bytes: usize,
}
impl Global for MermaidRasters {}

impl MermaidRasters {
    fn lookup(&mut self, key: &Key) -> Option<Raster> {
        let index = self
            .entries
            .iter()
            .position(|(candidate, _, _)| candidate == key)?;
        let entry = self.entries.remove(index)?;
        let value = entry.1.clone();
        self.entries.push_back(entry);
        Some(value)
    }

    fn insert(&mut self, key: Key, value: Raster) -> Vec<Arc<RenderImage>> {
        self.pending.remove(&key);
        let cost = key.source.len()
            + value
                .as_ref()
                .and_then(|image| image.as_bytes(0))
                .map_or(0, <[u8]>::len);
        self.entries.push_back((key, value, cost));
        self.bytes += cost;
        let mut evicted = Vec::new();
        while self.entries.len() > MAX_CACHE_ENTRIES || self.bytes > MAX_CACHE_BYTES {
            let (_, image, cost) = self.entries.pop_front().unwrap();
            self.bytes -= cost;
            evicted.extend(image);
        }
        evicted
    }

    fn request(key: Key, cx: &mut App) -> Option<Raster> {
        let cache = cx.default_global::<Self>();
        if let Some(result) = cache.lookup(&key) {
            return Some(result);
        }
        if cache.pending.len() < MAX_PENDING && cache.pending.insert(key.clone()) {
            let renderer = cx.svg_renderer();
            let work = cx.background_spawn({
                let key = key.clone();
                async move { key.raster(renderer) }
            });
            cx.spawn(async move |cx| {
                let image = work.await;
                cx.update(|cx| {
                    let evicted = cx.global_mut::<Self>().insert(key, image);
                    for image in evicted {
                        cx.drop_image(image, None);
                    }
                    cx.refresh_windows();
                });
            })
            .detach();
        }
        None
    }
}

pub(super) fn render(
    source: Arc<str>,
    range_start: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let p = palette(cx);
    let scale = window.scale_factor();
    div()
        .id(("mermaid", range_start))
        .w_full()
        .child({
            // Parent ID plus range separates identical diagrams in one document.
            let show_source =
                window.use_keyed_state(("mermaid-source", range_start), cx, |_, _| false);
            let source_shown = *show_source.read(cx);
            let raster = if source_shown {
                None
            } else if source.len() > MAX_SOURCE {
                Some(None)
            } else {
                MermaidRasters::request(Key::new(source.clone(), window, cx), cx)
            };
            let error = matches!(raster, Some(None));
            let header = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(4.))
                .border_b_1()
                .border_color(p.surfaces.border)
                .child(
                    style::meta()
                        .flex_1()
                        .text_color(p.text.muted)
                        .child("mermaid"),
                )
                .when(!error, |d| {
                    d.child(
                        Button::new("diagram-mode")
                            .ghost()
                            .xsmall()
                            .label(if source_shown { "Diagram" } else { "Source" })
                            .on_click(move |_, _, cx| {
                                show_source.update(cx, |value, cx| {
                                    *value = !*value;
                                    cx.notify();
                                })
                            }),
                    )
                })
                .child(style::KeyedCopyButton::new(
                    "copy-mermaid",
                    source.to_string(),
                    "Copy Mermaid source",
                    "Copied Mermaid source",
                ));
            let body = if source_shown || error {
                div()
                    .id("mermaid-source-code")
                    .w_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .p(px(10.))
                    .child(style::mono().whitespace_nowrap().child(source.to_string()))
                    .into_any_element()
            } else if let Some(Some(image)) = raster {
                let size = image.size(0);
                div()
                    .id("mermaid-diagram")
                    .test_support()
                    .w_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .child(
                        img(image)
                            .flex_shrink_0()
                            .w(px(i32::from(size.width) as f32 / scale))
                            .h(px(i32::from(size.height) as f32 / scale)),
                    )
                    .into_any_element()
            } else {
                style::meta()
                    .px(px(10.))
                    .py(px(14.))
                    .text_color(p.text.muted)
                    .child("Rendering diagram…")
                    .into_any_element()
            };
            div()
                .w_full()
                .rounded(px(style::RADIUS_M))
                .border_1()
                .border_color(p.surfaces.border)
                .bg(p.surfaces.canvas)
                .child(header)
                .when(error, |d| {
                    d.child(
                        style::meta()
                            .px(px(10.))
                            .pt(px(8.))
                            .text_color(p.feedback.warning)
                            .child(UNAVAILABLE),
                    )
                })
                .child(body)
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Key, MAX_CACHE_ENTRIES, MermaidRasters};
    use gpui_kit::{RenderImage, TestAppContext};
    use std::sync::Arc;

    fn diagram(source: &str) -> Key {
        Key {
            source: Arc::from(source),
            colors: [
                0x30343d, 0x282c34, 0x59616f, 0xe5ecf5, 0xaab2bf, 0x95c799, 0xb6a4e2,
            ],
            scale: 1f32.to_bits(),
        }
    }

    #[gpui_kit::test]
    fn draws_flow_and_sequence_at_device_scale_and_rejects_invalid_source(cx: &mut TestAppContext) {
        let renderer = cx.update(|cx| cx.svg_renderer());
        let mut key = diagram("flowchart LR\nA[Start] --> B[Finish]");
        let dark = key.raster(renderer.clone()).expect("valid flowchart");
        let mut light = key.clone();
        light.colors[0] = 0xe1e1e1;
        light.colors[1] = 0xf0f0f0;
        light.colors[3] = 0x222222;
        let mut cache = MermaidRasters::default();
        cache.insert(key.clone(), Some(dark.clone()));
        assert!(cache.lookup(&light).is_none());
        assert_eq!(cache.lookup(&key).flatten().unwrap().id, dark.id);
        assert_ne!(
            dark.as_bytes(0),
            light.raster(renderer.clone()).unwrap().as_bytes(0)
        );
        key.scale = 2f32.to_bits();
        assert!(cache.lookup(&key).is_none());
        let hidpi = key.raster(renderer.clone()).unwrap();
        assert!((i32::from(hidpi.size(0).width) - 2 * i32::from(dark.size(0).width)).abs() <= 1);
        let sequence = diagram("sequenceDiagram\nAlice->>Bob: Hello\nBob-->>Alice: Hi");
        assert!(sequence.raster(renderer.clone()).is_some());
        assert!(diagram("invalid [ mermaid").raster(renderer).is_none());
    }

    #[test]
    fn lru_evicts_the_least_recent_image_and_returns_it_for_release() {
        let mut cache = MermaidRasters::default();
        let image = Arc::new(RenderImage::new([image::Frame::new(
            image::RgbaImage::new(1, 1),
        )]));
        let weak = Arc::downgrade(&image);
        let first = diagram("first");
        cache.insert(first.clone(), Some(image));
        let second = diagram("second");
        cache.insert(second.clone(), None);
        for n in 2..MAX_CACHE_ENTRIES {
            cache.insert(diagram(&n.to_string()), None);
        }
        assert!(cache.lookup(&first).is_some());
        assert!(cache.insert(diagram("extra"), None).is_empty());
        assert!(cache.lookup(&second).is_none());
        for n in 0..MAX_CACHE_ENTRIES - 2 {
            assert!(cache.insert(diagram(&format!("new{n}")), None).is_empty());
        }
        let evicted = cache.insert(diagram("last"), None);
        assert_eq!(evicted.len(), 1);
        drop(evicted);
        assert!(weak.upgrade().is_none());
        assert_eq!(cache.entries.len(), MAX_CACHE_ENTRIES);
    }
}
