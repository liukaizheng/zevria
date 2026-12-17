//! SVG code fences in assistant Markdown, independent of the file preview plugins.
use super::{BlockView, DetailResized};
use crate::{
    disclosure::Phase,
    ui::{
        markdown_preview::diagram_rasters::{
            MAX_SVG_BYTES, Raster, RasterRequest, RasterResult, RasterWait, SvgKey,
        },
        math, style,
        theme::{color, palette, tones},
    },
};
use gpui_kit::{
    accesskit::Role,
    base::text::{
        MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast,
    },
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};
use std::sync::Arc;

pub(super) fn extensions(owner: WeakEntity<BlockView>) -> MarkdownExtensions {
    math::extensions().plugin(SvgFence { owner })
}

struct SvgFence {
    owner: WeakEntity<BlockView>,
}

struct Fence {
    source: Arc<str>,
    closed: bool,
}

impl MarkdownPlugin for SvgFence {
    fn name(&self) -> &str {
        "zevria-chat-svg"
    }

    fn is_block(&self) -> bool {
        true
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Code(code) = node else {
            return None;
        };
        if !code.lang.as_deref()?.eq_ignore_ascii_case("svg") {
            return None;
        }
        let raw = cx.node_source(node)?;
        let fence = Arc::new(Fence {
            source: Arc::from(code.value.as_str()),
            closed: closed_fence(raw, &code.value),
        });
        let raw: SharedString = raw.to_owned().into();
        Some(
            MarkdownNode::new(self.name().to_owned(), fence)
                .text(raw.clone())
                .markdown(raw)
                .accessibility_label("SVG diagram"),
        )
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut App) -> impl IntoElement {
        let start = node.source_range().expect("SVG fence source span").start;
        div()
            .id(("svg-fence", start))
            .test_support()
            .w_full()
            .min_w_0()
            .child(FenceElement {
                start,
                fence: node.data::<Arc<Fence>>().unwrap().clone(),
                owner: self.owner.clone(),
            })
    }
}

fn closed_fence(raw: &str, value: &str) -> bool {
    let raw = raw.trim_end_matches([' ', '\t', '\r', '\n']);
    let Some(marker @ (b'`' | b'~')) = raw.bytes().next() else {
        return false;
    };
    let run = |line: &str| line.bytes().take_while(|&ch| ch == marker).count();
    let Some((_, last)) = raw.rsplit_once(['\r', '\n']) else {
        return false;
    };
    let last = last.trim_start_matches([' ', '\t', '>']);
    let open = run(raw);
    let close = run(last);
    if open < 3 || close < open || close != last.len() {
        return false;
    }
    // The node span includes the container prefixes and both fences, but the
    // value has only content. A fence-like line consumed as content (e.g. an
    // indented marker or a literal `>` in a quote) cannot also close the block.
    fn breaks(text: &str) -> usize {
        text.match_indices(['\r', '\n'])
            .filter(|&(i, ch)| ch == "\n" || text.as_bytes().get(i + 1) != Some(&b'\n'))
            .count()
    }
    value.is_empty() || breaks(raw) >= breaks(value) + 2
}

#[derive(PartialEq, Eq)]
struct PreviewLayout {
    size: Size<DevicePixels>,
    label: SharedString,
    description: Option<SharedString>,
}

impl PreviewLayout {
    fn new(raster: &Raster) -> Self {
        let (label, description) = match (&raster.title, &raster.description) {
            (Some(title), description) => (title.clone(), description.clone()),
            (None, description) => (
                description.clone().unwrap_or_else(|| "SVG diagram".into()),
                None,
            ),
        };
        Self {
            size: raster.image.size(0),
            label,
            description,
        }
    }
}

#[derive(Default)]
pub(super) struct FenceState {
    show_source: bool,
    // Keep the measured geometry and accessibility text in the row, even after
    // the bitmap is evicted. A known failure is distinct from an unmeasured SVG.
    layout: Option<(SvgKey, Option<PreviewLayout>)>,
}

#[derive(Clone)]
struct PreviewRequest {
    key: SvgKey,
    fence: WeakEntity<FenceState>,
    owner: WeakEntity<BlockView>,
}

impl PreviewRequest {
    fn record_layout(&self, result: &RasterResult, cx: &mut App) {
        let Some(fence) = self.fence.upgrade() else {
            return;
        };
        let layout = result
            .as_ref()
            .map(|raster| PreviewLayout::new(raster.read(cx)));
        let next = (self.key.clone(), layout);
        if fence.read(cx).layout.as_ref() != Some(&next) {
            fence.update(cx, |state, _| state.layout = Some(next));
            invalidate(&self.owner, cx);
        }
    }
}

#[derive(Default)]
struct ViewportRaster {
    key: Option<SvgKey>,
    state: ViewportState,
}

#[derive(Default)]
enum ViewportState {
    #[default]
    Idle,
    Waiting {
        wait: RasterWait,
        _task: Task<()>,
    },
    Ready(RasterResult),
}

impl ViewportRaster {
    fn load(&mut self, request: &PreviewRequest, cx: &mut Context<Self>) -> RasterResult {
        if self.key.as_ref() != Some(&request.key) {
            self.key = Some(request.key.clone());
            self.state = ViewportState::Idle;
        }
        if let ViewportState::Ready(raster) = &self.state {
            return raster.clone();
        }
        match request.key.clone().request(cx) {
            RasterRequest::Ready(result) => {
                request.record_layout(&result, cx);
                self.state = ViewportState::Ready(result.clone());
                result
            }
            RasterRequest::Pending(wait) => {
                if let ViewportState::Waiting { wait: current, .. } = &self.state
                    && current.same_request(&wait)
                {
                    return None;
                }
                let request = request.clone();
                self.state = ViewportState::Waiting {
                    wait: wait.clone(),
                    _task: cx.spawn(async move |visible, cx| {
                        let result = wait.finish().await;
                        let _ = visible.update(cx, |visible, cx| {
                            visible.state = match result {
                                Some(result) => {
                                    request.record_layout(&result, cx);
                                    ViewportState::Ready(result)
                                }
                                None => ViewportState::Idle,
                            };
                            // A slot becoming available (or a bitmap reloaded
                            // at a known size) needs a repaint, not a resize.
                            cx.notify();
                        });
                    }),
                };
                None
            }
        }
    }
}

fn invalidate(owner: &WeakEntity<BlockView>, cx: &mut impl AppContext) {
    let _ = owner.update(cx, |_, cx| {
        cx.emit(DetailResized);
        cx.notify();
    });
}

#[derive(IntoElement)]
struct FenceElement {
    start: usize,
    fence: Arc<Fence>,
    owner: WeakEntity<BlockView>,
}

impl RenderOnce for FenceElement {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The row retains mode and geometry, never a bitmap.
        let owner = self.owner.upgrade().expect("retained assistant row");
        let row = owner.read(cx);
        let live = row.row.phase == Phase::Live;
        let state = if let Some(state) = row.svg_fences.get(&self.start) {
            state.clone()
        } else {
            owner.update(cx, |row, cx| {
                let state = cx.new(|_| FenceState::default());
                row.svg_fences.insert(self.start, state.clone());
                state
            })
        };
        let showing_source = state.read(cx).show_source;
        let source = &self.fence.source;
        let mut can_switch = false;
        let body = if !self.fence.closed {
            if live {
                status(
                    "svg-receiving",
                    "Receiving SVG…",
                    palette(cx).text.secondary,
                )
                .into_any_element()
            } else {
                source_body(source, Some("Incomplete SVG fence. Showing source."), cx)
            }
        } else if source.len() > MAX_SVG_BYTES {
            source_body(
                source,
                Some("SVG is too large to preview. Showing source."),
                cx,
            )
        } else if showing_source {
            can_switch = true;
            source_body(source, None, cx)
        } else {
            let scale = window.scale_factor();
            let key = SvgKey::new(source.clone(), scale);
            let layout = state
                .read(cx)
                .layout
                .as_ref()
                .filter(|(current, _)| current == &key)
                .map(|(_, layout)| layout.as_ref());
            if matches!(layout, Some(None)) {
                source_body(source, Some("SVG preview unavailable. Showing source."), cx)
            } else {
                can_switch = true;
                preview_slot(
                    PreviewRequest {
                        key,
                        fence: state.downgrade(),
                        owner: self.owner.clone(),
                    },
                    layout.flatten(),
                    scale,
                    cx,
                )
                .into_any_element()
            }
        };
        let p = palette(cx);
        let owner = self.owner;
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
                        bar.child(
                            style::LABEL
                                .apply(Button::new("svg-mode").ghost().xsmall())
                                .w(px(60.))
                                .label(if showing_source { "Preview" } else { "Source" })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    state.update(cx, |state, _| {
                                        state.show_source = !state.show_source;
                                    });
                                    invalidate(&owner, cx);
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
    }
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

#[cfg(test)]
mod tests {
    use super::{closed_fence, markdown_ast::Node};

    #[test]
    fn closing_fences_follow_the_parsed_block_including_container_prefixes() {
        fn code(node: &Node) -> Option<&markdown::mdast::Code> {
            if let Node::Code(code) = node {
                return Some(code);
            }
            node.children()?.iter().find_map(code)
        }
        for (source, closed) in [
            ("```svg\n<svg/>\n```", true),
            ("```svg\n```", true),
            ("   ~~~~sVg meta\r\n   <svg/>\r\n   ~~~~~ \r\n", true),
            ("```svg\r<svg/>\r```", true),
            ("> - ```svg\n>   <svg/>\n>   ```\n", true),
            ("````svg\n<svg/>\n```", false),
            ("```svg\n<svg/>\n~~~", false),
            ("```svg\n<svg/>\n``` not a closer", false),
            ("```svg\n    ```", false),
            ("> ```svg\n> <svg/>\n> > ```", false),
            ("> ```svg\n> <svg/>\nA separate paragraph", false),
        ] {
            let tree = markdown::to_mdast(source, &markdown::ParseOptions::gfm()).unwrap();
            let code = code(&tree).expect("fenced code");
            let position = code.position.as_ref().unwrap();
            let raw = &source[position.start.offset..position.end.offset];
            assert_eq!(closed_fence(raw, &code.value), closed, "{source:?}");
        }
    }
}

fn preview_slot(
    request: PreviewRequest,
    layout: Option<&PreviewLayout>,
    scale: f32,
    cx: &App,
) -> Div {
    let has_layout = layout.is_some();
    let draw_bitmap = canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            // A non-scrollable TextView lays out the whole answer. Only the
            // final paint knows which individual SVGs overlap the list clip.
            // Do not touch keyed state (or request pixels) for clipped slots.
            let visible = bounds.intersect(&window.content_mask().bounds);
            if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
                return;
            }
            let raster =
                window.use_keyed_state(("svg-raster", request.fence.entity_id()), cx, |_, _| {
                    ViewportRaster::default()
                });
            let result = raster.update(cx, |raster, cx| raster.load(&request, cx));
            if has_layout && let Some(result) = result {
                // The slot already has the bitmap's aspect ratio. GPUI clips
                // the paint to the scrolling viewport, not to a smaller image.
                let _ = window.paint_image(
                    bounds,
                    bounds,
                    Corners::all(px(0.)),
                    result.read(cx).image.clone(),
                    0,
                    false,
                );
            }
        },
    )
    .absolute()
    .inset_0();

    // Keep this identity stable when the first loading label gains a size.
    let slot = div().id("svg-slot").relative().child(draw_bitmap);
    if let Some(layout) = layout {
        let w = i32::from(layout.size.width) as f32;
        let h = i32::from(layout.size.height) as f32;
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
                slot.w(px(w / scale))
                    .max_w_full()
                    .aspect_ratio(w / h)
                    // A light matte only behind transparent pixels.
                    .bg(color(zevria_theme::ZEVRIA_GRAPHITE_LIGHT.surfaces.canvas))
                    .child(
                        div()
                            .id("svg-preview")
                            .test_support()
                            .absolute()
                            .inset_0()
                            .role(Role::Image)
                            .aria_label(layout.label.clone())
                            .when_some(layout.description.clone(), |image, state| {
                                image.aria_description(state)
                            }),
                    ),
            )
    } else {
        div().w_full().child(slot.w_full().child(status(
            "svg-rendering",
            "Rendering SVG…",
            palette(cx).text.secondary,
        )))
    }
}
