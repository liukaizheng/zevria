//! Workspace navigation tree (File Explorer) inside the left sidebar.
//! Supports lazy directory expansion, `.gitignore` dimming & toggle, inline
//! workspace filtering, Git status coloring/rollup, keyboard navigation, and
//! read-only file/folder context actions.
use super::{
    git_diff_surface::status_color,
    layout::{self, Pane, Workspace},
    sidebar::{LeftSidebarTab, workspace_name},
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::actions::Shortcut;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::TextSelection;
use gpui_kit::component::{
    Disableable, Icon, Selectable, Sizable,
    input::{InputEvent, Textarea, TextareaState},
    menu::{ContextMenuExt, PopupMenuItem},
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use zevria_foundation::SideChatId;
use zevria_presentation::{
    file_tree::{
        FlatTreeRow, FlatTreeRowKind, GitTreeStatus, MAX_FILTER_MATCHES, TreeLoadState,
        ancestor_dirs, flatten_filtered_paths, flatten_tree, read_workspace_dir,
    },
    git_diff::{GitFileStatus, load_tree_status},
    workspace_files::Index,
};

const ROW_HEIGHT: f32 = 24.;
const INDENT_STEP: f32 = 12.;

struct PreviousSidebarState {
    tab: LeftSidebarTab,
    sidebar_override: Option<bool>,
    return_focus: Option<layout::ReturnFocus>,
}

pub(super) struct FileExplorerView {
    pub(super) overlay_open: bool,
    workspace: Option<PathBuf>,
    generation: u64,
    cancel: Arc<AtomicBool>,
    dirs: HashMap<String, TreeLoadState>,
    expanded: HashSet<String>,
    show_ignored: bool,
    selected_path: Option<String>,
    pub(super) filter: Entity<TextareaState>,
    _filter_sub: Subscription,
    filter_query: String,
    filter_index: Option<Arc<Index>>,
    filter_results: Vec<String>,
    filter_loading: bool,
    filter_cancel: Arc<AtomicBool>,
    filter_query_cancel: Arc<AtomicBool>,
    git_status: Option<Arc<GitTreeStatus>>,
    _git_task: Option<Task<()>>,
    pub(super) list_focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
    previous_sidebar: Option<PreviousSidebarState>,
    preferred_side: Option<SideChatId>,
    notice: Option<String>,
}

impl Drop for FileExplorerView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.filter_cancel.store(true, Ordering::Relaxed);
        self.filter_query_cancel.store(true, Ordering::Relaxed);
    }
}

impl FileExplorerView {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DesktopWindow>) -> Self {
        let filter = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Filter files…")
                .submit_on_enter(true)
        });
        let filter_sub = cx.subscribe_in(
            &filter,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let next = input.read(cx).value().to_string();
                    if this.file_explorer.filter_query != next {
                        this.file_explorer.filter_query = next;
                        this.file_explorer.notice = None;
                        this.update_file_explorer_filter(cx);
                        cx.notify();
                    }
                }
                InputEvent::PressEnter {
                    shift: false,
                    secondary: false,
                } => {
                    if !super::window::textarea_is_composing(input, window, cx) {
                        this.activate_selected_explorer_row(true, window, cx);
                    }
                }
                _ => {}
            },
        );
        Self {
            overlay_open: false,
            workspace: None,
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            dirs: HashMap::new(),
            expanded: HashSet::new(),
            show_ignored: true,
            selected_path: None,
            filter,
            _filter_sub: filter_sub,
            filter_query: String::new(),
            filter_index: None,
            filter_results: Vec::new(),
            filter_loading: false,
            filter_cancel: Arc::new(AtomicBool::new(false)),
            filter_query_cancel: Arc::new(AtomicBool::new(false)),
            git_status: None,
            _git_task: None,
            list_focus: cx.focus_handle(),
            list_scroll: UniformListScrollHandle::new(),
            previous_sidebar: None,
            preferred_side: None,
            notice: None,
        }
    }

    pub(super) fn has_filter(&self) -> bool {
        !self.filter_query.trim().is_empty()
    }

    pub(super) fn contains_focused(&self, window: &Window, cx: &App) -> bool {
        self.list_focus.is_focused(window)
            || self.list_focus.contains_focused(window, cx)
            || self.filter.focus_handle(cx).is_focused(window)
            || self.filter.focus_handle(cx).contains_focused(window, cx)
    }

    fn visible_rows(&self) -> Vec<FlatTreeRow> {
        let git = self.git_status.as_deref();
        if self.has_filter() {
            flatten_filtered_paths(&self.filter_results, git)
        } else {
            flatten_tree(&self.dirs, &self.expanded, self.show_ignored, git)
        }
    }

    fn entry_is_ignored(&self, rel_path: &str) -> bool {
        let parent = rel_path.rsplit_once('/').map_or("", |(p, _)| p);
        if let Some(TreeLoadState::Loaded(listing)) = self.dirs.get(parent)
            && let Some(entry) = listing.entries.iter().find(|e| e.path == rel_path)
        {
            return entry.ignored;
        }
        false
    }

    #[cfg(test)]
    pub(super) fn show_ignored(&self) -> bool {
        self.show_ignored
    }

    #[cfg(test)]
    pub(super) fn expanded_dirs(&self) -> &HashSet<String> {
        &self.expanded
    }

    #[cfg(test)]
    pub(super) fn selected_path(&self) -> Option<&str> {
        self.selected_path.as_deref()
    }

    #[cfg(test)]
    pub(super) fn visible_paths(&self) -> Vec<String> {
        self.visible_rows()
            .into_iter()
            .filter(FlatTreeRow::is_selectable)
            .map(|r| r.path)
            .collect()
    }

    #[cfg(test)]
    pub(super) fn git_status(&self) -> Option<&GitTreeStatus> {
        self.git_status.as_deref()
    }
}

impl DesktopWindow {
    pub(super) fn file_explorer_available(&self, cx: &App) -> bool {
        let c = self.controller.read(cx);
        c.config_error.is_none()
            && !c.is_quitting()
            && !c.capturing_dialog()
            && c.workspace().is_some()
    }

    pub(super) fn file_explorer_visible(&self, window: &Window, cx: &App) -> bool {
        if self.git_diff_open() || self.sidebar_tab != LeftSidebarTab::Files {
            return false;
        }
        let g = self.geometry(window, cx);
        g.sidebar || g.sidebar_overlay
    }

    pub(super) fn toggle_file_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.file_explorer_available(cx) {
            return;
        }
        if self.git_diff_open() {
            self.close_git_diff(window, cx);
        }
        if self.file_explorer_visible(window, cx) {
            self.close_file_explorer(window, cx);
        } else {
            self.open_file_explorer(true, window, cx);
        }
    }

    pub(super) fn switch_left_sidebar_tab(
        &mut self,
        tab: LeftSidebarTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tab == LeftSidebarTab::Files {
            if !self.file_explorer_available(cx) {
                return;
            }
            if self.sidebar_tab != LeftSidebarTab::Files {
                self.open_file_explorer(false, window, cx);
            }
        } else {
            self.sidebar_tab = LeftSidebarTab::Sessions;
            self.file_explorer.overlay_open = false;
            self.file_explorer.previous_sidebar = None;
            self.file_explorer.notice = None;
            cx.notify();
        }
    }

    fn open_file_explorer(
        &mut self,
        from_shortcut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panels = self.panels(cx);
        let width = f32::from(window.viewport_size().width);
        let focused = self.focused_pane(window, cx);
        let preferred_side = match focused {
            Some(Pane::Side) => self.controller.read(cx).model().controls.selected_side_chat,
            Some(Pane::File) => self.files.viewer.as_ref().and_then(|v| v.owner.side),
            _ => None,
        };
        self.file_explorer.preferred_side = preferred_side;
        self.file_explorer.notice = None;

        let was_visible = self.sidebar_visible(width);
        let (can_dock, _) =
            layout::clamp_sidebar_width(self.sidebar_custom_width, width, panels.right.is_some());

        if from_shortcut || self.file_explorer.previous_sidebar.is_none() {
            self.file_explorer.previous_sidebar = Some(PreviousSidebarState {
                tab: self.sidebar_tab,
                sidebar_override: self.sidebar_override,
                return_focus: self.remember_focus(window, cx),
            });
        }

        self.sidebar_tab = LeftSidebarTab::Files;
        if can_dock {
            self.file_explorer.overlay_open = false;
            if !was_visible {
                self.sidebar_override = Some(true);
            }
        } else if panels.workspace == Workspace::Session {
            self.file_explorer.overlay_open = true;
        } else if !was_visible {
            self.sidebar_override = Some(true);
        }

        self.ensure_file_explorer_loaded(cx);
        self.refresh_file_explorer_git_status(cx);
        if self.file_explorer.selected_path.is_none()
            && let Some(active) = self.active_viewer_path().map(str::to_owned)
        {
            self.file_explorer.selected_path = Some(active);
        }
        window.focus(&self.file_explorer.list_focus, cx);
        cx.notify();
    }

    pub(super) fn close_file_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_focused = self.file_explorer.contains_focused(window, cx);
        let was_overlay = self.file_explorer.overlay_open;
        self.file_explorer.overlay_open = false;
        self.file_explorer.notice = None;

        let previous = self.file_explorer.previous_sidebar.take();
        if let Some(prev) = previous {
            self.sidebar_tab = prev.tab;
            self.sidebar_override = prev.sidebar_override;
            if was_focused || was_overlay {
                if let Some(focus) = prev.return_focus.and_then(|f| f.resolve(self, cx)) {
                    window.focus(&focus, cx);
                } else {
                    self.focus_default_pane(window, cx);
                }
            }
        } else {
            self.sidebar_tab = LeftSidebarTab::Sessions;
            if was_focused || was_overlay {
                self.focus_default_pane(window, cx);
            }
        }
        cx.notify();
    }

    fn focus_default_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panels = self.panels(cx);
        let controller = self.controller.read(cx);
        let live_root = *controller.phase() == crate::controller::Phase::Live
            && controller.model().controls.selected_child.is_none();
        if live_root && panels.active(Pane::Main) {
            if controller.model().controls.question.is_some() {
                window.focus(&self.question_focus, cx);
            } else {
                self.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            }
        } else if panels.active(Pane::Side)
            && let Some(input) = &self.side_ui.input
        {
            input.update(cx, |input, cx| input.focus(window, cx));
        } else if panels.active(Pane::File)
            && let Some(viewer) = &self.files.viewer
        {
            window.focus(&viewer.focus, cx);
        } else {
            window.focus(&self.window_focus, cx);
        }
    }

    /// Handle Escape when the file explorer is an overlay or owns keyboard focus.
    pub(super) fn cancel_file_explorer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.file_explorer_visible(window, cx) {
            return false;
        }
        let in_overlay = self.geometry(window, cx).sidebar_overlay;
        let focused = self.file_explorer.contains_focused(window, cx);
        if !in_overlay && !focused {
            return false;
        }
        if self.file_explorer.has_filter() {
            self.clear_file_explorer_filter(window, cx);
            window.focus(&self.file_explorer.list_focus, cx);
            return true;
        }
        if self
            .file_explorer
            .filter
            .focus_handle(cx)
            .contains_focused(window, cx)
            && !in_overlay
        {
            window.focus(&self.file_explorer.list_focus, cx);
            cx.notify();
            return true;
        }
        self.close_file_explorer(window, cx);
        true
    }

    pub(super) fn sync_file_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current_workspace = self.controller.read(cx).workspace().map(PathBuf::from);
        if self.file_explorer.workspace != current_workspace {
            self.reset_file_explorer_for_workspace(current_workspace, window, cx);
        }
        if !self.file_explorer_available(cx) {
            self.file_explorer.overlay_open = false;
            return;
        }
        if self.sidebar_tab == LeftSidebarTab::Files && !self.git_diff_open() {
            let g = self.geometry(window, cx);
            if g.sidebar && self.file_explorer.overlay_open {
                self.file_explorer.overlay_open = false;
            }
            if g.sidebar || g.sidebar_overlay {
                self.ensure_file_explorer_loaded(cx);
            }
        }
    }

    fn reset_file_explorer_for_workspace(
        &mut self,
        workspace: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_explorer.cancel.store(true, Ordering::Relaxed);
        self.file_explorer.cancel = Arc::new(AtomicBool::new(false));
        self.file_explorer
            .filter_cancel
            .store(true, Ordering::Relaxed);
        self.file_explorer.filter_cancel = Arc::new(AtomicBool::new(false));
        self.file_explorer
            .filter_query_cancel
            .store(true, Ordering::Relaxed);
        self.file_explorer.filter_query_cancel = Arc::new(AtomicBool::new(false));
        self.file_explorer.generation = self.file_explorer.generation.wrapping_add(1);
        self.file_explorer.workspace = workspace;
        self.file_explorer.dirs.clear();
        self.file_explorer.expanded.clear();
        self.file_explorer.selected_path = None;
        self.file_explorer.filter_query.clear();
        self.file_explorer.filter_index = None;
        self.file_explorer.filter_results.clear();
        self.file_explorer.filter_loading = false;
        self.file_explorer.git_status = None;
        self.file_explorer._git_task = None;
        self.file_explorer.notice = None;
        self.file_explorer.list_scroll = UniformListScrollHandle::new();
        self.file_explorer.filter.update(cx, |input, cx| {
            input.set_value(String::new(), window, cx);
        });
        if self.sidebar_tab == LeftSidebarTab::Files && self.file_explorer.workspace.is_some() {
            self.ensure_file_explorer_loaded(cx);
            self.refresh_file_explorer_git_status(cx);
        }
    }

    fn ensure_file_explorer_loaded(&mut self, cx: &mut Context<Self>) {
        if self.file_explorer.workspace.is_none() {
            self.file_explorer.workspace = self.controller.read(cx).workspace().map(PathBuf::from);
        }
        if matches!(
            self.file_explorer.dirs.get(""),
            None | Some(TreeLoadState::Unloaded)
        ) {
            self.load_explorer_dir(String::new(), false, cx);
        }
        if self.file_explorer.git_status.is_none() && self.file_explorer._git_task.is_none() {
            self.refresh_file_explorer_git_status(cx);
        }
    }

    fn load_explorer_dir(&mut self, rel_dir: String, parent_ignored: bool, cx: &mut Context<Self>) {
        let Some(workspace) = self
            .file_explorer
            .workspace
            .clone()
            .or_else(|| self.controller.read(cx).workspace().map(PathBuf::from))
        else {
            return;
        };
        self.file_explorer.workspace = Some(workspace.clone());
        let generation = self.file_explorer.generation;
        let cancel = self.file_explorer.cancel.clone();
        self.file_explorer
            .dirs
            .insert(rel_dir.clone(), TreeLoadState::Loading);

        let dir_for_task = rel_dir.clone();
        let job = cx.background_executor().spawn(async move {
            read_workspace_dir(&workspace, &dir_for_task, parent_ignored, &|| {
                cancel.load(Ordering::Relaxed)
            })
        });
        cx.spawn(async move |owner, cx| {
            let Some(result) = job.await else {
                return;
            };
            let _ = owner.update(cx, |this, cx| {
                if this.file_explorer.generation != generation {
                    return;
                }
                let state = match result {
                    Ok(listing) => TreeLoadState::Loaded(listing),
                    Err(err) => TreeLoadState::Error(err),
                };
                this.file_explorer.dirs.insert(rel_dir, state);
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_file_explorer_git_status(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self
            .file_explorer
            .workspace
            .clone()
            .or_else(|| self.controller.read(cx).workspace().map(PathBuf::from))
        else {
            return;
        };
        let generation = self.file_explorer.generation;
        let job = cx
            .background_executor()
            .spawn(async move { load_tree_status(&workspace) });
        self.file_explorer._git_task = Some(cx.spawn(async move |owner, cx| {
            let result = job.await;
            let _ = owner.update(cx, |this, cx| {
                if this.file_explorer.generation != generation {
                    return;
                }
                this.file_explorer._git_task = None;
                match result {
                    Ok(Some(status)) => {
                        this.file_explorer.git_status = Some(Arc::new(status));
                    }
                    Ok(None) | Err(_) => {
                        this.file_explorer.git_status = None;
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn refresh_file_explorer(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self
            .controller
            .read(cx)
            .workspace()
            .map(PathBuf::from)
            .or_else(|| self.file_explorer.workspace.clone())
        else {
            return;
        };
        self.file_explorer.workspace = Some(workspace.clone());
        self.file_explorer.cancel.store(true, Ordering::Relaxed);
        self.file_explorer.cancel = Arc::new(AtomicBool::new(false));
        self.file_explorer
            .filter_cancel
            .store(true, Ordering::Relaxed);
        self.file_explorer.filter_cancel = Arc::new(AtomicBool::new(false));
        self.file_explorer.generation = self.file_explorer.generation.wrapping_add(1);
        self.file_explorer.filter_index = None;
        self.file_explorer.notice = None;

        // Reload root and every currently expanded directory in depth order so
        // parent_ignored flags stay accurate after edits to `.gitignore`.
        let mut to_reload: Vec<String> = self.file_explorer.expanded.iter().cloned().collect();
        to_reload.sort_by_key(|p| (p.matches('/').count(), p.clone()));
        let generation = self.file_explorer.generation;
        let cancel = self.file_explorer.cancel.clone();
        let job = cx.background_executor().spawn(async move {
            let mut results: Vec<(
                String,
                Result<zevria_presentation::file_tree::DirListing, String>,
            )> = Vec::with_capacity(to_reload.len() + 1);
            let mut ignored_dirs: HashSet<String> = HashSet::new();
            let root_res =
                read_workspace_dir(&workspace, "", false, &|| cancel.load(Ordering::Relaxed))?;
            if let Ok(listing) = &root_res {
                for entry in &listing.entries {
                    if entry.kind.is_dir() && entry.ignored {
                        ignored_dirs.insert(entry.path.clone());
                    }
                }
            }
            results.push((String::new(), root_res));
            for rel in to_reload {
                let parent_ignored = ignored_dirs.contains(&rel);
                let res = read_workspace_dir(&workspace, &rel, parent_ignored, &|| {
                    cancel.load(Ordering::Relaxed)
                })?;
                if let Ok(listing) = &res {
                    for entry in &listing.entries {
                        if entry.kind.is_dir() && entry.ignored {
                            ignored_dirs.insert(entry.path.clone());
                        }
                    }
                }
                results.push((rel, res));
            }
            Some(results)
        });
        cx.spawn(async move |owner, cx| {
            let Some(results) = job.await else {
                return;
            };
            let _ = owner.update(cx, |this, cx| {
                if this.file_explorer.generation != generation {
                    return;
                }
                this.file_explorer.dirs.clear();
                for (rel, res) in results {
                    let state = match res {
                        Ok(listing) => TreeLoadState::Loaded(listing),
                        Err(err) => TreeLoadState::Error(err),
                    };
                    this.file_explorer.dirs.insert(rel, state);
                }
                cx.notify();
            });
        })
        .detach();

        self.refresh_file_explorer_git_status(cx);
        if self.file_explorer.has_filter() {
            self.update_file_explorer_filter(cx);
        }
        cx.notify();
    }

    fn toggle_explorer_dir(&mut self, rel_dir: String, cx: &mut Context<Self>) {
        self.file_explorer.notice = None;
        self.file_explorer.selected_path = Some(rel_dir.clone());
        if self.file_explorer.expanded.contains(&rel_dir) {
            self.file_explorer.expanded.remove(&rel_dir);
        } else {
            self.file_explorer.expanded.insert(rel_dir.clone());
            if matches!(
                self.file_explorer.dirs.get(&rel_dir),
                None | Some(TreeLoadState::Unloaded | TreeLoadState::Error(_))
            ) {
                let parent_ignored = self.file_explorer.entry_is_ignored(&rel_dir);
                self.load_explorer_dir(rel_dir, parent_ignored, cx);
            }
        }
        cx.notify();
    }

    fn collapse_all_explorer_dirs(&mut self, cx: &mut Context<Self>) {
        if self.file_explorer.expanded.is_empty() {
            return;
        }
        self.file_explorer.expanded.clear();
        // Keep selection anchored on the top-level ancestor if a nested path was selected.
        if let Some(selected) = self.file_explorer.selected_path.as_deref()
            && let Some((top, _)) = selected.split_once('/')
        {
            self.file_explorer.selected_path = Some(top.to_owned());
        }
        cx.notify();
    }

    fn toggle_explorer_ignored(&mut self, cx: &mut Context<Self>) {
        self.file_explorer.show_ignored = !self.file_explorer.show_ignored;
        cx.notify();
    }

    pub(super) fn reveal_active_file_in_explorer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active_path) = self.active_viewer_path().map(str::to_owned) else {
            return;
        };
        let Some(workspace) = self
            .file_explorer
            .workspace
            .clone()
            .or_else(|| self.controller.read(cx).workspace().map(PathBuf::from))
        else {
            return;
        };
        if self.file_explorer.has_filter() {
            self.clear_file_explorer_filter(window, cx);
        }

        let ancestors = ancestor_dirs(&active_path);
        for dir in &ancestors {
            self.file_explorer.expanded.insert(dir.clone());
        }

        let missing: Vec<String> = std::iter::once(String::new())
            .chain(ancestors.iter().cloned())
            .filter(|dir| {
                !matches!(
                    self.file_explorer.dirs.get(dir),
                    Some(TreeLoadState::Loaded(_))
                )
            })
            .collect();

        if missing.is_empty() {
            self.finish_reveal_active_file(active_path, cx);
            return;
        }

        let generation = self.file_explorer.generation;
        let cancel = self.file_explorer.cancel.clone();
        let chain: Vec<String> = std::iter::once(String::new()).chain(ancestors).collect();
        let existing_ignored: HashSet<String> = self
            .file_explorer
            .dirs
            .values()
            .filter_map(|state| match state {
                TreeLoadState::Loaded(listing) => Some(listing),
                _ => None,
            })
            .flat_map(|listing| listing.entries.iter())
            .filter(|e| e.kind.is_dir() && e.ignored)
            .map(|e| e.path.clone())
            .collect();

        let job = cx.background_executor().spawn(async move {
            let mut loaded = Vec::new();
            let mut ignored_dirs = existing_ignored;
            for dir in chain {
                let parent_ignored = !dir.is_empty() && ignored_dirs.contains(&dir);
                let res = read_workspace_dir(&workspace, &dir, parent_ignored, &|| {
                    cancel.load(Ordering::Relaxed)
                })?;
                if let Ok(listing) = &res {
                    for entry in &listing.entries {
                        if entry.kind.is_dir() && entry.ignored {
                            ignored_dirs.insert(entry.path.clone());
                        }
                    }
                }
                loaded.push((dir, res));
            }
            Some(loaded)
        });
        cx.spawn(async move |owner, cx| {
            let Some(loaded) = job.await else {
                return;
            };
            let _ = owner.update(cx, |this, cx| {
                if this.file_explorer.generation != generation {
                    return;
                }
                for (dir, res) in loaded {
                    let state = match res {
                        Ok(listing) => TreeLoadState::Loaded(listing),
                        Err(err) => TreeLoadState::Error(err),
                    };
                    this.file_explorer.dirs.insert(dir, state);
                }
                this.finish_reveal_active_file(active_path, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_reveal_active_file(&mut self, active_path: String, cx: &mut Context<Self>) {
        // If the target file or any ancestor is ignored while ignored items are hidden,
        // turn ignored visibility on so the revealed file is guaranteed to appear.
        if !self.file_explorer.show_ignored {
            let target_or_ancestor_ignored = self.file_explorer.entry_is_ignored(&active_path)
                || ancestor_dirs(&active_path)
                    .iter()
                    .any(|a| self.file_explorer.entry_is_ignored(a));
            if target_or_ancestor_ignored {
                self.file_explorer.show_ignored = true;
            }
        }
        self.file_explorer.selected_path = Some(active_path.clone());
        let rows = self.file_explorer.visible_rows();
        if let Some(pos) = rows.iter().position(|r| r.path == active_path) {
            self.file_explorer
                .list_scroll
                .scroll_to_item(pos, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn clear_file_explorer_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_explorer
            .filter_query_cancel
            .store(true, Ordering::Relaxed);
        self.file_explorer.filter_query.clear();
        self.file_explorer.filter_results.clear();
        self.file_explorer.filter_loading = false;
        self.file_explorer.filter.update(cx, |input, cx| {
            input.set_value(String::new(), window, cx);
        });
        cx.notify();
    }

    fn update_file_explorer_filter(&mut self, cx: &mut Context<Self>) {
        let query = self.file_explorer.filter_query.trim().to_owned();
        if query.is_empty() {
            self.file_explorer
                .filter_query_cancel
                .store(true, Ordering::Relaxed);
            self.file_explorer.filter_results.clear();
            self.file_explorer.filter_loading = false;
            return;
        }
        if let Some(index) = self.file_explorer.filter_index.clone() {
            self.run_file_explorer_filter_query(index, query, cx);
            return;
        }
        let Some(workspace) = self
            .file_explorer
            .workspace
            .clone()
            .or_else(|| self.controller.read(cx).workspace().map(PathBuf::from))
        else {
            return;
        };
        self.file_explorer.filter_loading = true;
        self.file_explorer
            .filter_cancel
            .store(true, Ordering::Relaxed);
        self.file_explorer.filter_cancel = Arc::new(AtomicBool::new(false));
        let token = self.file_explorer.filter_cancel.clone();
        let generation = self.file_explorer.generation;
        let scan = cx.background_executor().spawn(async move {
            Index::scan_for_viewer(&workspace, &|| token.load(Ordering::Relaxed))
                .map(|idx| (token, Arc::new(idx)))
        });
        cx.spawn(async move |owner, cx| {
            let Some((token, index)) = scan.await else {
                return;
            };
            let _ = owner.update(cx, |this, cx| {
                if this.file_explorer.generation != generation
                    || !Arc::ptr_eq(&this.file_explorer.filter_cancel, &token)
                {
                    return;
                }
                this.file_explorer.filter_index = Some(index.clone());
                let current_query = this.file_explorer.filter_query.trim().to_owned();
                if !current_query.is_empty() {
                    this.run_file_explorer_filter_query(index, current_query, cx);
                } else {
                    this.file_explorer.filter_loading = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run_file_explorer_filter_query(
        &mut self,
        index: Arc<Index>,
        query: String,
        cx: &mut Context<Self>,
    ) {
        self.file_explorer
            .filter_query_cancel
            .store(true, Ordering::Relaxed);
        self.file_explorer.filter_query_cancel = Arc::new(AtomicBool::new(false));
        let token = self.file_explorer.filter_query_cancel.clone();
        let generation = self.file_explorer.generation;
        self.file_explorer.filter_loading = true;
        let job = cx.background_executor().spawn(async move {
            index
                .search_limit(&query, MAX_FILTER_MATCHES, &|| {
                    token.load(Ordering::Relaxed)
                })
                .map(|results| (token, results))
        });
        cx.spawn(async move |owner, cx| {
            let Some((token, results)) = job.await else {
                return;
            };
            let _ = owner.update(cx, |this, cx| {
                if this.file_explorer.generation != generation
                    || !Arc::ptr_eq(&this.file_explorer.filter_query_cancel, &token)
                {
                    return;
                }
                this.file_explorer.filter_results = results;
                this.file_explorer.filter_loading = false;
                let rows = this.file_explorer.visible_rows();
                let still_present = this
                    .file_explorer
                    .selected_path
                    .as_deref()
                    .is_some_and(|sel| rows.iter().any(|r| r.is_selectable() && r.path == sel));
                if !still_present {
                    this.file_explorer.selected_path = rows
                        .iter()
                        .find(|r| !r.is_dir() && r.is_selectable())
                        .or_else(|| rows.iter().find(|r| r.is_selectable()))
                        .map(|r| r.path.clone());
                }
                this.file_explorer
                    .list_scroll
                    .scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            });
        })
        .detach();
    }

    fn open_file_from_explorer(
        &mut self,
        rel_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_explorer.selected_path = Some(rel_path.clone());
        let in_overlay = self.geometry(window, cx).sidebar_overlay;
        let opened =
            self.open_exact_workspace_file(self.file_explorer.preferred_side, rel_path, window, cx);
        if opened {
            self.file_explorer.notice = None;
            if in_overlay {
                self.file_explorer.overlay_open = false;
            }
        } else {
            self.file_explorer.notice =
                Some("Return to the active conversation to open files in the viewer.".into());
        }
        cx.notify();
    }

    fn step_explorer_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.file_explorer.visible_rows();
        let selectable: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.is_selectable())
            .map(|(ix, _)| ix)
            .collect();
        if selectable.is_empty() {
            return;
        }
        let current = self
            .file_explorer
            .selected_path
            .as_deref()
            .and_then(|sel| selectable.iter().position(|&ix| rows[ix].path == sel));
        let next_pos = match current {
            Some(pos) => (pos as isize + delta)
                .clamp(0, selectable.len().saturating_sub(1) as isize)
                as usize,
            None if delta >= 0 => 0,
            None => selectable.len() - 1,
        };
        let row_ix = selectable[next_pos];
        self.file_explorer.selected_path = Some(rows[row_ix].path.clone());
        self.file_explorer
            .list_scroll
            .scroll_to_item(row_ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn handle_explorer_right_key(&mut self, cx: &mut Context<Self>) {
        if self.file_explorer.has_filter() {
            return;
        }
        let rows = self.file_explorer.visible_rows();
        let Some(pos) = self
            .file_explorer
            .selected_path
            .as_deref()
            .and_then(|sel| rows.iter().position(|r| r.path == sel))
        else {
            return;
        };
        let row = &rows[pos];
        if let FlatTreeRowKind::Directory {
            expanded,
            escapes_workspace,
            ..
        } = &row.kind
        {
            if *escapes_workspace {
                return;
            }
            if !*expanded {
                self.toggle_explorer_dir(row.path.clone(), cx);
            } else if let Some(next_row) = rows.get(pos + 1)
                && next_row.depth > row.depth
                && next_row.is_selectable()
            {
                self.file_explorer.selected_path = Some(next_row.path.clone());
                self.file_explorer
                    .list_scroll
                    .scroll_to_item(pos + 1, ScrollStrategy::Nearest);
                cx.notify();
            }
        }
    }

    fn handle_explorer_left_key(&mut self, cx: &mut Context<Self>) {
        if self.file_explorer.has_filter() {
            return;
        }
        let rows = self.file_explorer.visible_rows();
        let Some(pos) = self
            .file_explorer
            .selected_path
            .as_deref()
            .and_then(|sel| rows.iter().position(|r| r.path == sel))
        else {
            return;
        };
        let row = &rows[pos];
        if let FlatTreeRowKind::Directory { expanded: true, .. } = &row.kind {
            self.toggle_explorer_dir(row.path.clone(), cx);
            return;
        }
        if !row.parent_path.is_empty()
            && let Some(parent_ix) = rows.iter().position(|r| r.path == row.parent_path)
        {
            self.file_explorer.selected_path = Some(rows[parent_ix].path.clone());
            self.file_explorer
                .list_scroll
                .scroll_to_item(parent_ix, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn activate_selected_explorer_row(
        &mut self,
        prefer_file: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.file_explorer.visible_rows();
        let selected = self
            .file_explorer
            .selected_path
            .as_deref()
            .and_then(|sel| rows.iter().find(|r| r.path == sel && r.is_selectable()))
            .or_else(|| {
                if prefer_file {
                    rows.iter().find(|r| !r.is_dir() && r.is_selectable())
                } else {
                    rows.iter().find(|r| r.is_selectable())
                }
            })
            .cloned();
        let Some(row) = selected else {
            return;
        };
        match row.kind {
            FlatTreeRowKind::Directory {
                escapes_workspace, ..
            } => {
                if !self.file_explorer.has_filter() && !escapes_workspace {
                    self.toggle_explorer_dir(row.path, cx);
                } else if prefer_file
                    && let Some(file_row) = rows.iter().find(|r| !r.is_dir() && r.is_selectable())
                {
                    self.open_file_from_explorer(file_row.path.clone(), window, cx);
                }
            }
            FlatTreeRowKind::File { .. } => {
                self.open_file_from_explorer(row.path, window, cx);
            }
            FlatTreeRowKind::Notice { .. } => {}
        }
    }

    pub(super) fn file_explorer_sidebar(
        &mut self,
        sidebar_width: f32,
        overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let controller = self.controller.read(cx);
        let ws_name = workspace_name(controller);
        let ws_root = controller.workspace().map(PathBuf::from);
        let mode_ink = controller
            .active()
            .map(|slot| super::status::accent(&slot.model.root, cx))
            .unwrap_or(t.workflow.build);

        let has_active_file = self.active_viewer_path().is_some();
        let has_expanded = !self.file_explorer.expanded.is_empty();
        let show_ignored = self.file_explorer.show_ignored;
        let has_filter = self.file_explorer.has_filter();

        let header = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pb(px(8.))
            .border_b_1()
            .border_color(tone.hairline)
            .child(self.left_sidebar_switcher(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(4.))
                    .child(
                        style::CHROME
                            .apply(div())
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(ws_name),
                    )
                    .child(
                        style::icon_button(
                            "file-explorer-reveal",
                            Lucide::LocateFixed,
                            "Reveal active file",
                        )
                        .disabled(!has_active_file)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reveal_active_file_in_explorer(window, cx);
                        })),
                    )
                    .child(
                        style::icon_button(
                            "file-explorer-collapse-all",
                            Lucide::ChevronsDownUp,
                            "Collapse all folders",
                        )
                        .disabled(!has_expanded || has_filter)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.collapse_all_explorer_dirs(cx);
                        })),
                    )
                    .child(
                        style::icon_button(
                            "file-explorer-toggle-ignored",
                            if show_ignored {
                                Lucide::Eye
                            } else {
                                Lucide::EyeOff
                            },
                            if show_ignored {
                                "Hide gitignored files"
                            } else {
                                "Show gitignored files"
                            },
                        )
                        .selected(!show_ignored)
                        .when(!show_ignored, |b| b.bg(tone.list_selected))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_explorer_ignored(cx);
                        })),
                    )
                    .child(
                        style::icon_button(
                            "file-explorer-refresh",
                            Lucide::RotateCw,
                            "Refresh file tree",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_file_explorer(cx);
                        })),
                    ),
            );

        let filter_box = div()
            .id("file-explorer-filter")
            .test_support()
            .key_context("ZevriaFileExplorer")
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(style::RADIUS_M))
            .bg(t.surfaces.canvas)
            .border_1()
            .border_color(tone.hairline)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.file_explorer
                        .filter
                        .update(cx, |input, cx| input.focus(window, cx));
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if Shortcut::UP.is_pressed(&event.keystroke) {
                    this.step_explorer_selection(-1, cx);
                    cx.stop_propagation();
                } else if Shortcut::DOWN.is_pressed(&event.keystroke) {
                    this.step_explorer_selection(1, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                Icon::new(Lucide::Search)
                    .size(px(13.))
                    .text_color(t.text.muted),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Textarea::new(&self.file_explorer.filter)
                        .xsmall()
                        .appearance(false)
                        .aria_label("Filter workspace files"),
                ),
            )
            .when(has_filter, |row| {
                row.child(
                    style::icon_button(
                        "file-explorer-filter-clear",
                        Lucide::X,
                        "Clear file filter",
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.clear_file_explorer_filter(window, cx);
                    })),
                )
            });

        let rows = Arc::new(self.file_explorer.visible_rows());
        let active_viewer_path = self.active_viewer_path().map(str::to_owned);
        let selected_path = self.file_explorer.selected_path.clone();
        let list_focused = self.file_explorer.list_focus.is_focused(window);
        let root_state = self.file_explorer.dirs.get("").cloned();

        let body: AnyElement = if has_filter && self.file_explorer.filter_loading && rows.is_empty()
        {
            explorer_empty_state("Searching workspace files…", t.text.muted)
        } else if has_filter && rows.is_empty() {
            explorer_empty_state("No matching files.", t.text.muted)
        } else if !has_filter {
            match root_state {
                None | Some(TreeLoadState::Unloaded | TreeLoadState::Loading) => {
                    explorer_empty_state("Loading workspace files…", t.text.muted)
                }
                Some(TreeLoadState::Error(err)) => explorer_empty_state(&err, t.feedback.warning),
                Some(TreeLoadState::Loaded(_)) if rows.is_empty() => {
                    let msg = if show_ignored {
                        "This workspace is empty."
                    } else {
                        "All files in this folder are gitignored."
                    };
                    explorer_empty_state(msg, t.text.muted)
                }
                Some(TreeLoadState::Loaded(_)) => self.render_explorer_list(
                    rows,
                    active_viewer_path,
                    selected_path,
                    list_focused,
                    mode_ink,
                    ws_root,
                    cx,
                ),
            }
        } else {
            self.render_explorer_list(
                rows,
                active_viewer_path,
                selected_path,
                list_focused,
                mode_ink,
                ws_root,
                cx,
            )
        };

        let notice = self.file_explorer.notice.clone();

        let mut panel = div()
            .id("file-explorer-sidebar")
            .test_support()
            .key_context("ZevriaFileExplorer")
            .relative()
            .w(px(sidebar_width))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(10.))
            .py(px(10.))
            .bg(t.surfaces.panel)
            .border_r_1()
            .border_color(t.surfaces.border)
            .when(overlay, |d| {
                d.absolute()
                    .top_0()
                    .left_0()
                    .bottom_0()
                    .shadow_lg()
                    .occlude()
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(filter_box)
            .child(body)
            .children(notice.map(|msg| {
                style::meta()
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(style::RADIUS_S))
                    .bg(t.surfaces.canvas)
                    .text_color(t.text.secondary)
                    .child(style::observed_text(msg))
            }));

        if !overlay {
            panel = panel.child(self.sidebar_resize_handle(sidebar_width, cx));
        }

        panel.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_explorer_list(
        &self,
        rows: Arc<Vec<FlatTreeRow>>,
        active_viewer_path: Option<String>,
        selected_path: Option<String>,
        list_focused: bool,
        mode_ink: Hsla,
        ws_root: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = rows.len();
        let rows_for_list = Arc::clone(&rows);
        let list = uniform_list(
            "file-explorer-list",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let mut elements = Vec::with_capacity(range.len());
                for list_ix in range {
                    let row = &rows_for_list[list_ix];
                    let is_active =
                        !row.is_dir() && active_viewer_path.as_deref() == Some(row.path.as_str());
                    let is_selected = selected_path.as_deref() == Some(row.path.as_str());
                    elements.push(this.render_explorer_row(
                        list_ix,
                        row,
                        is_active,
                        is_selected,
                        list_focused && is_selected,
                        mode_ink,
                        ws_root.as_deref(),
                        cx,
                    ));
                }
                elements
            }),
        )
        .track_scroll(&self.file_explorer.list_scroll)
        .flex_1()
        .size_full();

        div()
            .id("file-explorer-list-wrap")
            .test_support()
            .track_focus(&self.file_explorer.list_focus)
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    TextSelection::clear(window, cx);
                    window.focus(&this.file_explorer.list_focus, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this
                    .file_explorer
                    .filter
                    .focus_handle(cx)
                    .contains_focused(window, cx)
                {
                    return;
                }
                let key = &event.keystroke;
                if Shortcut::UP.is_pressed(key) {
                    this.step_explorer_selection(-1, cx);
                    cx.stop_propagation();
                } else if Shortcut::DOWN.is_pressed(key) {
                    this.step_explorer_selection(1, cx);
                    cx.stop_propagation();
                } else if Shortcut::RIGHT.is_pressed(key) {
                    this.handle_explorer_right_key(cx);
                    cx.stop_propagation();
                } else if Shortcut::LEFT.is_pressed(key) {
                    this.handle_explorer_left_key(cx);
                    cx.stop_propagation();
                } else if Shortcut::ENTER.is_pressed(key) || Shortcut::SPACE.is_pressed(key) {
                    this.activate_selected_explorer_row(false, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(list)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_explorer_row(
        &self,
        list_ix: usize,
        row: &FlatTreeRow,
        is_active: bool,
        is_selected: bool,
        show_focus_ring: bool,
        mode_ink: Hsla,
        ws_root: Option<&std::path::Path>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let depth = row.depth;
        let is_filtered = self.file_explorer.has_filter();

        match &row.kind {
            FlatTreeRowKind::Notice { message } => div()
                .id(("file-explorer-notice", list_ix))
                .relative()
                .w_full()
                .h(px(ROW_HEIGHT))
                .px(px(6.))
                .flex()
                .items_center()
                .children(render_indent_guides(depth, tone.hairline))
                .when(depth > 0, |r| {
                    r.child(div().w(px(depth as f32 * INDENT_STEP)).flex_shrink_0())
                })
                .child(div().w(px(12.)).flex_shrink_0())
                .child(
                    style::meta()
                        .ml(px(4.))
                        .truncate()
                        .text_color(t.text.muted)
                        .child(style::observed_text(message.clone())),
                )
                .into_any_element(),

            FlatTreeRowKind::Directory {
                expanded,
                loading,
                ignored,
                symlink,
                escapes_workspace,
                git_status,
            } => {
                let expanded = *expanded;
                let loading = *loading;
                let ignored = *ignored;
                let symlink = *symlink;
                let escapes_workspace = *escapes_workspace;
                let git_status = *git_status;

                let rel_path = row.path.clone();
                let name = row.name.clone();
                let abs_path = ws_root.map(|root| root.join(&rel_path));
                let tooltip_text = if escapes_workspace {
                    format!("{rel_path}\nSymlink outside workspace (not expandable)")
                } else if let Some(st) = git_status {
                    format!(
                        "{rel_path} · Contains {} changes",
                        st.label().to_lowercase()
                    )
                } else if ignored {
                    format!("{rel_path} · Gitignored")
                } else {
                    rel_path.clone()
                };
                let label_ink = if ignored || escapes_workspace {
                    t.text.muted
                } else {
                    t.text.primary
                };
                let folder_icon = if symlink {
                    Lucide::FolderSymlink
                } else if expanded {
                    Lucide::FolderOpen
                } else {
                    Lucide::Folder
                };
                let click_path = rel_path.clone();
                let view = cx.weak_entity();
                let menu_rel = rel_path.clone();
                let menu_abs = abs_path.clone();
                let can_toggle = !is_filtered && !escapes_workspace;

                let el = div()
                    .id(("file-explorer-row", list_ix))
                    .test_support()
                    .aria_label(rel_path.clone())
                    .aria_expanded(expanded)
                    .aria_selected(is_selected)
                    .relative()
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .px(px(6.))
                    .rounded(px(style::RADIUS_S))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(is_selected, |r| r.bg(tone.list_active))
                    .hover(move |s| {
                        s.bg(if is_selected {
                            tone.list_active
                        } else {
                            tone.hover
                        })
                    })
                    .tooltip(move |w, cx| Tooltip::new(tooltip_text.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.file_explorer.list_focus, cx);
                        if can_toggle {
                            this.toggle_explorer_dir(click_path.clone(), cx);
                        } else {
                            this.file_explorer.selected_path = Some(click_path.clone());
                            cx.notify();
                        }
                    }))
                    .children(render_indent_guides(depth, tone.hairline))
                    .when(depth > 0, |r| {
                        r.child(div().w(px(depth as f32 * INDENT_STEP)).flex_shrink_0())
                    })
                    .child(
                        div()
                            .w(px(12.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!escapes_workspace, |c| {
                                c.child(
                                    Icon::new(if expanded {
                                        Lucide::ChevronDown
                                    } else {
                                        Lucide::ChevronRight
                                    })
                                    .size(px(12.))
                                    .text_color(t.text.muted),
                                )
                            }),
                    )
                    .child(
                        Icon::new(folder_icon)
                            .size(px(13.))
                            .ml(px(3.))
                            .flex_shrink_0()
                            .text_color(if ignored {
                                t.text.muted
                            } else {
                                t.text.secondary
                            }),
                    )
                    .child(
                        style::SECONDARY
                            .apply(div())
                            .flex_1()
                            .min_w_0()
                            .ml(px(5.))
                            .truncate()
                            .text_color(label_ink)
                            .child(style::observed_text(name)),
                    )
                    .when(loading, |r| {
                        r.child(
                            style::meta()
                                .ml(px(4.))
                                .flex_shrink_0()
                                .text_color(t.text.muted)
                                .child("…"),
                        )
                    })
                    .when_some(git_status, |r, status| {
                        let dot_ink = status_color(status, cx);
                        r.child(
                            div()
                                .id(("file-explorer-dir-status", list_ix))
                                .test_support()
                                .ml(px(6.))
                                .flex_shrink_0()
                                .child(style::active_dot(px(10.), dot_ink)),
                        )
                    })
                    .when(show_focus_ring, |r| {
                        r.child(style::control_focus_ring(
                            "file-explorer-focus-ring",
                            style::RADIUS_S,
                            1.,
                            cx,
                        ))
                    });

                let el = el.context_menu(move |mut menu, _, _| {
                    let toggle_owner = view.clone();
                    let toggle_path = menu_rel.clone();
                    let copy_rel = menu_rel.clone();
                    let copy_abs = menu_abs.clone();
                    let reveal_abs = menu_abs.clone();
                    if can_toggle {
                        menu = menu
                            .item(
                                PopupMenuItem::new(if expanded { "Collapse" } else { "Expand" })
                                    .on_click(move |_, _, cx| {
                                        let _ = toggle_owner.update(cx, |this, cx| {
                                            this.toggle_explorer_dir(toggle_path.clone(), cx);
                                        });
                                    }),
                            )
                            .separator();
                    }
                    menu = menu
                        .item(
                            PopupMenuItem::new("Copy relative path").on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_rel.clone()));
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Copy full path")
                                .disabled(copy_abs.is_none())
                                .on_click(move |_, _, cx| {
                                    if let Some(path) = &copy_abs {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            path.display().to_string(),
                                        ));
                                    }
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(reveal_in_os_label())
                                .disabled(reveal_abs.is_none())
                                .on_click(move |_, _, cx| {
                                    if let Some(path) = &reveal_abs {
                                        cx.reveal_path(path);
                                    }
                                }),
                        );
                    menu
                });

                el.into_any_element()
            }

            FlatTreeRowKind::File {
                ignored,
                symlink,
                escapes_workspace,
                git_status,
            } => {
                let ignored = *ignored;
                let symlink = *symlink;
                let escapes_workspace = *escapes_workspace;
                let git_status = *git_status;

                let rel_path = row.path.clone();
                let name = row.name.clone();
                let abs_path = ws_root.map(|root| root.join(&rel_path));
                let tooltip_text = if escapes_workspace {
                    format!("{rel_path}\nSymlink outside workspace")
                } else if let Some(st) = git_status {
                    format!("{rel_path}\n{}", st.label())
                } else if ignored {
                    format!("{rel_path}\nGitignored")
                } else {
                    rel_path.clone()
                };
                let status_ink = git_status.map(|st| status_color(st, cx));
                let label_ink = if let Some(ink) = status_ink {
                    ink
                } else if ignored || escapes_workspace {
                    t.text.muted
                } else {
                    t.text.primary
                };
                let icon_ink = if ignored || escapes_workspace {
                    t.text.muted
                } else {
                    t.text.secondary
                };
                let row_bg = if is_active {
                    Some(tone.list_selected)
                } else if is_selected {
                    Some(tone.list_active)
                } else {
                    None
                };

                let click_path = rel_path.clone();
                let view = cx.weak_entity();
                let open_path = rel_path.clone();
                let copy_rel = rel_path.clone();
                let copy_abs = abs_path.clone();
                let reveal_abs = abs_path.clone();

                let el = div()
                    .id(("file-explorer-row", list_ix))
                    .test_support()
                    .aria_label(rel_path.clone())
                    .aria_selected(is_active || is_selected)
                    .relative()
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .px(px(6.))
                    .rounded(px(style::RADIUS_S))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when_some(row_bg, |r, bg| r.bg(bg))
                    .hover(move |s| s.bg(row_bg.unwrap_or(tone.hover)))
                    .tooltip(move |w, cx| Tooltip::new(tooltip_text.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_file_from_explorer(click_path.clone(), window, cx);
                    }))
                    .children(render_indent_guides(depth, tone.hairline))
                    .when(depth > 0, |r| {
                        r.child(div().w(px(depth as f32 * INDENT_STEP)).flex_shrink_0())
                    })
                    .child(div().w(px(12.)).flex_shrink_0())
                    .child(
                        Icon::new(file_icon(&name, symlink))
                            .size(px(13.))
                            .ml(px(3.))
                            .flex_shrink_0()
                            .text_color(icon_ink),
                    )
                    .child(
                        style::SECONDARY
                            .apply(div())
                            .flex_1()
                            .min_w_0()
                            .ml(px(5.))
                            .truncate()
                            .when(is_active, |d| d.font_weight(FontWeight::MEDIUM))
                            .text_color(label_ink)
                            .child(style::observed_text(name)),
                    )
                    .when_some(git_status, |r, status| {
                        let badge_ink = status_color(status, cx);
                        r.child(
                            style::mono()
                                .id(("file-explorer-file-status", list_ix))
                                .test_support()
                                .w(px(14.))
                                .ml(px(6.))
                                .flex_shrink_0()
                                .text_center()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(badge_ink)
                                .child(style::observed_text(git_tree_badge(status))),
                        )
                    })
                    .when(is_active, |r| {
                        r.child(style::selection_marker(
                            ("file-explorer-active-marker", list_ix),
                            mode_ink,
                        ))
                    })
                    .when(show_focus_ring, |r| {
                        r.child(style::control_focus_ring(
                            "file-explorer-focus-ring",
                            style::RADIUS_S,
                            1.,
                            cx,
                        ))
                    });

                let el = el.context_menu(move |menu, _, _| {
                    let open_owner = view.clone();
                    let open_target = open_path.clone();
                    let copy_rel = copy_rel.clone();
                    let copy_abs = copy_abs.clone();
                    let reveal_abs = reveal_abs.clone();
                    menu.item(
                        PopupMenuItem::new("Open file").on_click(move |_, window, cx| {
                            let _ = open_owner.update(cx, |this, cx| {
                                this.open_file_from_explorer(open_target.clone(), window, cx);
                            });
                        }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new("Copy relative path").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_rel.clone()));
                        }),
                    )
                    .item(
                        PopupMenuItem::new("Copy full path")
                            .disabled(copy_abs.is_none())
                            .on_click(move |_, _, cx| {
                                if let Some(path) = &copy_abs {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        path.display().to_string(),
                                    ));
                                }
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(reveal_in_os_label())
                            .disabled(reveal_abs.is_none())
                            .on_click(move |_, _, cx| {
                                if let Some(path) = &reveal_abs {
                                    cx.reveal_path(path);
                                }
                            }),
                    )
                });

                el.into_any_element()
            }
        }
    }
}

fn explorer_empty_state(message: &str, ink: Hsla) -> AnyElement {
    style::meta()
        .id("file-explorer-empty")
        .test_support()
        .px(px(8.))
        .py(px(12.))
        .text_color(ink)
        .child(style::observed_text(message.to_owned()))
        .into_any_element()
}

fn render_indent_guides(depth: usize, color: Hsla) -> Vec<Div> {
    (0..depth)
        .map(|level| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(6. + level as f32 * INDENT_STEP + 6.))
                .w(px(1.))
                .bg(color)
        })
        .collect()
}

const fn git_tree_badge(status: GitFileStatus) -> &'static str {
    status.badge()
}

const fn reveal_in_os_label() -> &'static str {
    if cfg!(windows) {
        "Reveal in File Explorer"
    } else {
        "Reveal in Finder"
    }
}

fn file_icon(name: &str, symlink: bool) -> Lucide {
    if symlink {
        return Lucide::FileSymlink;
    }
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "makefile" | "gnumakefile" | "dockerfile" | "containerfile" | "cmakelists.txt"
    ) {
        return Lucide::FileCode;
    }
    if matches!(lower.as_str(), "readme" | "license" | "copying" | "notice") {
        return Lucide::FileText;
    }
    let Some((stem, ext)) = lower.rsplit_once('.') else {
        return Lucide::File;
    };
    if stem.is_empty() {
        return Lucide::File;
    }
    match ext {
        "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tiff" | "ico" => {
            Lucide::FileImage
        }
        "md" | "markdown" | "mkd" | "mdown" | "txt" | "rst" | "adoc" | "log" => Lucide::FileText,
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "c" | "h" | "cc"
        | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "java" | "kt" | "swift" | "rb" | "php" | "sh"
        | "bash" | "zsh" | "ps1" | "sql" | "html" | "htm" | "css" | "scss" | "json" | "toml"
        | "yaml" | "yml" | "xml" | "nix" | "lua" | "zig" => Lucide::FileCode,
        _ => Lucide::File,
    }
}
