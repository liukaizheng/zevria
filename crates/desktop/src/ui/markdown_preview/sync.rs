use gpui_kit::base::text::{RenderedText, TextViewState};
use gpui_kit::{App, Entity, ListOffset, ListState, component::input::EditorState, px};
use std::ops::Range;
use zevria_presentation::{file_view::FileView, markdown_doc::BlockLineSpan};

/// Use the same parser/constructs as Kit so an alert, table, code block or
/// display formula consumes one row, even if it spans many source lines.
pub(super) fn blocks(source: &str) -> Vec<BlockLineSpan> {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.frontmatter = true;
    options.constructs.math_flow = true;
    options.constructs.math_text = true;
    let root = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        markdown::to_mdast(source, &options)
    }))
    .ok()
    .and_then(Result::ok);
    if let Some(markdown::mdast::Node::Root(root)) = root {
        root.children
            .iter()
            .filter_map(|node| {
                let p = node.position()?;
                Some(BlockLineSpan {
                    start_line: p.start.line,
                    end_line: p.end.line,
                    source_range: p.start.offset..p.end.offset,
                })
            })
            .collect()
    } else {
        vec![BlockLineSpan {
            start_line: 1,
            end_line: source.lines().count().max(1),
            source_range: 0..source.len(),
        }]
    }
}

pub(super) fn range_near_line(
    rendered: &RenderedText,
    file: &FileView,
    line: usize,
) -> Option<Range<usize>> {
    if rendered.source().len() != file.text().len() {
        return None;
    }
    let line = line.clamp(1, file.line_count());
    let map = |n| {
        file.line_range(n)
            .and_then(|r| rendered.range_for_source(r))
    };
    map(line).or_else(|| {
        (1..=8).find_map(|delta| map(line + delta).or_else(|| map(line.saturating_sub(delta))))
    })
}

pub(in crate::ui) struct SplitScrollSync {
    last: Option<(f64, ListOffset)>,
    suppress_until_frame: u8,
    pub enabled: bool,
}

impl Default for SplitScrollSync {
    fn default() -> Self {
        Self {
            last: None,
            suppress_until_frame: 0,
            enabled: true,
        }
    }
}

impl SplitScrollSync {
    pub fn reset(&mut self) {
        self.last = None;
        self.suppress_until_frame = 0;
    }

    pub fn suppress(&mut self) {
        self.suppress_until_frame = 2;
    }

    /// Sample after layout; a target may move only when its next frame lays out.
    /// Return whether a settling sample is needed, even without user input.
    pub fn update(
        &mut self,
        editor: &Entity<EditorState>,
        text: &Entity<TextViewState>,
        file: &FileView,
        spans: &[BlockLineSpan],
        cx: &mut App,
    ) -> bool {
        if !self.enabled {
            self.reset();
            return false;
        }
        let state = editor.read(cx);
        let Some(height) = state
            .line_height()
            .map(|height| f64::from(f32::from(height)))
        else {
            return false;
        };
        if height <= 0. {
            return false;
        }
        let y = state.scroll_y_f64();
        let list = text.read(cx).list_state().clone();
        let top = list.logical_scroll_top();
        let previous = self.last.replace((y, top));
        if self.suppress_until_frame > 0 {
            self.suppress_until_frame -= 1;
            return self.suppress_until_frame > 0;
        }
        let Some((last_y, last_top)) = previous else {
            return false;
        };
        let source_moved = (y - last_y).abs() > 1.;
        let preview_moved = top.item_ix != last_top.item_ix
            || (top.offset_in_item - last_top.offset_in_item).abs() > px(1.);
        if source_moved {
            let line = ((-y / height).floor() as usize + 1).min(file.line_count());
            if list.item_count() == spans.len()
                && let Some((ix, span)) = span_for_line(spans, line)
            {
                let proportion = (line - span.start_line.min(line)) as f32
                    / (span.end_line - span.start_line + 1) as f32;
                let offset_in_item = list
                    .bounds_for_item(ix)
                    .map_or(px(0.), |bounds| bounds.size.height * proportion);
                list.scroll_to(ListOffset {
                    item_ix: ix,
                    offset_in_item,
                });
            } else if let Some(range) = range_near_line(&text.read(cx).rendered_text(), file, line)
            {
                text.update(cx, |view, cx| {
                    let _ = view.reveal_range(range, cx);
                });
            } else {
                return false;
            }
        } else if preview_moved
            && list.item_count() == spans.len()
            && let Some(line) = top_source_line(&list, spans)
        {
            editor.update(cx, |state, cx| {
                state.set_scroll_y_f64(-((line - 1) as f64) * height, cx)
            });
        } else {
            return false;
        }
        self.suppress();
        true
    }
}

fn span_for_line(spans: &[BlockLineSpan], line: usize) -> Option<(usize, &BlockLineSpan)> {
    let ix = spans
        .partition_point(|s| s.end_line < line)
        .min(spans.len().saturating_sub(1));
    Some((ix, spans.get(ix)?))
}

fn top_source_line(list: &ListState, spans: &[BlockLineSpan]) -> Option<usize> {
    let top = list.logical_scroll_top();
    let span = spans.get(top.item_ix)?;
    let fraction = list.bounds_for_item(top.item_ix).map_or(0., |b| {
        if b.size.height > px(0.) {
            (top.offset_in_item / b.size.height).clamp(0., 1.)
        } else {
            0.
        }
    });
    Some(span.start_line + (fraction * (span.end_line - span.start_line) as f32).round() as usize)
}
