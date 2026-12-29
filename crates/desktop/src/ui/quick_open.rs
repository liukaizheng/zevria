//! Quick Open and the read-only inspector. A selection is never draft state
//! until `quote_file_selection` is invoked by an explicit user action.
mod viewer;
use super::{
    layout::{self, Layer, Pane},
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions,
    controller::{FileQuoteTarget, SessionController},
};
#[cfg(test)]
use gpui_kit::component::input::EditorState;
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{InputEvent, Textarea, TextareaState},
};
use gpui_kit::{prelude::*, *};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[cfg(test)]
pub(super) use viewer::FileViewMode;
use viewer::{FileLocation, Viewer};
use zevria_foundation::{
    ConversationSelection, FileSelectionReference, PromptSelections, SideChatId,
};
use zevria_presentation::{file_view::split_line, workspace_files::Index};

#[derive(Default)]
pub(super) struct Files {
    pub picker: Option<Picker>,
    pub viewer: Option<Viewer>,
    pub expanded: bool,
    pub side_only: bool,
    pub custom_width: Option<f32>,
    drag_offset: Pixels,
    previous: Option<layout::ReturnFocus>,
    parked: Option<Pane>,
    expanded_quotes: Vec<(Option<SideChatId>, Snapshot)>,
}

impl Files {
    pub(super) fn reconcile(&mut self, controller: &SessionController) {
        let Some(slot) = controller.active() else {
            *self = Self::default();
            return;
        };
        let m = &slot.model;
        let available = layout::files_available(controller);
        if !available
            || m.controls.models.is_open()
            || m.controls.question.is_some()
            || self
                .picker
                .as_ref()
                .is_some_and(|p| !p.owner.current(controller))
        {
            self.picker = None;
        }
        let inspector = layout::inspector(controller);
        if !available
            || self
                .viewer
                .as_ref()
                .is_some_and(|v| !v.owner.current(controller))
            || (inspector.is_some() && inspector != self.parked)
        {
            self.viewer = None;
            self.expanded = false;
            self.side_only = false;
            self.previous = None;
        }
        self.expanded_quotes.retain(|(side, x)| match side {
            None => x.in_draft(&slot.selections),
            Some(id) => m
                .side_chats
                .iter()
                .any(|p| p.descriptor.id == *id && x.in_draft(&p.selections)),
        });
    }
}

pub(super) struct Picker {
    owner: FileQuoteTarget,
    search: Entity<TextareaState>,
    _events: Subscription,
    previous: Option<WeakFocusHandle>,
    index: Option<Arc<Index>>,
    results: Vec<String>,
    line: Option<usize>,
    selected: usize,
    note: String,
    cancel: Arc<AtomicBool>,
    query_cancel: Arc<AtomicBool>,
    scroll: ScrollHandle,
}
impl Drop for Picker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.query_cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone)]
pub(crate) struct ChatLink {
    pub target: FileQuoteTarget,
    pub location: zevria_presentation::markdown_doc::MarkdownLinkTarget,
}
impl EventEmitter<ChatLink> for SessionController {}

pub(super) fn open_external(url: &str, cx: &mut App) {
    if url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "mailto")) {
        cx.open_url(url);
    }
}

#[derive(Clone)]
pub(crate) struct OpenSnapshot {
    target: FileQuoteTarget,
    reference: FileSelectionReference,
}
impl EventEmitter<OpenSnapshot> for SessionController {}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Snapshot {
    File(FileSelectionReference),
    Conversation(ConversationSelection),
}

impl Snapshot {
    pub(super) fn iter(selections: &PromptSelections) -> impl Iterator<Item = Self> + '_ {
        selections.files().iter().cloned().map(Self::File).chain(
            selections
                .conversations()
                .iter()
                .cloned()
                .map(Self::Conversation),
        )
    }
    fn in_draft(&self, selections: &PromptSelections) -> bool {
        match self {
            Self::File(item) => selections.files().contains(item),
            Self::Conversation(item) => selections.conversations().contains(item),
        }
    }
    pub(super) fn label(&self) -> String {
        match self {
            Self::File(item) => item.label(),
            Self::Conversation(item) => item.label(),
        }
    }
}

pub(super) fn snapshot_body(
    index: usize,
    item: &Snapshot,
    target: Option<FileQuoteTarget>,
    controller: &Entity<SessionController>,
    cx: &App,
) -> AnyElement {
    const SNAPSHOT_MAX_HEIGHT: f32 = 176.;
    let (excerpt, request) = match item {
        Snapshot::File(file) => (
            &file.excerpt,
            target.map(|target| OpenSnapshot {
                target,
                reference: file.clone(),
            }),
        ),
        Snapshot::Conversation(item) => (&item.excerpt, None),
    };
    let controller = controller.clone();
    div()
        .id(("file-snapshot", index))
        .flex()
        .flex_col()
        .pl(px(10.))
        .border_l_1()
        .border_color(tones(cx).hairline)
        .child(
            style::mono()
                .id(("quote-code", index))
                .max_h(px(SNAPSHOT_MAX_HEIGHT))
                .overflow_scroll()
                .child(excerpt.clone()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(style::SPACE_M))
                .child(
                    style::meta()
                        .text_color(palette(cx).text.muted)
                        .child("Saved quote"),
                )
                .when(matches!(item, Snapshot::File(_)), |d| {
                    d.child(
                        Button::new(("file-current", index))
                            .ghost()
                            .xsmall()
                            .label("Open current file")
                            .disabled(request.is_none())
                            .on_click(move |_, _, cx| {
                                if let Some(request) = &request {
                                    controller.update(cx, |_, cx| cx.emit(request.clone()));
                                }
                            }),
                    )
                }),
        )
        .into_any_element()
}

impl DesktopWindow {
    pub(super) fn draft_quotes(
        &self,
        side: Option<SideChatId>,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let slot = self.controller.read(cx).active()?;
        let selections = match side {
            None => &slot.selections,
            Some(s) => {
                &slot
                    .model
                    .side_chats
                    .iter()
                    .find(|p| p.descriptor.id == s)?
                    .selections
            }
        };
        if selections.is_empty() {
            return None;
        }
        let target = self.controller.read(cx).file_quote_target(side)?;
        const DRAFT_QUOTES_MAX_HEIGHT: f32 = 154.;
        let mut strip = div()
            .id("draft-quotes")
            .flex()
            .flex_col()
            .max_h(px(DRAFT_QUOTES_MAX_HEIGHT))
            .overflow_y_scroll();
        for (index, item) in Snapshot::iter(selections).enumerate() {
            let open = self
                .files
                .expanded_quotes
                .iter()
                .any(|(s, x)| *s == side && x == &item);
            let saved = item.clone();
            let check = selections.clone();
            let remove_target = target.clone();
            strip = strip.child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .child(
                        Button::new(("draft-quote", index))
                            .ghost()
                            .xsmall()
                            .max_w_full()
                            .min_w_0()
                            .child(style::mono().truncate().child(format!(
                                "{} {}",
                                if open { "▾" } else { "▸" },
                                item.label()
                            )))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !open {
                                    this.files.expanded_quotes.push((side, saved.clone()));
                                } else {
                                    this.files
                                        .expanded_quotes
                                        .retain(|(s, x)| *s != side || x != &saved);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(("remove-quote", index))
                            .ghost()
                            .xsmall()
                            .label("×")
                            .accessibility_label(format!("Remove {}", item.label()))
                            .disabled(!editable)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.controller.update(cx, |c, cx| {
                                    c.change_quote(
                                        &remove_target,
                                        |selections| {
                                            if *selections != check {
                                                return Err("Draft changed".into());
                                            }
                                            selections.remove(index);
                                            Ok(())
                                        },
                                        cx,
                                    )
                                });
                            })),
                    ),
            );
            if open {
                strip = strip.child(snapshot_body(
                    index,
                    &item,
                    Some(target.clone()),
                    &self.controller,
                    cx,
                ));
            }
        }
        Some(strip.into_any_element())
    }
    #[cfg(test)]
    pub(super) fn file_editor(&self) -> Option<Entity<EditorState>> {
        self.files.viewer.as_ref()?.editor()
    }
    fn file_owner(&self, side: Option<SideChatId>, cx: &App) -> Option<FileQuoteTarget> {
        let controller = self.controller.read(cx);
        if self.panels(cx).top != Layer::Body
            || self.git_diff_open()
            || !layout::files_available(controller)
        {
            return None;
        }
        controller.image_attachment_target(side)?;
        controller.file_quote_target(side)
    }
    pub(super) fn quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let side = match self.focused_pane(window, cx) {
            Some(Pane::File) => {
                if let Some(v) = &self.files.viewer
                    && self.file_owner(v.owner.side, cx).as_ref() == Some(&v.owner)
                {
                    self.open_file_picker(v.owner.clone(), window, cx);
                }
                return;
            }
            Some(Pane::Side) => {
                let Some(side) = self.controller.read(cx).model().controls.selected_side_chat
                else {
                    return;
                };
                Some(side)
            }
            Some(Pane::Main) => None,
            _ => return,
        };
        self.open_workspace_file(side, None, window, cx);
    }

    fn source_visible(&self, side: Option<SideChatId>, cx: &App) -> bool {
        self.panels(cx).active(if side.is_some() {
            Pane::Side
        } else {
            Pane::Main
        })
    }

    pub(super) fn open_chat_link(
        &mut self,
        request: &ChatLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.source_visible(request.target.side, cx)
            || self.file_owner(request.target.side, cx).as_ref() != Some(&request.target)
        {
            return;
        }
        self.follow_workspace_link(request.target.clone(), &request.location, false, window, cx);
    }
    pub(super) fn active_viewer_path(&self) -> Option<&str> {
        self.files.viewer.as_ref().map(Viewer::path)
    }

    pub(super) fn open_exact_workspace_file(
        &mut self,
        preferred_side: Option<SideChatId>,
        rel_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let owner = if let Some(v) = &self.files.viewer
            && self.file_owner(v.owner.side, cx).as_ref() == Some(&v.owner)
        {
            v.owner.clone()
        } else if let Some(side) = preferred_side
            && self.source_visible(Some(side), cx)
            && let Some(owner) = self.file_owner(Some(side), cx)
        {
            owner
        } else if self.source_visible(None, cx)
            && let Some(owner) = self.file_owner(None, cx)
        {
            owner
        } else {
            return false;
        };
        self.load_file(
            owner,
            FileLocation::Exact {
                path: rel_path,
                lines: None,
            },
            None,
            window,
            cx,
        );
        true
    }

    pub(super) fn open_workspace_file(
        &mut self,
        side: Option<SideChatId>,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(owner) = self.file_owner(side, cx) else {
            return false;
        };
        if !self.source_visible(side, cx) {
            return false;
        }
        if let Some(path) = path {
            self.load_file(owner, FileLocation::Query(path), None, window, cx);
        } else {
            self.open_file_picker(owner, window, cx);
        }
        true
    }

    fn open_file_picker(
        &mut self,
        owner: FileQuoteTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = window.focused(cx).map(|h| h.downgrade());
        let search = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Find a file or jump to path:line")
                .submit_on_enter(true)
        });
        let events = cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.search_files(cx),
                InputEvent::PressEnter {
                    shift: false,
                    secondary: false,
                } => this.pick_file(window, cx),
                _ => (),
            },
        );
        search.update(cx, |s, cx| s.focus(window, cx));
        let cancel = Arc::new(AtomicBool::new(false));
        let root = owner.root.clone();
        self.files.picker = Some(Picker {
            owner,
            search,
            _events: events,
            previous,
            index: None,
            results: vec![],
            selected: 0,
            line: None,
            note: "Looking for workspace files…".into(),
            cancel: cancel.clone(),
            query_cancel: Default::default(),
            scroll: ScrollHandle::new(),
        });
        let scan = cx.background_executor().spawn(async move {
            Index::scan_for_viewer(&root, &|| cancel.load(Ordering::Relaxed))
                .map(|i| (cancel, Arc::new(i)))
        });
        cx.spawn(async move |this, cx| {
            let Some((token, index)) = scan.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let Some(p) = this.files.picker.as_mut().filter(|p| {
                    Arc::ptr_eq(&p.cancel, &token) && p.owner.current(this.controller.read(cx))
                }) else {
                    return;
                };
                p.index = Some(index);
                this.search_files(cx);
            });
        })
        .detach();
        cx.notify();
    }
    fn search_files(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.files.picker.as_mut() else {
            return;
        };
        let Some(index) = p.index.clone() else {
            return;
        };
        p.query_cancel.store(true, Ordering::Relaxed);
        p.query_cancel = Default::default();
        let token = p.query_cancel.clone();
        p.selected = 0;
        p.results.clear();
        p.line = None;
        p.scroll.set_offset(Point::default());
        let query = p.search.read(cx).value().to_string();
        p.note = "Searching…".into();
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let parsed = if index.paths.binary_search(&query).is_ok() {
                Ok((query.as_str(), None))
            } else {
                split_line(&query)
            };
            let (results, line, note) = match parsed {
                Err(e) => (vec![], None, e.to_string()),
                Ok((name, line)) => {
                    let results = index.search(name, &|| token.load(Ordering::Relaxed))?;
                    let note = if index.status.unavailable {
                        "Workspace unavailable"
                    } else if results.is_empty() {
                        "No matching files"
                    } else if index.status.incomplete || index.status.errors > 0 {
                        "Some files could not be indexed"
                    } else {
                        ""
                    };
                    (results, line, note.into())
                }
            };
            Some((token, results, line, note))
        });
        cx.spawn(async move |this, cx| {
            let Some((token, results, line, note)) = job.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(p) = this
                    .files
                    .picker
                    .as_mut()
                    .filter(|p| Arc::ptr_eq(&p.query_cancel, &token))
                {
                    p.results = results;
                    p.line = line;
                    p.note = note;
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn step_file(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(p) = self.files.picker.as_mut() {
            p.selected = p
                .selected
                .saturating_add_signed(delta)
                .min(p.results.len().saturating_sub(1));
            p.scroll.scroll_to_item(p.selected);
            cx.notify();
        }
    }
    fn pick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.files.picker.as_ref() else {
            return;
        };
        let Some(path) = p.results.get(p.selected).cloned() else {
            return;
        };
        let owner = p.owner.clone();
        let location = FileLocation::Exact {
            path,
            lines: p
                .line
                .map(zevria_presentation::markdown_doc::SourceLines::single),
        };
        if self.panels(cx).top != Layer::Picker {
            return;
        }
        let previous = p.previous.clone();
        self.files.picker = None;
        if self.file_owner(owner.side, cx).as_ref() != Some(&owner) {
            return;
        }
        if let Some(focus) = previous.and_then(|h| h.upgrade()) {
            window.focus(&focus, cx);
        }
        self.load_file(owner, location, None, window, cx);
    }
    pub(super) fn cancel_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels(cx).top != Layer::Picker
            || self
                .files
                .picker
                .as_ref()
                .is_some_and(|p| super::window::textarea_is_composing(&p.search, window, cx))
        {
            return;
        }
        if let Some(p) = self.files.picker.take() {
            if let Some(focus) = p.previous.as_ref().and_then(|h| h.upgrade()) {
                window.focus(&focus, cx);
            } else {
                self.composer.update(cx, |s, cx| s.focus(window, cx));
            }
            cx.notify();
        }
    }
    pub(super) fn file_picker(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const TOP_OFFSET: f32 = 64.;
        const SIDE_MARGIN: f32 = 32.;
        const MAX_WIDTH: f32 = 620.;
        const ROW_HEIGHT: f32 = 32.;
        // Reserve the search row, note, padding and space around the sheet.
        const NON_LIST_HEIGHT: f32 = 210.;
        const MIN_LIST_HEIGHT: f32 = 84.;
        const MAX_LIST_HEIGHT: f32 = 430.;
        let p = self.files.picker.as_ref()?;
        let viewport = window.viewport_size();
        let sheet_width = (f32::from(viewport.width) - 2. * SIDE_MARGIN).min(MAX_WIDTH);
        let list_height =
            (f32::from(viewport.height) - NON_LIST_HEIGHT).clamp(MIN_LIST_HEIGHT, MAX_LIST_HEIGHT);
        let t = palette(cx);
        let mut list = div()
            .id("file-results")
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&p.scroll)
            .max_h(px(list_height));
        for (i, path) in p.results.iter().enumerate() {
            let (dir, base) = path.rsplit_once('/').unwrap_or(("", path));
            list = list.child(
                div()
                    .id(("file-choice", i))
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(ROW_HEIGHT))
                    .px(px(10.))
                    .gap(px(10.))
                    .rounded(px(style::RADIUS_M))
                    .cursor_pointer()
                    .when(i == p.selected, |d| d.bg(tones(cx).list_active))
                    .hover(|d| d.bg(tones(cx).list_active))
                    .child(style::mono().truncate().child(base.to_owned()))
                    .child(
                        style::meta()
                            .flex_1()
                            .truncate()
                            .text_color(t.text.muted)
                            .child(dir.to_owned()),
                    )
                    .when_some(p.line, |d, n| {
                        d.child(style::meta().child(format!("Line {n}")))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(p) = this.files.picker.as_mut() {
                            p.selected = i;
                        }
                        this.pick_file(window, cx)
                    })),
            );
        }
        let sheet = div()
            .id("quick-open")
            .key_context("ZevriaQuickOpen")
            .w(px(sheet_width))
            .flex()
            .flex_col()
            .p(px(style::SPACE_L))
            .gap(px(style::SPACE_M))
            .bg(t.surfaces.overlay)
            .shadow_lg()
            .rounded(px(style::RADIUS_L))
            .occlude()
            .on_action(cx.listener(|this, _: &actions::FileNext, _, cx| this.step_file(1, cx)))
            .on_action(cx.listener(|this, _: &actions::FilePrevious, _, cx| this.step_file(-1, cx)))
            .on_action(cx.listener(|this, _: &actions::FileCancel, window, cx| {
                this.cancel_picker(window, cx)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(style::SPACE_M))
                    .child(
                        div()
                            .flex_1()
                            .child(Textarea::new(&p.search).aria_label("Quick Open")),
                    )
                    .child(
                        Button::new("file-cancel")
                            .ghost()
                            .small()
                            .label("Cancel")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.cancel_picker(window, cx)),
                            ),
                    ),
            )
            .child(list)
            .when(!p.note.is_empty(), |d| {
                d.child(style::meta().text_color(t.text.muted).child(p.note.clone()))
            });
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(TOP_OFFSET))
                .child(sheet)
                .into_any_element(),
        )
    }
    pub(super) fn open_snapshot(
        &mut self,
        request: &OpenSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.source_visible(request.target.side, cx)
            || self.file_owner(request.target.side, cx).as_ref() != Some(&request.target)
        {
            return;
        }
        self.load_file(
            request.target.clone(),
            FileLocation::Exact {
                path: request.reference.path.clone(),
                lines: None,
            },
            Some(request.reference.clone()),
            window,
            cx,
        );
    }
}
