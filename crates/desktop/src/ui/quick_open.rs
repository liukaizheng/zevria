//! Quick Open and the read-only inspector. A selection is never draft state
//! until `quote_file_selection` is invoked by an explicit user action.
use super::{
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions::{self, Shortcut},
    controller::{FileQuoteTarget, SessionController},
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{self, Editor, EditorState, InputEvent, Textarea, TextareaState},
};
use gpui_kit::{prelude::*, *};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use zevria_foundation::{FileSelectionReference, SideChatId};
use zevria_presentation::{
    file_view::{FileView, split_line},
    workspace_files::Index,
};

#[derive(Default)]
pub(super) struct Files {
    pub picker: Option<Picker>,
    pub viewer: Option<Viewer>,
    expanded: Vec<(Option<SideChatId>, FileSelectionReference)>,
}

impl Files {
    pub(super) fn reconcile(&mut self, controller: &SessionController) {
        let Some(slot) = controller.active() else {
            *self = Self::default();
            return;
        };
        let m = &slot.model;
        if controller.is_quitting()
            || m.root.workflow.dialog().is_some()
            || m.controls.models.is_open()
            || m.controls.question.is_some()
            || m.jobs_panel_visible()
            || m.subtasks_panel_visible()
            || m.controls.mcp.open
            || m.controls.selected_child.is_some()
        {
            self.picker = None;
            self.viewer = None;
        }
        if self
            .picker
            .as_ref()
            .is_some_and(|p| !p.owner.current(controller))
        {
            self.picker = None;
        }
        if self
            .viewer
            .as_ref()
            .is_some_and(|v| !v.owner.current(controller))
        {
            self.viewer = None;
        }
        self.expanded.retain(|(side, x)| match side {
            None => slot.file_selections.contains(x),
            Some(id) => m
                .side_chats
                .iter()
                .any(|p| p.descriptor.id == *id && p.file_selections.contains(x)),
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

/// Only a fresh /open expression may be parsed for a trailing line number.
/// A resolved path stays literal even if a later reload fails and is retried.
#[derive(Clone)]
enum FileLocation {
    Query(String),
    Exact { path: String, line: usize },
}

impl FileLocation {
    fn path(&self) -> &str {
        match self {
            Self::Query(input) => input,
            Self::Exact { path, .. } => path,
        }
    }
}

pub(super) struct Viewer {
    focus: FocusHandle,
    owner: FileQuoteTarget,
    location: FileLocation,
    snapshot: Option<FileSelectionReference>,
    loaded: Option<Loaded>,
    note: String,
}
struct Loaded {
    file: FileView,
    editor: Entity<EditorState>,
    _watch: Subscription,
}

#[derive(Clone)]
pub(crate) struct OpenSnapshot {
    target: FileQuoteTarget,
    reference: FileSelectionReference,
}
impl EventEmitter<OpenSnapshot> for SessionController {}

pub(super) fn snapshot_body(
    index: usize,
    item: &FileSelectionReference,
    target: Option<FileQuoteTarget>,
    controller: &Entity<SessionController>,
    cx: &App,
) -> AnyElement {
    let request = target.map(|target| OpenSnapshot {
        target,
        reference: item.clone(),
    });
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
                .max_h(px(176.))
                .overflow_scroll()
                .child(item.excerpt.clone()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    style::meta()
                        .text_color(palette(cx).text.muted)
                        .child("Saved quote"),
                )
                .child(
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
                ),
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
        let files = match side {
            None => &slot.file_selections,
            Some(s) => {
                &slot
                    .model
                    .side_chats
                    .iter()
                    .find(|p| p.descriptor.id == s)?
                    .file_selections
            }
        };
        if files.is_empty() {
            return None;
        }
        let target = self.controller.read(cx).file_quote_target(side)?;
        let mut strip = div()
            .id("draft-quotes")
            .flex()
            .flex_col()
            .max_h(px(154.))
            .overflow_y_scroll();
        for (index, item) in files.iter().enumerate() {
            let open = self
                .files
                .expanded
                .iter()
                .any(|(s, x)| *s == side && x == item);
            let saved = item.clone();
            let check = item.clone();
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
                                    this.files.expanded.push((side, saved.clone()));
                                } else {
                                    this.files
                                        .expanded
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
                                    c.change_file_quote(
                                        &remove_target,
                                        |files| {
                                            if files.get(index) == Some(&check) {
                                                files.remove(index);
                                            }
                                            Ok(())
                                        },
                                        cx,
                                    )
                                });
                                this.files
                                    .expanded
                                    .retain(|(s, x)| *s != side || x != &check);
                            })),
                    ),
            );
            if open {
                strip = strip.child(snapshot_body(
                    index,
                    item,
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
        Some(self.files.viewer.as_ref()?.loaded.as_ref()?.editor.clone())
    }
    fn file_owner(&self, side: Option<SideChatId>, cx: &App) -> Option<FileQuoteTarget> {
        let controller = self.controller.read(cx);
        let slot = controller.active()?;
        if self.shortcuts_open()
            || controller.is_quitting()
            || slot.model.jobs_panel_visible()
            || slot.model.subtasks_panel_visible()
            || slot.model.controls.mcp.open
        {
            return None;
        }
        controller.image_attachment_target(side)?;
        controller.file_quote_target(side)
    }
    pub(super) fn quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The panel owns focus before its first frame and after a failed load;
        // the editor and toolbar are descendants once rendered. Never turn a
        // stale viewer target into a new main-chat request.
        if let Some(viewer) = self
            .files
            .viewer
            .as_ref()
            .filter(|v| v.focus.is_focused(window) || v.focus.contains_focused(window, cx))
        {
            if self.file_owner(viewer.owner.side, cx).as_ref() == Some(&viewer.owner) {
                self.open_file_picker(viewer.owner.clone(), window, cx);
            }
            return;
        }
        let side = if self
            .side_ui
            .input
            .as_ref()
            .is_some_and(|input| input.focus_handle(cx).contains_focused(window, cx))
        {
            let Some(id) = self.controller.read(cx).model().controls.selected_side_chat else {
                return;
            };
            Some(id)
        } else {
            None
        };
        self.open_workspace_file(side, None, window, cx);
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
        if self.files.picker.is_some() {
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
            line: p.line.unwrap_or(1),
        };
        self.files.picker = None;
        self.load_file(owner, location, None, window, cx);
    }
    fn cancel_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let p = self.files.picker.as_ref()?;
        let t = palette(cx);
        let mut list = div()
            .id("file-results")
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&p.scroll)
            .max_h(px(
                (f32::from(window.viewport_size().height) - 210.).clamp(84., 430.)
            ));
        for (i, path) in p.results.iter().enumerate() {
            let (dir, base) = path.rsplit_once('/').unwrap_or(("", path));
            list = list.child(
                div()
                    .id(("file-choice", i))
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(32.))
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
            .w(px((f32::from(window.viewport_size().width) - 64.).min(620.)))
            .flex()
            .flex_col()
            .p(px(12.))
            .gap(px(8.))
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
                    .gap(px(8.))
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
                .pt(px(64.))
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
        if self.files.picker.is_some()
            || self.file_owner(request.target.side, cx).as_ref() != Some(&request.target)
        {
            return;
        }
        self.load_file(
            request.target.clone(),
            FileLocation::Exact {
                path: request.reference.path.clone(),
                line: 1,
            },
            Some(request.reference.clone()),
            window,
            cx,
        );
    }
    fn load_file(
        &mut self,
        owner: FileQuoteTarget,
        location: FileLocation,
        snapshot: Option<FileSelectionReference>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !owner.current(self.controller.read(cx)) {
            return;
        }
        // Each navigation has its own focus handle, also used as the load
        // identity. Move focus now; a later click or keystroke in the composer
        // must supersede this request before the editor is ready.
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let root = owner.root.clone();
        self.files.viewer = Some(Viewer {
            focus: focus.clone(),
            owner,
            location: location.clone(),
            snapshot,
            loaded: None,
            note: "Loading…".into(),
        });
        let load = cx.background_executor().spawn(async move {
            match location {
                FileLocation::Query(input) => FileView::load(&root, &input, None),
                FileLocation::Exact { path, line } => FileView::load(&root, &path, Some(line)),
            }
            .map_err(|e| e.to_string())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = load.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(v) = this
                    .files
                    .viewer
                    .as_mut()
                    .filter(|v| focus == v.focus && v.owner.current(this.controller.read(cx)))
                else {
                    return;
                };
                match result {
                    Err(e) => v.note = e,
                    Ok(file) => {
                        v.location = FileLocation::Exact {
                            path: file.path.clone(),
                            line: file.initial_line,
                        };
                        let matched = v.snapshot.as_ref().and_then(|x| file.matching_range(x));
                        v.note = if v.snapshot.is_some() && matched.is_none() {
                            "File changed. The saved quote is unchanged.".into()
                        } else {
                            String::new()
                        };
                        let editor = cx.new(|cx| {
                            let mut e = EditorState::new(window, cx)
                                .line_number(true)
                                .soft_wrap(false);
                            e.set_readonly(true, cx);
                            if file.text().len() <= 256 * 1024
                                && let Some(ext) = file.path.rsplit_once('.').map(|(_, e)| e)
                            {
                                e.set_highlighter(ext.to_owned(), cx);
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
                        let watch = cx.observe(&editor, |_, _, cx| cx.notify());
                        if focus.is_focused(window)
                            && this.files.picker.is_none()
                            && this
                                .controller
                                .read(cx)
                                .image_attachment_target(v.owner.side)
                                .is_some()
                        {
                            editor.update(cx, |e, cx| e.focus(window, cx));
                        }
                        v.loaded = Some(Loaded {
                            file,
                            editor,
                            _watch: watch,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn quote_file_selection(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.files.viewer.as_ref() else {
            return;
        };
        if self.files.picker.is_some()
            || self.file_owner(v.owner.side, cx).as_ref() != Some(&v.owner)
            || !v.owner.current(self.controller.read(cx))
        {
            return;
        }
        let Some(loaded) = v.loaded.as_ref() else {
            return;
        };
        let editor = loaded.editor.read(cx);
        let result = loaded
            .file
            .selection(editor.selected_range())
            .map_err(|e| e.to_string())
            .and_then(|item| {
                if editor.selected_value().as_ref() != item.excerpt {
                    return Err("Selection changed. Select the text again.".into());
                }
                Ok(item)
            })
            .and_then(|item| {
                let label = item.label();
                self.controller.update(cx, |c, cx| {
                    c.change_file_quote(
                        &v.owner,
                        |files| files.push(item).map_err(|e| e.to_string()),
                        cx,
                    )
                })?;
                Ok(format!("Quoted {label}"))
            });
        if let Some(v) = self.files.viewer.as_mut() {
            v.note = result.unwrap_or_else(|e| e);
        }
        cx.notify();
    }
    pub(super) fn close_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.files.viewer.take() else {
            return;
        };
        self.side_ui.expanded = false;
        let input = if v.owner.side.is_some() {
            self.side_ui.input.as_ref().unwrap_or(&self.composer)
        } else {
            &self.composer
        };
        input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }
    pub(super) fn file_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let v = self.files.viewer.as_ref()?;
        let layout = self.side_ui.layout;
        let t = palette(cx);
        let enabled = v
            .loaded
            .as_ref()
            .is_some_and(|l| !l.editor.read(cx).selected_range().is_empty())
            && self.file_owner(v.owner.side, cx).is_some();
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(5.))
            .child(
                Button::new("quote-file")
                    .small()
                    .outline()
                    .disabled(!enabled)
                    .label("Quote selection")
                    .on_click(cx.listener(|this, _, _, cx| this.quote_file_selection(cx))),
            )
            .child(
                Button::new("file-reload")
                    .small()
                    .ghost()
                    .label(if v.loaded.is_some() {
                        "Reload"
                    } else {
                        "Retry"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(v) = this.files.viewer.as_ref() {
                            this.load_file(
                                v.owner.clone(),
                                v.location.clone(),
                                v.snapshot.clone(),
                                window,
                                cx,
                            );
                        }
                    })),
            )
            .child(
                Button::new("expand-file")
                    .small()
                    .ghost()
                    .disabled(!layout.can_expand(self.side_ui.expanded))
                    .label(if self.side_ui.expanded {
                        "Restore"
                    } else {
                        "Expand"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_expanded_side_chat(cx))),
            )
            .child(
                Button::new("close-file")
                    .small()
                    .ghost()
                    .label("Close")
                    .on_click(cx.listener(|this, _, window, cx| this.close_file(window, cx))),
            );
        let mut pane =
            div()
                .id("file-viewer")
                .track_focus(&v.focus)
                .key_context("ZevriaFileViewer")
                .relative()
                .w(px(layout.width))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(t.surfaces.panel)
                .border_l_1()
                .border_color(t.surfaces.border)
                .when(layout.overlay, |d| {
                    d.absolute().right_0().top_0().occlude().shadow_lg()
                })
                .on_drag_move(cx.listener(
                    |this, event: &DragMoveEvent<super::side_chat::SideChatResize>, _, cx| {
                        this.resize_side_chat(event.bounds.right() - event.event.position.x, cx)
                    },
                ))
                .on_action(cx.listener(|this, _: &actions::QuoteFileSelection, _, cx| {
                    this.quote_file_selection(cx)
                }))
                .on_action(cx.listener(|this, _: &actions::FileCancel, window, cx| {
                    this.close_file(window, cx)
                }))
                .child(
                    style::mono()
                        .px(px(12.))
                        .pt(px(9.))
                        .truncate()
                        .child(v.location.path().to_owned()),
                )
                .child(toolbar);
        if let Some(side) = v.owner.side {
            pane = pane.child(
                Button::new("return-side")
                    .ghost()
                    .small()
                    .label(format!("Return to Side Chat · {}", side.short()))
                    .on_click(cx.listener(|this, _, window, cx| this.close_file(window, cx))),
            );
        }
        if let Some(l) = &v.loaded {
            let range = l.editor.read(cx).selected_range();
            // Kit retains the menu builder on the input state itself.
            let editor = l.editor.downgrade();
            let label = if range.is_empty() {
                "Select text to quote".into()
            } else {
                l.file
                    .selection_label(range)
                    .unwrap_or_else(|e| e.to_string())
            };
            let input = Editor::new(&l.editor)
                .readonly(true)
                .appearance(false)
                .h(relative(1.))
                .aria_label("Workspace file")
                .context_menu(move |menu, _, cx| {
                    let empty = editor
                        .upgrade()
                        .is_none_or(|editor| editor.read(cx).selected_range().is_empty());
                    menu.menu_with_disabled(
                        "Quote selection",
                        empty,
                        Box::new(actions::QuoteFileSelection),
                    )
                    .menu_with_disabled("Copy", empty, Box::new(input::Copy))
                    .menu("Select All", Box::new(input::SelectAll))
                });
            pane = pane
                .child(
                    style::mono()
                        .id("workspace-file-editor")
                        .test_support()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .child(input),
                )
                .child(
                    div()
                        .flex()
                        .px(px(12.))
                        .py(px(6.))
                        .gap(px(8.))
                        .child(style::mono().flex_1().truncate().child(label))
                        .child(style::meta().child(Shortcut::QUOTE_FILE.label())),
                );
        }
        if !v.note.is_empty() {
            pane = pane.child(
                style::LABEL
                    .apply(div())
                    .px(px(12.))
                    .py(px(6.))
                    .text_color(t.text.secondary)
                    .child(v.note.clone()),
            );
        }
        Some(
            pane.child(self.inspector_resize_handle(cx))
                .into_any_element(),
        )
    }
}
