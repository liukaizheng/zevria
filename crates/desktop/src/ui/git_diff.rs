//! Full-workspace read-only Git Diff view: changed files in the left sidebar,
//! side-by-side (`DiffMode::Split`) diff in the right main area.
use super::{
    sidebar::{middle_path, workspace_name},
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{actions::Shortcut, controller::Phase};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::{FocusableExt as _, TextSelection};
use gpui_kit::component::{
    Disableable, Icon, Selectable, Sizable,
    button::{Button, ButtonVariants},
    diff::{
        Diff, DiffChangeIndicator, DiffFile, DiffHoverHighlight, DiffHunkSeparator, DiffMode,
        DiffState,
    },
    input::{InputEvent, Textarea, TextareaState},
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};
use std::{path::PathBuf, sync::Arc};
use zevria_presentation::git_diff::{
    FileLineStats, GitChangedFile, GitDiffScope, GitFileStatus, GitRepoSnapshot, GitStatusResult,
    LoadedFileDiff,
};

enum GitDiffStatusState {
    Idle,
    Loading,
    Ready(Arc<GitRepoSnapshot>),
    NotAGitRepo,
    Unavailable(String),
    Error(String),
}

enum FileDiffViewState {
    Idle,
    Loading {
        path: String,
    },
    Loaded {
        path: String,
        scope: GitDiffScope,
        status_generation: u64,
        state: Entity<DiffState>,
        full_context: bool,
        additions: usize,
        deletions: usize,
    },
    Empty(String),
    Notice(String),
    Error(String),
}

enum ParsedFileDiff {
    Files {
        files: Vec<DiffFile>,
        full_context: bool,
    },
    Empty(String),
    Notice(String),
}

fn load_parsed_file_diff(
    snapshot: &GitRepoSnapshot,
    file: &GitChangedFile,
    scope: GitDiffScope,
) -> anyhow::Result<ParsedFileDiff> {
    let loaded = zevria_presentation::git_diff::load_file_diff(snapshot, file, scope)?;
    match loaded {
        LoadedFileDiff::Patch {
            patch,
            full_context,
        } => {
            let files = DiffFile::parse(&patch)
                .map_err(|err| anyhow::anyhow!("Failed to parse diff: {err}"))?;
            if files.is_empty() {
                Ok(ParsedFileDiff::Empty(
                    "No differences to display in this scope.".into(),
                ))
            } else {
                Ok(ParsedFileDiff::Files {
                    files,
                    full_context,
                })
            }
        }
        LoadedFileDiff::Empty(message) => Ok(ParsedFileDiff::Empty(message)),
        LoadedFileDiff::Binary(message) => Ok(ParsedFileDiff::Notice(message)),
        LoadedFileDiff::TooLarge { limit_bytes } => Ok(ParsedFileDiff::Notice(format!(
            "This diff exceeds the {} MiB display limit.",
            limit_bytes / (1024 * 1024)
        ))),
    }
}

pub(super) struct GitDiffView {
    pub(super) open: bool,
    previous_sidebar_override: Option<Option<bool>>,
    return_focus: Option<WeakFocusHandle>,
    workspace: Option<PathBuf>,
    scope: GitDiffScope,
    mode: DiffMode,
    soft_wrap: bool,
    context_expanded: bool,
    filter: Entity<TextareaState>,
    _filter_sub: Subscription,
    filter_query: String,
    status: GitDiffStatusState,
    status_generation: u64,
    status_task: Option<Task<()>>,
    selected_path: Option<String>,
    list_focus: FocusHandle,
    file_focus: Vec<FocusHandle>,
    file_list_scroll: ScrollHandle,
    diff: FileDiffViewState,
    diff_generation: u64,
    diff_task: Option<Task<()>>,
}

impl GitDiffView {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DesktopWindow>) -> Self {
        let filter = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Filter files…")
                .submit_on_enter(true)
        });
        let filter_sub =
            cx.subscribe_in(&filter, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let next = input.read(cx).value().to_string();
                    if this.git_diff.filter_query != next {
                        this.git_diff.filter_query = next;
                        this.reconcile_git_diff_selection(cx);
                        cx.notify();
                    }
                }
            });
        Self {
            open: false,
            previous_sidebar_override: None,
            return_focus: None,
            workspace: None,
            scope: GitDiffScope::All,
            mode: DiffMode::Split,
            soft_wrap: false,
            context_expanded: false,
            filter,
            _filter_sub: filter_sub,
            filter_query: String::new(),
            status: GitDiffStatusState::Idle,
            status_generation: 0,
            status_task: None,
            selected_path: None,
            list_focus: cx.focus_handle(),
            file_focus: Vec::new(),
            file_list_scroll: ScrollHandle::new(),
            diff: FileDiffViewState::Idle,
            diff_generation: 0,
            diff_task: None,
        }
    }

    pub(super) fn snapshot(&self) -> Option<&Arc<GitRepoSnapshot>> {
        match &self.status {
            GitDiffStatusState::Ready(snapshot) => Some(snapshot),
            _ => None,
        }
    }

    pub(super) fn visible_files(&self) -> Vec<GitChangedFile> {
        let Some(snapshot) = self.snapshot() else {
            return Vec::new();
        };
        let query = self.filter_query.trim().to_ascii_lowercase();
        snapshot
            .files_for(self.scope)
            .filter(|file| {
                if query.is_empty() {
                    return true;
                }
                file.display_path.to_ascii_lowercase().contains(&query)
                    || file
                        .old_display_path
                        .as_deref()
                        .is_some_and(|old| old.to_ascii_lowercase().contains(&query))
            })
            .cloned()
            .collect()
    }

    pub(super) fn selected_file(&self) -> Option<GitChangedFile> {
        let selected = self.selected_path.as_deref()?;
        self.visible_files()
            .into_iter()
            .find(|file| file.repo_path == selected)
    }

    #[cfg(test)]
    pub(super) fn diff_state(&self) -> Option<Entity<DiffState>> {
        match &self.diff {
            FileDiffViewState::Loaded { state, .. } => Some(state.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn mode(&self) -> DiffMode {
        self.mode
    }

    #[cfg(test)]
    pub(super) fn scope(&self) -> GitDiffScope {
        self.scope
    }

    #[cfg(test)]
    pub(super) fn soft_wrap(&self) -> bool {
        self.soft_wrap
    }

    #[cfg(test)]
    pub(super) fn selected_repo_path(&self) -> Option<&str> {
        self.selected_path.as_deref()
    }
}

impl DesktopWindow {
    pub(super) fn git_diff_open(&self) -> bool {
        self.git_diff.open
    }

    pub(super) fn toggle_git_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_diff.open {
            self.close_git_diff(window, cx);
        } else {
            self.open_git_diff(None, window, cx);
        }
    }

    pub(super) fn open_git_diff(
        &mut self,
        scope: Option<GitDiffScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let controller = self.controller.read(cx);
        if controller.config_error.is_some()
            || controller.is_quitting()
            || controller.capturing_dialog()
            || controller.workspace().is_none()
        {
            return;
        }
        let workspace = controller.workspace().map(PathBuf::from);
        let was_open = self.git_diff.open;
        if !was_open {
            self.git_diff.return_focus = window.focused(cx).map(|f| f.downgrade());
            self.git_diff.previous_sidebar_override = Some(self.sidebar_override);
            let width = f32::from(window.viewport_size().width);
            if !self.sidebar_visible(width) {
                self.sidebar_override = Some(true);
            }
            TextSelection::clear(window, cx);
            self.selection.cancel_pending();
            self.git_diff.open = true;
            window.focus(&self.git_diff.list_focus, cx);
        }
        if let Some(next_scope) = scope {
            self.git_diff.scope = next_scope;
        }
        self.git_diff.workspace = workspace;
        self.refresh_git_diff(cx);
        cx.notify();
    }

    pub(super) fn close_git_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.git_diff.open {
            return;
        }
        self.git_diff.open = false;
        self.git_diff.status_generation = self.git_diff.status_generation.wrapping_add(1);
        self.git_diff.status_task = None;
        self.git_diff.diff_generation = self.git_diff.diff_generation.wrapping_add(1);
        self.git_diff.diff_task = None;
        if let Some(previous) = self.git_diff.previous_sidebar_override.take() {
            self.sidebar_override = previous;
        }
        TextSelection::clear(window, cx);
        self.selection.cancel_pending();

        let controller = self.controller.read(cx);
        let live_root = *controller.phase() == Phase::Live
            && controller.model().controls.selected_child.is_none();
        if let Some(focus) = self
            .git_diff
            .return_focus
            .take()
            .and_then(|focus| focus.upgrade())
            .filter(|focus| self.window_focus.contains(focus, window))
            .filter(|focus| !live_root || focus != &self.window_focus)
        {
            window.focus(&focus, cx);
        } else if live_root {
            if controller.model().controls.question.is_some() {
                window.focus(&self.question_focus, cx);
            } else {
                self.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            }
        } else {
            window.focus(&self.window_focus, cx);
        }
        cx.notify();
    }

    /// Handle Escape while Git Diff is open: clear active filter first, then close.
    pub(super) fn cancel_git_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.git_diff.open {
            return false;
        }
        if !self.git_diff.filter_query.is_empty() {
            self.clear_git_diff_filter(window, cx);
            return true;
        }
        self.close_git_diff(window, cx);
        true
    }

    pub(super) fn sync_git_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.git_diff.open {
            return;
        }
        let controller = self.controller.read(cx);
        if controller.config_error.is_some()
            || controller.is_quitting()
            || controller.workspace().is_none()
        {
            self.close_git_diff(window, cx);
            return;
        }
        let current_workspace = controller.workspace().map(PathBuf::from);
        if self.git_diff.workspace != current_workspace {
            self.git_diff.workspace = current_workspace;
            self.git_diff.selected_path = None;
            self.git_diff.diff = FileDiffViewState::Idle;
            self.clear_git_diff_filter(window, cx);
            self.refresh_git_diff(cx);
        }
    }

    fn clear_git_diff_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git_diff.filter_query.clear();
        self.git_diff.filter.update(cx, |input, cx| {
            input.set_value(String::new(), window, cx);
        });
        self.reconcile_git_diff_selection(cx);
        cx.notify();
    }

    pub(super) fn refresh_git_diff(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self
            .controller
            .read(cx)
            .workspace()
            .map(PathBuf::from)
            .or_else(|| self.git_diff.workspace.clone())
        else {
            self.git_diff.status = GitDiffStatusState::Idle;
            self.git_diff.diff = FileDiffViewState::Idle;
            return;
        };
        self.git_diff.workspace = Some(workspace.clone());
        self.git_diff.status_generation = self.git_diff.status_generation.wrapping_add(1);
        let generation = self.git_diff.status_generation;
        if matches!(self.git_diff.status, GitDiffStatusState::Idle) {
            self.git_diff.status = GitDiffStatusState::Loading;
        }
        let job = cx
            .background_executor()
            .spawn(async move { zevria_presentation::git_diff::load_status(&workspace) });
        self.git_diff.status_task = Some(cx.spawn(async move |owner, cx| {
            let result = job.await;
            let _ = owner.update(cx, |this, cx| {
                if !this.git_diff.open || this.git_diff.status_generation != generation {
                    return;
                }
                match result {
                    Ok(GitStatusResult::Ready(snapshot)) => {
                        this.git_diff.status = GitDiffStatusState::Ready(Arc::new(snapshot));
                        this.reconcile_git_diff_selection(cx);
                    }
                    Ok(GitStatusResult::NotAGitRepo) => {
                        this.git_diff.status = GitDiffStatusState::NotAGitRepo;
                        this.git_diff.selected_path = None;
                        this.git_diff.diff = FileDiffViewState::Idle;
                    }
                    Ok(GitStatusResult::GitUnavailable(message)) => {
                        this.git_diff.status = GitDiffStatusState::Unavailable(message);
                        this.git_diff.selected_path = None;
                        this.git_diff.diff = FileDiffViewState::Idle;
                    }
                    Err(error) => {
                        this.git_diff.status = GitDiffStatusState::Error(format!("{error:#}"));
                        this.git_diff.selected_path = None;
                        this.git_diff.diff = FileDiffViewState::Idle;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn set_git_diff_scope(&mut self, scope: GitDiffScope, cx: &mut Context<Self>) {
        if self.git_diff.scope == scope {
            return;
        }
        self.git_diff.scope = scope;
        self.git_diff.file_list_scroll.set_offset(Point::default());
        self.reconcile_git_diff_selection(cx);
        cx.notify();
    }

    fn select_git_diff_file(&mut self, repo_path: String, cx: &mut Context<Self>) {
        let same = self.git_diff.selected_path.as_deref() == Some(repo_path.as_str());
        self.git_diff.selected_path = Some(repo_path);
        if !same || matches!(self.git_diff.diff, FileDiffViewState::Idle) {
            self.load_selected_git_diff(cx);
        }
        cx.notify();
    }

    fn reconcile_git_diff_selection(&mut self, cx: &mut Context<Self>) {
        let visible = self.git_diff.visible_files();
        if visible.is_empty() {
            self.git_diff.selected_path = None;
            self.git_diff.diff_generation = self.git_diff.diff_generation.wrapping_add(1);
            self.git_diff.diff_task = None;
            self.git_diff.diff = FileDiffViewState::Idle;
            return;
        }
        let still_present = self
            .git_diff
            .selected_path
            .as_deref()
            .is_some_and(|path| visible.iter().any(|f| f.repo_path == path));
        if !still_present {
            self.git_diff.selected_path = Some(visible[0].repo_path.clone());
        }
        let target_path = self.git_diff.selected_path.as_deref().unwrap_or_default();
        let already_fresh = matches!(
            &self.git_diff.diff,
            FileDiffViewState::Loaded {
                path,
                scope,
                status_generation,
                ..
            } if path == target_path
                && *scope == self.git_diff.scope
                && *status_generation == self.git_diff.status_generation
        );
        if !already_fresh {
            self.load_selected_git_diff(cx);
        }
    }

    fn load_selected_git_diff(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.git_diff.snapshot().cloned() else {
            self.git_diff.diff = FileDiffViewState::Idle;
            return;
        };
        let Some(file) = self.git_diff.selected_file() else {
            self.git_diff.diff = FileDiffViewState::Idle;
            return;
        };

        let scope = self.git_diff.scope;
        let status_generation = self.git_diff.status_generation;
        let repo_path = file.repo_path.clone();
        self.git_diff.diff_generation = self.git_diff.diff_generation.wrapping_add(1);
        let generation = self.git_diff.diff_generation;
        self.git_diff.context_expanded = false;
        self.git_diff.diff = FileDiffViewState::Loading {
            path: repo_path.clone(),
        };

        let job = cx
            .background_executor()
            .spawn(async move { load_parsed_file_diff(&snapshot, &file, scope) });

        self.git_diff.diff_task = Some(cx.spawn(async move |owner, cx| {
            let result = job.await;
            let _ = owner.update(cx, |this, cx| {
                if !this.git_diff.open || this.git_diff.diff_generation != generation {
                    return;
                }
                match result {
                    Ok(ParsedFileDiff::Files {
                        files,
                        full_context,
                    }) => {
                        let additions: usize = files.iter().map(DiffFile::additions).sum();
                        let deletions: usize = files.iter().map(DiffFile::deletions).sum();
                        let mode = this.git_diff.mode;
                        let state = cx.new(|cx| {
                            DiffState::new(files, cx)
                                .with_mode(mode)
                                .with_context_lines(Some(3))
                        });
                        this.git_diff.diff = FileDiffViewState::Loaded {
                            path: repo_path,
                            scope,
                            status_generation,
                            state,
                            full_context,
                            additions,
                            deletions,
                        };
                    }
                    Ok(ParsedFileDiff::Empty(message)) => {
                        this.git_diff.diff = FileDiffViewState::Empty(message);
                    }
                    Ok(ParsedFileDiff::Notice(message)) => {
                        this.git_diff.diff = FileDiffViewState::Notice(message);
                    }
                    Err(error) => {
                        this.git_diff.diff = FileDiffViewState::Error(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        }));
    }

    fn set_git_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if self.git_diff.mode == mode {
            return;
        }
        self.git_diff.mode = mode;
        if let FileDiffViewState::Loaded { state, .. } = &self.git_diff.diff {
            state.update(cx, |state, cx| state.set_mode(mode, cx));
        }
        cx.notify();
    }

    fn toggle_git_diff_context(&mut self, cx: &mut Context<Self>) {
        if let FileDiffViewState::Loaded {
            state,
            full_context: true,
            ..
        } = &self.git_diff.diff
        {
            self.git_diff.context_expanded = !self.git_diff.context_expanded;
            let expanded = self.git_diff.context_expanded;
            state.update(cx, |state, cx| {
                if expanded {
                    state.expand_unchanged(cx);
                } else {
                    state.collapse_unchanged(cx);
                }
            });
            cx.notify();
        }
    }

    fn step_git_diff_change(&mut self, next: bool, cx: &mut Context<Self>) {
        if let FileDiffViewState::Loaded { state, .. } = &self.git_diff.diff {
            state.update(cx, |state, cx| {
                if next {
                    state.next_change(cx);
                } else {
                    state.previous_change(cx);
                }
            });
            cx.notify();
        }
    }

    pub(super) fn git_diff_title_meta(&self) -> Option<(String, usize)> {
        let snapshot = self.git_diff.snapshot()?;
        Some((
            snapshot.branch.clone(),
            snapshot.count_for(self.git_diff.scope),
        ))
    }

    pub(super) fn git_diff_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let controller = self.controller.read(cx);
        let ws_name = workspace_name(controller);
        let active_working = controller
            .active()
            .is_some_and(|slot| slot.root_actively_working());
        let mode_ink = controller
            .active()
            .map(|slot| super::status::accent(&slot.model.root, cx))
            .unwrap_or(t.workflow.build);

        let visible_files = self.git_diff.visible_files();
        self.git_diff
            .file_focus
            .resize_with(visible_files.len(), || cx.focus_handle());

        let snapshot = self.git_diff.snapshot().cloned();
        let branch_label = snapshot
            .as_ref()
            .map(|s| s.branch.clone())
            .unwrap_or_else(|| "Git diff".into());

        let header = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pb(px(10.))
            .border_b_1()
            .border_color(tone.hairline)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Button::new("git-diff-back-to-sessions")
                            .ghost()
                            .small()
                            .h(px(30.))
                            .px(px(8.))
                            .icon(Icon::new(Lucide::ArrowLeft).size(px(14.)))
                            .label("Sessions")
                            .tooltip(format!(
                                "Back to sessions ({})",
                                Shortcut::TOGGLE_GIT_DIFF.label()
                            ))
                            .when(active_working, |b| {
                                b.child(style::active_dot(px(10.), mode_ink))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_git_diff(window, cx);
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        style::icon_button(
                            "git-diff-refresh",
                            Lucide::RotateCw,
                            "Refresh Git status and diff",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_git_diff(cx);
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .px(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        style::CHROME
                            .apply(div())
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(ws_name),
                    )
                    .child(
                        style::meta()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_color(t.text.muted)
                            .child(Icon::new(Lucide::GitBranch).size(px(12.)))
                            .child(div().min_w_0().truncate().child(branch_label)),
                    ),
            );

        let scope_bar = div()
            .id("git-diff-scopes")
            .test_support()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(style::RADIUS_M))
            .bg(t.surfaces.canvas)
            .border_1()
            .border_color(tone.hairline)
            .children(GitDiffScope::ALL.into_iter().map(|scope| {
                let selected = self.git_diff.scope == scope;
                let id = match scope {
                    GitDiffScope::All => "git-diff-scope-all",
                    GitDiffScope::Staged => "git-diff-scope-staged",
                    GitDiffScope::Unstaged => "git-diff-scope-unstaged",
                };
                let count = snapshot.as_ref().map(|s| s.count_for(scope));
                let label = match count {
                    Some(n) if n > 0 => format!("{} {n}", scope.label()),
                    _ => scope.label().to_owned(),
                };
                Button::new(id)
                    .ghost()
                    .xsmall()
                    .flex_1()
                    .min_w_0()
                    .selected(selected)
                    .when(selected, |b| b.bg(tones(cx).list_selected))
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_git_diff_scope(scope, cx);
                    }))
            }));

        let has_filter = !self.git_diff.filter_query.is_empty();
        let filter_box = div()
            .id("git-diff-filter")
            .test_support()
            .key_context("ZevriaGitDiff")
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
                    this.git_diff
                        .filter
                        .update(cx, |input, cx| input.focus(window, cx));
                }),
            )
            .child(
                Icon::new(Lucide::Search)
                    .size(px(13.))
                    .text_color(t.text.muted),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Textarea::new(&self.git_diff.filter)
                        .xsmall()
                        .appearance(false),
                ),
            )
            .when(has_filter, |row| {
                row.child(
                    style::icon_button("git-diff-filter-clear", Lucide::X, "Clear file filter")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_git_diff_filter(window, cx);
                        })),
                )
            });

        let selected_repo = self.git_diff.selected_path.clone();
        let scope = self.git_diff.scope;
        let visible_for_keys = visible_files.clone();
        let mut listing = div()
            .id("git-diff-file-list")
            .test_support()
            .track_focus(&self.git_diff.list_focus)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.git_diff.file_list_scroll)
            .flex()
            .flex_col()
            .gap(px(2.))
            .pb(px(4.))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let step = if Shortcut::UP.is_pressed(&event.keystroke) {
                    -1isize
                } else if Shortcut::DOWN.is_pressed(&event.keystroke) {
                    1
                } else {
                    return;
                };
                if visible_for_keys.is_empty() {
                    return;
                }
                let current = this
                    .git_diff
                    .selected_path
                    .as_deref()
                    .and_then(|p| visible_for_keys.iter().position(|f| f.repo_path == p))
                    .unwrap_or(0);
                let next = (current as isize + step)
                    .clamp(0, visible_for_keys.len().saturating_sub(1) as isize)
                    as usize;
                let target_path = visible_for_keys[next].repo_path.clone();
                if let Some(focus) = this.git_diff.file_focus.get(next) {
                    window.focus(focus, cx);
                }
                this.select_git_diff_file(target_path, cx);
                cx.stop_propagation();
            }));

        match &self.git_diff.status {
            GitDiffStatusState::Idle | GitDiffStatusState::Loading => {
                listing = listing.child(
                    style::meta()
                        .px(px(8.))
                        .py(px(12.))
                        .text_color(t.text.muted)
                        .child("Loading changed files…"),
                );
            }
            GitDiffStatusState::NotAGitRepo => {
                listing = listing.child(
                    style::meta()
                        .px(px(8.))
                        .py(px(12.))
                        .text_color(t.text.muted)
                        .child("This workspace is not a Git repository."),
                );
            }
            GitDiffStatusState::Unavailable(msg) => {
                listing = listing.child(
                    style::meta()
                        .px(px(8.))
                        .py(px(12.))
                        .text_color(t.feedback.warning)
                        .child(msg.clone()),
                );
            }
            GitDiffStatusState::Error(err) => {
                listing = listing.child(
                    style::meta()
                        .px(px(8.))
                        .py(px(12.))
                        .text_color(t.feedback.error)
                        .child(err.clone()),
                );
            }
            GitDiffStatusState::Ready(_) if visible_files.is_empty() => {
                let message = if has_filter {
                    "No files match this filter."
                } else {
                    scope.empty_message()
                };
                listing = listing.child(
                    style::meta()
                        .px(px(8.))
                        .py(px(12.))
                        .text_color(t.text.muted)
                        .child(message),
                );
            }
            GitDiffStatusState::Ready(_) => {
                for (index, file) in visible_files.iter().enumerate() {
                    let is_selected = selected_repo.as_deref() == Some(file.repo_path.as_str());
                    let file_status = file.status_for(scope);
                    let stats = file.stats_for(scope);
                    let ink = status_color(file_status, cx);
                    let (dir, name) = split_display_path(&file.display_path);
                    let tooltip_text = file_tooltip(file, scope);
                    let repo_path = file.repo_path.clone();

                    let mut stats_el = style::meta()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.));
                    if let Some(FileLineStats {
                        additions,
                        deletions,
                        binary,
                    }) = stats
                    {
                        if binary {
                            stats_el = stats_el.child(div().text_color(t.text.muted).child("BIN"));
                        } else {
                            if additions > 0 {
                                stats_el = stats_el.child(
                                    div()
                                        .text_color(t.feedback.success)
                                        .child(format!("+{additions}")),
                                );
                            }
                            if deletions > 0 {
                                stats_el = stats_el.child(
                                    div()
                                        .text_color(t.feedback.error)
                                        .child(format!("−{deletions}")),
                                );
                            }
                        }
                    }

                    let row_height = if dir.is_some() { 42. } else { 32. };
                    let row_focus = self.git_diff.file_focus[index].clone();
                    let keyboard_focus =
                        row_focus.is_focused(window) && window.last_input_was_keyboard();
                    let click_focus = row_focus.clone();
                    listing = listing.child(
                        div()
                            .relative()
                            .child(
                                Button::new(("git-diff-file", index))
                                    .ghost()
                                    .small()
                                    .w_full()
                                    .h(px(row_height))
                                    .px(px(8.))
                                    .justify_start()
                                    .track_focus(&row_focus)
                                    .focus_ring(false)
                                    .tooltip(tooltip_text)
                                    .accessibility_label(format!(
                                        "{} ({})",
                                        file.display_path,
                                        file_status.label()
                                    ))
                                    .when(is_selected, |b| b.bg(tone.list_selected))
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                style::mono()
                                                    .w(px(14.))
                                                    .flex_shrink_0()
                                                    .text_center()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(ink)
                                                    .child(file_status.badge()),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .items_start()
                                                    .child(
                                                        style::SECONDARY
                                                            .apply(div())
                                                            .w_full()
                                                            .truncate()
                                                            .font_weight(if is_selected {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::MEDIUM
                                                            })
                                                            .text_color(t.text.primary)
                                                            .child(style::observed_text(
                                                                name.to_owned(),
                                                            )),
                                                    )
                                                    .children(dir.map(|parent| {
                                                        style::meta()
                                                            .w_full()
                                                            .truncate()
                                                            .text_color(t.text.muted)
                                                            .child(middle_path(parent, 26))
                                                    })),
                                            )
                                            .child(stats_el),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        window.focus(&click_focus, cx);
                                        this.select_git_diff_file(repo_path.clone(), cx);
                                    })),
                            )
                            .when(is_selected, |row| {
                                row.child(style::selection_marker(
                                    ("git-diff-file-marker", index),
                                    ink,
                                ))
                            })
                            .when(keyboard_focus, |row| {
                                row.child(style::control_focus_ring(
                                    "git-diff-file-focus-ring",
                                    style::RADIUS_M,
                                    2.,
                                    cx,
                                ))
                            }),
                    );
                }
            }
        }

        let footer = snapshot.as_ref().map(|snap| {
            let total_files = snap.count_for(scope);
            let (total_add, total_del) = snap.totals_for(scope);
            let count_label = if total_files == 1 {
                "1 file".to_owned()
            } else {
                format!("{total_files} files")
            };
            style::meta()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .pt(px(8.))
                .border_t_1()
                .border_color(tone.hairline)
                .text_color(t.text.muted)
                .child(style::observed_text(count_label))
                .child(div().flex_1())
                .when(total_add > 0, |row| {
                    row.child(
                        div()
                            .text_color(t.feedback.success)
                            .child(format!("+{total_add}")),
                    )
                })
                .when(total_del > 0, |row| {
                    row.child(
                        div()
                            .text_color(t.feedback.error)
                            .child(format!("−{total_del}")),
                    )
                })
        });

        div()
            .id("git-diff-sidebar")
            .test_support()
            .w(px(style::SIDEBAR))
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
            .child(header)
            .child(scope_bar)
            .child(filter_box)
            .child(listing)
            .children(footer)
            .into_any_element()
    }

    pub(super) fn git_diff_workspace(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let scope = self.git_diff.scope;
        let selected_file = self.git_diff.selected_file();

        let (has_loaded_diff, can_toggle_context, fallback_context, loaded_counts) =
            match &self.git_diff.diff {
                FileDiffViewState::Loaded {
                    full_context,
                    additions,
                    deletions,
                    ..
                } => (
                    true,
                    *full_context,
                    !*full_context,
                    Some((*additions, *deletions)),
                ),
                _ => (false, false, false, None),
            };

        let header = selected_file.as_ref().map(|file| {
            let file_status = file.status_for(scope);
            let ink = status_color(file_status, cx);
            let path_label = match &file.old_display_path {
                Some(old) if old != &file.display_path => {
                    format!("{old} → {}", file.display_path)
                }
                _ => file.display_path.clone(),
            };
            let full_tooltip = path_label.clone();
            let (additions, deletions) = loaded_counts
                .or_else(|| {
                    file.stats_for(scope)
                        .filter(|s| !s.binary)
                        .map(|s| (s.additions, s.deletions))
                })
                .unwrap_or((0, 0));

            let modes = [
                (DiffMode::Split, "git-diff-mode-split", "Split"),
                (DiffMode::Unified, "git-diff-mode-unified", "Unified"),
            ];

            div()
                .id("git-diff-header")
                .test_support()
                .flex_shrink_0()
                .min_h(px(44.))
                .px(px(16.))
                .py(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(t.surfaces.canvas)
                .border_b_1()
                .border_color(tone.hairline)
                .child(style::tag(file_status.label(), ink, cx))
                .child(
                    style::mono()
                        .id("git-diff-active-path")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text.primary)
                        .tooltip(move |w, cx| Tooltip::new(full_tooltip.clone()).build(w, cx))
                        .child(style::observed_text(path_label)),
                )
                .when(additions > 0 || deletions > 0, |row| {
                    row.child(
                        style::meta()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .when(additions > 0, |c| {
                                c.child(
                                    div()
                                        .text_color(t.feedback.success)
                                        .child(format!("+{additions}")),
                                )
                            })
                            .when(deletions > 0, |c| {
                                c.child(
                                    div()
                                        .text_color(t.feedback.error)
                                        .child(format!("−{deletions}")),
                                )
                            }),
                    )
                })
                .when(fallback_context, |row| {
                    row.child(style::tag("3-line context", t.text.muted, cx))
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            style::icon_button(
                                "git-diff-prev-change",
                                Lucide::ChevronUp,
                                "Previous change",
                            )
                            .disabled(!has_loaded_diff)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step_git_diff_change(false, cx);
                            })),
                        )
                        .child(
                            style::icon_button(
                                "git-diff-next-change",
                                Lucide::ChevronDown,
                                "Next change",
                            )
                            .disabled(!has_loaded_diff)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step_git_diff_change(true, cx);
                            })),
                        )
                        .child(
                            style::icon_button(
                                "git-diff-toggle-context",
                                if self.git_diff.context_expanded {
                                    Lucide::FoldVertical
                                } else {
                                    Lucide::UnfoldVertical
                                },
                                if !can_toggle_context {
                                    "Full-file context is unavailable for this diff"
                                } else if self.git_diff.context_expanded {
                                    "Collapse unchanged lines"
                                } else {
                                    "Expand all unchanged lines"
                                },
                            )
                            .disabled(!can_toggle_context)
                            .selected(self.git_diff.context_expanded)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_git_diff_context(cx);
                            })),
                        )
                        .child(
                            style::icon_button(
                                "git-diff-toggle-wrap",
                                Lucide::TextWrap,
                                if self.git_diff.soft_wrap {
                                    "Disable soft wrap"
                                } else {
                                    "Enable soft wrap"
                                },
                            )
                            .disabled(!has_loaded_diff)
                            .selected(self.git_diff.soft_wrap)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.git_diff.soft_wrap = !this.git_diff.soft_wrap;
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .p(px(2.))
                        .gap(px(2.))
                        .flex_shrink_0()
                        .rounded(px(style::RADIUS_M))
                        .bg(t.surfaces.panel)
                        .border_1()
                        .border_color(tone.hairline)
                        .children(modes.into_iter().map(|(mode, id, label)| {
                            let selected = self.git_diff.mode == mode;
                            Button::new(id)
                                .ghost()
                                .xsmall()
                                .label(label)
                                .selected(selected)
                                .when(selected, |b| b.bg(tone.list_selected))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_git_diff_mode(mode, cx);
                                }))
                        })),
                )
        });

        let body: AnyElement = match &self.git_diff.status {
            GitDiffStatusState::Idle | GitDiffStatusState::Loading => {
                centered_state("Loading Git status…", None, None, cx)
            }
            GitDiffStatusState::NotAGitRepo => centered_state(
                "Not a Git repository",
                Some("Open a Git workspace to review changed files side by side."),
                None,
                cx,
            ),
            GitDiffStatusState::Unavailable(msg) => {
                centered_state("Git unavailable", Some(msg.as_str()), None, cx)
            }
            GitDiffStatusState::Error(err) => centered_state(
                "Couldn't load Git status",
                Some(err.as_str()),
                Some(
                    Button::new("git-diff-retry-status")
                        .outline()
                        .small()
                        .label("Retry")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_git_diff(cx);
                            cx.notify();
                        })),
                ),
                cx,
            ),
            GitDiffStatusState::Ready(_) => match &self.git_diff.diff {
                FileDiffViewState::Loaded {
                    state,
                    full_context,
                    ..
                } => div()
                    .id("git-diff-surface")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        Diff::new(state)
                            .header_visible(false)
                            .hunk_separator(if *full_context {
                                DiffHunkSeparator::LineInfo
                            } else {
                                DiffHunkSeparator::Metadata
                            })
                            .soft_wrap(self.git_diff.soft_wrap)
                            .line_number(true)
                            .syntax_highlight(true)
                            .change_indicator(DiffChangeIndicator::Signs)
                            .hover_highlight(DiffHoverHighlight::Line)
                            .border_0()
                            .bg(t.surfaces.panel)
                            .size_full(),
                    )
                    .into_any_element(),
                FileDiffViewState::Loading { path } => {
                    centered_state("Loading diff…", Some(path.as_str()), None, cx)
                }
                FileDiffViewState::Empty(message) => {
                    centered_state("No changes to show", Some(message.as_str()), None, cx)
                }
                FileDiffViewState::Notice(message) => {
                    centered_state("Diff unavailable", Some(message.as_str()), None, cx)
                }
                FileDiffViewState::Error(err) => centered_state(
                    "Couldn't load file diff",
                    Some(err.as_str()),
                    Some(
                        Button::new("git-diff-retry-file")
                            .outline()
                            .small()
                            .label("Retry")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_selected_git_diff(cx);
                                cx.notify();
                            })),
                    ),
                    cx,
                ),
                FileDiffViewState::Idle => {
                    let subtitle = if !self.git_diff.filter_query.trim().is_empty() {
                        "Clear or adjust the file filter to inspect changed files."
                    } else {
                        scope.empty_message()
                    };
                    centered_state("No changed files", Some(subtitle), None, cx)
                }
            },
        };

        div()
            .id("git-diff-workspace")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(t.surfaces.canvas)
            .children(header)
            .child(body)
            .into_any_element()
    }
}

fn status_color(status: GitFileStatus, cx: &App) -> Hsla {
    let t = palette(cx);
    match status {
        GitFileStatus::Added | GitFileStatus::Untracked => t.feedback.success,
        GitFileStatus::Deleted | GitFileStatus::Conflicted => t.feedback.error,
        GitFileStatus::Modified | GitFileStatus::TypeChanged => t.feedback.warning,
        GitFileStatus::Renamed | GitFileStatus::Copied => t.feedback.info,
    }
}

fn split_display_path(path: &str) -> (Option<&str>, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) if !name.is_empty() => (Some(dir), name),
        _ => (None, path),
    }
}

fn file_tooltip(file: &GitChangedFile, scope: GitDiffScope) -> String {
    let path = match &file.old_display_path {
        Some(old) if old != &file.display_path => format!("{old} → {}", file.display_path),
        _ => file.display_path.clone(),
    };
    let status = file.status_for(scope).label();
    let detail = match (file.staged_status, file.unstaged_status) {
        (Some(_), Some(_)) if scope == GitDiffScope::All => " · staged & unstaged",
        (Some(_), None) if scope == GitDiffScope::All => " · staged",
        (None, Some(GitFileStatus::Untracked)) => " · untracked",
        (None, Some(_)) if scope == GitDiffScope::All => " · unstaged",
        _ => "",
    };
    format!("{path}\n{status}{detail}")
}

fn centered_state(
    title: impl Into<SharedString>,
    detail: Option<&str>,
    action: Option<Button>,
    cx: &App,
) -> AnyElement {
    let t = palette(cx);
    div()
        .id("git-diff-empty")
        .test_support()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .px(px(24.))
        .child(
            style::HEADINGS[1]
                .apply(div())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text.primary)
                .child(style::observed_text(title)),
        )
        .children(detail.map(|text| {
            style::SECONDARY
                .apply(div())
                .max_w(px(460.))
                .text_center()
                .text_color(t.text.muted)
                .child(style::observed_text(text.to_owned()))
        }))
        .children(action)
        .into_any_element()
}
