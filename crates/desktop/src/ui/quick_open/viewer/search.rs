use super::{DesktopWindow, FileViewMode};
use crate::ui::theme::{palette, tones};
use gpui_kit::{
    base::text::RangeHighlight,
    component::input::{InputEvent, TextareaState},
    prelude::*,
    *,
};
use std::ops::Range;

const MATCH_LIMIT: usize = 4096;

pub(super) struct FindState {
    pub input: Entity<TextareaState>,
    pub matches: Vec<Range<usize>>,
    preview_matches: Vec<Range<usize>>,
    pub active: usize,
    pub case_sensitive: bool,
    _events: Subscription,
}

impl FindState {
    pub(super) fn count_label(&self) -> String {
        let count = self.matches.len();
        if count == 0 {
            "0 / 0".into()
        } else if count == MATCH_LIMIT {
            format!("{} / {count}+", self.active + 1)
        } else {
            format!("{} / {count}", self.active + 1)
        }
    }
}

impl DesktopWindow {
    pub(in crate::ui) fn find_in_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.file_actions_allowed(cx) {
            return;
        }
        let switch_svg_to_source = self.files.viewer.as_ref().is_some_and(|v| {
            v.options.mode == FileViewMode::Preview
                && v.loaded.as_ref().is_some_and(super::Loaded::is_svg)
        });
        if switch_svg_to_source {
            self.set_file_view_mode(FileViewMode::Source, window, cx);
        }
        let Some(v) = self.files.viewer.as_mut().filter(|v| v.loaded.is_some()) else {
            return;
        };
        if let Some(find) = &v.find {
            find.input.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .submit_on_enter(true)
                .placeholder("Find in file")
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
            InputEvent::Change => this.refresh_file_find(true, cx),
            InputEvent::PressEnter { shift, .. } => {
                this.step_file_find(if *shift { -1 } else { 1 }, cx)
            }
            _ => {}
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        v.find = Some(FindState {
            input,
            matches: Vec::new(),
            preview_matches: Vec::new(),
            active: 0,
            case_sensitive: false,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn refresh_file_find(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let Some(v) = self.files.viewer.as_mut() else {
            return;
        };
        let Some(l) = v.loaded.as_mut() else {
            return;
        };
        let Some(find) = v.find.as_mut() else {
            self.paint_file_highlights(false, cx);
            return;
        };
        let query = find.input.read(cx).value().to_string();
        let case_sensitive = find.case_sensitive;
        find.preview_matches = l
            .preview
            .as_ref()
            .filter(|_| v.options.mode.shows_preview())
            .map(|p| {
                let rendered = p.text_view.read(cx).rendered_text();
                matches(rendered.as_str(), &query, case_sensitive)
            })
            .unwrap_or_default();
        let ranges = if v.options.mode == FileViewMode::Preview {
            find.preview_matches.clone()
        } else {
            matches(l.file.text(), &query, case_sensitive)
        };
        if find.matches != ranges {
            find.active = 0;
        }
        find.matches = ranges;
        if v.options.mode.shows_source() {
            l.editor.update(cx, |editor, cx| {
                editor.set_search_query(query, !case_sensitive, cx)
            });
        } else {
            l.editor.update(cx, |editor, cx| editor.close_search(cx));
        }
        self.paint_file_highlights(reveal, cx);
        cx.notify();
    }

    pub(in crate::ui) fn step_file_find(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.file_actions_allowed(cx) {
            return;
        }
        let Some(find) = self
            .files
            .viewer
            .as_mut()
            .and_then(|v| v.find.as_mut())
            .filter(|f| !f.matches.is_empty())
        else {
            return;
        };
        find.active =
            (find.active as isize + delta).rem_euclid(find.matches.len() as isize) as usize;
        self.paint_file_highlights(true, cx);
        cx.notify();
    }

    pub(super) fn paint_file_highlights(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let Some(v) = self.files.viewer.as_mut() else {
            return;
        };
        let Some(l) = v.loaded.as_mut() else {
            return;
        };
        let found = v
            .find
            .as_ref()
            .and_then(|find| find.matches.get(find.active))
            .cloned();
        if reveal
            && v.options.mode.shows_source()
            && let Some(range) = &found
        {
            l.editor.update(cx, |editor, cx| {
                editor.set_selected_range(range.clone(), cx)
            });
        }
        let Some(p) = l.preview.as_mut() else {
            return;
        };
        let rendered = p.text_view.read(cx).rendered_text();
        let anchor = p
            .anchor_highlight
            .clone()
            .and_then(|r| rendered.range_for_source(r));
        let matches = v
            .find
            .as_ref()
            .map(|f| f.preview_matches.as_slice())
            .unwrap_or_default();
        let match_range = match v.options.mode {
            FileViewMode::Preview => found,
            FileViewMode::Split => found.and_then(|r| rendered.range_for_source(r)),
            FileViewMode::Source => None,
        };
        let match_fill = palette(cx).feedback.warning.opacity(0.28);
        let active_fill = palette(cx).feedback.warning.opacity(0.5);
        let anchor_fill = tones(cx).selection;
        let matches = matches
            .iter()
            .cloned()
            .map(|range| RangeHighlight::new(range, match_fill))
            .chain(
                anchor
                    .into_iter()
                    .map(|r| RangeHighlight::new(r, anchor_fill)),
            )
            .chain(
                match_range
                    .clone()
                    .into_iter()
                    .map(|r| RangeHighlight::new(r, active_fill)),
            );
        if reveal && match_range.is_some() {
            p.sync.suppress();
        }
        p.text_view.update(cx, |text, cx| {
            let _ = text.set_range_highlights(matches, cx);
            if reveal && let Some(range) = match_range {
                let _ = text.reveal_range(range, cx);
            }
        });
    }

    pub(super) fn toggle_case_in_file(&mut self, cx: &mut Context<Self>) {
        if let Some(find) = self.files.viewer.as_mut().and_then(|v| v.find.as_mut()) {
            find.case_sensitive = !find.case_sensitive;
            self.refresh_file_find(true, cx);
        }
    }

    pub(super) fn close_file_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(v) = self.files.viewer.as_mut() else {
            return false;
        };
        if v.find.take().is_none() {
            return false;
        }
        if let Some(l) = &v.loaded {
            l.editor.update(cx, |editor, cx| editor.close_search(cx));
        }
        let return_to_file = v.focus.contains_focused(window, cx);
        self.paint_file_highlights(false, cx);
        if return_to_file {
            self.focus_file_content(window, cx);
        }
        cx.notify();
        true
    }
}

fn matches(text: &str, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    let find = |text: &str, query: &str| {
        text.match_indices(query)
            .take(MATCH_LIMIT)
            .map(|(ix, m)| ix..ix + m.len())
            .collect::<Vec<_>>()
    };
    if case_sensitive {
        return find(text, query);
    }
    if text.is_ascii() && query.is_ascii() {
        return find(&text.to_ascii_lowercase(), &query.to_ascii_lowercase());
    }
    // Offsets are in the original UTF-8 text, even if e.g. İ lowercases to
    // two characters or É and its folded form have different byte lengths.
    let mut lower = String::with_capacity(text.len());
    let mut changes = Vec::new();
    for (ix, c) in text.char_indices() {
        let start = lower.len();
        lower.extend(c.to_lowercase());
        if lower.len() - start != c.len_utf8() {
            changes.push((start..lower.len(), ix..ix + c.len_utf8()));
        }
    }
    let offset = |ix, is_end: bool| {
        let pos = changes.partition_point(|(folded, _)| folded.end <= ix);
        if let Some((folded, source)) = changes.get(pos)
            && folded.contains(&ix)
        {
            return if ix == folded.start || !is_end {
                source.start
            } else {
                source.end
            };
        }
        changes
            .get(pos.wrapping_sub(1))
            .map_or(ix, |(folded, source)| source.end + ix - folded.end)
    };
    let query: String = query.chars().flat_map(char::to_lowercase).collect();
    let mut found: Vec<_> = find(&lower, &query)
        .into_iter()
        .map(|r| offset(r.start, false)..offset(r.end, true))
        .collect();
    found.dedup();
    found
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn search_preserves_original_utf8_offsets() {
    assert_eq!(
        matches("中İx iX", "ix", false),
        std::slice::from_ref(&(7..9))
    );
    assert_eq!(
        matches("中İx iX", "İX", false),
        std::slice::from_ref(&(3..6))
    );
    assert_eq!(matches("中É é", "é", false), [3..5, 6..8]);
    assert_eq!(matches("中É é", "é", true), std::slice::from_ref(&(6..8)));
}
