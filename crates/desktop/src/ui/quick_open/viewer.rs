//! State, navigation and source/preview selection for the workspace inspector.
mod panel;
mod search;

use super::super::{
    layout::{self, Pane},
    markdown_preview::{
        MarkdownPreviewState,
        diagram_rasters::{MAX_SVG_BYTES, Raster, RasterRequest, SvgKey},
    },
    selection::SelectionPane,
    svg_preview::SvgRasterStatus,
    theme::palette,
    window::DesktopWindow,
};
use crate::controller::FileQuoteTarget;
use gpui_kit::base::input::{GutterDecoration, RangeDecoration, RangeDecorationStyle};
use gpui_kit::{base::TextSelection, component::input::EditorState, prelude::*, *};
use search::FindState;
use std::{ops::Range, sync::Arc, time::Duration};
use zevria_foundation::FileSelectionReference;
use zevria_presentation::{
    file_view::{FileView, is_svg_path},
    markdown_doc::{
        BlockLineSpan, MarkdownHeading, MarkdownLinkTarget, SourceLines, extract_headings,
        find_heading_by_anchor, is_markdown_path, resolve_markdown_link,
    },
};

const MIN_SPLIT_WIDTH: f32 = 640.;
const MAX_HISTORY: usize = 32;

/// Only a fresh /open expression may parse a trailing line number. Resolved
/// paths stay literal even if a later reload fails and is retried.
#[derive(Clone)]
pub(super) enum FileLocation {
    Query(String),
    Exact {
        path: String,
        lines: Option<SourceLines>,
    },
}

impl FileLocation {
    fn lines(&self) -> Option<SourceLines> {
        match self {
            Self::Exact { lines, .. } => *lines,
            Self::Query(_) => None,
        }
    }
    fn path(&self) -> &str {
        match self {
            Self::Query(input) => input,
            Self::Exact { path, .. } => path,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) enum FileViewMode {
    #[default]
    Source,
    Preview,
    Split,
}

impl FileViewMode {
    fn shows_preview(self) -> bool {
        self != Self::Source
    }
    fn shows_source(self) -> bool {
        self != Self::Preview
    }
}

#[derive(Clone)]
struct HistoryEntry {
    location: FileLocation,
    snapshot: Option<FileSelectionReference>,
    options: ViewOptions,
}

#[derive(Clone)]
struct ViewOptions {
    mode: FileViewMode,
    before_split: FileViewMode,
    explicit_mode: bool,
    anchor: Option<String>,
    resume_line: Option<usize>,
    outline_open: bool,
    sync_scroll: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            mode: FileViewMode::Source,
            before_split: FileViewMode::Source,
            explicit_mode: false,
            anchor: None,
            resume_line: None,
            outline_open: false,
            sync_scroll: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileKind {
    Text,
    Markdown,
    Svg,
}

pub(super) struct SvgFilePreview {
    scale_bits: u32,
    pub(super) status: SvgRasterStatus,
    previous_ready: Option<Entity<Raster>>,
    auto_fell_back: bool,
    _task: Option<Task<()>>,
}

impl SvgFilePreview {
    pub(super) fn displayed_raster(&self) -> Option<&Entity<Raster>> {
        self.status.ready().or(self.previous_ready.as_ref())
    }
}

pub(in crate::ui) struct Viewer {
    pub(in crate::ui) focus: FocusHandle,
    pub(in crate::ui) owner: FileQuoteTarget,
    location: FileLocation,
    snapshot: Option<FileSelectionReference>,
    loaded: Option<Loaded>,
    note: String,
    options: ViewOptions,
    history: Vec<HistoryEntry>,
    find: Option<FindState>,
    prefer_preview: bool,
}

struct Loaded {
    file: Arc<FileView>,
    editor: Entity<EditorState>,
    kind: FileKind,
    headings: Option<Vec<MarkdownHeading>>,
    preview: Option<MarkdownPreviewState>,
    svg_preview: Option<SvgFilePreview>,
    initial_jump: Range<usize>,
    scroll_line: Option<usize>,
    mark: Option<SourceMark>,
    _watch: Subscription,
}

// Independent collections keep search, selection and navigation separate.
struct SourceMark {
    range: Range<usize>,
    selection_on_press: Option<Range<usize>>,
    ink: Hsla,
    gutter: gpui_kit::base::input::GutterDecorationCollection,
    fill: gpui_kit::base::input::RangeDecorationCollection,
}

impl SourceMark {
    fn paint(&mut self, ink: Hsla, cx: &mut App) {
        self.ink = ink;
        self.gutter.set(
            vec![GutterDecoration::new(self.range.clone()).with_color(ink)],
            cx,
        );
        self.fill.set(
            vec![
                RangeDecoration::new(self.range.clone())
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(ink.opacity(0.15)),
            ],
            cx,
        );
    }
}

impl layout::Geometry {
    pub(in crate::ui) fn allows_file_split(self) -> bool {
        self.file_content() >= MIN_SPLIT_WIDTH
    }
}

impl Loaded {
    fn is_markdown(&self) -> bool {
        self.kind == FileKind::Markdown
    }

    fn is_svg(&self) -> bool {
        self.kind == FileKind::Svg
    }

    fn svg_preview_failed(&self) -> bool {
        self.svg_preview
            .as_ref()
            .is_some_and(|svg| svg.status.is_failed())
    }

    fn headings(&mut self) -> &[MarkdownHeading] {
        self.headings
            .get_or_insert_with(|| extract_headings(self.file.text()))
    }
}

impl Viewer {
    pub(in crate::ui) fn split(&self) -> bool {
        self.options.mode == FileViewMode::Split
    }
    pub(in crate::ui) fn preview_open(&self) -> bool {
        self.options.mode.shows_preview()
            && self.loaded.as_ref().is_some_and(|l| l.preview.is_some())
    }

    #[cfg(test)]
    pub(super) fn editor(&self) -> Option<Entity<EditorState>> {
        Some(self.loaded.as_ref()?.editor.clone())
    }

    pub(in crate::ui) fn find_focused(&self, window: &Window, cx: &App) -> bool {
        self.find
            .as_ref()
            .is_some_and(|f| f.input.focus_handle(cx).contains_focused(window, cx))
    }

    fn preview(&self) -> Option<&MarkdownPreviewState> {
        self.loaded.as_ref()?.preview.as_ref()
    }

    #[cfg(test)]
    pub(in crate::ui) fn preview_state(&self) -> Option<&MarkdownPreviewState> {
        self.preview()
    }

    #[cfg(test)]
    pub(in crate::ui) fn svg_raster(&self) -> Option<Entity<Raster>> {
        self.loaded
            .as_ref()?
            .svg_preview
            .as_ref()?
            .displayed_raster()
            .cloned()
    }

    #[cfg(test)]
    pub(in crate::ui) fn svg_failed(&self) -> bool {
        self.loaded.as_ref().is_some_and(Loaded::svg_preview_failed)
    }

    #[cfg(test)]
    pub(in crate::ui) fn view_mode(&self) -> FileViewMode {
        self.options.mode
    }

    #[cfg(test)]
    pub(in crate::ui) fn find_status(&self) -> Option<(usize, usize)> {
        self.find.as_ref().map(|f| (f.active, f.matches.len()))
    }

    #[cfg(test)]
    pub(in crate::ui) fn marked_range(&self) -> Option<Range<usize>> {
        Some(self.loaded.as_ref()?.mark.as_ref()?.range.clone())
    }

    pub(in crate::ui) fn path(&self) -> &str {
        self.location.path()
    }

    fn selection(&self, window: &Window, cx: &App) -> Option<(Range<usize>, bool)> {
        let loaded = self.loaded.as_ref()?;
        let preview = self.preview().filter(|_| self.options.mode.shows_preview());
        let source = self
            .options
            .mode
            .shows_source()
            .then(|| loaded.editor.read(cx).selected_range())
            .filter(|r| !r.is_empty());
        let rendered = preview
            .and_then(|p| p.text_view.read(cx).selected_source_range())
            .filter(|r| !r.is_empty());
        let prefer_preview = preview.is_some_and(|p| {
            p.text_view
                .read(cx)
                .focus_handle()
                .contains_focused(window, cx)
        }) || (!loaded.editor.focus_handle(cx).contains_focused(window, cx)
            && self.prefer_preview);
        let from_source = || source.map(|r| (r, false));
        let from_preview = || rendered.map(|r| (r, true));
        if prefer_preview {
            from_preview().or_else(from_source)
        } else {
            from_source().or_else(from_preview)
        }
    }

    fn history_entry(&self, cx: &App) -> HistoryEntry {
        let mut options = self.options.clone();
        let location = self.location.clone();
        if let Some(l) = &self.loaded {
            let preview_line = self
                .options
                .mode
                .shows_preview()
                .then(|| {
                    let p = l.preview.as_ref()?;
                    let ix = p
                        .text_view
                        .read(cx)
                        .list_state()
                        .logical_scroll_top()
                        .item_ix;
                    Some(p.spans.get(ix)?.start_line)
                })
                .flatten();
            let line = preview_line
                .or_else(|| l.editor.read(cx).visible_row_range().map(|r| r.start + 1))
                .unwrap_or(l.file.initial_line);
            options.resume_line = Some(line.clamp(1, l.file.line_count()));
            // Back returns to the viewed position, not an older fragment.
            options.anchor = None;
            options.explicit_mode = true;
        }
        HistoryEntry {
            location,
            snapshot: self.snapshot.clone(),
            options,
        }
    }
}

impl DesktopWindow {
    pub(super) fn load_file(
        &mut self,
        owner: FileQuoteTarget,
        location: FileLocation,
        snapshot: Option<FileSelectionReference>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_file(
            owner,
            HistoryEntry {
                location,
                snapshot,
                options: ViewOptions::default(),
            },
            None,
            window,
            cx,
        );
    }

    fn navigate_file(
        &mut self,
        owner: FileQuoteTarget,
        entry: HistoryEntry,
        history: Option<Vec<HistoryEntry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_owner(owner.side, cx).as_ref() != Some(&owner) {
            return;
        }
        let previous = self.files.viewer.as_ref().filter(|v| v.owner == owner);
        let history = history.unwrap_or_else(|| {
            let Some(v) = previous else { return Vec::new() };
            let mut history = v.history.clone();
            if history.len() == MAX_HISTORY {
                history.remove(0);
            }
            history.push(v.history_entry(cx));
            history
        });
        if previous.is_none() {
            self.files.previous = self.remember_focus(window, cx);
            self.files.parked = layout::inspector(self.controller.read(cx));
            self.files.expanded = false;
        }
        self.files.side_only = false;
        self.clear_file_preview_selection(window, cx);
        // Each navigation has its own focus handle, also used as the load
        // identity. Intervening composer focus must supersede the request.
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let root = owner.root.clone();
        let location = entry.location.clone();
        self.files.viewer = Some(Viewer {
            focus: focus.clone(),
            owner,
            location: entry.location,
            snapshot: entry.snapshot,
            loaded: None,
            note: "Loading…".into(),
            options: entry.options,
            history,
            find: None,
            prefer_preview: false,
        });
        self.sync_pane_selection(window, cx);
        let load = cx.background_spawn(async move {
            match location {
                FileLocation::Query(input) => FileView::load(&root, &input, None),
                FileLocation::Exact { path, lines } => {
                    FileView::load(&root, &path, Some(lines.map_or(1, |r| r.start)))
                }
            }
            .map_err(|e| e.to_string())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = load.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_file_load(focus, result, window, cx)
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_file_load(
        &mut self,
        focus: FocusHandle,
        result: Result<FileView, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let can_focus = self.panels(cx).active(Pane::File);
        let split_allowed = self.geometry(window, cx).allows_file_split();
        let Some(v) = self
            .files
            .viewer
            .as_mut()
            .filter(|v| focus == v.focus && v.owner.current(self.controller.read(cx)))
        else {
            return;
        };
        let file = match result {
            Ok(file) => Arc::new(file),
            Err(e) => {
                v.note = e;
                cx.notify();
                return;
            }
        };
        let lines = match &v.location {
            FileLocation::Query(_) => file
                .explicit_line
                .then_some(SourceLines::single(file.initial_line)),
            FileLocation::Exact { lines, .. } => *lines,
        };
        let explicit_line = lines.is_some();
        v.location = FileLocation::Exact {
            path: file.path.clone(),
            lines,
        };
        let mark = if let Some(lines) = lines {
            let Some(last) = file.line_range(lines.end) else {
                v.note = format!(
                    "{lines} is outside this file ({} lines). Choose an earlier line.",
                    file.line_count()
                );
                cx.notify();
                return;
            };
            Some(file.initial_offset..last.end)
        } else {
            None
        };
        let matched = v.snapshot.as_ref().and_then(|x| file.matching_range(x));
        v.note = if v.snapshot.is_some() && matched.is_none() {
            "File changed. The saved quote is unchanged.".into()
        } else {
            String::new()
        };
        let jump_line = matched
            .as_ref()
            .map_or(file.initial_line, |r| file.line_for_offset(r.start));
        let resume = v
            .options
            .resume_line
            .take()
            .map(|n| n.min(file.line_count()));
        let initial_jump = file.line_range(resume.unwrap_or(jump_line)).unwrap_or(0..0);
        let scroll_line =
            resume.or_else(|| (explicit_line || matched.is_some()).then_some(jump_line));
        // Limit syntax work on the UI thread, not the size of a file that can open.
        const MAX_HIGHLIGHT_BYTES: usize = 256 * 1024;
        let editor = cx.new(|cx| {
            let mut e = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false);
            e.set_readonly(true, cx);
            if file.text().len() <= MAX_HIGHLIGHT_BYTES
                && let Some(lang) = highlighter_language_for_path(&file.path)
            {
                e.set_highlighter(lang, cx);
            }
            e.set_value(file.text().to_owned(), window, cx);
            e.set_selected_range(
                matched.unwrap_or(file.initial_offset..file.initial_offset),
                cx,
            );
            e
        });
        if editor.read(cx).value().as_ref() != file.text() {
            v.note = "Editor changed the file encoding. Quoting disabled.".into();
            cx.notify();
            return;
        }
        let source_mark = mark.map(|range| {
            let ink = palette(cx).feedback.info;
            let mut mark = editor.update(cx, |e, cx| {
                e.set_gutter_decorations_width(px(3.), cx);
                SourceMark {
                    range,
                    selection_on_press: None,
                    ink,
                    gutter: e.create_gutter_decorations_collection(vec![], cx),
                    fill: e.create_range_decorations_collection(vec![], cx),
                }
            });
            mark.paint(ink, cx);
            mark
        });
        let watch = cx.observe(&editor, |_, _, cx| cx.notify());
        let kind = if is_markdown_path(&file.path) {
            FileKind::Markdown
        } else if is_svg_path(&file.path) {
            FileKind::Svg
        } else {
            FileKind::Text
        };
        match kind {
            FileKind::Text => {
                v.options.mode = FileViewMode::Source;
            }
            FileKind::Markdown => {
                if v.split() && !split_allowed {
                    v.options.mode = FileViewMode::Preview;
                }
            }
            FileKind::Svg => {
                if !v.options.explicit_mode {
                    v.options.mode = if explicit_line || v.snapshot.is_some() {
                        FileViewMode::Source
                    } else {
                        FileViewMode::Preview
                    };
                } else if v.options.mode == FileViewMode::Split {
                    v.options.mode = FileViewMode::Preview;
                }
            }
        }
        let mut loaded = Loaded {
            file,
            editor,
            kind,
            headings: None,
            preview: None,
            svg_preview: None,
            initial_jump,
            scroll_line,
            mark: source_mark,
            _watch: watch,
        };
        if v.options.outline_open && loaded.is_markdown() {
            loaded.headings();
        }
        v.loaded = Some(loaded);
        let mode = v.options.mode;
        let anchor = v.options.anchor.clone();
        let should_focus = can_focus
            && focus.is_focused(window)
            && self.files.picker.is_none()
            && self
                .controller
                .read(cx)
                .image_attachment_target(v.owner.side)
                .is_some();
        if mode.shows_preview() {
            match kind {
                FileKind::Markdown => self.ensure_file_preview(window, cx),
                FileKind::Svg => self.ensure_svg_preview(window, cx),
                FileKind::Text => {}
            }
        }
        if let Some(anchor) = anchor {
            self.jump_file_anchor(&anchor, window, cx);
        }
        if should_focus {
            self.focus_file_content(window, cx);
        }
        cx.notify();
    }

    fn ensure_file_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.files.viewer.as_mut() else {
            return;
        };
        let Some(l) = v
            .loaded
            .as_mut()
            .filter(|l| l.is_markdown() && l.preview.is_none())
        else {
            return;
        };
        l.headings();
        let mut preview =
            MarkdownPreviewState::new(l.file.clone(), v.owner.root.clone(), window, cx);
        preview.pending_jump = Some(l.initial_jump.clone());
        preview.sync.enabled = v.options.sync_scroll;
        l.preview = Some(preview);
    }

    pub(in crate::ui) fn sync_file_appearance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ink = palette(cx).feedback.info;
        if let Some(mark) = self
            .files
            .viewer
            .as_mut()
            .and_then(|v| v.loaded.as_mut()?.mark.as_mut())
            && mark.ink != ink
        {
            mark.paint(ink, cx);
        }
        let scale_bits = window.scale_factor().to_bits();
        let needs_refresh = self.files.viewer.as_ref().is_some_and(|v| {
            v.options.mode == FileViewMode::Preview
                && v.loaded.as_ref().is_some_and(|l| {
                    l.is_svg()
                        && l.svg_preview
                            .as_ref()
                            .is_none_or(|svg| svg.scale_bits != scale_bits)
                })
        });
        if needs_refresh {
            self.ensure_svg_preview(window, cx);
        }
    }

    fn ensure_svg_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let scale_bits = scale.to_bits();
        let (focus, source) = {
            let Some(v) = self.files.viewer.as_ref() else {
                return;
            };
            let Some(l) = v.loaded.as_ref().filter(|l| l.is_svg()) else {
                return;
            };
            if let Some(svg) = &l.svg_preview
                && svg.scale_bits == scale_bits
                && (!matches!(svg.status, SvgRasterStatus::Loading) || svg._task.is_some())
            {
                return;
            }
            (v.focus.clone(), Arc::<str>::from(l.file.text()))
        };

        if source.len() > MAX_SVG_BYTES {
            self.finish_svg_preview(focus, scale_bits, None, window, cx);
            return;
        }

        let key = SvgKey::standalone(source, scale);
        match key.request(cx) {
            RasterRequest::Ready(result) => {
                self.finish_svg_preview(focus, scale_bits, result, window, cx);
            }
            RasterRequest::Pending(wait) => {
                let Some(v) = self.files.viewer.as_mut().filter(|v| v.focus == focus) else {
                    return;
                };
                let Some(l) = v.loaded.as_mut().filter(|l| l.is_svg()) else {
                    return;
                };
                let previous_ready = l
                    .svg_preview
                    .as_ref()
                    .and_then(|s| s.displayed_raster().cloned());
                let auto_fell_back = l.svg_preview.as_ref().is_some_and(|s| s.auto_fell_back);
                let task = cx.spawn_in(window, async move |this, cx| {
                    let done = wait.finish().await;
                    let _ = this.update_in(cx, |this, window, cx| match done {
                        Some(result) => {
                            this.finish_svg_preview(focus, scale_bits, result, window, cx);
                        }
                        None => {
                            if let Some(svg) = this
                                .files
                                .viewer
                                .as_mut()
                                .filter(|v| v.focus == focus)
                                .and_then(|v| v.loaded.as_mut())
                                .and_then(|l| l.svg_preview.as_mut())
                            {
                                svg._task = None;
                            }
                            this.ensure_svg_preview(window, cx);
                        }
                    });
                });
                l.svg_preview = Some(SvgFilePreview {
                    scale_bits,
                    status: SvgRasterStatus::Loading,
                    previous_ready,
                    auto_fell_back,
                    _task: Some(task),
                });
                cx.notify();
            }
        }
    }

    fn finish_svg_preview(
        &mut self,
        focus: FocusHandle,
        scale_bits: u32,
        result: Option<Entity<Raster>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewer_focused = self
            .files
            .viewer
            .as_ref()
            .filter(|v| v.focus == focus)
            .is_some_and(|v| v.focus.is_focused(window) || v.focus.contains_focused(window, cx));
        let Some(v) = self.files.viewer.as_mut().filter(|v| v.focus == focus) else {
            return;
        };
        let Some(l) = v.loaded.as_mut().filter(|l| l.is_svg()) else {
            return;
        };
        match result {
            Some(raster) => {
                l.svg_preview = Some(SvgFilePreview {
                    scale_bits,
                    status: SvgRasterStatus::Ready(raster),
                    previous_ready: None,
                    auto_fell_back: false,
                    _task: None,
                });
            }
            None => {
                let should_fallback = v.options.mode == FileViewMode::Preview;
                let prev_auto = l.svg_preview.as_ref().is_some_and(|s| s.auto_fell_back);
                l.svg_preview = Some(SvgFilePreview {
                    scale_bits,
                    status: SvgRasterStatus::Failed,
                    previous_ready: None,
                    auto_fell_back: prev_auto || should_fallback,
                    _task: None,
                });
                if should_fallback {
                    v.options.mode = FileViewMode::Source;
                    if v.note.is_empty() {
                        v.note = "SVG preview unavailable. Showing source.".into();
                    }
                    if viewer_focused {
                        self.focus_file_content(window, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    fn focus_file_content(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.files.viewer.as_ref() else {
            return;
        };
        if v.options.mode.shows_preview()
            && let Some(preview) = v.preview()
        {
            let focus = preview.text_view.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        } else if v.options.mode == FileViewMode::Preview
            && v.loaded.as_ref().is_some_and(Loaded::is_svg)
        {
            window.focus(&v.focus, cx);
        } else if let Some(l) = &v.loaded {
            l.editor.update(cx, |editor, cx| editor.focus(window, cx));
        }
    }

    fn file_actions_allowed(&self, cx: &App) -> bool {
        self.panels(cx).active(Pane::File)
            && self.files.viewer.as_ref().is_some_and(|v| {
                self.file_owner(v.owner.side, cx).as_ref() == Some(&v.owner)
                    && v.owner.current(self.controller.read(cx))
            })
    }

    pub(in crate::ui) fn toggle_markdown_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = if self
            .files
            .viewer
            .as_ref()
            .is_some_and(|v| v.options.mode == FileViewMode::Preview)
        {
            FileViewMode::Source
        } else {
            FileViewMode::Preview
        };
        self.set_file_view_mode(mode, window, cx);
    }

    pub(in crate::ui) fn toggle_markdown_split(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = self
            .files
            .viewer
            .as_ref()
            .filter(|v| v.split())
            .map_or(FileViewMode::Split, |v| v.options.before_split);
        self.set_file_view_mode(mode, window, cx);
    }

    pub(super) fn set_file_view_mode(
        &mut self,
        mode: FileViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.file_actions_allowed(cx) {
            return;
        }
        let Some((kind, old, find_focused)) = self.files.viewer.as_ref().and_then(|v| {
            let l = v.loaded.as_ref()?;
            if v.options.mode == mode {
                return None;
            }
            match l.kind {
                FileKind::Text => return None,
                FileKind::Svg if mode == FileViewMode::Split => return None,
                FileKind::Svg if mode == FileViewMode::Preview && l.svg_preview_failed() => {
                    return None;
                }
                _ => {}
            }
            let find_focused = v
                .find
                .as_ref()
                .is_some_and(|f| f.input.focus_handle(cx).contains_focused(window, cx));
            Some((l.kind, v.options.mode, find_focused))
        }) else {
            return;
        };
        if mode == FileViewMode::Split && !self.geometry(window, cx).allows_file_split() {
            return;
        }
        if !mode.shows_preview() {
            self.clear_file_preview_selection(window, cx);
        }
        let v = self.files.viewer.as_mut().unwrap();
        if mode == FileViewMode::Split {
            v.options.before_split = old;
        }
        v.options.mode = mode;
        v.options.explicit_mode = true;
        v.prefer_preview = mode.shows_preview();
        if kind == FileKind::Svg && mode == FileViewMode::Preview {
            if let Some(l) = &v.loaded {
                l.editor.update(cx, |editor, cx| editor.close_search(cx));
            }
            v.find = None;
        }
        if let Some(p) = v.loaded.as_mut().and_then(|l| l.preview.as_mut()) {
            p.sync.reset();
        }
        if mode.shows_preview() {
            match kind {
                FileKind::Markdown => self.ensure_file_preview(window, cx),
                FileKind::Svg => self.ensure_svg_preview(window, cx),
                FileKind::Text => {}
            }
        }
        if !find_focused || (kind == FileKind::Svg && mode == FileViewMode::Preview) {
            self.focus_file_content(window, cx);
        }
        self.refresh_file_find(true, cx);
        cx.notify();
    }

    pub(in crate::ui) fn constrain_file_split_width(
        &mut self,
        geometry: layout::Geometry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !geometry.allows_file_split()
            && let Some(v) = self.files.viewer.as_mut().filter(|v| v.split())
        {
            let source_focused = v
                .loaded
                .as_ref()
                .is_some_and(|l| l.editor.focus_handle(cx).contains_focused(window, cx));
            v.options.mode = FileViewMode::Preview;
            if source_focused {
                // Transfer focus only if its pane is about to disappear.
                self.focus_file_content(window, cx);
            }
            self.refresh_file_find(false, cx);
            cx.notify();
        }
    }

    fn clear_file_preview_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.files.viewer.as_ref().and_then(Viewer::preview) {
            p.text_view
                .update(cx, |state, cx| state.clear_selection(cx));
        }
        if self.selection.active() == SelectionPane::FilePreview {
            TextSelection::clear(window, cx);
            self.selection
                .reconcile(true, true, true, false, window, cx);
        }
    }

    pub(in crate::ui) fn install_file_preview_spans(
        &mut self,
        id: EntityId,
        spans: Vec<BlockLineSpan>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = self
            .files
            .viewer
            .as_mut()
            .and_then(|v| v.loaded.as_mut())
            .and_then(|l| l.preview.as_mut())
            .filter(|p| p.text_view.entity_id() == id)
        {
            p.spans = spans;
            p.sync.reset();
            self.refresh_file_preview(window, cx);
        }
    }

    pub(in crate::ui) fn file_preview_images_ready(
        &mut self,
        id: EntityId,
        cx: &mut Context<Self>,
    ) {
        if self
            .files
            .viewer
            .as_ref()
            .and_then(Viewer::preview)
            .is_some_and(|p| p.text_view.entity_id() == id)
        {
            cx.notify();
        }
    }

    pub(in crate::ui) fn refresh_file_preview(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.files.viewer.as_mut().filter(|v| v.preview_open()) else {
            return;
        };
        let l = v.loaded.as_mut().unwrap();
        let p = l.preview.as_mut().unwrap();
        let rendered = p.text_view.read(cx).rendered_text();
        let changed = p.last_rendered.as_ref() != Some(&rendered);
        if changed {
            p.last_rendered = Some(rendered);
        }
        p.reveal_pending(&l.file, cx);
        if changed {
            self.refresh_file_find(true, cx);
        }
        cx.notify();
    }

    fn sample_file_split(&mut self, focus: &FocusHandle, cx: &mut Context<Self>) {
        let Some(l) = self
            .files
            .viewer
            .as_mut()
            .filter(|v| &v.focus == focus && v.split())
            .and_then(|v| v.loaded.as_mut())
        else {
            return;
        };
        let Some(p) = l.preview.as_mut() else {
            return;
        };
        if p.sync
            .update(&l.editor, &p.text_view, &l.file, &p.spans, cx)
        {
            cx.notify();
        }
    }

    pub(in crate::ui) fn follow_file_preview_link(
        &mut self,
        id: EntityId,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.file_actions_allowed(cx) {
            return;
        }
        let Some(v) = self.files.viewer.as_ref().filter(|v| {
            v.preview_open() && v.preview().is_some_and(|p| p.text_view.entity_id() == id)
        }) else {
            return;
        };
        let target = resolve_markdown_link(v.location.path(), url);
        match target {
            MarkdownLinkTarget::Anchor(anchor) => self.jump_file_anchor(&anchor, window, cx),
            MarkdownLinkTarget::WorkspaceFile { .. } => {
                self.follow_workspace_link(v.owner.clone(), &target, true, window, cx)
            }
            MarkdownLinkTarget::External(url) => super::open_external(&url, cx),
            MarkdownLinkTarget::Blocked => {
                self.files.viewer.as_mut().unwrap().note =
                    "Link is not a workspace path or a supported URL.".into();
                cx.notify();
            }
        }
    }

    pub(super) fn follow_workspace_link(
        &mut self,
        owner: FileQuoteTarget,
        target: &MarkdownLinkTarget,
        from_preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let MarkdownLinkTarget::WorkspaceFile {
            path,
            lines,
            anchor,
        } = target
        else {
            return;
        };
        let mut options = ViewOptions::default();
        if from_preview && is_markdown_path(path) && lines.is_none() {
            if let Some(v) = &self.files.viewer {
                options = v.options.clone();
            }
        } else if lines.is_none()
            && (is_svg_path(path) || (is_markdown_path(path) && anchor.is_some()))
        {
            options.mode = FileViewMode::Preview;
        }
        options.anchor = anchor.clone();
        options.explicit_mode = true;
        let entry = HistoryEntry {
            location: FileLocation::Exact {
                path: path.clone(),
                lines: *lines,
            },
            snapshot: None,
            options,
        };
        self.navigate_file(owner, entry, None, window, cx);
    }

    // Applied after layout, once per navigation. Never select the target range
    // or let the editor reveal its far endpoint instead of the first row.
    fn reveal_source(&mut self, focus: &FocusHandle, cx: &mut Context<Self>) {
        let Some(l) = self
            .files
            .viewer
            .as_mut()
            .filter(|v| &v.focus == focus && v.options.mode.shows_source())
            .and_then(|v| v.loaded.as_mut())
        else {
            return;
        };
        if let Some(line) = l.scroll_line
            && let Some(height) = l.editor.read(cx).line_height()
        {
            l.scroll_line = None;
            l.editor.update(cx, |e, cx| {
                e.set_scroll_y_f64(-((line - 1) as f64) * f64::from(f32::from(height)), cx)
            });
        }
    }

    fn jump_file_anchor(&mut self, anchor: &str, window: &mut Window, cx: &mut Context<Self>) {
        if anchor.is_empty() {
            self.jump_file_line(1, None, window, cx);
            return;
        }
        let Some(v) = self.files.viewer.as_mut() else {
            return;
        };
        let Some(l) = v.loaded.as_mut().filter(|l| l.is_markdown()) else {
            return;
        };
        let Some(heading) = find_heading_by_anchor(l.headings(), anchor).cloned() else {
            v.note = format!("No heading matches #{anchor}.");
            cx.notify();
            return;
        };
        self.jump_file_line(heading.line, Some(heading), window, cx);
    }

    fn jump_file_line(
        &mut self,
        line: usize,
        heading: Option<MarkdownHeading>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.files.viewer.as_mut() else {
            return;
        };
        let Some(l) = &mut v.loaded else {
            return;
        };
        let Some(range) = l.file.line_range(line) else {
            return;
        };
        v.options.anchor = heading.as_ref().map(|h| h.slug.clone());
        v.note.clear();
        l.editor.update(cx, |e, cx| {
            e.set_selected_range(range.start..range.start, cx);
            if let Some(height) = e.line_height() {
                e.set_scroll_y_f64(-((line - 1) as f64) * f64::from(f32::from(height)), cx);
            }
        });
        l.initial_jump = range.clone();
        if let Some(p) = l.preview.as_mut() {
            p.pending_jump = Some(heading.as_ref().map_or(range, |h| h.source_range.clone()));
            p.active_heading_slug = v.options.anchor.clone();
            p.anchor_highlight = heading.map(|h| h.source_range);
            p.anchor_generation = p.anchor_generation.wrapping_add(1);
            if v.options.mode.shows_preview() {
                p.reveal_pending(&l.file, cx);
            }
            if p.anchor_highlight.is_some() {
                const ANCHOR_HIGHLIGHT: Duration = Duration::from_millis(1150);
                let generation = p.anchor_generation;
                let id = p.text_view.entity_id();
                let delay = cx.background_executor().timer(ANCHOR_HIGHLIGHT);
                cx.spawn_in(window, async move |this, cx| {
                    delay.await;
                    let _ = this.update(cx, |this, cx| {
                        if let Some(p) = this
                            .files
                            .viewer
                            .as_mut()
                            .and_then(|v| v.loaded.as_mut())
                            .and_then(|l| l.preview.as_mut())
                            .filter(|p| {
                                p.text_view.entity_id() == id && p.anchor_generation == generation
                            })
                        {
                            p.anchor_highlight = None;
                            this.paint_file_highlights(false, cx);
                        }
                    });
                })
                .detach();
            }
        }
        self.paint_file_highlights(false, cx);
        cx.notify();
    }

    fn back_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.files.viewer.as_mut() else {
            return;
        };
        let Some(entry) = v.history.pop() else {
            return;
        };
        let owner = v.owner.clone();
        let history = std::mem::take(&mut v.history);
        self.navigate_file(owner, entry, Some(history), window, cx);
    }

    fn reload_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(v) = self.files.viewer.as_ref() {
            let mut options = v.options.clone();
            let retry_svg_preview = v
                .loaded
                .as_ref()
                .and_then(|l| l.svg_preview.as_ref())
                .is_some_and(|svg| svg.auto_fell_back);
            options.explicit_mode = !retry_svg_preview;
            let entry = HistoryEntry {
                location: v.location.clone(),
                snapshot: v.snapshot.clone(),
                options,
            };
            self.navigate_file(v.owner.clone(), entry, Some(v.history.clone()), window, cx);
        }
    }

    pub(in crate::ui) fn toggle_file_outline(&mut self, cx: &mut Context<Self>) {
        if !self.file_actions_allowed(cx) {
            return;
        }
        let Some(v) = self.files.viewer.as_mut() else {
            return;
        };
        let Some(l) = v.loaded.as_mut().filter(|l| l.is_markdown()) else {
            return;
        };
        v.options.outline_open = !v.options.outline_open;
        if v.options.outline_open {
            l.headings();
        }
        cx.notify();
    }

    fn toggle_split_sync(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.files.viewer.as_mut().filter(|v| v.split()) else {
            return;
        };
        v.options.sync_scroll = !v.options.sync_scroll;
        if let Some(p) = v.loaded.as_mut().and_then(|l| l.preview.as_mut()) {
            p.sync.enabled = v.options.sync_scroll;
            p.sync.reset();
        }
        cx.notify();
    }

    fn track_source_drag(&mut self, released: bool, cx: &mut Context<Self>) {
        let Some(l) = self.files.viewer.as_mut().and_then(|v| v.loaded.as_mut()) else {
            return;
        };
        let Some(mark) = &mut l.mark else {
            return;
        };
        let Some(initial) = &mark.selection_on_press else {
            return;
        };
        let selection = l.editor.read(cx).selected_range();
        if !selection.is_empty() && &selection != initial {
            // Keep the gutter width stable under the pointer while dragging.
            mark.gutter.clear(cx);
            mark.fill.dispose(cx);
            l.mark = None;
        } else if released {
            mark.selection_on_press = None;
        }
    }

    fn quote_file_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.file_actions_allowed(cx) {
            return;
        }
        let v = self.files.viewer.as_ref().unwrap();
        let Some((range, preview)) = v.selection(window, cx) else {
            return;
        };
        self.quote_file_range(range, preview, window, cx);
    }

    fn quote_preview_range(
        &mut self,
        id: EntityId,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_actions_allowed(cx)
            && self
                .files
                .viewer
                .as_ref()
                .filter(|v| v.preview_open())
                .and_then(Viewer::preview)
                .is_some_and(|p| p.text_view.entity_id() == id)
        {
            self.quote_file_range(range, true, window, cx);
        }
    }

    fn quote_file_range(
        &mut self,
        range: Range<usize>,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = self.files.viewer.as_ref().unwrap();
        let Some(l) = &v.loaded else {
            return;
        };
        let result = l
            .file
            .selection(range)
            .map_err(|e| e.to_string())
            .and_then(|item| {
                if !preview && l.editor.read(cx).selected_value().as_ref() != item.excerpt {
                    return Err("Selection changed. Select the text again.".into());
                }
                let label = item.label();
                self.controller.update(cx, |c, cx| {
                    c.change_quote(
                        &v.owner,
                        |selections| selections.push_file(item).map_err(|e| e.to_string()),
                        cx,
                    )
                })?;
                Ok(format!("Quoted {label}"))
            });
        if result.is_ok()
            && let Some(id) = v.owner.side
        {
            self.files.expanded = false;
            self.files.side_only = false;
            self.focus_side_composer(id, window, cx);
        }
        self.files.viewer.as_mut().unwrap().note = result.unwrap_or_else(|e| e);
        cx.notify();
    }

    pub(in crate::ui) fn cancel_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.files.viewer.is_none() {
            return false;
        }
        if self.files.side_only {
            self.files.side_only = false;
        } else if self
            .files
            .viewer
            .as_ref()
            .and_then(|v| v.find.as_ref())
            .is_some_and(|f| super::super::window::textarea_is_composing(&f.input, window, cx))
            || self.close_file_find(window, cx)
        {
            return true;
        } else if self.files.expanded {
            self.files.expanded = false;
        } else {
            self.close_file(window, cx);
        }
        cx.notify();
        true
    }

    pub(in crate::ui) fn close_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_file_preview_selection(window, cx);
        let Some(v) = self.files.viewer.take() else {
            return;
        };
        self.files.expanded = false;
        self.files.side_only = false;
        let previous = self
            .files
            .previous
            .take()
            .and_then(|bookmark| bookmark.resolve(self, cx));
        let focused = v.focus.contains_focused(window, cx)
            || v.focus.is_focused(window)
            || window.focused(cx).is_none();
        if focused && v.owner.current(self.controller.read(cx)) {
            if let Some(h) = previous {
                window.focus(&h, cx);
            } else if v.owner.side.is_some() {
                if let Some(input) = &self.side_ui.input {
                    input.update(cx, |s, cx| s.focus(window, cx));
                }
            } else {
                self.composer.update(cx, |s, cx| s.focus(window, cx));
            }
        }
        self.sync_pane_selection(window, cx);
        cx.notify();
    }
}

pub(super) fn highlighter_language_for_path(path: &str) -> Option<String> {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())?;
    let lower = name.to_ascii_lowercase();
    let special = match lower.as_str() {
        "makefile" | "gnumakefile" => Some("make"),
        "dockerfile" | "containerfile" => Some("dockerfile"),
        "cmakelists.txt" => Some("cmake"),
        "cargo.lock" => Some("toml"),
        ".gitignore" | ".dockerignore" | ".ignore" => Some("gitignore"),
        ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" | ".zprofile" | ".env" => Some("bash"),
        "gemfile" | "rakefile" | "podfile" | "vagrantfile" => Some("ruby"),
        _ => None,
    };
    if let Some(lang) = special {
        return Some(lang.to_owned());
    }
    let (stem, ext) = lower.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some(match ext {
        "ipp" | "tpp" | "inl" | "ixx" | "cppm" => "cpp".to_owned(),
        "svg" => "xml".to_owned(),
        other => other.to_owned(),
    })
}

#[cfg(test)]
mod highlighter_path_tests {
    use super::highlighter_language_for_path;

    #[test]
    fn resolves_extensions_special_filenames_and_ignores_directory_dots() {
        assert_eq!(
            highlighter_language_for_path("include/gpf/project_polylines_on_mesh.hpp").as_deref(),
            Some("hpp")
        );
        assert_eq!(
            highlighter_language_for_path("Main.HPP").as_deref(),
            Some("hpp")
        );
        assert_eq!(
            highlighter_language_for_path("src/lib.rs").as_deref(),
            Some("rs")
        );
        for cpp_header in [
            "detail/impl.ipp",
            "math.tpp",
            "util.inl",
            "mod.ixx",
            "a.cppm",
        ] {
            assert_eq!(
                highlighter_language_for_path(cpp_header).as_deref(),
                Some("cpp"),
                "{cpp_header}"
            );
        }
        assert_eq!(
            highlighter_language_for_path("Makefile").as_deref(),
            Some("make")
        );
        assert_eq!(
            highlighter_language_for_path("v1.0/Makefile").as_deref(),
            Some("make")
        );
        assert_eq!(
            highlighter_language_for_path("docker/Dockerfile").as_deref(),
            Some("dockerfile")
        );
        assert_eq!(
            highlighter_language_for_path("CMakeLists.txt").as_deref(),
            Some("cmake")
        );
        assert_eq!(
            highlighter_language_for_path("Cargo.lock").as_deref(),
            Some("toml")
        );
        assert_eq!(
            highlighter_language_for_path(".gitignore").as_deref(),
            Some("gitignore")
        );
        assert_eq!(highlighter_language_for_path("a.b/README"), None);
        assert_eq!(highlighter_language_for_path(".hidden"), None);
    }
}
