//! Unified read-only Git workspace view: supports both working-tree Changes
//! (changed files sidebar + side-by-side Split/Unified diff) and Commit Graph
//! (refs sidebar + multi-lane DAG history, details, compare, and commit diffs).
use super::{
    button::{ActionButton, ButtonRole, ButtonSize},
    git_diff_surface::{
        COLLAPSED_CONTEXT_LINES, DiffControlIds, DiffSplitState, DiffSplitTarget, ParsedFileDiff,
        SvgDiffState, SvgDiffViewMode, centered_state, line_stats_view, parse_loaded_file_diff,
        render_diff_controls, render_svg_diff_mode_toggle, render_svg_diff_surface,
        split_display_path, status_color, svg_fallback_banner,
    },
    sidebar::{middle_path, workspace_name},
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{actions::Shortcut, controller::Phase};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::{FocusableExt as _, TextSelection};
use gpui_kit::component::{
    Icon, Selectable, Sizable,
    button::{Button, ButtonVariants},
    diff::{DiffFile, DiffMode, DiffSide, DiffState},
    input::{InputEvent, Textarea, TextareaState},
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};
use std::{path::PathBuf, sync::Arc};
use zevria_presentation::{
    file_view::is_svg_path,
    git_diff::{
        DiffContentDigest, GitChangedFile, GitDiffRefreshRequest, GitDiffScope, GitFileStatus,
        GitRepoSnapshot, GitStatusResult, SvgDiffSources, diff_content_digest,
        load_status_and_diff,
    },
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GitWorkspaceTab {
    #[default]
    Changes,
    Graph,
}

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
        content_digest: DiffContentDigest,
        state: Entity<DiffState>,
        full_context: bool,
        additions: usize,
        deletions: usize,
        svg: Option<SvgDiffState>,
    },
    Empty {
        path: String,
        scope: GitDiffScope,
        status_generation: u64,
        content_digest: DiffContentDigest,
        message: String,
    },
    Notice {
        path: String,
        scope: GitDiffScope,
        status_generation: u64,
        content_digest: DiffContentDigest,
        message: String,
        svg: Option<SvgDiffState>,
    },
    Error(String),
}

impl FileDiffViewState {
    fn is_fresh_for(&self, target_path: &str, target_scope: GitDiffScope, target_gen: u64) -> bool {
        match self {
            Self::Loaded {
                path,
                scope,
                status_generation,
                ..
            }
            | Self::Empty {
                path,
                scope,
                status_generation,
                ..
            }
            | Self::Notice {
                path,
                scope,
                status_generation,
                ..
            } => path == target_path && *scope == target_scope && *status_generation == target_gen,
            Self::Idle | Self::Loading { .. } | Self::Error(_) => false,
        }
    }

    fn matches_content(
        &self,
        target_path: &str,
        target_scope: GitDiffScope,
        digest: &DiffContentDigest,
    ) -> bool {
        match self {
            Self::Loaded {
                path,
                scope,
                content_digest,
                ..
            }
            | Self::Empty {
                path,
                scope,
                content_digest,
                ..
            }
            | Self::Notice {
                path,
                scope,
                content_digest,
                ..
            } => path == target_path && *scope == target_scope && content_digest == digest,
            Self::Idle | Self::Loading { .. } | Self::Error(_) => false,
        }
    }

    fn bump_status_generation(&mut self, next_gen: u64) {
        match self {
            Self::Loaded {
                status_generation, ..
            }
            | Self::Empty {
                status_generation, ..
            }
            | Self::Notice {
                status_generation, ..
            } => *status_generation = next_gen,
            Self::Idle | Self::Loading { .. } | Self::Error(_) => {}
        }
    }

    fn is_showing_target(&self, target_path: &str, target_scope: GitDiffScope) -> bool {
        match self {
            Self::Loaded { path, scope, .. }
            | Self::Empty { path, scope, .. }
            | Self::Notice { path, scope, .. } => path == target_path && *scope == target_scope,
            Self::Idle | Self::Loading { .. } | Self::Error(_) => false,
        }
    }

    fn svg_mode_for_path(&self, target_path: &str) -> Option<SvgDiffViewMode> {
        match self {
            Self::Loaded {
                path,
                svg: Some(svg),
                ..
            }
            | Self::Notice {
                path,
                svg: Some(svg),
                ..
            } if path == target_path => Some(svg.mode),
            _ => None,
        }
    }
}

struct ParsedPrefetchedDiff {
    repo_path: String,
    scope: GitDiffScope,
    result: anyhow::Result<(ParsedFileDiff, Option<SvgDiffSources>, DiffContentDigest)>,
}

struct ParsedRefreshOutput {
    status: GitStatusResult,
    prefetched: Option<ParsedPrefetchedDiff>,
}

fn load_parsed_file_diff(
    snapshot: &GitRepoSnapshot,
    file: &GitChangedFile,
    scope: GitDiffScope,
) -> anyhow::Result<(ParsedFileDiff, Option<SvgDiffSources>, DiffContentDigest)> {
    let loaded = zevria_presentation::git_diff::load_file_diff(snapshot, file, scope)?;
    let is_svg =
        is_svg_path(&file.repo_path) || file.old_repo_path.as_deref().is_some_and(is_svg_path);
    let svg = (is_svg
        && !matches!(
            loaded,
            zevria_presentation::git_diff::LoadedFileDiff::Empty(_)
        ))
    .then(|| zevria_presentation::git_diff::load_svg_diff_sources(snapshot, file, scope))
    .filter(SvgDiffSources::has_any_side);
    let digest = diff_content_digest(&loaded, svg.as_ref());
    let parsed = parse_loaded_file_diff(loaded)?;
    let svg = (!matches!(parsed, ParsedFileDiff::Empty(_)))
        .then_some(svg)
        .flatten();
    Ok((parsed, svg, digest))
}

fn load_parsed_status_and_diff(
    workspace: &std::path::Path,
    request: GitDiffRefreshRequest,
) -> anyhow::Result<ParsedRefreshOutput> {
    let output = load_status_and_diff(workspace, request)?;
    let prefetched = output.prefetched.map(|pre| {
        let result = match pre.diff {
            Ok(loaded) => parse_loaded_file_diff(loaded).map(|parsed| {
                let svg = (!matches!(parsed, ParsedFileDiff::Empty(_)))
                    .then_some(pre.svg)
                    .flatten();
                let digest = pre.digest.expect("successful prefetched diff has digest");
                (parsed, svg, digest)
            }),
            Err(err) => Err(anyhow::anyhow!(err)),
        };
        ParsedPrefetchedDiff {
            repo_path: pre.repo_path,
            scope: pre.scope,
            result,
        }
    });
    Ok(ParsedRefreshOutput {
        status: output.status,
        prefetched,
    })
}

pub(super) struct GitDiffView {
    pub(super) open: bool,
    pub(super) tab: GitWorkspaceTab,
    pub(super) changes_sidebar_override: Option<bool>,
    previous_sidebar_override: Option<Option<bool>>,
    return_focus: Option<super::layout::ReturnFocus>,
    workspace: Option<PathBuf>,
    scope: GitDiffScope,
    mode: DiffMode,
    soft_wrap: bool,
    context_expanded: bool,
    pub(super) diff_split: DiffSplitState,
    filter: Entity<TextareaState>,
    _filter_sub: Subscription,
    filter_query: String,
    status: GitDiffStatusState,
    status_generation: u64,
    status_loading: bool,
    status_task: Option<Task<()>>,
    pending_auto_refresh: bool,
    refresh_feedback: style::RefreshFeedback,
    selected_path: Option<String>,
    list_focus: FocusHandle,
    file_focus: Vec<FocusHandle>,
    file_list_scroll: ScrollHandle,
    diff: FileDiffViewState,
    diff_generation: u64,
    diff_refreshing: bool,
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
            tab: GitWorkspaceTab::Changes,
            changes_sidebar_override: None,
            previous_sidebar_override: None,
            return_focus: None,
            workspace: None,
            scope: GitDiffScope::All,
            mode: DiffMode::Split,
            soft_wrap: false,
            context_expanded: false,
            diff_split: DiffSplitState::default(),
            filter,
            _filter_sub: filter_sub,
            filter_query: String::new(),
            status: GitDiffStatusState::Idle,
            status_generation: 0,
            status_loading: false,
            status_task: None,
            pending_auto_refresh: false,
            refresh_feedback: style::RefreshFeedback::default(),
            selected_path: None,
            list_focus: cx.focus_handle(),
            file_focus: Vec::new(),
            file_list_scroll: ScrollHandle::new(),
            diff: FileDiffViewState::Idle,
            diff_generation: 0,
            diff_refreshing: false,
            diff_task: None,
        }
    }

    pub(super) fn changes_active(&self) -> bool {
        self.open && self.tab == GitWorkspaceTab::Changes
    }

    pub(super) fn is_refresh_spinning(&self) -> bool {
        self.refresh_feedback.is_active() || self.status_loading || self.diff_refreshing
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
            .filter(|file| file.matches_filter_lower(&query))
            .cloned()
            .collect()
    }

    pub(super) fn selected_file(&self) -> Option<GitChangedFile> {
        let selected = self.selected_path.as_deref()?;
        self.visible_files()
            .into_iter()
            .find(|file| file.repo_path == selected)
    }

    pub(super) fn diff_generation(&self) -> u64 {
        self.diff_generation
    }

    pub(super) fn svg_diff(&self) -> Option<&SvgDiffState> {
        match &self.diff {
            FileDiffViewState::Loaded { svg, .. } | FileDiffViewState::Notice { svg, .. } => {
                svg.as_ref()
            }
            _ => None,
        }
    }

    pub(super) fn svg_diff_mut(&mut self) -> Option<&mut SvgDiffState> {
        match &mut self.diff {
            FileDiffViewState::Loaded { svg, .. } | FileDiffViewState::Notice { svg, .. } => {
                svg.as_mut()
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn svg_diff_mode(&self) -> Option<SvgDiffViewMode> {
        self.svg_diff().map(|svg| svg.mode)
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

    #[cfg(test)]
    pub(super) fn diff_split_ratio(&self) -> Option<f32> {
        self.diff_split.stored_ratio()
    }

    #[cfg(test)]
    pub(super) fn context_expanded(&self) -> bool {
        self.context_expanded
    }

    #[cfg(test)]
    pub(super) fn status_loading(&self) -> bool {
        self.status_loading
    }

    #[cfg(test)]
    pub(super) fn is_diff_loading_placeholder(&self) -> bool {
        matches!(self.diff, FileDiffViewState::Loading { .. })
    }
}

impl DesktopWindow {
    pub(super) fn git_diff_open(&self) -> bool {
        self.git_diff.open
    }

    pub(super) fn git_workspace_tab(&self) -> GitWorkspaceTab {
        self.git_diff.tab
    }

    pub(super) fn git_graph_file_diff_active(&self) -> bool {
        self.git_diff.open
            && self.git_diff.tab == GitWorkspaceTab::Graph
            && self.git_graph.file_diff_open()
    }

    pub(super) fn toggle_git_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_diff.changes_active() {
            self.close_git_diff(window, cx);
        } else {
            self.open_git_diff(None, window, cx);
        }
    }

    pub(super) fn toggle_git_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_diff.open && self.git_diff.tab == GitWorkspaceTab::Graph {
            self.close_git_diff(window, cx);
        } else {
            self.open_git_graph(None, window, cx);
        }
    }

    pub(super) fn switch_git_tab(
        &mut self,
        tab: GitWorkspaceTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tab {
            GitWorkspaceTab::Changes => self.open_git_diff(None, window, cx),
            GitWorkspaceTab::Graph => self.open_git_graph(None, window, cx),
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
        let tab_changed = !was_open || self.git_diff.tab != GitWorkspaceTab::Changes;
        if !was_open {
            self.git_diff.return_focus = self.remember_focus(window, cx);
            self.git_diff.previous_sidebar_override = Some(self.sidebar_override);
            TextSelection::clear(window, cx);
            self.selection.cancel_pending();
            self.git_diff.open = true;
        }
        if tab_changed {
            self.git_graph.clear_diff_navigation();
            self.git_diff.changes_sidebar_override = None;
        }
        self.git_diff.tab = GitWorkspaceTab::Changes;
        let width = f32::from(window.viewport_size().width);
        if !self.sidebar_visible(width) {
            // Changes opens its file list without altering Graph or Sessions.
            self.git_diff.changes_sidebar_override = Some(true);
        }
        if tab_changed {
            window.focus(&self.git_diff.list_focus, cx);
        }
        if let Some(next_scope) = scope {
            self.git_diff.scope = next_scope;
        }
        self.git_diff.workspace = workspace;
        self.refresh_git_diff(cx);
        cx.notify();
    }

    pub(super) fn open_git_graph(
        &mut self,
        ref_arg: Option<String>,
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
        let tab_changed = !was_open || self.git_diff.tab != GitWorkspaceTab::Graph;
        if !was_open {
            self.git_diff.return_focus = self.remember_focus(window, cx);
            self.git_diff.previous_sidebar_override = Some(self.sidebar_override);
            TextSelection::clear(window, cx);
            self.selection.cancel_pending();
            self.git_diff.open = true;
        }
        self.git_diff.tab = GitWorkspaceTab::Graph;
        self.git_diff.workspace = workspace;
        self.open_git_graph_state(ref_arg, window, cx);
        if tab_changed {
            let focus = if self.git_graph_file_diff_active() {
                &self.git_graph.file_diff_focus
            } else {
                &self.git_graph.list_focus
            };
            window.focus(focus, cx);
        }
        cx.notify();
    }

    pub(super) fn close_git_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.git_diff.open {
            return;
        }
        self.git_diff.open = false;
        self.git_graph.clear_diff_navigation();
        self.git_diff.status_generation = self.git_diff.status_generation.wrapping_add(1);
        self.git_diff.status_loading = false;
        self.git_diff.status_task = None;
        self.git_diff.pending_auto_refresh = false;
        self.git_diff.refresh_feedback.clear();
        self.git_diff.diff_generation = self.git_diff.diff_generation.wrapping_add(1);
        self.git_diff.diff_refreshing = false;
        self.git_diff.diff_task = None;
        self.cancel_git_graph_tasks();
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
            .and_then(|focus| focus.resolve(self, cx))
        {
            window.focus(&focus, cx);
        } else if live_root {
            if controller.model().controls.question.is_some() {
                window.focus(&self.question_focus, cx);
            } else if self.panels(cx).active(super::layout::Pane::Main) {
                self.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            } else if self.panels(cx).active(super::layout::Pane::Side)
                && let Some(input) = &self.side_ui.input
            {
                input.update(cx, |input, cx| input.focus(window, cx));
            } else if self.panels(cx).active(super::layout::Pane::File)
                && let Some(v) = &self.files.viewer
            {
                window.focus(&v.focus, cx);
            }
        } else {
            window.focus(&self.window_focus, cx);
        }
        self.sync_pane_selection(window, cx);
        cx.notify();
    }

    /// Handle Escape while the Git workspace is open.
    pub(super) fn cancel_git_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.git_diff.open {
            return false;
        }
        if self.git_diff.tab == GitWorkspaceTab::Graph {
            return self.cancel_git_graph(window, cx);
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
            self.git_diff.workspace = current_workspace.clone();
            self.git_diff.status_generation = self.git_diff.status_generation.wrapping_add(1);
            self.git_diff.status_loading = false;
            self.git_diff.status_task = None;
            self.git_diff.pending_auto_refresh = false;
            self.git_diff.refresh_feedback.clear();
            self.git_diff.status = GitDiffStatusState::Idle;
            self.git_diff.selected_path = None;
            self.git_diff.diff_generation = self.git_diff.diff_generation.wrapping_add(1);
            self.git_diff.diff_refreshing = false;
            self.git_diff.diff_task = None;
            self.git_diff.diff = FileDiffViewState::Idle;
            self.clear_git_diff_filter(window, cx);
            if self.git_diff.tab == GitWorkspaceTab::Changes {
                self.refresh_git_diff(cx);
            }
            self.sync_git_graph_workspace(current_workspace, window, cx);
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

    pub(super) fn trigger_manual_git_diff_refresh(&mut self, cx: &mut Context<Self>) {
        self.git_diff.pending_auto_refresh = false;
        self.git_diff
            .refresh_feedback
            .trigger(cx, |this| &mut this.git_diff.refresh_feedback);
        self.refresh_git_diff(cx);
        cx.notify();
    }

    pub(super) fn request_auto_git_diff_refresh(&mut self, cx: &mut Context<Self>) {
        if !self.git_diff.changes_active() {
            return;
        }
        if self.git_diff.status_loading {
            self.git_diff.pending_auto_refresh = true;
            return;
        }
        self.refresh_git_diff(cx);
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
            self.git_diff.status_loading = false;
            self.git_diff.status_task = None;
            self.git_diff.pending_auto_refresh = false;
            self.git_diff.status = GitDiffStatusState::Idle;
            self.git_diff.diff = FileDiffViewState::Idle;
            return;
        };
        self.git_diff.workspace = Some(workspace.clone());
        self.git_diff.status_generation = self.git_diff.status_generation.wrapping_add(1);
        let generation = self.git_diff.status_generation;
        self.git_diff.status_loading = true;
        if matches!(self.git_diff.status, GitDiffStatusState::Idle) {
            self.git_diff.status = GitDiffStatusState::Loading;
        }
        let request = GitDiffRefreshRequest {
            scope: self.git_diff.scope,
            selected_path: self.git_diff.selected_path.clone(),
            filter_query: self.git_diff.filter_query.clone(),
        };
        let job = cx
            .background_executor()
            .spawn(async move { load_parsed_status_and_diff(&workspace, request) });
        self.git_diff.status_task = Some(cx.spawn(async move |owner, cx| {
            let result = job.await;
            let _ = owner.update(cx, |this, cx| {
                if !this.git_diff.open || this.git_diff.status_generation != generation {
                    return;
                }
                this.git_diff.status_loading = false;
                this.git_diff.status_task = None;
                match result {
                    Ok(ParsedRefreshOutput {
                        status: GitStatusResult::Ready(snapshot),
                        prefetched,
                    }) => {
                        this.git_diff.status = GitDiffStatusState::Ready(Arc::new(snapshot));
                        this.reconcile_git_diff_selection_with_prefetch(prefetched, cx);
                    }
                    Ok(ParsedRefreshOutput {
                        status: GitStatusResult::NotAGitRepo,
                        ..
                    }) => {
                        this.git_diff.status = GitDiffStatusState::NotAGitRepo;
                        this.git_diff.selected_path = None;
                        this.git_diff.diff_refreshing = false;
                        this.git_diff.diff_task = None;
                        this.git_diff.diff = FileDiffViewState::Idle;
                    }
                    Ok(ParsedRefreshOutput {
                        status: GitStatusResult::GitUnavailable(message),
                        ..
                    }) => {
                        this.git_diff.status = GitDiffStatusState::Unavailable(message);
                        this.git_diff.selected_path = None;
                        this.git_diff.diff_refreshing = false;
                        this.git_diff.diff_task = None;
                        this.git_diff.diff = FileDiffViewState::Idle;
                    }
                    Err(error) => {
                        this.git_diff.status = GitDiffStatusState::Error(format!("{error:#}"));
                        this.git_diff.selected_path = None;
                        this.git_diff.diff_refreshing = false;
                        this.git_diff.diff_task = None;
                        this.git_diff.diff = FileDiffViewState::Idle;
                    }
                }
                if std::mem::take(&mut this.git_diff.pending_auto_refresh)
                    && this.git_diff.changes_active()
                {
                    this.refresh_git_diff(cx);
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
            self.load_selected_git_diff(false, cx);
        }
        cx.notify();
    }

    fn reconcile_git_diff_selection(&mut self, cx: &mut Context<Self>) {
        self.reconcile_git_diff_selection_with_prefetch(None, cx);
    }

    fn reconcile_git_diff_selection_with_prefetch(
        &mut self,
        prefetched: Option<ParsedPrefetchedDiff>,
        cx: &mut Context<Self>,
    ) {
        let visible = self.git_diff.visible_files();
        if visible.is_empty() {
            self.git_diff.selected_path = None;
            self.git_diff.diff_generation = self.git_diff.diff_generation.wrapping_add(1);
            self.git_diff.diff_refreshing = false;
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
        let target_scope = self.git_diff.scope;
        let status_generation = self.git_diff.status_generation;
        if self
            .git_diff
            .diff
            .is_fresh_for(target_path, target_scope, status_generation)
        {
            return;
        }
        if let Some(pre) = prefetched
            && pre.repo_path == target_path
            && pre.scope == target_scope
        {
            self.git_diff.diff_refreshing = false;
            self.git_diff.diff_task = None;
            self.apply_loaded_git_diff(pre.repo_path, pre.scope, status_generation, pre.result, cx);
            return;
        }
        let preserve_existing = self
            .git_diff
            .diff
            .is_showing_target(target_path, target_scope);
        self.load_selected_git_diff(preserve_existing, cx);
    }

    fn load_selected_git_diff(&mut self, preserve_existing: bool, cx: &mut Context<Self>) {
        let Some(snapshot) = self.git_diff.snapshot().cloned() else {
            self.git_diff.diff_refreshing = false;
            self.git_diff.diff = FileDiffViewState::Idle;
            return;
        };
        let Some(file) = self.git_diff.selected_file() else {
            self.git_diff.diff_refreshing = false;
            self.git_diff.diff = FileDiffViewState::Idle;
            return;
        };

        let scope = self.git_diff.scope;
        let status_generation = self.git_diff.status_generation;
        let repo_path = file.repo_path.clone();
        self.git_diff.diff_generation = self.git_diff.diff_generation.wrapping_add(1);
        let generation = self.git_diff.diff_generation;
        self.git_diff.diff_refreshing = preserve_existing;
        if !preserve_existing {
            self.git_diff.context_expanded = false;
            self.git_diff.diff = FileDiffViewState::Loading {
                path: repo_path.clone(),
            };
        }

        let job = cx
            .background_executor()
            .spawn(async move { load_parsed_file_diff(&snapshot, &file, scope) });

        self.git_diff.diff_task = Some(cx.spawn(async move |owner, cx| {
            let result = job.await;
            let _ = owner.update(cx, |this, cx| {
                if !this.git_diff.open || this.git_diff.diff_generation != generation {
                    return;
                }
                this.git_diff.diff_refreshing = false;
                this.git_diff.diff_task = None;
                this.apply_loaded_git_diff(repo_path, scope, status_generation, result, cx);
                cx.notify();
            });
        }));
    }

    fn apply_loaded_git_diff(
        &mut self,
        repo_path: String,
        scope: GitDiffScope,
        status_generation: u64,
        result: anyhow::Result<(ParsedFileDiff, Option<SvgDiffSources>, DiffContentDigest)>,
        cx: &mut Context<Self>,
    ) {
        if let Ok((_, _, ref digest)) = result
            && self
                .git_diff
                .diff
                .matches_content(&repo_path, scope, digest)
        {
            self.git_diff.diff.bump_status_generation(status_generation);
            return;
        }

        let prev_svg_mode = self.git_diff.diff.svg_mode_for_path(&repo_path);
        let build_svg = |sources: Option<SvgDiffSources>| {
            let mut svg = sources.and_then(SvgDiffState::new);
            if let (Some(svg), Some(mode)) = (&mut svg, prev_svg_mode)
                && (mode == SvgDiffViewMode::Code || svg.can_preview())
            {
                svg.mode = mode;
            }
            svg
        };

        self.git_diff.diff_generation = self.git_diff.diff_generation.wrapping_add(1);
        match result {
            Ok((
                ParsedFileDiff::Files {
                    files,
                    full_context,
                },
                svg_sources,
                content_digest,
            )) => {
                let additions: usize = files.iter().map(DiffFile::additions).sum();
                let deletions: usize = files.iter().map(DiffFile::deletions).sum();
                let mode = self.git_diff.mode;
                let existing_state = match &self.git_diff.diff {
                    FileDiffViewState::Loaded { path, state, .. } if path == &repo_path => {
                        Some(state.clone())
                    }
                    _ => None,
                };
                let (state, context_expanded) = if let Some(state) = existing_state {
                    let keep_expanded = self.git_diff.context_expanded && full_context;
                    let prev_top = {
                        let read = state.read(cx);
                        read.top_visible_line(DiffSide::Modified)
                            .or_else(|| read.top_visible_line(DiffSide::Original))
                            .filter(|pos| pos.line() > 1)
                    };
                    state.update(cx, |state, cx| {
                        state.set_mode(mode, cx);
                        state.set_files(files, cx);
                        if keep_expanded {
                            state.expand_unchanged(cx);
                        }
                        if let Some(pos) = prev_top
                            && state.has_line(&pos)
                        {
                            state.scroll_to_line(pos, cx);
                        }
                    });
                    (state, keep_expanded)
                } else {
                    let state = cx.new(|cx| {
                        DiffState::new(files, cx)
                            .with_mode(mode)
                            .with_context_lines(Some(COLLAPSED_CONTEXT_LINES))
                    });
                    (state, false)
                };
                self.git_diff.context_expanded = context_expanded;
                self.git_diff.diff = FileDiffViewState::Loaded {
                    path: repo_path,
                    scope,
                    status_generation,
                    content_digest,
                    state,
                    full_context,
                    additions,
                    deletions,
                    svg: build_svg(svg_sources),
                };
            }
            Ok((ParsedFileDiff::Empty(message), _, content_digest)) => {
                self.git_diff.context_expanded = false;
                self.git_diff.diff = FileDiffViewState::Empty {
                    path: repo_path,
                    scope,
                    status_generation,
                    content_digest,
                    message,
                };
            }
            Ok((ParsedFileDiff::Notice(message), svg_sources, content_digest)) => {
                self.git_diff.context_expanded = false;
                self.git_diff.diff = FileDiffViewState::Notice {
                    path: repo_path,
                    scope,
                    status_generation,
                    content_digest,
                    message,
                    svg: build_svg(svg_sources),
                };
            }
            Err(error) => {
                self.git_diff.context_expanded = false;
                self.git_diff.diff = FileDiffViewState::Error(format!("{error:#}"));
            }
        }
    }

    fn set_git_diff_svg_mode(&mut self, mode: SvgDiffViewMode, cx: &mut Context<Self>) {
        if let Some(svg) = self.git_diff.svg_diff_mut() {
            if mode == SvgDiffViewMode::Preview && !svg.can_preview() {
                return;
            }
            if svg.mode != mode {
                svg.mode = mode;
                cx.notify();
            }
        }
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

    pub(super) fn git_changes_label(&self) -> String {
        let changes_count = self
            .git_diff
            .snapshot()
            .map(|s| s.count_for(GitDiffScope::All))
            .or_else(|| {
                self.git_graph
                    .snapshot()
                    .and_then(|s| s.uncommitted.map(|u| u.total_count))
            });
        match changes_count {
            Some(n) if n > 0 => format!("Changes {n}"),
            _ => "Changes".to_owned(),
        }
    }

    pub(super) fn git_mode_switcher(
        &self,
        id_prefix: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let tab = self.git_diff.tab;
        div()
            .id(format!("{id_prefix}-mode-switch"))
            .test_support()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(style::RADIUS_M))
            .bg(t.surfaces.canvas)
            .border_1()
            .border_color(tone.hairline)
            .child(
                Button::new(format!("{id_prefix}-tab-changes"))
                    .ghost()
                    .xsmall()
                    .flex_1()
                    .min_w_0()
                    .icon(Icon::new(Lucide::FileDiff).size(px(12.)))
                    .label(self.git_changes_label())
                    .selected(tab == GitWorkspaceTab::Changes)
                    .when(tab == GitWorkspaceTab::Changes, |b| {
                        b.bg(tone.list_selected)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.switch_git_tab(GitWorkspaceTab::Changes, window, cx);
                    })),
            )
            .child(
                Button::new(format!("{id_prefix}-tab-graph"))
                    .ghost()
                    .xsmall()
                    .flex_1()
                    .min_w_0()
                    .icon(Icon::new(Lucide::GitGraph).size(px(12.)))
                    .label("Graph")
                    .selected(tab == GitWorkspaceTab::Graph)
                    .when(tab == GitWorkspaceTab::Graph, |b| b.bg(tone.list_selected))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.switch_git_tab(GitWorkspaceTab::Graph, window, cx);
                    })),
            )
            .into_any_element()
    }

    pub(super) fn git_diff_sidebar(
        &mut self,
        sidebar_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.git_diff.tab == GitWorkspaceTab::Graph {
            return self.git_graph_sidebar(sidebar_width, cx);
        }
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
                        style::refresh_icon_button(
                            "git-diff-refresh",
                            self.git_diff.is_refresh_spinning(),
                            "Refresh Git status and diff",
                            "Refreshing Git status and diff…",
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trigger_manual_git_diff_refresh(cx);
                        })),
                    ),
            )
            .child(self.git_mode_switcher("git-sidebar", cx))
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

                    let stats_el = line_stats_view(stats, cx);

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
                                                        const PARENT_PATH_CHARS: usize = 26;
                                                        style::meta()
                                                            .w_full()
                                                            .truncate()
                                                            .text_color(t.text.muted)
                                                            .child(middle_path(
                                                                parent,
                                                                PARENT_PATH_CHARS,
                                                            ))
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
                                    style::CONTROL_FOCUS_OUTSET,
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
            .child(header)
            .child(scope_bar)
            .child(filter_box)
            .child(listing)
            .children(footer)
            .child(self.sidebar_resize_handle(sidebar_width, cx))
            .into_any_element()
    }

    pub(super) fn git_diff_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.git_diff.tab == GitWorkspaceTab::Graph {
            return self.git_graph_workspace(window, cx);
        }
        self.sync_svg_diff_scale(DiffSplitTarget::Changes, window, cx);
        let t = palette(cx);
        let tone = tones(cx);
        let scope = self.git_diff.scope;
        let selected_file = self.git_diff.selected_file();
        let svg_info = self
            .git_diff
            .svg_diff()
            .map(|svg| (svg.mode, svg.can_preview(), svg.auto_fell_back));
        let svg_preview_active = matches!(svg_info, Some((SvgDiffViewMode::Preview, _, _)));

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

            let svg_toggle = svg_info.map(|(svg_mode, can_preview, _)| {
                render_svg_diff_mode_toggle(
                    "git-diff-svg-preview",
                    "git-diff-svg-code",
                    svg_mode,
                    can_preview,
                    cx.listener(|this, _, _, cx| {
                        this.set_git_diff_svg_mode(SvgDiffViewMode::Preview, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.set_git_diff_svg_mode(SvgDiffViewMode::Code, cx);
                    }),
                    cx,
                )
            });

            let controls = (!svg_preview_active).then(|| {
                render_diff_controls(
                    DiffControlIds {
                        prev: "git-diff-prev-change",
                        next: "git-diff-next-change",
                        context: "git-diff-toggle-context",
                        wrap: "git-diff-toggle-wrap",
                        split: "git-diff-mode-split",
                        unified: "git-diff-mode-unified",
                    },
                    has_loaded_diff,
                    can_toggle_context,
                    self.git_diff.context_expanded,
                    self.git_diff.soft_wrap,
                    self.git_diff.mode,
                    cx.listener(|this, _, _, cx| this.step_git_diff_change(false, cx)),
                    cx.listener(|this, _, _, cx| this.step_git_diff_change(true, cx)),
                    cx.listener(|this, _, _, cx| this.toggle_git_diff_context(cx)),
                    cx.listener(|this, _, _, cx| {
                        this.git_diff.soft_wrap = !this.git_diff.soft_wrap;
                        cx.notify();
                    }),
                    cx.listener(|this, _, _, cx| this.set_git_diff_mode(DiffMode::Split, cx)),
                    cx.listener(|this, _, _, cx| this.set_git_diff_mode(DiffMode::Unified, cx)),
                    cx,
                )
            });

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
                .when(!svg_preview_active && fallback_context, |row| {
                    row.child(style::tag("3-line context", t.text.muted, cx))
                })
                .children(svg_toggle)
                .children(controls)
        });

        let (_, surface_width) = self.diff_surface_horizontal_bounds(
            DiffSplitTarget::Changes,
            f32::from(window.viewport_size().width),
        );
        let fallback_banner = svg_info
            .is_some_and(|(mode, _, fell_back)| mode == SvgDiffViewMode::Code && fell_back)
            .then(|| svg_fallback_banner("git-diff-svg-fallback", cx));

        let body: AnyElement = match &self.git_diff.status {
            GitDiffStatusState::Idle | GitDiffStatusState::Loading => {
                centered_state("git-diff-empty", "Loading Git status…", None, None, cx)
            }
            GitDiffStatusState::NotAGitRepo => centered_state(
                "git-diff-empty",
                "Not a Git repository",
                Some("Open a Git workspace to review changed files side by side."),
                None,
                cx,
            ),
            GitDiffStatusState::Unavailable(msg) => centered_state(
                "git-diff-empty",
                "Git unavailable",
                Some(msg.as_str()),
                None,
                cx,
            ),
            GitDiffStatusState::Error(err) => centered_state(
                "git-diff-empty",
                "Couldn't load Git status",
                Some(err.as_str()),
                Some(
                    ActionButton::new("git-diff-retry-status", ButtonRole::Secondary)
                        .size(ButtonSize::Action)
                        .label("Retry")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trigger_manual_git_diff_refresh(cx);
                        })),
                ),
                cx,
            ),
            GitDiffStatusState::Ready(_) => match &self.git_diff.diff {
                FileDiffViewState::Loaded { svg: Some(svg), .. }
                    if svg.mode == SvgDiffViewMode::Preview =>
                {
                    render_svg_diff_surface(
                        "git-diff-svg-surface",
                        svg,
                        surface_width,
                        cx.listener(|this, _, _, cx| {
                            this.set_git_diff_svg_mode(SvgDiffViewMode::Code, cx);
                        }),
                        cx,
                    )
                }
                FileDiffViewState::Loaded {
                    state,
                    full_context,
                    ..
                } => self.render_diff_surface(
                    "git-diff-surface",
                    "git-diff-split-resize",
                    DiffSplitTarget::Changes,
                    state,
                    *full_context,
                    self.git_diff.soft_wrap,
                    window,
                    cx,
                ),
                FileDiffViewState::Loading { path } => centered_state(
                    "git-diff-empty",
                    "Loading diff…",
                    Some(path.as_str()),
                    None,
                    cx,
                ),
                FileDiffViewState::Empty { message, .. } => centered_state(
                    "git-diff-empty",
                    "No changes to show",
                    Some(message.as_str()),
                    None,
                    cx,
                ),
                FileDiffViewState::Notice { svg: Some(svg), .. }
                    if svg.mode == SvgDiffViewMode::Preview =>
                {
                    render_svg_diff_surface(
                        "git-diff-svg-surface",
                        svg,
                        surface_width,
                        cx.listener(|this, _, _, cx| {
                            this.set_git_diff_svg_mode(SvgDiffViewMode::Code, cx);
                        }),
                        cx,
                    )
                }
                FileDiffViewState::Notice { message, .. } => centered_state(
                    "git-diff-empty",
                    "Diff unavailable",
                    Some(message.as_str()),
                    None,
                    cx,
                ),
                FileDiffViewState::Error(err) => centered_state(
                    "git-diff-empty",
                    "Couldn't load file diff",
                    Some(err.as_str()),
                    Some(
                        ActionButton::new("git-diff-retry-file", ButtonRole::Secondary)
                            .size(ButtonSize::Action)
                            .label("Retry")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_selected_git_diff(false, cx);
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
                    centered_state(
                        "git-diff-empty",
                        "No changed files",
                        Some(subtitle),
                        None,
                        cx,
                    )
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
            .children(fallback_banner)
            .child(body)
            .into_any_element()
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
