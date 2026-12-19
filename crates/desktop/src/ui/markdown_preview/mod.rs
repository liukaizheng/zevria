//! Native file Markdown preview. Conversation shares the rasterizer, not the extensions.
pub(super) mod diagram_rasters;
mod extensions;
mod images;
mod mermaid;
mod svg;
mod svg_block;
mod sync;

use super::{blocks::code_block_header, style, window::DesktopWindow};
use gpui_kit::{
    base::text::{RenderedText, TextView, TextViewState},
    component::tooltip::Tooltip,
    prelude::*,
    *,
};
use std::{ops::Range, path::PathBuf, sync::Arc};
use zevria_presentation::{
    file_view::FileView,
    markdown_doc::{BlockLineSpan, MarkdownLinkTarget, resolve_markdown_link},
};

use sync::SplitScrollSync;

pub(super) struct MarkdownPreviewState {
    pub text_view: Entity<TextViewState>,
    images: Arc<images::PreviewImageStore>,
    pub sync: SplitScrollSync,
    pub spans: Vec<BlockLineSpan>,
    pub last_rendered: Option<RenderedText>,
    pub active_heading_slug: Option<String>,
    pub pending_jump: Option<Range<usize>>,
    pub anchor_highlight: Option<Range<usize>>,
    pub anchor_generation: u64,
    _watch: Subscription,
    _load: Task<()>,
}

impl MarkdownPreviewState {
    pub fn new(
        file: Arc<FileView>,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<DesktopWindow>,
    ) -> Self {
        let text_view = cx.new(|cx| TextViewState::markdown(file.text(), cx));
        let watch = cx.observe_in(&text_view, window, |this, _, window, cx| {
            this.refresh_file_preview(window, cx)
        });
        let state = text_view.entity_id();
        let images = Arc::new(images::PreviewImageStore::default());
        let renderer = cx.svg_renderer();
        let scale = window.scale_factor();
        let index = cx.background_spawn({
            let file = file.clone();
            async move { sync::blocks(file.text()) }
        });
        let load_images = cx.background_spawn({
            let images = images.clone();
            async move {
                images.load(&root, &file.path, file.text(), renderer, scale);
            }
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let spans = index.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.install_file_preview_spans(state, spans, window, cx)
            });
            load_images.await;
            let _ = this.update(cx, |this, cx| this.file_preview_images_ready(state, cx));
        });
        text_view.update(cx, |_, cx| {
            let images = images.clone();
            cx.on_release(move |_, cx| images.release(cx)).detach();
        });
        Self {
            text_view,
            images,
            sync: SplitScrollSync::default(),
            spans: Vec::new(),
            last_rendered: None,
            active_heading_slug: None,
            pending_jump: None,
            anchor_highlight: None,
            anchor_generation: 0,
            _watch: watch,
            _load: task,
        }
    }

    pub fn document(&self, path: &str, cx: &mut Context<DesktopWindow>) -> TextView {
        let images = self.images.clone();
        let image_path = path.to_owned();
        let tooltip_path = path.to_owned();
        let view = cx.weak_entity();
        let id = self.text_view.entity_id();
        style::READING.apply(
            TextView::new(&self.text_view)
                .markdown_extensions(extensions::preview_extensions())
                .style(style::markdown(cx, false))
                .font_family(style::UI_FONT)
                .code_block_actions(code_block_header)
                .image_source(move |url| images.resolve(&image_path, url))
                .on_link_click(move |url, _, window, cx| {
                    let _ = view.update(cx, |view, cx| {
                        view.follow_file_preview_link(id, url, window, cx)
                    });
                })
                .link_tooltip(move |url, window, cx| {
                    let title = match resolve_markdown_link(&tooltip_path, url) {
                        MarkdownLinkTarget::Blocked => "Link blocked".to_owned(),
                        MarkdownLinkTarget::Anchor(anchor) => format!("#{anchor}"),
                        MarkdownLinkTarget::WorkspaceFile {
                            mut path,
                            line,
                            anchor,
                        } => {
                            if let Some(line) = line {
                                path.push_str(&format!(":{line}"));
                            }
                            if let Some(anchor) = anchor {
                                path.push('#');
                                path.push_str(&anchor);
                            }
                            path
                        }
                        MarkdownLinkTarget::External(url) => url,
                    };
                    Tooltip::new(title).build(window, cx)
                })
                .scrollable(true)
                .size_full(),
        )
    }

    pub fn reveal_pending(&mut self, file: &FileView, cx: &mut App) {
        let Some(source) = self.pending_jump.clone() else {
            return;
        };
        let state = self.text_view.read(cx);
        let rendered = state.rendered_text();
        if rendered.source().len() != file.text().len() {
            return;
        }
        let line = file.line_for_offset(source.start);
        let range = rendered
            .range_for_source(source)
            .or_else(|| sync::range_near_line(&rendered, file, line));
        if let Some(range) = range {
            self.pending_jump = None;
            self.sync.suppress();
            self.text_view.update(cx, |view, cx| {
                let _ = view.reveal_range(range, cx);
            });
        } else if state.list_state().item_count() == self.spans.len() && !self.spans.is_empty() {
            let ix = self
                .spans
                .partition_point(|span| span.end_line < line)
                .min(self.spans.len() - 1);
            state.list_state().scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
            self.pending_jump = None;
            self.sync.suppress();
        }
    }
}

#[cfg(test)]
mod tests;
