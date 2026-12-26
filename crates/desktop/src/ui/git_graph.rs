//! Native GPUI Git Graph view: multi-lane DAG commit history canvas, refs sidebar,
//! search/branch filtering, resizable commit detail pane, two-commit comparison,
//! and integrated Split/Unified commit file diff viewer.
use super::{
    button::{ActionButton, ButtonRole, ButtonSize},
    git_diff::GitWorkspaceTab,
    git_diff_surface::{
        COLLAPSED_CONTEXT_LINES, DiffControlIds, DiffSplitState, DiffSplitTarget, ParsedFileDiff,
        SvgDiffState, SvgDiffViewMode, WIDTH_CHANGE_EPSILON, centered_state, format_unix_utc,
        line_stats_view, parse_loaded_file_diff, relative_unix_time, render_diff_controls,
        render_svg_diff_mode_toggle, render_svg_diff_surface, split_display_path, status_color,
        svg_fallback_banner,
    },
    sidebar::{middle_path, workspace_name},
    style::{self, TreeIndent},
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::actions::Shortcut;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::{FocusTrapElement as _, GlobalState, InteractiveElementExt as _};
use gpui_kit::component::{
    Disableable, Icon, IndexPath, Selectable, Sizable,
    button::{Button, ButtonVariants},
    combobox::{Combobox, ComboboxEvent, ComboboxState},
    diff::{DiffFile, DiffMode, DiffState},
    input::{InputEvent, Textarea, TextareaState},
    resizable::{HandleEdge, resize_handle},
    select::{SearchableVec, SelectItem},
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};
use zevria_presentation::{
    file_view::is_svg_path,
    git_diff::{FileLineStats, GitDiffScope, SvgDiffSources},
    git_graph::{
        CommitFileTree, CommitFileTreeRowKind, DEFAULT_GRAPH_LIMIT, GRAPH_PAGE_STEP,
        GitCommitDetail, GitCommitFile, GitCompareDetail, GitGraphQuery, GitGraphRefFilter,
        GitGraphResult, GitGraphRow, GitGraphRowKind, GitGraphSnapshot, GitRef, GitRefKind,
        GraphEdgeKind, GraphNodeKind, GraphRowLayout, MAX_GRAPH_LIMIT, UncommittedSummary,
    },
};

const ROW_HEIGHT: f32 = 30.;
const LANE_WIDTH: f32 = 16.;
const GRAPH_PAD_X: f32 = 12.;
const MAX_VISIBLE_LANES: usize = 14;

/// One viewport for every virtual row. Only the graph pans; commit text and
/// metadata stay aligned with their headers regardless of the number of lanes.
#[derive(Clone, Copy)]
struct GraphColumns {
    width: f32,
    max_offset: f32,
    offset: f32,
    filtered: bool,
    show_author: bool,
    show_date: bool,
    show_sha: bool,
    badge_budget: f32,
}

impl GraphColumns {
    const ROW_INSET: f32 = 8.;
    const GAP: f32 = 8.;
    const AUTHOR_WIDTH: f32 = 120.;
    const DATE_WIDTH: f32 = 92.;
    const SHA_WIDTH: f32 = 64.;

    fn row() -> Div {
        div()
            .px(px(Self::ROW_INSET))
            .flex()
            .items_center()
            .gap(px(Self::GAP))
    }

    fn new(available: f32, lanes: usize, filtered: bool, offset: f32) -> Self {
        const FILTERED_WIDTH: f32 = 28.;
        const MIN_LANE_VIEWPORT: f32 = 110.;
        const SUBJECT_RESERVE: f32 = 290.;
        const DATE_MIN_ROOM: f32 = 380.;
        const SHA_MIN_ROOM: f32 = 480.;
        const AUTHOR_MIN_ROOM: f32 = 620.;
        const BADGE_BUDGET_RATIO: f32 = 0.54;
        let lane_width = |count: usize| count as f32 * LANE_WIDTH + GRAPH_PAD_X * 2.;
        let full_width = if filtered {
            FILTERED_WIDTH
        } else {
            lane_width(lanes.max(1))
        };
        // Even with the sidebar forced open, leave room for a badge and subject.
        let width = full_width
            .min(lane_width(MAX_VISIBLE_LANES))
            .min((available - SUBJECT_RESERVE).max(MIN_LANE_VIEWPORT));
        let max_offset = full_width - width;
        let remaining = available - width - (2. * Self::ROW_INSET + Self::GAP);
        let show_date = remaining >= DATE_MIN_ROOM;
        let show_sha = remaining >= SHA_MIN_ROOM;
        let show_author = remaining >= AUTHOR_MIN_ROOM;
        let slot = |shown: bool, width| if shown { width + Self::GAP } else { 0. };
        let commit_width = remaining
            - slot(show_date, Self::DATE_WIDTH)
            - slot(show_sha, Self::SHA_WIDTH)
            - slot(show_author, Self::AUTHOR_WIDTH);
        Self {
            width,
            max_offset,
            offset: offset.min(max_offset),
            filtered,
            show_author,
            show_date,
            show_sha,
            badge_budget: commit_width * BADGE_BUDGET_RATIO,
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn metadata_fits_after_lanes_insets_and_gap() {
    for (remaining, date, sha, author, reserved) in [
        (379., false, false, false, 0.),
        (380., true, false, false, 100.),
        (479., true, false, false, 100.),
        (480., true, true, false, 172.),
        (619., true, true, false, 172.),
        (620., true, true, true, 300.),
    ] {
        // One lane occupies 40 px; a filtered graph uses a fixed 28 px.
        for (filtered, graph) in [(false, 40.), (true, 28.)] {
            let columns = GraphColumns::new(remaining + graph + 24., 1, filtered, 0.);
            assert_eq!(columns.width, graph);
            assert_eq!(
                (columns.show_date, columns.show_sha, columns.show_author),
                (date, sha, author)
            );
            assert_eq!(columns.badge_budget, (remaining - reserved) * 0.54);
        }
    }
}

const DETAIL_SIDE_BY_SIDE_WIDTH: f32 = 640.;
const DETAIL_HEIGHT_CHANGE: f32 = 0.5;
const DETAIL_DEFAULT_HEIGHT: f32 = 250.;
const DETAIL_MIN_HEIGHT: f32 = 150.;
const DETAIL_MAX_HEIGHT: f32 = 520.;
const DETAIL_SPLIT_COMMIT_DEFAULT: f32 = 0.45;
const DETAIL_SPLIT_COMPARE_DEFAULT: f32 = 0.38;
const DETAIL_META_MIN_WIDTH: f32 = 220.;
const DETAIL_FILES_MIN_WIDTH: f32 = 220.;

fn clamp_detail_width(available: f32, desired: f32) -> f32 {
    let max = (available - DETAIL_FILES_MIN_WIDTH).max(DETAIL_META_MIN_WIDTH);
    desired.clamp(DETAIL_META_MIN_WIDTH, max)
}

const DIFF_FILE_RAIL_DEFAULT_WIDTH: f32 = 224.;
const DIFF_FILE_RAIL_MIN_WIDTH: f32 = 160.;
const DIFF_FILE_RAIL_MAX_WIDTH: f32 = 520.;
const DIFF_SURFACE_MIN_WIDTH: f32 = 360.;
const DIFF_FILE_RAIL_MIN_AVAIL_WIDTH: f32 = 760.;
const DETAIL_PARENT_PATH_CHARS: usize = 32;
const DETAIL_TREE_INDENT: TreeIndent = TreeIndent { step: 16. };

#[derive(Clone, Copy, PartialEq, Eq)]
enum GraphCopyTarget {
    Sha,
    Message,
}

#[derive(Clone)]
struct GraphDetailResize;

impl Render for GraphDetailResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Clone)]
struct GraphDetailSplitResize;

impl Render for GraphDetailSplitResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Clone)]
struct GraphDiffFileRailResize;

impl Render for GraphDiffFileRailResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CommitFilesViewMode {
    #[default]
    Tree,
    List,
}

#[derive(Clone)]
struct GraphScopeItem {
    filter: GitGraphRefFilter,
    name: SharedString,
    icon: Lucide,
    current: bool,
}

impl SelectItem for GraphScopeItem {
    type Value = GitGraphRefFilter;

    fn value(&self) -> &Self::Value {
        &self.filter
    }

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = palette(cx);
        div()
            .flex()
            .min_w_0()
            .gap(px(6.))
            .items_center()
            .child(
                Icon::new(self.icon)
                    .size(px(13.))
                    .text_color(t.text.muted)
                    .flex_shrink_0(),
            )
            .child(div().min_w_0().truncate().child(self.name.clone()))
            .when(self.current, |row| {
                row.child(style::active_dot(px(8.), t.workflow.build))
            })
    }
}

type GraphScopes = SearchableVec<GraphScopeItem>;

fn graph_scope_items(snapshot: Option<&GitGraphSnapshot>) -> GraphScopes {
    let mut items = vec![
        GraphScopeItem {
            filter: GitGraphRefFilter::All,
            name: "All branches".into(),
            icon: Lucide::GitGraph,
            current: false,
        },
        GraphScopeItem {
            filter: GitGraphRefFilter::Head,
            name: "Current (HEAD)".into(),
            icon: Lucide::GitCommitHorizontal,
            current: false,
        },
    ];
    if let Some(snapshot) = snapshot {
        for (refs, icon) in [
            (&snapshot.local_branches, Lucide::GitBranch),
            (&snapshot.remote_branches, Lucide::Cloud),
            (&snapshot.tags, Lucide::Tag),
        ] {
            items.extend(refs.iter().map(|r| GraphScopeItem {
                filter: GitGraphRefFilter::Ref(r.full_name.clone()),
                name: r.name.clone().into(),
                icon,
                current: r.is_current,
            }));
        }
    }
    SearchableVec::new(items)
}

/// The Kit appends the toggled item. Modes are exclusive; a branch replaces
/// any previous mode, then subsequent branch checks accumulate.
fn graph_picker_filter(values: &[GitGraphRefFilter]) -> GitGraphRefFilter {
    match values.last() {
        Some(GitGraphRefFilter::Ref(name)) if !name.starts_with("refs/tags/") => {
            GitGraphRefFilter::from_branches(values.iter().filter_map(|item| match item {
                GitGraphRefFilter::Ref(name) if !name.starts_with("refs/tags/") => {
                    Some(name.clone())
                }
                _ => None,
            }))
        }
        other => other.cloned().unwrap_or_default(),
    }
}

enum GitGraphLoadState {
    Idle,
    Loading,
    Ready(Arc<GitGraphSnapshot>),
    NotAGitRepo,
    Unavailable(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SelectedGraphRow {
    Uncommitted,
    Commit(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CompareState {
    Inactive,
    PickingTarget {
        base_oid: String,
        base_short: String,
    },
    Comparing {
        base_oid: String,
        target_oid: String,
    },
}

enum CommitDetailState {
    Idle,
    Loading,
    Commit(Arc<GitCommitDetail>),
    Compare(Arc<GitCompareDetail>),
    Error(String),
}

enum CommitFileDiffLoad {
    Loading {
        _task: Task<()>,
    },
    Loaded {
        state: Entity<DiffState>,
        full_context: bool,
        additions: usize,
        deletions: usize,
        svg: Option<SvgDiffState>,
    },
    Empty(String),
    Notice {
        message: String,
        svg: Option<SvgDiffState>,
    },
    Error(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GraphDiffNavigation {
    Branches,
    Files,
}

pub(super) struct GraphFileDiffLayout {
    workspace_width: f32,
    file_count: usize,
    rail_width: f32,
}

impl GraphFileDiffLayout {
    fn has_files_button(&self) -> bool {
        self.file_count > 1
    }

    fn files_float(&self) -> bool {
        self.has_files_button() && self.workspace_width < DIFF_FILE_RAIL_MIN_AVAIL_WIDTH
    }

    fn clamp_rail_width(&self, desired: f32) -> f32 {
        let max = (self.workspace_width - DIFF_SURFACE_MIN_WIDTH)
            .clamp(DIFF_FILE_RAIL_MIN_WIDTH, DIFF_FILE_RAIL_MAX_WIDTH);
        desired.clamp(DIFF_FILE_RAIL_MIN_WIDTH, max)
    }

    pub(super) fn code_bounds(&self) -> (Pixels, f32) {
        (px(self.rail_width), self.workspace_width - self.rail_width)
    }
}

struct CommitFileDiffOverlay {
    selected_path: String,
    file_list_scroll: ScrollHandle,
    file_rail_collapsed: bool,
    navigation: Option<GraphDiffNavigation>,
    mode: DiffMode,
    soft_wrap: bool,
    context_expanded: bool,
    diff: CommitFileDiffLoad,
}

pub(super) struct GitGraphView {
    workspace: Option<PathBuf>,
    query: GitGraphQuery,
    pending_ref_arg: Option<String>,
    state: GitGraphLoadState,
    graph_generation: u64,
    graph_loading: bool,
    graph_task: Option<Task<()>>,
    pending_auto_refresh: bool,
    refresh_feedback: style::RefreshFeedback,
    scope_picker: Entity<ComboboxState<GraphScopes>>,
    _scope_sub: Subscription,
    search_input: Entity<TextareaState>,
    _search_sub: Subscription,
    search_query: String,
    filter_matches_only: bool,
    search_matches: Vec<usize>,
    active_match: usize,
    selected: Option<SelectedGraphRow>,
    compare: CompareState,
    detail_open: bool,
    detail_height: f32,
    detail_drag_grab: Pixels,
    detail_split_ratio: Option<f32>,
    detail_split_drag_grab: Pixels,
    diff_file_rail_width: f32,
    diff_file_rail_drag_grab: Pixels,
    pub(super) diff_split: DiffSplitState,
    files_view_mode: CommitFilesViewMode,
    collapsed_dirs: HashSet<String>,
    detail: CommitDetailState,
    detail_generation: u64,
    detail_task: Option<Task<()>>,
    detail_msg_scroll: ScrollHandle,
    detail_files_scroll: ScrollHandle,
    refs_scroll: ScrollHandle,
    file_diff: Option<CommitFileDiffOverlay>,
    file_diff_generation: u64,
    copy_feedback: style::CopyFeedback<GraphCopyTarget>,
    pub(super) list_focus: FocusHandle,
    pub(super) file_diff_focus: FocusHandle,
    diff_navigation_focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
    lane_offset: f32,
    show_local_group: bool,
    show_remote_group: bool,
    show_tags_group: bool,
}

impl GitGraphView {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DesktopWindow>) -> Self {
        let scope_picker = cx.new(|cx| {
            ComboboxState::new(
                graph_scope_items(None),
                vec![IndexPath::default()],
                window,
                cx,
            )
            .multiple(true)
            .searchable(true)
        });
        let scope_sub = cx.subscribe_in(
            &scope_picker,
            window,
            |this, _, event: &ComboboxEvent<GraphScopes>, window, cx| {
                if let ComboboxEvent::Change(values) = event {
                    this.set_git_graph_ref_filter(graph_picker_filter(values), window, cx);
                }
            },
        );
        let search_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Search commits, SHA, author…")
                .submit_on_enter(true)
        });
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, input, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    let next = input.read(cx).value().to_string();
                    if this.git_graph.search_query != next {
                        this.git_graph.search_query = next;
                        this.recompute_graph_search_matches(true, cx);
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { shift, .. } => {
                    this.step_git_graph_match(!shift, cx);
                }
                _ => {}
            },
        );
        Self {
            workspace: None,
            query: GitGraphQuery::default(),
            pending_ref_arg: None,
            state: GitGraphLoadState::Idle,
            graph_generation: 0,
            graph_loading: false,
            graph_task: None,
            pending_auto_refresh: false,
            refresh_feedback: style::RefreshFeedback::default(),
            scope_picker,
            _scope_sub: scope_sub,
            search_input,
            _search_sub: search_sub,
            search_query: String::new(),
            filter_matches_only: false,
            search_matches: Vec::new(),
            active_match: 0,
            selected: None,
            compare: CompareState::Inactive,
            detail_open: true,
            detail_height: DETAIL_DEFAULT_HEIGHT,
            detail_drag_grab: px(0.),
            detail_split_ratio: None,
            detail_split_drag_grab: px(0.),
            diff_file_rail_width: DIFF_FILE_RAIL_DEFAULT_WIDTH,
            diff_file_rail_drag_grab: px(0.),
            diff_split: DiffSplitState::default(),
            files_view_mode: CommitFilesViewMode::Tree,
            collapsed_dirs: HashSet::new(),
            detail: CommitDetailState::Idle,
            detail_generation: 0,
            detail_task: None,
            detail_msg_scroll: ScrollHandle::new(),
            detail_files_scroll: ScrollHandle::new(),
            refs_scroll: ScrollHandle::new(),
            file_diff: None,
            file_diff_generation: 0,
            copy_feedback: style::CopyFeedback::default(),
            list_focus: cx.focus_handle(),
            file_diff_focus: cx.focus_handle(),
            diff_navigation_focus: cx.focus_handle(),
            list_scroll: UniformListScrollHandle::new(),
            lane_offset: 0.,
            show_local_group: true,
            show_remote_group: false,
            show_tags_group: false,
        }
    }

    pub(super) fn snapshot(&self) -> Option<&Arc<GitGraphSnapshot>> {
        match &self.state {
            GitGraphLoadState::Ready(snap) => Some(snap),
            _ => None,
        }
    }

    pub(super) fn is_refresh_spinning(&self) -> bool {
        self.refresh_feedback.is_active() || self.graph_loading
    }

    /// Don't replace the delegate or clear the user's live picker search when
    /// a background log refresh has only changed the displayed commits.
    fn sync_scope_picker(&self, replace_items: bool, window: &mut Window, cx: &mut App) {
        let filter = &self.query.ref_filter;
        let selected = self.scope_picker.read(cx).selection();
        let synced = match filter {
            GitGraphRefFilter::Branches(names) => selected.len() == names.len() && selected.iter().all(|(_, item)| {
                matches!(&item.filter, GitGraphRefFilter::Ref(name) if names.contains(name))
            }),
            _ => selected.len() == 1 && selected[0].1.filter == *filter,
        };
        if synced && !replace_items {
            return;
        }
        let values = match filter {
            GitGraphRefFilter::Branches(names) => {
                names.iter().cloned().map(GitGraphRefFilter::Ref).collect()
            }
            _ => vec![filter.clone()],
        };
        self.scope_picker.update(cx, |picker, cx| {
            if replace_items {
                picker.set_items(
                    graph_scope_items(self.snapshot().map(Arc::as_ref)),
                    window,
                    cx,
                );
            }
            picker.set_selected_values(&values, window, cx);
        });
    }

    /// Indices into `snapshot.rows` currently displayed in the graph list.
    pub(super) fn visible_row_indices(&self) -> Vec<usize> {
        let Some(snapshot) = self.snapshot() else {
            return Vec::new();
        };
        if !self.filter_matches_only || self.search_query.trim().is_empty() {
            (0..snapshot.rows.len()).collect()
        } else {
            self.search_matches.clone()
        }
    }

    pub(super) fn selected_commit_oid(&self) -> Option<&str> {
        match &self.selected {
            Some(SelectedGraphRow::Commit(oid)) => Some(oid.as_str()),
            _ => None,
        }
    }

    fn current_detail_files(&self) -> &[GitCommitFile] {
        match &self.detail {
            CommitDetailState::Commit(detail) => &detail.files,
            CommitDetailState::Compare(detail) => &detail.files,
            _ => &[],
        }
    }

    pub(super) fn detail_meta_width(&self, avail_width: f32, default_ratio: f32) -> f32 {
        let ratio = self.detail_split_ratio.unwrap_or(default_ratio);
        clamp_detail_width(avail_width, avail_width * ratio)
    }

    // A Graph file diff owns the full Git workspace width. Only a docked file
    // list consumes any of it; neither temporary panel changes the code bounds.
    pub(super) fn file_diff_layout(&self, workspace_width: f32) -> GraphFileDiffLayout {
        let mut layout = GraphFileDiffLayout {
            workspace_width,
            file_count: self.current_detail_files().len(),
            rail_width: 0.,
        };
        if layout.has_files_button()
            && !layout.files_float()
            && self
                .file_diff
                .as_ref()
                .is_some_and(|o| !o.file_rail_collapsed)
        {
            layout.rail_width = layout.clamp_rail_width(self.diff_file_rail_width);
        }
        layout
    }

    fn diff_navigation(&self) -> Option<GraphDiffNavigation> {
        self.file_diff.as_ref().and_then(|o| o.navigation)
    }

    pub(super) fn diff_branches_open(&self) -> bool {
        self.diff_navigation() == Some(GraphDiffNavigation::Branches)
    }

    pub(super) fn diff_navigation_open(&self) -> bool {
        self.diff_navigation().is_some()
    }

    pub(super) fn clear_diff_navigation(&mut self) -> bool {
        self.file_diff
            .as_mut()
            .is_some_and(|o| o.navigation.take().is_some())
    }

    #[cfg(test)]
    pub(super) fn detail_split_ratio(&self) -> Option<f32> {
        self.detail_split_ratio
    }

    #[cfg(test)]
    pub(super) fn diff_split_ratio(&self) -> Option<f32> {
        self.diff_split.stored_ratio()
    }

    #[cfg(test)]
    pub(super) fn files_view_mode(&self) -> CommitFilesViewMode {
        self.files_view_mode
    }

    #[cfg(test)]
    pub(super) fn is_folder_collapsed(&self, key: &str) -> bool {
        self.collapsed_dirs.contains(key)
    }

    #[cfg(test)]
    pub(super) fn selected_row(&self) -> Option<&SelectedGraphRow> {
        self.selected.as_ref()
    }

    #[cfg(test)]
    pub(super) fn compare_state(&self) -> &CompareState {
        &self.compare
    }

    pub(super) fn file_diff_open(&self) -> bool {
        self.file_diff.is_some()
    }

    fn reset_detail(&mut self, state: CommitDetailState) -> u64 {
        // File diffs are scoped to the loaded commit or ordered comparison.
        // Drop the patch (and its pending task) before replacing that context.
        self.file_diff = None;
        self.detail_task = None;
        self.detail_generation = self.detail_generation.wrapping_add(1);
        self.detail = state;
        self.detail_generation
    }

    pub(super) fn file_diff_generation(&self) -> u64 {
        self.file_diff_generation
    }

    pub(super) fn svg_diff(&self) -> Option<&SvgDiffState> {
        match self.file_diff.as_ref().map(|o| &o.diff) {
            Some(
                CommitFileDiffLoad::Loaded { svg, .. } | CommitFileDiffLoad::Notice { svg, .. },
            ) => svg.as_ref(),
            _ => None,
        }
    }

    pub(super) fn svg_diff_mut(&mut self) -> Option<&mut SvgDiffState> {
        match self.file_diff.as_mut().map(|o| &mut o.diff) {
            Some(
                CommitFileDiffLoad::Loaded { svg, .. } | CommitFileDiffLoad::Notice { svg, .. },
            ) => svg.as_mut(),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn svg_diff_mode(&self) -> Option<SvgDiffViewMode> {
        self.svg_diff().map(|svg| svg.mode)
    }

    #[cfg(test)]
    pub(super) fn file_diff_mode(&self) -> Option<DiffMode> {
        self.file_diff.as_ref().map(|overlay| overlay.mode)
    }

    #[cfg(test)]
    pub(super) fn file_diff_state(&self) -> Option<Entity<DiffState>> {
        match self.file_diff.as_ref().map(|o| &o.diff) {
            Some(CommitFileDiffLoad::Loaded { state, .. }) => Some(state.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn search_match_count(&self) -> usize {
        self.search_matches.len()
    }

    #[cfg(test)]
    pub(super) fn scope_picker_id(&self) -> ElementId {
        ("multi-combo-box", self.scope_picker.entity_id()).into()
    }

    #[cfg(test)]
    pub(super) fn ref_filter(&self) -> &GitGraphRefFilter {
        &self.query.ref_filter
    }

    #[cfg(test)]
    pub(super) fn detail_files_len(&self) -> usize {
        self.current_detail_files().len()
    }
}

fn row_matches_query(row: &GitGraphRow, query_lower: &str) -> bool {
    match &row.kind {
        GitGraphRowKind::Uncommitted(_) => "uncommitted changes".contains(query_lower),
        GitGraphRowKind::Commit(commit) => {
            commit.subject.to_ascii_lowercase().contains(query_lower)
                || commit.short_oid.to_ascii_lowercase().contains(query_lower)
                || commit.oid.to_ascii_lowercase().contains(query_lower)
                || commit
                    .author_name
                    .to_ascii_lowercase()
                    .contains(query_lower)
                || commit
                    .author_email
                    .to_ascii_lowercase()
                    .contains(query_lower)
                || commit
                    .refs
                    .iter()
                    .any(|r| r.name.to_ascii_lowercase().contains(query_lower))
        }
    }
}

impl DesktopWindow {
    pub(super) fn git_graph_title_meta(&self) -> Option<(String, String)> {
        let snapshot = self.git_graph.snapshot()?;
        let summary = match &self.git_graph.compare {
            CompareState::Comparing {
                base_oid,
                target_oid,
            } => format!(
                "Compare {}..{}",
                &base_oid[..base_oid.len().min(7)],
                &target_oid[..target_oid.len().min(7)]
            ),
            _ => {
                let count = snapshot.commit_count();
                if snapshot.has_more {
                    format!("{count}+ commits")
                } else if count == 1 {
                    "1 commit".into()
                } else {
                    format!("{count} commits")
                }
            }
        };
        Some((snapshot.branch.clone(), summary))
    }

    pub(super) fn open_git_graph_state(
        &mut self,
        ref_arg: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.controller.read(cx).workspace().map(PathBuf::from);
        if self.git_graph.workspace != workspace {
            self.reset_git_graph_for_workspace(workspace, window, cx);
        }
        if let Some(arg) = ref_arg {
            // An explicit /graph <ref> opens history, not the file left open
            // before the requested ref was resolved.
            self.close_git_graph_file_diff(window, cx);
            self.git_graph.pending_ref_arg = Some(arg);
        }
        self.refresh_git_graph(window, cx);
    }

    pub(super) fn cancel_git_graph_tasks(&mut self) {
        self.git_graph.graph_generation = self.git_graph.graph_generation.wrapping_add(1);
        self.git_graph.graph_loading = false;
        self.git_graph.graph_task = None;
        self.git_graph.pending_auto_refresh = false;
        self.git_graph.refresh_feedback.clear();
        self.git_graph.detail_generation = self.git_graph.detail_generation.wrapping_add(1);
        self.git_graph.detail_task = None;
        // A loaded patch can be restored in the same context. A canceled
        // load cannot: dropping its overlay leaves the file list usable on return.
        if self
            .git_graph
            .file_diff
            .as_ref()
            .is_some_and(|o| matches!(o.diff, CommitFileDiffLoad::Loading { .. }))
        {
            self.git_graph.file_diff = None;
        }
    }

    pub(super) fn sync_git_graph_workspace(
        &mut self,
        workspace: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git_graph.workspace != workspace {
            if self.git_graph_file_diff_active() {
                self.close_git_graph_file_diff(window, cx);
            }
            self.reset_git_graph_for_workspace(workspace, window, cx);
            self.clear_git_graph_search(window, cx);
            if self.git_diff.open && self.git_diff.tab == GitWorkspaceTab::Graph {
                self.refresh_git_graph(window, cx);
            }
        }
    }

    fn reset_git_graph_for_workspace(
        &mut self,
        workspace: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_git_graph_tasks();
        self.git_graph.workspace = workspace;
        self.git_graph.query = GitGraphQuery::default();
        self.git_graph.pending_ref_arg = None;
        self.git_graph.state = GitGraphLoadState::Idle;
        self.git_graph.sync_scope_picker(true, window, cx);
        self.git_graph.list_scroll = UniformListScrollHandle::new();
        self.git_graph.lane_offset = 0.;
        self.git_graph.selected = None;
        self.git_graph.compare = CompareState::Inactive;
        self.git_graph.detail = CommitDetailState::Idle;
        self.git_graph.collapsed_dirs.clear();
        self.git_graph.file_diff = None;
        self.git_graph.search_matches.clear();
        self.git_graph.active_match = 0;
        self.git_graph.copy_feedback.clear();
    }

    /// Escape dismisses temporary navigation before leaving a file diff,
    /// then clears search, exits compare, or closes the Git workspace.
    pub(super) fn cancel_git_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.git_graph.file_diff_open() {
            self.back_from_git_graph_file_diff(window, cx);
            return true;
        }
        if !self.git_graph.search_query.is_empty() {
            self.clear_git_graph_search(window, cx);
            return true;
        }
        if self.git_graph.compare != CompareState::Inactive {
            self.clear_git_graph_compare(cx);
            return true;
        }
        self.close_git_diff(window, cx);
        true
    }

    fn clear_git_graph_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git_graph.search_query.clear();
        self.git_graph.filter_matches_only = false;
        self.git_graph.search_matches.clear();
        self.git_graph.active_match = 0;
        self.git_graph.search_input.update(cx, |input, cx| {
            input.set_value(String::new(), window, cx);
        });
        cx.notify();
    }

    fn recompute_graph_search_matches(&mut self, jump_to_first: bool, cx: &mut Context<Self>) {
        let query = self.git_graph.search_query.trim().to_ascii_lowercase();
        self.git_graph.search_matches.clear();
        self.git_graph.active_match = 0;
        if query.is_empty() {
            return;
        }
        if let Some(snapshot) = self.git_graph.snapshot() {
            self.git_graph.search_matches = snapshot
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row_matches_query(row, &query))
                .map(|(idx, _)| idx)
                .collect();
        }
        if jump_to_first && !self.git_graph.search_matches.is_empty() {
            self.select_graph_match_at(0, cx);
        }
    }

    fn step_git_graph_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let total = self.git_graph.search_matches.len();
        if total == 0 {
            return;
        }
        let next = if forward {
            (self.git_graph.active_match + 1) % total
        } else {
            (self.git_graph.active_match + total - 1) % total
        };
        self.select_graph_match_at(next, cx);
    }

    fn select_graph_match_at(&mut self, match_idx: usize, cx: &mut Context<Self>) {
        let Some(&row_idx) = self.git_graph.search_matches.get(match_idx) else {
            return;
        };
        self.git_graph.active_match = match_idx;
        let visible_pos = if self.git_graph.filter_matches_only {
            match_idx
        } else {
            row_idx
        };
        self.git_graph
            .list_scroll
            .scroll_to_item(visible_pos, ScrollStrategy::Center);
        let target = self
            .git_graph
            .snapshot()
            .and_then(|s| s.rows.get(row_idx))
            .map(|r| match &r.kind {
                GitGraphRowKind::Uncommitted(_) => SelectedGraphRow::Uncommitted,
                GitGraphRowKind::Commit(c) => SelectedGraphRow::Commit(c.oid.clone()),
            });
        if let Some(target) = target {
            self.select_git_graph_row(target, false, cx);
        }
    }

    pub(super) fn trigger_manual_git_graph_refresh(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git_graph.pending_auto_refresh = false;
        self.git_graph
            .refresh_feedback
            .trigger(cx, |this| &mut this.git_graph.refresh_feedback);
        self.refresh_git_graph(window, cx);
        cx.notify();
    }

    pub(super) fn request_auto_git_graph_refresh(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.git_diff.open || self.git_diff.tab != GitWorkspaceTab::Graph {
            return;
        }
        if self.git_graph.graph_loading {
            self.git_graph.pending_auto_refresh = true;
            return;
        }
        self.refresh_git_graph(window, cx);
        cx.notify();
    }

    fn refresh_git_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self
            .controller
            .read(cx)
            .workspace()
            .map(PathBuf::from)
            .or_else(|| self.git_graph.workspace.clone())
        else {
            self.git_graph.graph_loading = false;
            self.git_graph.graph_task = None;
            self.git_graph.pending_auto_refresh = false;
            self.git_graph.state = GitGraphLoadState::Idle;
            self.git_graph.reset_detail(CommitDetailState::Idle);
            return;
        };
        self.git_graph.workspace = Some(workspace.clone());
        self.git_graph.graph_generation = self.git_graph.graph_generation.wrapping_add(1);
        let generation = self.git_graph.graph_generation;
        self.git_graph.graph_loading = true;
        if matches!(self.git_graph.state, GitGraphLoadState::Idle) {
            self.git_graph.state = GitGraphLoadState::Loading;
        }
        let query = self.git_graph.query.clone();
        let pending = self.git_graph.pending_ref_arg.clone();
        let job = cx.background_executor().spawn(async move {
            zevria_presentation::git_graph::load_graph_with_ref(
                &workspace,
                query,
                pending.as_deref(),
            )
        });
        self.git_graph.graph_task = Some(cx.spawn_in(window, async move |owner, cx| {
            let result = job.await;
            let _ = owner.update_in(cx, |this, window, cx| {
                if !this.git_diff.open || this.git_graph.graph_generation != generation {
                    return;
                }
                this.git_graph.graph_loading = false;
                this.git_graph.graph_task = None;
                match result {
                    Ok(GitGraphResult::Ready(snapshot)) => {
                        let snap: Arc<GitGraphSnapshot> = Arc::from(snapshot);
                        let refs_changed = this.git_graph.snapshot().is_none_or(|prev| {
                            prev.local_branches != snap.local_branches
                                || prev.remote_branches != snap.remote_branches
                                || prev.tags != snap.tags
                        });
                        this.git_graph.pending_ref_arg = None;
                        // Adopt `/graph <ref>` or a pruned selection without a second log.
                        if snap.ref_filter != this.git_graph.query.ref_filter {
                            this.git_graph.query.select_ref(snap.ref_filter.clone());
                            this.reset_git_graph_scope(window, cx);
                        }
                        this.git_graph.state = GitGraphLoadState::Ready(snap);
                        this.git_graph.sync_scope_picker(refs_changed, window, cx);
                        this.recompute_graph_search_matches(false, cx);
                        this.reconcile_git_graph_selection(cx);
                    }
                    Ok(GitGraphResult::NotAGitRepo) => {
                        this.git_graph.state = GitGraphLoadState::NotAGitRepo;
                        this.git_graph.selected = None;
                        this.git_graph.reset_detail(CommitDetailState::Idle);
                    }
                    Ok(GitGraphResult::GitUnavailable(msg)) => {
                        this.git_graph.state = GitGraphLoadState::Unavailable(msg);
                        this.git_graph.selected = None;
                        this.git_graph.reset_detail(CommitDetailState::Idle);
                    }
                    Err(error) => {
                        this.git_graph.state = GitGraphLoadState::Error(format!("{error:#}"));
                        this.git_graph.selected = None;
                        this.git_graph.reset_detail(CommitDetailState::Idle);
                    }
                }
                if std::mem::take(&mut this.git_graph.pending_auto_refresh)
                    && this.git_diff.open
                    && this.git_diff.tab == GitWorkspaceTab::Graph
                {
                    this.refresh_git_graph(window, cx);
                }
                cx.notify();
            });
        }));
    }

    fn reconcile_git_graph_selection(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.git_graph.snapshot().cloned() else {
            self.git_graph.selected = None;
            self.git_graph.reset_detail(CommitDetailState::Idle);
            return;
        };
        if snapshot.rows.is_empty() {
            self.git_graph.compare = CompareState::Inactive;
            self.git_graph.selected = None;
            self.git_graph.reset_detail(CommitDetailState::Idle);
            return;
        }

        let in_graph = |oid: &str| snapshot.find_oid_index(oid).is_some();
        let comparison_visible = match &self.git_graph.compare {
            CompareState::Inactive => true,
            CompareState::PickingTarget { base_oid, .. } => in_graph(base_oid),
            CompareState::Comparing {
                base_oid,
                target_oid,
            } => in_graph(base_oid) && in_graph(target_oid),
        };
        if !comparison_visible {
            self.git_graph.compare = CompareState::Inactive;
        }
        if let CompareState::Comparing {
            base_oid,
            target_oid,
        } = &self.git_graph.compare
        {
            let already_loaded = matches!(
                &self.git_graph.detail,
                CommitDetailState::Compare(detail)
                    if detail.base_oid == *base_oid && detail.target_oid == *target_oid
            );
            if !already_loaded {
                self.load_git_graph_compare_detail(base_oid.clone(), target_oid.clone(), cx);
            }
            return;
        }

        let still_valid = match &self.git_graph.selected {
            Some(SelectedGraphRow::Uncommitted) => snapshot.uncommitted.is_some(),
            Some(SelectedGraphRow::Commit(oid)) => snapshot.find_oid_index(oid).is_some(),
            None => false,
        };
        if !still_valid {
            // Prefer HEAD commit on initial open, else first commit, else Uncommitted.
            let initial = snapshot
                .head_oid
                .as_deref()
                .filter(|oid| snapshot.find_oid_index(oid).is_some())
                .map(|oid| SelectedGraphRow::Commit(oid.to_owned()))
                .or_else(|| {
                    snapshot
                        .rows
                        .iter()
                        .find_map(|r| r.oid().map(|oid| SelectedGraphRow::Commit(oid.to_owned())))
                })
                .or_else(|| snapshot.uncommitted.map(|_| SelectedGraphRow::Uncommitted));
            self.git_graph.selected = initial;
        }

        match self.git_graph.selected.clone() {
            Some(SelectedGraphRow::Commit(oid)) => {
                let already_loaded = matches!(
                    &self.git_graph.detail,
                    CommitDetailState::Commit(detail) if detail.oid == oid
                );
                if !already_loaded {
                    self.load_git_graph_commit_detail(oid, cx);
                }
            }
            Some(SelectedGraphRow::Uncommitted) | None => {
                self.git_graph.reset_detail(CommitDetailState::Idle);
            }
        }
    }

    fn select_git_graph_row(
        &mut self,
        row: SelectedGraphRow,
        shift_compare: bool,
        cx: &mut Context<Self>,
    ) {
        // Shift+Click or active PickingTarget starts two-commit compare when both are commits.
        if let SelectedGraphRow::Commit(ref clicked_oid) = row {
            if let CompareState::PickingTarget { base_oid, .. } = &self.git_graph.compare
                && base_oid != clicked_oid
            {
                let base = base_oid.clone();
                let target = clicked_oid.clone();
                self.git_graph.selected = Some(row);
                self.git_graph.detail_open = true;
                self.start_git_graph_compare(base, target, cx);
                return;
            }
            if shift_compare
                && let Some(SelectedGraphRow::Commit(prev_oid)) = &self.git_graph.selected
                && prev_oid != clicked_oid
            {
                let base = prev_oid.clone();
                let target = clicked_oid.clone();
                self.git_graph.selected = Some(row);
                self.git_graph.detail_open = true;
                self.start_git_graph_compare(base, target, cx);
                return;
            }
        }

        // Clicking normally exits an active Comparing view to inspect the clicked row.
        if matches!(self.git_graph.compare, CompareState::Comparing { .. }) {
            self.git_graph.compare = CompareState::Inactive;
        }

        let same = self.git_graph.selected.as_ref() == Some(&row);
        self.git_graph.selected = Some(row.clone());
        self.git_graph.detail_open = true;
        self.git_graph
            .detail_msg_scroll
            .set_offset(Point::default());
        self.git_graph
            .detail_files_scroll
            .set_offset(Point::default());

        match row {
            SelectedGraphRow::Uncommitted => {
                self.git_graph.reset_detail(CommitDetailState::Idle);
            }
            SelectedGraphRow::Commit(oid) => {
                if !same
                    || !matches!(&self.git_graph.detail, CommitDetailState::Commit(d) if d.oid == oid)
                {
                    self.load_git_graph_commit_detail(oid, cx);
                }
            }
        }
        cx.notify();
    }

    fn begin_git_graph_compare_pick(
        &mut self,
        base_oid: String,
        base_short: String,
        cx: &mut Context<Self>,
    ) {
        self.git_graph.compare = CompareState::PickingTarget {
            base_oid,
            base_short,
        };
        cx.notify();
    }

    fn start_git_graph_compare(
        &mut self,
        base_oid: String,
        target_oid: String,
        cx: &mut Context<Self>,
    ) {
        self.git_graph.compare = CompareState::Comparing {
            base_oid: base_oid.clone(),
            target_oid: target_oid.clone(),
        };
        self.git_graph.file_diff = None;
        self.load_git_graph_compare_detail(base_oid, target_oid, cx);
        cx.notify();
    }

    fn swap_git_graph_compare(&mut self, cx: &mut Context<Self>) {
        if let CompareState::Comparing {
            base_oid,
            target_oid,
        } = &self.git_graph.compare
        {
            let next_base = target_oid.clone();
            let next_target = base_oid.clone();
            self.start_git_graph_compare(next_base, next_target, cx);
        }
    }

    fn clear_git_graph_compare(&mut self, cx: &mut Context<Self>) {
        self.git_graph.compare = CompareState::Inactive;
        self.git_graph.file_diff = None;
        self.reconcile_git_graph_selection(cx);
        cx.notify();
    }

    fn load_git_graph_commit_detail(&mut self, oid: String, cx: &mut Context<Self>) {
        let Some(snapshot) = self.git_graph.snapshot().cloned() else {
            return;
        };
        let generation = self.git_graph.reset_detail(CommitDetailState::Loading);
        self.git_graph.collapsed_dirs.clear();

        let repo_root = snapshot.repo_root.clone();
        let prefix = snapshot.workspace_prefix.clone();
        let job = cx.background_executor().spawn(async move {
            zevria_presentation::git_graph::load_commit_detail(&repo_root, &prefix, &oid)
        });
        self.git_graph.detail_task = Some(cx.spawn(async move |owner, cx| {
            let result = job.await;
            let _ = owner.update(cx, |this, cx| {
                if !this.git_diff.open || this.git_graph.detail_generation != generation {
                    return;
                }
                match result {
                    Ok(detail) => {
                        this.git_graph.detail = CommitDetailState::Commit(Arc::new(detail));
                    }
                    Err(err) => {
                        this.git_graph.detail = CommitDetailState::Error(format!("{err:#}"));
                    }
                }
                cx.notify();
            });
        }));
    }

    fn load_git_graph_compare_detail(
        &mut self,
        base_oid: String,
        target_oid: String,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.git_graph.snapshot().cloned() else {
            return;
        };
        let generation = self.git_graph.reset_detail(CommitDetailState::Loading);
        self.git_graph.collapsed_dirs.clear();

        let repo_root = snapshot.repo_root.clone();
        let prefix = snapshot.workspace_prefix.clone();
        let job = cx.background_executor().spawn(async move {
            zevria_presentation::git_graph::load_compare_detail(
                &repo_root,
                &prefix,
                &base_oid,
                &target_oid,
            )
        });
        self.git_graph.detail_task = Some(cx.spawn(async move |owner, cx| {
            let result = job.await;
            let _ = owner.update(cx, |this, cx| {
                if !this.git_diff.open || this.git_graph.detail_generation != generation {
                    return;
                }
                match result {
                    Ok(detail) => {
                        this.git_graph.detail = CommitDetailState::Compare(Arc::new(detail));
                    }
                    Err(err) => {
                        this.git_graph.detail = CommitDetailState::Error(format!("{err:#}"));
                    }
                }
                cx.notify();
            });
        }));
    }

    fn open_git_graph_file_diff(
        &mut self,
        file: GitCommitFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git_graph.file_diff.as_ref().is_some_and(|o| {
            o.selected_path == file.repo_path && !matches!(o.diff, CommitFileDiffLoad::Error(_))
        }) {
            self.dismiss_git_graph_diff_navigation(window, cx);
            window.focus(&self.git_graph.file_diff_focus, cx);
            return;
        }
        let generation = self.git_graph.file_diff_generation.wrapping_add(1);
        let selected_path = file.repo_path.clone();
        let Some(task) = self.load_git_graph_file_diff(file, generation, cx) else {
            return;
        };
        self.git_graph.file_diff_generation = generation;
        let previous = self.git_graph.file_diff.as_ref();
        self.git_graph.file_diff = Some(CommitFileDiffOverlay {
            selected_path,
            file_list_scroll: previous
                .map_or_else(ScrollHandle::new, |o| o.file_list_scroll.clone()),
            file_rail_collapsed: previous.is_some_and(|o| o.file_rail_collapsed),
            navigation: None,
            mode: previous.map_or(DiffMode::Split, |o| o.mode),
            soft_wrap: previous.is_some_and(|o| o.soft_wrap),
            context_expanded: false,
            diff: CommitFileDiffLoad::Loading { _task: task },
        });
        window.focus(&self.git_graph.file_diff_focus, cx);
        cx.notify();
    }

    fn load_git_graph_file_diff(
        &self,
        file: GitCommitFile,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let snapshot = self.git_graph.snapshot()?;
        let repo_root = snapshot.repo_root.clone();
        let empty_tree = snapshot.empty_tree_oid.clone();

        let is_svg =
            is_svg_path(&file.repo_path) || file.old_repo_path.as_deref().is_some_and(is_svg_path);
        let job = match &self.git_graph.detail {
            CommitDetailState::Commit(commit) => {
                let commit = Arc::clone(commit);
                cx.background_executor().spawn(async move {
                    let loaded = zevria_presentation::git_graph::load_commit_file_diff(
                        &repo_root,
                        empty_tree.as_deref(),
                        &commit,
                        &file,
                    )?;
                    let parsed = parse_loaded_file_diff(loaded)?;
                    let svg = if is_svg && !matches!(parsed, ParsedFileDiff::Empty(_)) {
                        zevria_presentation::git_graph::load_commit_svg_diff_sources(
                            &repo_root, &commit, &file,
                        )
                        .ok()
                        .filter(SvgDiffSources::has_any_side)
                    } else {
                        None
                    };
                    Ok::<_, anyhow::Error>((parsed, svg))
                })
            }
            CommitDetailState::Compare(cmp) => {
                let base_oid = cmp.base_oid.clone();
                let target_oid = cmp.target_oid.clone();
                cx.background_executor().spawn(async move {
                    let loaded = zevria_presentation::git_graph::load_range_file_diff(
                        &repo_root,
                        &base_oid,
                        &target_oid,
                        &file,
                    )?;
                    let parsed = parse_loaded_file_diff(loaded)?;
                    let svg = if is_svg && !matches!(parsed, ParsedFileDiff::Empty(_)) {
                        zevria_presentation::git_graph::load_range_svg_diff_sources(
                            &repo_root,
                            &base_oid,
                            &target_oid,
                            &file,
                        )
                        .ok()
                        .filter(SvgDiffSources::has_any_side)
                    } else {
                        None
                    };
                    Ok::<_, anyhow::Error>((parsed, svg))
                })
            }
            _ => return None,
        };

        Some(cx.spawn(async move |owner, cx| {
            let result = job.await;
            let _ = owner.update(cx, |this, cx| {
                if !this.git_diff.open || this.git_graph.file_diff_generation != generation {
                    return;
                }
                let Some(overlay) = this.git_graph.file_diff.as_mut() else {
                    return;
                };
                overlay.diff = match result {
                    Ok((
                        ParsedFileDiff::Files {
                            files,
                            full_context,
                        },
                        svg_sources,
                    )) => {
                        let additions: usize = files.iter().map(DiffFile::additions).sum();
                        let deletions: usize = files.iter().map(DiffFile::deletions).sum();
                        let mode = overlay.mode;
                        let state = cx.new(|cx| {
                            DiffState::new(files, cx)
                                .with_mode(mode)
                                .with_context_lines(Some(COLLAPSED_CONTEXT_LINES))
                        });
                        CommitFileDiffLoad::Loaded {
                            state,
                            full_context,
                            additions,
                            deletions,
                            svg: svg_sources.and_then(SvgDiffState::new),
                        }
                    }
                    Ok((ParsedFileDiff::Empty(msg), _)) => CommitFileDiffLoad::Empty(msg),
                    Ok((ParsedFileDiff::Notice(message), svg_sources)) => {
                        CommitFileDiffLoad::Notice {
                            message,
                            svg: svg_sources.and_then(SvgDiffState::new),
                        }
                    }
                    Err(err) => CommitFileDiffLoad::Error(format!("{err:#}")),
                };
                cx.notify();
            });
        }))
    }

    pub(super) fn toggle_git_graph_diff_branches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_git_graph_diff_navigation(GraphDiffNavigation::Branches, window, cx);
    }

    fn toggle_git_graph_diff_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = self
            .git_graph
            .file_diff_layout(f32::from(window.viewport_size().width));
        if layout.files_float() {
            self.toggle_git_graph_diff_navigation(GraphDiffNavigation::Files, window, cx);
        } else if let Some(overlay) = self.git_graph.file_diff.as_mut() {
            overlay.navigation = None;
            overlay.file_rail_collapsed = !overlay.file_rail_collapsed;
            window.focus(&self.git_graph.file_diff_focus, cx);
            cx.notify();
        }
    }

    fn toggle_git_graph_diff_navigation(
        &mut self,
        navigation: GraphDiffNavigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(overlay) = self.git_graph.file_diff.as_mut() {
            if overlay.navigation == Some(navigation) {
                self.dismiss_git_graph_diff_navigation(window, cx);
            } else {
                overlay.navigation = Some(navigation);
                window.focus(&self.git_graph.diff_navigation_focus, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn dismiss_git_graph_diff_navigation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.git_graph.clear_diff_navigation() {
            return false;
        }
        window.focus(&self.git_graph.file_diff_focus, cx);
        cx.notify();
        true
    }

    fn back_from_git_graph_file_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dismiss_git_graph_diff_navigation(window, cx) {
            self.close_git_graph_file_diff(window, cx);
        }
    }

    fn close_git_graph_file_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_graph.file_diff.take().is_some() {
            window.focus(&self.git_graph.list_focus, cx);
            cx.notify();
        }
    }

    fn set_git_graph_file_diff_svg_mode(&mut self, mode: SvgDiffViewMode, cx: &mut Context<Self>) {
        if let Some(svg) = self.git_graph.svg_diff_mut() {
            if mode == SvgDiffViewMode::Preview && !svg.can_preview() {
                return;
            }
            if svg.mode != mode {
                svg.mode = mode;
                cx.notify();
            }
        }
    }

    fn set_git_graph_file_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if let Some(overlay) = self.git_graph.file_diff.as_mut() {
            if overlay.mode == mode {
                return;
            }
            overlay.mode = mode;
            if let CommitFileDiffLoad::Loaded { state, .. } = &overlay.diff {
                state.update(cx, |s, cx| s.set_mode(mode, cx));
            }
            cx.notify();
        }
    }

    fn toggle_git_graph_file_diff_context(&mut self, cx: &mut Context<Self>) {
        if let Some(overlay) = self.git_graph.file_diff.as_mut()
            && let CommitFileDiffLoad::Loaded {
                state,
                full_context: true,
                ..
            } = &overlay.diff
        {
            overlay.context_expanded = !overlay.context_expanded;
            let expanded = overlay.context_expanded;
            state.update(cx, |s, cx| {
                if expanded {
                    s.expand_unchanged(cx);
                } else {
                    s.collapse_unchanged(cx);
                }
            });
            cx.notify();
        }
    }

    fn step_git_graph_file_diff_change(&mut self, next: bool, cx: &mut Context<Self>) {
        if let Some(overlay) = self.git_graph.file_diff.as_ref()
            && let CommitFileDiffLoad::Loaded { state, .. } = &overlay.diff
        {
            state.update(cx, |s, cx| {
                if next {
                    s.next_change(cx);
                } else {
                    s.previous_change(cx);
                }
            });
            cx.notify();
        }
    }

    fn jump_to_git_graph_oid(&mut self, oid: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.git_graph.snapshot() else {
            return;
        };
        let Some(row_idx) = snapshot.find_oid_index(oid) else {
            // If more commits exist, expand limit to try loading it.
            if snapshot.has_more && self.git_graph.query.limit < MAX_GRAPH_LIMIT {
                self.git_graph.query.limit =
                    (self.git_graph.query.limit + GRAPH_PAGE_STEP).min(MAX_GRAPH_LIMIT);
                self.refresh_git_graph(window, cx);
            }
            return;
        };
        let visible_pos = if self.git_graph.filter_matches_only
            && !self.git_graph.search_query.trim().is_empty()
        {
            self.git_graph
                .search_matches
                .iter()
                .position(|&i| i == row_idx)
        } else {
            Some(row_idx)
        };
        if let Some(pos) = visible_pos {
            self.git_graph
                .list_scroll
                .scroll_to_item(pos, ScrollStrategy::Center);
        }
        self.select_git_graph_row(SelectedGraphRow::Commit(oid.to_owned()), false, cx);
    }

    fn jump_to_git_graph_head(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let head = self.git_graph.snapshot().and_then(|s| s.head_oid.clone());
        if let Some(oid) = head {
            self.jump_to_git_graph_oid(&oid, window, cx);
        }
    }

    fn set_git_graph_ref_filter(
        &mut self,
        filter: GitGraphRefFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_git_graph_scope(window, cx, |query| query.select_ref(filter));
    }

    fn reset_git_graph_scope(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git_graph.query.limit = DEFAULT_GRAPH_LIMIT;
        self.git_graph.list_scroll = UniformListScrollHandle::new();
        self.git_graph.lane_offset = 0.;
        self.close_git_graph_file_diff(window, cx);
    }

    fn update_git_graph_scope(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut GitGraphQuery),
    ) {
        self.git_graph.pending_ref_arg = None;
        let previous = self.git_graph.query.clone();
        change(&mut self.git_graph.query);
        self.git_graph.sync_scope_picker(false, window, cx);
        if self.git_graph.query != previous {
            self.reset_git_graph_scope(window, cx);
            self.refresh_git_graph(window, cx);
            cx.notify();
        }
    }

    fn load_more_git_graph_commits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_graph.query.limit >= MAX_GRAPH_LIMIT {
            return;
        }
        self.git_graph.query.limit =
            (self.git_graph.query.limit + GRAPH_PAGE_STEP).min(MAX_GRAPH_LIMIT);
        self.refresh_git_graph(window, cx);
        cx.notify();
    }

    fn resize_git_graph_detail(&mut self, pointer_from_bottom: Pixels, cx: &mut Context<Self>) {
        let target = f32::from(pointer_from_bottom + self.git_graph.detail_drag_grab)
            .clamp(DETAIL_MIN_HEIGHT, DETAIL_MAX_HEIGHT);
        if (self.git_graph.detail_height - target).abs() > DETAIL_HEIGHT_CHANGE {
            self.git_graph.detail_height = target;
            cx.notify();
        }
    }

    fn resize_git_graph_detail_split(
        &mut self,
        pointer_from_left: Pixels,
        container_width: f32,
        cx: &mut Context<Self>,
    ) {
        if container_width <= 0. {
            return;
        }
        // Limit the stored fraction as well as the current pixel width so a
        // later resize cannot make either half disappear on very wide screens.
        const MIN_DETAIL_RATIO: f32 = 0.05;
        const MAX_DETAIL_RATIO: f32 = 0.95;
        let desired = f32::from(pointer_from_left - self.git_graph.detail_split_drag_grab);
        let clamped = clamp_detail_width(container_width, desired);
        let ratio = (clamped / container_width).clamp(MIN_DETAIL_RATIO, MAX_DETAIL_RATIO);
        let prev_w = self
            .git_graph
            .detail_split_ratio
            .map(|r| clamp_detail_width(container_width, container_width * r));
        if prev_w.is_none_or(|prev| (prev - clamped).abs() > WIDTH_CHANGE_EPSILON) {
            self.git_graph.detail_split_ratio = Some(ratio);
            cx.notify();
        }
    }

    fn reset_git_graph_detail_split(&mut self, cx: &mut Context<Self>) {
        if self.git_graph.detail_split_ratio.take().is_some() {
            cx.notify();
        }
    }

    fn resize_git_graph_diff_file_rail(
        &mut self,
        pointer_x: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let layout = self
            .git_graph
            .file_diff_layout(f32::from(window.viewport_size().width));
        if layout.rail_width == 0. {
            return;
        }
        let desired = f32::from(pointer_x - self.git_graph.diff_file_rail_drag_grab);
        let clamped = layout.clamp_rail_width(desired);
        if (layout.rail_width - clamped).abs() > WIDTH_CHANGE_EPSILON {
            self.git_graph.diff_file_rail_width = clamped;
            cx.notify();
        }
    }

    fn reset_git_graph_diff_file_rail(&mut self, cx: &mut Context<Self>) {
        if (self.git_graph.diff_file_rail_width - DIFF_FILE_RAIL_DEFAULT_WIDTH).abs()
            > WIDTH_CHANGE_EPSILON
        {
            self.git_graph.diff_file_rail_width = DIFF_FILE_RAIL_DEFAULT_WIDTH;
            cx.notify();
        }
    }

    fn toggle_git_graph_folder(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.git_graph.collapsed_dirs.remove(&key) {
            self.git_graph.collapsed_dirs.insert(key);
        }
        cx.notify();
    }

    fn toggle_all_git_graph_folders(&mut self, cx: &mut Context<Self>) {
        let tree = CommitFileTree::from_files(self.git_graph.current_detail_files());
        if !tree.has_folders() {
            return;
        }
        if tree.has_any_expanded(&self.git_graph.collapsed_dirs) {
            self.git_graph.collapsed_dirs.extend(tree.all_folder_keys());
        } else {
            self.git_graph.collapsed_dirs.clear();
        }
        cx.notify();
    }

    fn step_git_graph_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let visible = self.git_graph.visible_row_indices();
        if visible.is_empty() {
            return;
        }
        let Some(snapshot) = self.git_graph.snapshot().cloned() else {
            return;
        };
        let current = visible
            .iter()
            .position(
                |&row_idx| match (&snapshot.rows[row_idx].kind, &self.git_graph.selected) {
                    (GitGraphRowKind::Uncommitted(_), Some(SelectedGraphRow::Uncommitted)) => true,
                    (GitGraphRowKind::Commit(c), Some(SelectedGraphRow::Commit(oid))) => {
                        c.oid == *oid
                    }
                    _ => false,
                },
            )
            .unwrap_or(0);
        let next =
            (current as isize + delta).clamp(0, visible.len().saturating_sub(1) as isize) as usize;
        let row_idx = visible[next];
        self.git_graph
            .list_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        let target = match &snapshot.rows[row_idx].kind {
            GitGraphRowKind::Uncommitted(_) => SelectedGraphRow::Uncommitted,
            GitGraphRowKind::Commit(c) => SelectedGraphRow::Commit(c.oid.clone()),
        };
        self.select_git_graph_row(target, false, cx);
    }

    pub(super) fn git_graph_sidebar(
        &self,
        sidebar_width: f32,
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

        let snapshot = self.git_graph.snapshot().cloned();
        let branch_label = snapshot
            .as_ref()
            .map(|s| s.branch.clone())
            .unwrap_or_else(|| "Git graph".into());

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
                        Button::new("git-graph-back-to-sessions")
                            .ghost()
                            .small()
                            .h(px(30.))
                            .px(px(8.))
                            .icon(Icon::new(Lucide::ArrowLeft).size(px(14.)))
                            .label("Sessions")
                            .tooltip(format!(
                                "Back to sessions ({})",
                                Shortcut::TOGGLE_GIT_GRAPH.label()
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
                            "git-graph-refresh",
                            self.git_graph.is_refresh_spinning(),
                            "Refresh Git graph",
                            "Refreshing Git graph…",
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_git_graph_diff_navigation(window, cx);
                            this.trigger_manual_git_graph_refresh(window, cx);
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

        let active_filter = self.git_graph.query.ref_filter.clone();
        let first_parent = self.git_graph.query.first_parent_only;

        let mut refs_list =
            div()
                .id("git-graph-refs-list")
                .test_support()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.git_graph.refs_scroll)
                .flex()
                .flex_col()
                .gap(px(2.))
                .pb(px(8.))
                .child(style::group_label("Scope", cx))
                .child(
                    Button::new("git-graph-scope-all")
                        .ghost()
                        .small()
                        .w_full()
                        .h(px(30.))
                        .px(px(8.))
                        .justify_start()
                        .icon(Icon::new(Lucide::GitGraph).size(px(13.)))
                        .label("All branches")
                        .selected(active_filter == GitGraphRefFilter::All)
                        .when(active_filter == GitGraphRefFilter::All, |b| {
                            b.bg(tone.list_selected)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_git_graph_ref_filter(GitGraphRefFilter::All, window, cx);
                        })),
                )
                .child(
                    Button::new("git-graph-scope-head")
                        .ghost()
                        .small()
                        .w_full()
                        .h(px(30.))
                        .px(px(8.))
                        .justify_start()
                        .icon(Icon::new(Lucide::GitCommitHorizontal).size(px(13.)))
                        .label("Current (HEAD)")
                        .selected(active_filter == GitGraphRefFilter::Head)
                        .when(active_filter == GitGraphRefFilter::Head, |b| {
                            b.bg(tone.list_selected)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_git_graph_ref_filter(GitGraphRefFilter::Head, window, cx);
                        })),
                )
                .child(
                    Button::new("git-graph-first-parent")
                        .ghost()
                        .small()
                        .w_full()
                        .h(px(28.))
                        .px(px(8.))
                        .justify_start()
                        .icon(Icon::new(Lucide::GitMerge).size(px(13.)).text_color(
                            if first_parent {
                                t.workflow.build
                            } else {
                                t.text.muted
                            },
                        ))
                        .label("First-parent only")
                        .selected(first_parent)
                        .when(first_parent, |b| b.bg(tone.list_selected))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.update_git_graph_scope(window, cx, |query| {
                                query.first_parent_only = !query.first_parent_only;
                            });
                        })),
                );

        if let Some(snap) = snapshot.as_ref() {
            for (branches, remote, expanded, group_id, row_id, label) in [
                (
                    &snap.local_branches,
                    false,
                    self.git_graph.show_local_group,
                    "git-graph-group-local",
                    "git-graph-local-branch",
                    "Local branches",
                ),
                (
                    &snap.remote_branches,
                    true,
                    self.git_graph.show_remote_group,
                    "git-graph-group-remote",
                    "git-graph-remote-branch",
                    "Remotes",
                ),
            ] {
                if branches.is_empty() {
                    continue;
                }
                refs_list = refs_list.child(
                    Button::new(group_id)
                        .ghost()
                        .xsmall()
                        .w_full()
                        .mt(px(6.))
                        .px(px(6.))
                        .justify_start()
                        .icon(
                            Icon::new(if expanded {
                                Lucide::ChevronDown
                            } else {
                                Lucide::ChevronRight
                            })
                            .size(px(12.))
                            .text_color(t.text.muted),
                        )
                        .label(format!("{label} ({})", branches.len()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if remote {
                                this.git_graph.show_remote_group = !expanded;
                            } else {
                                this.git_graph.show_local_group = !expanded;
                            }
                            cx.notify();
                        })),
                );
                if !expanded {
                    continue;
                }
                for (i, branch) in branches.iter().enumerate() {
                    let full = branch.full_name.clone();
                    let checked = active_filter.contains_ref(&full);
                    let checkbox = div()
                        .size(px(13.))
                        .flex_shrink_0()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if checked {
                            t.workflow.build
                        } else {
                            t.text.muted
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(checked, |b| {
                            b.child(
                                Icon::new(Lucide::Check)
                                    .size(px(11.))
                                    .text_color(t.workflow.build),
                            )
                        });
                    refs_list = refs_list.child(
                        Button::new((row_id, i))
                            .ghost()
                            .xsmall()
                            .w_full()
                            .h(px(26.))
                            .px(px(10.))
                            .justify_start()
                            .selected(checked)
                            .when(checked, |b| b.bg(tone.list_selected))
                            .tooltip(if branch.is_current {
                                format!("{full} (HEAD)")
                            } else {
                                full.clone()
                            })
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(checkbox)
                                    .child(
                                        style::SECONDARY
                                            .apply(div())
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .when(branch.is_current, |text| {
                                                text.font_weight(FontWeight::SEMIBOLD)
                                            })
                                            .text_color(if remote {
                                                t.text.secondary
                                            } else {
                                                t.text.primary
                                            })
                                            .child(style::observed_text(branch.name.clone())),
                                    )
                                    .when(branch.is_current, |row| {
                                        row.child(style::active_dot(px(8.), t.workflow.build))
                                    }),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let filter = this.git_graph.query.ref_filter.toggle_branch(&full);
                                this.set_git_graph_ref_filter(filter, window, cx);
                            })),
                    );
                }
            }

            // Tags
            if !snap.tags.is_empty() {
                let show_tags = self.git_graph.show_tags_group;
                refs_list = refs_list.child(
                    Button::new("git-graph-group-tags")
                        .ghost()
                        .xsmall()
                        .w_full()
                        .mt(px(4.))
                        .px(px(6.))
                        .justify_start()
                        .icon(
                            Icon::new(if show_tags {
                                Lucide::ChevronDown
                            } else {
                                Lucide::ChevronRight
                            })
                            .size(px(12.))
                            .text_color(t.text.muted),
                        )
                        .label(format!("Tags ({})", snap.tags.len()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.git_graph.show_tags_group = !this.git_graph.show_tags_group;
                            cx.notify();
                        })),
                );
                if show_tags {
                    for (i, tag) in snap.tags.iter().enumerate() {
                        let name = tag.name.clone();
                        let full = tag.full_name.clone();
                        refs_list = refs_list.child(
                            Button::new(("git-graph-tag", i))
                                .ghost()
                                .xsmall()
                                .w_full()
                                .h(px(26.))
                                .px(px(10.))
                                .justify_start()
                                .selected(active_filter.contains_ref(&full))
                                .when(active_filter.contains_ref(&full), |b| {
                                    b.bg(tone.list_selected)
                                })
                                .tooltip(full.clone())
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            Icon::new(Lucide::Tag)
                                                .size(px(12.))
                                                .flex_shrink_0()
                                                .text_color(t.workflow.review),
                                        )
                                        .child(
                                            style::SECONDARY
                                                .apply(div())
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(t.text.secondary)
                                                .child(name),
                                        ),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_git_graph_ref_filter(
                                        GitGraphRefFilter::Ref(full.clone()),
                                        window,
                                        cx,
                                    );
                                })),
                        );
                    }
                }
            }
        }

        div()
            .id("git-graph-sidebar")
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
            .child(refs_list)
            .child(self.sidebar_resize_handle(sidebar_width, cx))
            .into_any_element()
    }

    pub(super) fn git_graph_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.git_graph.file_diff.is_some() {
            return self.git_graph_file_diff_workspace(window, cx);
        }

        let t = palette(cx);
        let tone = tones(cx);
        let width = f32::from(window.viewport_size().width);
        let avail_width = width - self.git_sidebar_width(width);

        let toolbar = self.git_graph_toolbar(cx);
        let compare_banner = self.git_graph_compare_banner(cx);

        let body: AnyElement = match &self.git_graph.state {
            GitGraphLoadState::Idle | GitGraphLoadState::Loading => {
                centered_state("git-graph-empty", "Loading commit graph…", None, None, cx)
            }
            GitGraphLoadState::NotAGitRepo => centered_state(
                "git-graph-empty",
                "Not a Git repository",
                Some("Open a Git workspace to explore commit history, branches, and diffs."),
                None,
                cx,
            ),
            GitGraphLoadState::Unavailable(msg) => centered_state(
                "git-graph-empty",
                "Git unavailable",
                Some(msg.as_str()),
                None,
                cx,
            ),
            GitGraphLoadState::Error(err) => centered_state(
                "git-graph-empty",
                "Couldn't load Git graph",
                Some(err.as_str()),
                Some(
                    ActionButton::new("git-graph-retry", ButtonRole::Secondary)
                        .size(ButtonSize::Action)
                        .label("Retry")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.trigger_manual_git_graph_refresh(window, cx);
                        })),
                ),
                cx,
            ),
            GitGraphLoadState::Ready(snapshot) => {
                let snapshot = Arc::clone(snapshot);
                if snapshot.rows.is_empty() {
                    centered_state(
                        "git-graph-empty",
                        "No commits yet",
                        Some("Make a commit in this repository to view its commit graph."),
                        None,
                        cx,
                    )
                } else {
                    self.git_graph_split_content(snapshot, avail_width, window, cx)
                }
            }
        };

        div()
            .id("git-graph-workspace")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(t.surfaces.canvas)
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<GraphDetailResize>, _, cx| {
                    this.resize_git_graph_detail(
                        event.bounds.bottom() - event.event.position.y,
                        cx,
                    );
                }),
            )
            .on_drag_move(cx.listener(
                |this, event: &DragMoveEvent<GraphDetailSplitResize>, _, cx| {
                    let container_width = f32::from(event.bounds.size.width);
                    let pointer_from_left = event.event.position.x - event.bounds.left();
                    this.resize_git_graph_detail_split(pointer_from_left, container_width, cx);
                },
            ))
            .child(toolbar)
            .children(compare_banner)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(tone.hairline)
                    .child(body),
            )
            .into_any_element()
    }

    fn git_graph_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let snapshot = self.git_graph.snapshot().cloned();

        let branch_dropdown = div()
            .id("git-graph-branch-dropdown")
            .test_support()
            .w(px(168.))
            .flex_shrink_0()
            .h(px(26.))
            .child(
                Combobox::new(&self.git_graph.scope_picker)
                    .xsmall()
                    .h(px(26.))
                    .px(px(8.))
                    .rounded(px(style::RADIUS_M))
                    .border_color(tone.hairline)
                    .bg(t.surfaces.panel)
                    .menu_width(px(320.))
                    .menu_max_h(px(310.))
                    .search_placeholder("Find a branch or tag…")
                    .render_trigger(|trigger, _, cx| {
                        let (icon, label) = match trigger.selection() {
                            [] => (Lucide::GitGraph, "All branches".to_owned()),
                            [(_, item)] => (item.icon, item.name.to_string()),
                            items => (Lucide::GitBranch, format!("{} branches", items.len())),
                        };
                        style::SECONDARY
                            .apply(div())
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .min_w_0()
                            .w_full()
                            .text_color(palette(cx).text.primary)
                            .child(Icon::new(icon).size(px(12.)).flex_shrink_0())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(style::observed_text(label)),
                            )
                            .child(
                                Icon::new(if trigger.is_open() {
                                    Lucide::ChevronUp
                                } else {
                                    Lucide::ChevronDown
                                })
                                .size(px(12.))
                                .flex_shrink_0(),
                            )
                    }),
            );

        let has_query = !self.git_graph.search_query.is_empty();
        let match_count = self.git_graph.search_matches.len();
        let match_text = if !has_query {
            None
        } else if match_count == 0 {
            Some("0 matches".to_owned())
        } else {
            Some(format!(
                "{}/{}",
                self.git_graph.active_match + 1,
                match_count
            ))
        };

        let search_box = div()
            .id("git-graph-search")
            .test_support()
            .key_context("ZevriaGitGraph")
            .flex_1()
            .min_w(px(140.))
            .max_w(px(380.))
            .h(px(26.))
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .rounded(px(style::RADIUS_M))
            .bg(t.surfaces.panel)
            .border_1()
            .border_color(tone.hairline)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.git_graph
                        .search_input
                        .update(cx, |input, cx| input.focus(window, cx));
                }),
            )
            .child(
                Icon::new(Lucide::Search)
                    .size(px(12.))
                    .text_color(t.text.muted),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Textarea::new(&self.git_graph.search_input)
                        .xsmall()
                        .appearance(false),
                ),
            )
            .children(match_text.map(|label| {
                style::meta()
                    .flex_shrink_0()
                    .text_color(t.text.muted)
                    .child(style::observed_text(label))
            }))
            .when(has_query && match_count > 1, |row| {
                row.child(
                    style::icon_button(
                        "git-graph-search-prev",
                        Lucide::ChevronUp,
                        "Previous match",
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.step_git_graph_match(false, cx);
                    })),
                )
                .child(
                    style::icon_button("git-graph-search-next", Lucide::ChevronDown, "Next match")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.step_git_graph_match(true, cx);
                        })),
                )
            })
            .when(has_query, |row| {
                row.child(
                    style::icon_button(
                        "git-graph-search-filter-toggle",
                        Lucide::ListFilter,
                        if self.git_graph.filter_matches_only {
                            "Show full graph (highlight matches)"
                        } else {
                            "Filter to matching commits only"
                        },
                    )
                    .selected(self.git_graph.filter_matches_only)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.git_graph.filter_matches_only = !this.git_graph.filter_matches_only;
                        cx.notify();
                    })),
                )
                .child(
                    style::icon_button("git-graph-search-clear", Lucide::X, "Clear search")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_git_graph_search(window, cx);
                        })),
                )
            });

        let include_remotes = self.git_graph.query.include_remotes;
        let has_head = snapshot.as_ref().is_some_and(|s| s.head_oid.is_some());
        let detail_open = self.git_graph.detail_open;

        div()
            .id("git-graph-toolbar")
            .test_support()
            .flex_shrink_0()
            .min_h(px(40.))
            .px(px(12.))
            .py(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(t.surfaces.canvas)
            .child(branch_dropdown)
            .child(search_box)
            .child(div().flex_1())
            .child(
                style::icon_button(
                    "git-graph-toggle-remotes",
                    Lucide::Cloud,
                    if include_remotes {
                        "Hide remote branches"
                    } else {
                        "Show remote branches"
                    },
                )
                .selected(include_remotes)
                .when(include_remotes, |b| b.bg(tone.list_selected))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.update_git_graph_scope(window, cx, |query| {
                        query.include_remotes = !query.include_remotes;
                        if !query.include_remotes {
                            query.ref_filter = query.ref_filter.without_remotes();
                        }
                    });
                })),
            )
            .child(
                style::icon_button("git-graph-jump-head", Lucide::LocateFixed, "Jump to HEAD")
                    .disabled(!has_head)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.jump_to_git_graph_head(window, cx);
                    })),
            )
            .child(
                style::icon_button(
                    "git-graph-toggle-detail",
                    if detail_open {
                        Lucide::PanelBottomClose
                    } else {
                        Lucide::PanelBottomOpen
                    },
                    if detail_open {
                        "Hide commit detail pane"
                    } else {
                        "Show commit detail pane"
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.git_graph.detail_open = !this.git_graph.detail_open;
                    cx.notify();
                })),
            )
            .child(
                style::refresh_icon_button(
                    "git-graph-toolbar-refresh",
                    self.git_graph.is_refresh_spinning(),
                    "Refresh Git graph",
                    "Refreshing Git graph…",
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.trigger_manual_git_graph_refresh(window, cx);
                })),
            )
            .into_any_element()
    }

    fn git_graph_compare_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = palette(cx);
        let tone = tones(cx);
        match &self.git_graph.compare {
            CompareState::Inactive => None,
            CompareState::PickingTarget { base_short, .. } => Some(
                div()
                    .id("git-graph-compare-banner")
                    .test_support()
                    .flex_shrink_0()
                    .px(px(12.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .bg(tone.plan_tint)
                    .border_t_1()
                    .border_color(tone.hairline)
                    .child(
                        Icon::new(Lucide::GitCompareArrows)
                            .size(px(13.))
                            .text_color(t.workflow.plan),
                    )
                    .child(
                        style::SECONDARY
                            .apply(div())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text.primary)
                            .child(style::observed_text(format!(
                                "Select another commit to compare with {base_short} (Esc to cancel)"
                            ))),
                    )
                    .child(
                        Button::new("git-graph-compare-cancel")
                            .ghost()
                            .xsmall()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_git_graph_compare(cx);
                            })),
                    )
                    .into_any_element(),
            ),
            CompareState::Comparing {
                base_oid,
                target_oid,
            } => {
                let base_short = &base_oid[..base_oid.len().min(7)];
                let target_short = &target_oid[..target_oid.len().min(7)];
                Some(
                    div()
                        .id("git-graph-compare-banner")
                        .test_support()
                        .flex_shrink_0()
                        .px(px(12.))
                        .py(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .bg(tone.plan_tint)
                        .border_t_1()
                        .border_color(tone.hairline)
                        .child(
                            Icon::new(Lucide::GitCompareArrows)
                                .size(px(13.))
                                .text_color(t.workflow.plan),
                        )
                        .child(
                            style::SECONDARY
                                .apply(div())
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(t.text.primary)
                                .child(style::observed_text(format!(
                                    "Comparing {base_short} → {target_short}"
                                ))),
                        )
                        .child(
                            Button::new("git-graph-compare-swap")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(Lucide::ArrowLeftRight).size(px(12.)))
                                .label("Swap")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.swap_git_graph_compare(cx);
                                })),
                        )
                        .child(
                            Button::new("git-graph-compare-clear")
                                .ghost()
                                .xsmall()
                                .label("Clear")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.clear_git_graph_compare(cx);
                                })),
                        )
                        .into_any_element(),
                )
            }
        }
    }

    fn pan_git_graph(&mut self, delta: f32, max_offset: f32, cx: &mut Context<Self>) {
        let next = (self.git_graph.lane_offset + delta).clamp(0., max_offset);
        if next != self.git_graph.lane_offset {
            self.git_graph.lane_offset = next;
            cx.notify();
        }
    }

    fn git_graph_split_content(
        &mut self,
        snapshot: Arc<GitGraphSnapshot>,
        avail_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);

        let visible_indices = Arc::new(self.git_graph.visible_row_indices());
        let show_load_more = snapshot.has_more
            && self.git_graph.query.limit < MAX_GRAPH_LIMIT
            && !self.git_graph.filter_matches_only;
        let total_items = visible_indices.len() + usize::from(show_load_more);

        let filtered =
            self.git_graph.filter_matches_only && !self.git_graph.search_query.trim().is_empty();
        let columns = GraphColumns::new(
            avail_width,
            snapshot.max_lanes,
            filtered,
            self.git_graph.lane_offset,
        );
        if !filtered {
            self.git_graph.lane_offset = columns.offset;
        }
        let pan_button = |id: &'static str,
                          icon,
                          tooltip: &'static str,
                          direction: f32,
                          disabled,
                          cx: &mut Context<Self>| {
            Button::new(id)
                .ghost()
                .xsmall()
                .size(px(20.))
                .icon(Icon::new(icon).size(px(13.)))
                .tooltip(tooltip)
                .disabled(disabled)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pan_git_graph(
                        direction * (columns.width - 2. * LANE_WIDTH),
                        columns.max_offset,
                        cx,
                    );
                }))
        };

        let col_header = GraphColumns::row()
            .id("git-graph-columns")
            .flex_shrink_0()
            .h(px(26.))
            .bg(t.surfaces.panel)
            .border_b_1()
            .border_color(tone.hairline)
            .child(
                style::meta()
                    .w(px(columns.width))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .text_color(t.text.muted)
                    .child("Graph")
                    .when(columns.max_offset > 0., |header| {
                        header
                            .child(div().flex_1())
                            .child(pan_button(
                                "git-graph-lanes-left",
                                Lucide::ChevronLeft,
                                "Scroll graph left",
                                -1.,
                                columns.offset == 0.,
                                cx,
                            ))
                            .child(pan_button(
                                "git-graph-lanes-right",
                                Lucide::ChevronRight,
                                "Scroll graph right",
                                1.,
                                columns.offset == columns.max_offset,
                                cx,
                            ))
                    }),
            )
            .child(
                style::meta()
                    .flex_1()
                    .min_w_0()
                    .text_color(t.text.muted)
                    .child("Commit"),
            )
            .when(columns.show_author, |row| {
                row.child(
                    style::meta()
                        .w(px(GraphColumns::AUTHOR_WIDTH))
                        .flex_shrink_0()
                        .text_color(t.text.muted)
                        .child("Author"),
                )
            })
            .when(columns.show_date, |row| {
                row.child(
                    style::meta()
                        .w(px(GraphColumns::DATE_WIDTH))
                        .flex_shrink_0()
                        .text_color(t.text.muted)
                        .child("Date"),
                )
            })
            .when(columns.show_sha, |row| {
                row.child(
                    style::meta()
                        .w(px(GraphColumns::SHA_WIDTH))
                        .flex_shrink_0()
                        .text_right()
                        .text_color(t.text.muted)
                        .child("SHA"),
                )
            });

        let selected = self.git_graph.selected.clone();
        let compare = self.git_graph.compare.clone();
        let matched_set: Arc<HashSet<usize>> =
            Arc::new(self.git_graph.search_matches.iter().copied().collect());
        let active_match_row = self
            .git_graph
            .search_matches
            .get(self.git_graph.active_match)
            .copied();
        let snap_for_list = Arc::clone(&snapshot);
        let vis_for_list = Arc::clone(&visible_indices);
        let matches_for_list = Arc::clone(&matched_set);

        let list = uniform_list(
            "git-graph-list",
            total_items,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let mut elements = Vec::with_capacity(range.len());
                for list_ix in range {
                    if list_ix == vis_for_list.len() {
                        // Bottom "Load more commits" row
                        elements.push(
                            div()
                                .id("git-graph-load-more-row")
                                .w_full()
                                .h(px(ROW_HEIGHT))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Button::new("git-graph-load-more")
                                        .ghost()
                                        .xsmall()
                                        .label(format!("Load {GRAPH_PAGE_STEP} more commits…"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.load_more_git_graph_commits(window, cx);
                                        })),
                                )
                                .into_any_element(),
                        );
                        continue;
                    }
                    let row_idx = vis_for_list[list_ix];
                    let row = &snap_for_list.rows[row_idx];
                    let is_selected = match (&row.kind, &selected) {
                        (GitGraphRowKind::Uncommitted(_), Some(SelectedGraphRow::Uncommitted)) => {
                            true
                        }
                        (GitGraphRowKind::Commit(c), Some(SelectedGraphRow::Commit(oid))) => {
                            c.oid == *oid
                        }
                        _ => false,
                    };
                    let is_compare_base = row.oid().is_some_and(|oid| match &compare {
                        CompareState::PickingTarget { base_oid, .. }
                        | CompareState::Comparing { base_oid, .. } => base_oid == oid,
                        CompareState::Inactive => false,
                    });
                    let is_compare_target = row.oid().is_some_and(|oid| match &compare {
                        CompareState::Comparing { target_oid, .. } => target_oid == oid,
                        _ => false,
                    });
                    let is_search_match = matches_for_list.contains(&row_idx);
                    let is_active_match = active_match_row == Some(row_idx);

                    elements.push(this.render_git_graph_row(
                        list_ix,
                        row,
                        columns,
                        is_selected,
                        is_compare_base,
                        is_compare_target,
                        is_search_match,
                        is_active_match,
                        cx,
                    ));
                }
                elements
            }),
        )
        .track_scroll(&self.git_graph.list_scroll)
        .flex_1()
        .size_full();

        let list_container = div()
            .id("git-graph-list-wrap")
            .test_support()
            .track_focus(&self.git_graph.list_focus)
            .flex_1()
            .min_h(px(120.))
            .w_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if Shortcut::UP.is_pressed(&event.keystroke) {
                    this.step_git_graph_selection(-1, cx);
                    cx.stop_propagation();
                } else if Shortcut::DOWN.is_pressed(&event.keystroke) {
                    this.step_git_graph_selection(1, cx);
                    cx.stop_propagation();
                } else if columns.max_offset > 0.
                    && (Shortcut::LEFT.is_pressed(&event.keystroke)
                        || Shortcut::RIGHT.is_pressed(&event.keystroke))
                {
                    let step = if Shortcut::LEFT.is_pressed(&event.keystroke) {
                        -LANE_WIDTH
                    } else {
                        LANE_WIDTH
                    };
                    this.pan_git_graph(step, columns.max_offset, cx);
                    cx.stop_propagation();
                } else if Shortcut::COPY_DISCLOSURE.is_pressed(&event.keystroke)
                    && let Some(oid) = this.git_graph.selected_commit_oid().map(str::to_owned)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(oid));
                    this.git_graph
                        .copy_feedback
                        .trigger(GraphCopyTarget::Sha, cx, |w| &mut w.git_graph.copy_feedback);
                    cx.stop_propagation();
                }
            }))
            .child(col_header)
            .child(if visible_indices.is_empty() {
                centered_state(
                    "git-graph-empty-matches",
                    "No matching commits",
                    Some("Adjust or clear the search query to see repository commits."),
                    None,
                    cx,
                )
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(list)
                    .into_any_element()
            });

        let detail_pane = if self.git_graph.detail_open {
            Some(self.git_graph_detail_pane(&snapshot, avail_width, window, cx))
        } else {
            None
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(list_container)
            .children(detail_pane)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_git_graph_row(
        &self,
        list_ix: usize,
        row: &GitGraphRow,
        columns: GraphColumns,
        is_selected: bool,
        is_compare_base: bool,
        is_compare_target: bool,
        is_search_match: bool,
        is_active_match: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);

        let row_bg = if is_selected {
            tone.list_selected
        } else if is_active_match {
            tone.plan_tint
        } else if is_compare_base || is_compare_target {
            tone.build_tint
        } else if is_search_match {
            t.surfaces.panel
        } else {
            t.surfaces.canvas
        };

        let layout = row.layout.clone();
        let lane_colors = tone.graph_lanes;
        let warning_color = t.feedback.warning;
        let review_color = t.workflow.review;
        let graph_cell = div()
            .id(("git-graph-lanes", list_ix))
            .test_support()
            .w(px(columns.width))
            .h(px(ROW_HEIGHT))
            .flex_shrink_0()
            .relative()
            .overflow_hidden()
            .when(columns.max_offset > 0., |cell| {
                cell.on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                    let delta = event.delta.pixel_delta(px(LANE_WIDTH));
                    let dx = if event.modifiers.shift && delta.x == px(0.) {
                        delta.y
                    } else {
                        delta.x
                    };
                    if dx != px(0.) {
                        this.pan_git_graph(-f32::from(dx), columns.max_offset, cx);
                        cx.stop_propagation();
                    }
                }))
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        paint_graph_cell(
                            bounds,
                            &layout,
                            columns.filtered,
                            row_bg,
                            &lane_colors,
                            warning_color,
                            review_color,
                            window,
                        );
                    },
                )
                .absolute()
                .left(px(-columns.offset))
                .top_0()
                .w(px(columns.width + columns.max_offset))
                .h_full(),
            );

        let lane_color = tone.graph_lanes[row.layout.node_color % tone.graph_lanes.len()];

        match &row.kind {
            GitGraphRowKind::Uncommitted(summary) => {
                let detail = format_uncommitted_counts(*summary);
                let mut row_el = GraphColumns::row()
                    .id(("git-graph-row", list_ix))
                    .test_support()
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .bg(row_bg)
                    .hover(move |s| {
                        s.bg(if is_selected {
                            tone.list_selected
                        } else {
                            tone.hover
                        })
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.focus(&this.git_graph.list_focus, cx);
                            this.select_git_graph_row(SelectedGraphRow::Uncommitted, false, cx);
                        }),
                    )
                    .child(graph_cell)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(style::tag("Working tree", t.feedback.warning, cx))
                            .child(
                                style::SECONDARY
                                    .apply(div())
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text.primary)
                                    .child(style::observed_text(format!(
                                        "Uncommitted Changes ({detail})"
                                    ))),
                            ),
                    );
                if columns.show_author {
                    row_el = row_el.child(div().w(px(GraphColumns::AUTHOR_WIDTH)).flex_shrink_0());
                }
                if columns.show_date {
                    row_el = row_el.child(
                        style::meta()
                            .w(px(GraphColumns::DATE_WIDTH))
                            .flex_shrink_0()
                            .text_color(t.text.muted)
                            .child("Local"),
                    );
                }
                row_el = row_el.when(columns.show_sha, |row| {
                    row.child(
                        style::mono()
                            .w(px(GraphColumns::SHA_WIDTH))
                            .flex_shrink_0()
                            .text_right()
                            .text_color(t.feedback.warning)
                            .child("DIRTY"),
                    )
                });
                row_el.into_any_element()
            }
            GitGraphRowKind::Commit(commit) => {
                let oid = commit.oid.clone();
                let badges = render_ref_badges(
                    &commit.refs,
                    &self.git_graph.query.ref_filter,
                    columns.badge_budget,
                    lane_color,
                    cx,
                );
                let rel_time = relative_unix_time(commit.committer_timestamp);
                let utc_time = format_unix_utc(commit.committer_timestamp);
                let subject_tooltip = format!(
                    "{}\n{} · {} · {}",
                    commit.subject, commit.short_oid, commit.author_name, utc_time
                );

                let mut row_el = GraphColumns::row()
                    .id(("git-graph-row", list_ix))
                    .test_support()
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .bg(row_bg)
                    .hover(move |s| {
                        s.bg(if is_selected {
                            tone.list_selected
                        } else {
                            tone.hover
                        })
                    })
                    .cursor_pointer()
                    .tooltip(move |w, cx| Tooltip::new(subject_tooltip.clone()).build(w, cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            window.focus(&this.git_graph.list_focus, cx);
                            this.select_git_graph_row(
                                SelectedGraphRow::Commit(oid.clone()),
                                event.modifiers.shift,
                                cx,
                            );
                        }),
                    )
                    .child(graph_cell)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .when(is_compare_base, |r| {
                                r.child(style::tag("Base", t.workflow.plan, cx))
                            })
                            .when(is_compare_target, |r| {
                                r.child(style::tag("Target", t.workflow.build, cx))
                            })
                            .children(badges)
                            .child(
                                style::SECONDARY
                                    .apply(div())
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(if commit.is_head || is_selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if commit.is_merge {
                                        t.text.secondary
                                    } else {
                                        t.text.primary
                                    })
                                    .child(style::observed_text(commit.subject.clone())),
                            ),
                    );
                if columns.show_author {
                    row_el = row_el.child(
                        style::meta()
                            .w(px(GraphColumns::AUTHOR_WIDTH))
                            .flex_shrink_0()
                            .truncate()
                            .text_color(t.text.muted)
                            .child(commit.author_name.clone()),
                    );
                }
                if columns.show_date {
                    row_el = row_el.child(
                        style::meta()
                            .w(px(GraphColumns::DATE_WIDTH))
                            .flex_shrink_0()
                            .truncate()
                            .text_color(t.text.muted)
                            .child(rel_time),
                    );
                }
                row_el = row_el.when(columns.show_sha, |row| {
                    row.child(
                        style::mono()
                            .w(px(GraphColumns::SHA_WIDTH))
                            .flex_shrink_0()
                            .text_right()
                            .text_color(if commit.is_head {
                                lane_color
                            } else {
                                t.text.muted
                            })
                            .child(style::observed_text(commit.short_oid.clone())),
                    )
                });
                row_el.into_any_element()
            }
        }
    }

    fn git_graph_detail_pane(
        &self,
        snapshot: &GitGraphSnapshot,
        avail_width: f32,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let height = self.git_graph.detail_height;
        let view = cx.entity().downgrade();

        let handle = resize_handle("git-graph-detail-resize", Axis::Vertical)
            .inside(HandleEdge::Leading)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    GlobalState::suppress_text_selection(cx);
                    let top = window.viewport_size().height - px(this.git_graph.detail_height);
                    this.git_graph.detail_drag_grab = event.position.y - top;
                }),
            )
            .on_drag(GraphDetailResize, move |_, _, window, cx| {
                let from_bottom = window.viewport_size().height - window.mouse_position().y;
                let _ = view.update(cx, |this, cx| {
                    this.resize_git_graph_detail(from_bottom, cx);
                });
                cx.new(|_| GraphDetailResize)
            })
            .on_double_click(cx.listener(|this, _, _, cx| {
                this.git_graph.detail_height = DETAIL_DEFAULT_HEIGHT;
                cx.notify();
            }));

        let content: AnyElement = if matches!(
            self.git_graph.selected,
            Some(SelectedGraphRow::Uncommitted)
        ) && !matches!(
            self.git_graph.compare,
            CompareState::Comparing { .. }
        ) {
            let summary = snapshot.uncommitted.unwrap_or(UncommittedSummary {
                staged_count: 0,
                unstaged_count: 0,
                untracked_count: 0,
                total_count: 0,
            });
            div()
                .id("git-graph-uncommitted-detail")
                .test_support()
                .flex_1()
                .min_h_0()
                .px(px(16.))
                .py(px(14.))
                .flex()
                .flex_col()
                .justify_center()
                .items_start()
                .gap(px(10.))
                .child(
                    style::HEADINGS[2]
                        .apply(div())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text.primary)
                        .child("Uncommitted working tree changes"),
                )
                .child(
                    style::SECONDARY
                        .apply(div())
                        .text_color(t.text.secondary)
                        .child(style::observed_text(format_uncommitted_counts(summary))),
                )
                .child(
                    ActionButton::new("git-graph-open-working-diff", ButtonRole::Secondary)
                        .size(ButtonSize::Action)
                        .icon(Icon::new(Lucide::FileDiff).size(px(13.)))
                        .label("Inspect working tree diff")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_git_diff(Some(GitDiffScope::All), window, cx);
                        })),
                )
                .into_any_element()
        } else {
            match &self.git_graph.detail {
                CommitDetailState::Idle => centered_state(
                    "git-graph-detail-empty",
                    "Select a commit",
                    Some(
                        "Click any commit to inspect its message, parents, and changed files. Shift+Click a second commit to compare.",
                    ),
                    None,
                    cx,
                ),
                CommitDetailState::Loading => centered_state(
                    "git-graph-detail-loading",
                    "Loading commit details…",
                    None,
                    None,
                    cx,
                ),
                CommitDetailState::Error(err) => centered_state(
                    "git-graph-detail-error",
                    "Couldn't load commit details",
                    Some(err.as_str()),
                    None,
                    cx,
                ),
                CommitDetailState::Commit(detail) => {
                    self.render_commit_detail_body(snapshot, detail, avail_width, cx)
                }
                CommitDetailState::Compare(cmp) => {
                    self.render_compare_detail_body(cmp, avail_width, cx)
                }
            }
        };

        div()
            .id("git-graph-detail-pane")
            .test_support()
            .relative()
            .flex_shrink_0()
            .w_full()
            .h(px(height))
            .flex()
            .flex_col()
            .bg(t.surfaces.panel)
            .border_t_1()
            .border_color(t.surfaces.border)
            .child(content)
            .child(handle)
            .into_any_element()
    }

    fn detail_split_resize_handle(&self, default_ratio: f32, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        resize_handle("git-graph-detail-split-resize", Axis::Horizontal)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    GlobalState::suppress_text_selection(cx);
                    let width = f32::from(window.viewport_size().width);
                    let avail = width - this.git_sidebar_width(width);
                    let workspace_left = px(width - avail);
                    let current_w = this.git_graph.detail_meta_width(avail, default_ratio);
                    let seam_x = workspace_left + px(current_w);
                    this.git_graph.detail_split_drag_grab = event.position.x - seam_x;
                }),
            )
            .on_drag(GraphDetailSplitResize, move |_, _, window, cx| {
                let width = f32::from(window.viewport_size().width);
                let mouse_x = window.mouse_position().x;
                let _ = view.update(cx, |this, cx| {
                    let avail = width - this.git_sidebar_width(width);
                    let workspace_left = px(width - avail);
                    this.resize_git_graph_detail_split(mouse_x - workspace_left, avail, cx);
                });
                cx.new(|_| GraphDetailSplitResize)
            })
            .on_double_click(cx.listener(|this, _, _, cx| {
                this.reset_git_graph_detail_split(cx);
            }))
            .into_any_element()
    }

    fn diff_file_rail_resize_handle(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        resize_handle("git-graph-diff-file-rail-resize", Axis::Horizontal)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    GlobalState::suppress_text_selection(cx);
                    let layout = this
                        .git_graph
                        .file_diff_layout(f32::from(window.viewport_size().width));
                    this.git_graph.diff_file_rail_drag_grab =
                        event.position.x - layout.code_bounds().0;
                }),
            )
            .on_drag(GraphDiffFileRailResize, move |_, _, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.resize_git_graph_diff_file_rail(window.mouse_position().x, window, cx);
                });
                cx.new(|_| GraphDiffFileRailResize)
            })
            .on_double_click(cx.listener(|this, _, _, cx| {
                this.reset_git_graph_diff_file_rail(cx);
            }))
            .into_any_element()
    }

    fn render_commit_detail_body(
        &self,
        snapshot: &GitGraphSnapshot,
        detail: &Arc<GitCommitDetail>,
        avail_width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let side_by_side = avail_width >= DETAIL_SIDE_BY_SIDE_WIDTH;

        let sha_for_copy = detail.oid.clone();
        let sha_for_tooltip = detail.oid.clone();
        let sha_copied = self.git_graph.copy_feedback.is_active(GraphCopyTarget::Sha);
        let full_message = if detail.body.is_empty() {
            detail.subject.clone()
        } else {
            format!("{}\n\n{}", detail.subject, detail.body)
        };
        let msg_copied = self
            .git_graph
            .copy_feedback
            .is_active(GraphCopyTarget::Message);
        let base_oid_for_cmp = detail.oid.clone();
        let base_short_for_cmp = detail.short_oid.clone();

        let author_line = format!(
            "{} <{}> · {}",
            detail.author_name,
            detail.author_email,
            format_unix_utc(detail.author_timestamp)
        );
        let committer_differs = detail.committer_name != detail.author_name
            || detail.committer_email != detail.author_email
            || detail.committer_timestamp != detail.author_timestamp;

        let commit_refs: Vec<GitRef> = snapshot
            .rows
            .iter()
            .find_map(|r| r.commit().filter(|c| c.oid == detail.oid))
            .map(|c| c.refs.clone())
            .unwrap_or_default();

        let parents_row = if detail.parents.is_empty() {
            None
        } else {
            Some(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .child(style::meta().text_color(t.text.muted).child(
                        if detail.parents.len() == 1 {
                            "Parent:"
                        } else {
                            "Parents:"
                        },
                    ))
                    .children(detail.parents.iter().enumerate().map(|(i, p_oid)| {
                        let short = &p_oid[..p_oid.len().min(7)];
                        let target_oid = p_oid.clone();
                        Button::new(("git-graph-parent", i))
                            .ghost()
                            .xsmall()
                            .h(px(20.))
                            .px(px(6.))
                            .bg(t.surfaces.canvas)
                            .border_1()
                            .border_color(tone.hairline)
                            .label(short.to_owned())
                            .tooltip(format!("Jump to parent commit {p_oid}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.jump_to_git_graph_oid(&target_oid, window, cx);
                            }))
                    })),
            )
        };

        let meta_width = self
            .git_graph
            .detail_meta_width(avail_width, DETAIL_SPLIT_COMMIT_DEFAULT);

        let meta_col = div()
            .id("git-graph-detail-meta")
            .test_support()
            .when(side_by_side, |d| {
                d.w(px(meta_width)).flex_shrink_0().h_full()
            })
            .when(!side_by_side, |d| {
                d.w_full()
                    .max_h(px(110.))
                    .border_b_1()
                    .border_color(tone.hairline)
            })
            .overflow_y_scroll()
            .track_scroll(&self.git_graph.detail_msg_scroll)
            .px(px(14.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        style::mono()
                            .id("git-graph-detail-sha")
                            .test_support()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(style::RADIUS_S))
                            .bg(t.surfaces.canvas)
                            .border_1()
                            .border_color(tone.hairline)
                            .text_color(t.text.primary)
                            .tooltip(move |w, cx| {
                                Tooltip::new(sha_for_tooltip.clone()).build(w, cx)
                            })
                            .child(style::observed_text(detail.short_oid.clone())),
                    )
                    .child(
                        style::copy_button(
                            "git-graph-copy-sha",
                            sha_copied,
                            "Copy commit SHA",
                            "SHA copied",
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(sha_for_copy.clone()));
                            this.git_graph
                                .copy_feedback
                                .trigger(GraphCopyTarget::Sha, cx, |w| {
                                    &mut w.git_graph.copy_feedback
                                });
                        })),
                    )
                    .child(
                        style::copy_button(
                            "git-graph-copy-message",
                            msg_copied,
                            "Copy commit message",
                            "Message copied",
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(full_message.clone()));
                            this.git_graph.copy_feedback.trigger(
                                GraphCopyTarget::Message,
                                cx,
                                |w| &mut w.git_graph.copy_feedback,
                            );
                        })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("git-graph-start-compare")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(Lucide::GitCompareArrows).size(px(12.)))
                            .label("Compare…")
                            .tooltip("Compare this commit with another commit (or Shift+Click)")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.begin_git_graph_compare_pick(
                                    base_oid_for_cmp.clone(),
                                    base_short_for_cmp.clone(),
                                    cx,
                                );
                            })),
                    ),
            )
            .when(!commit_refs.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(4.))
                        .children(render_ref_badges(
                            &commit_refs,
                            &self.git_graph.query.ref_filter,
                            meta_width - 32.,
                            t.workflow.build,
                            cx,
                        )),
                )
            })
            .child(
                style::CHROME
                    .apply(div())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text.primary)
                    .child(style::observed_text(detail.subject.clone())),
            )
            .when(!detail.body.is_empty(), |col| {
                col.child(
                    style::SECONDARY
                        .apply(div())
                        .text_color(t.text.secondary)
                        .child(style::observed_text(detail.body.clone())),
                )
            })
            .child(
                style::meta()
                    .text_color(t.text.muted)
                    .child(format!("Author: {author_line}")),
            )
            .when(committer_differs, |col| {
                col.child(style::meta().text_color(t.text.muted).child(format!(
                    "Committer: {} <{}> · {}",
                    detail.committer_name,
                    detail.committer_email,
                    format_unix_utc(detail.committer_timestamp)
                )))
            })
            .children(parents_row);

        let (total_add, total_del) = detail.totals();
        let split_handle =
            side_by_side.then(|| self.detail_split_resize_handle(DETAIL_SPLIT_COMMIT_DEFAULT, cx));
        let files_col = self.render_detail_files_list(
            &detail.files,
            total_add,
            total_del,
            None,
            split_handle,
            cx,
        );

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .when(!side_by_side, |d| d.flex_col())
            .child(meta_col)
            .child(files_col)
            .into_any_element()
    }

    fn render_compare_detail_body(
        &self,
        cmp: &Arc<GitCompareDetail>,
        avail_width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let side_by_side = avail_width >= DETAIL_SIDE_BY_SIDE_WIDTH;

        let meta_width = self
            .git_graph
            .detail_meta_width(avail_width, DETAIL_SPLIT_COMPARE_DEFAULT);

        let summary_col = div()
            .id("git-graph-compare-meta")
            .test_support()
            .when(side_by_side, |d| {
                d.w(px(meta_width)).flex_shrink_0().h_full()
            })
            .when(!side_by_side, |d| {
                d.w_full().border_b_1().border_color(tone.hairline)
            })
            .px(px(14.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                style::LABEL
                    .apply(div())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text.primary)
                    .child("Comparing commits"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(style::tag("Base", t.workflow.plan, cx))
                            .child(
                                style::mono()
                                    .text_color(t.text.primary)
                                    .child(cmp.base_short.clone()),
                            )
                            .child(
                                style::meta()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.text.secondary)
                                    .child(cmp.base_subject.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(style::tag("Target", t.workflow.build, cx))
                            .child(
                                style::mono()
                                    .text_color(t.text.primary)
                                    .child(cmp.target_short.clone()),
                            )
                            .child(
                                style::meta()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.text.secondary)
                                    .child(cmp.target_subject.clone()),
                            ),
                    ),
            );

        let (total_add, total_del) = cmp.totals();
        let split_handle =
            side_by_side.then(|| self.detail_split_resize_handle(DETAIL_SPLIT_COMPARE_DEFAULT, cx));
        let files_col =
            self.render_detail_files_list(&cmp.files, total_add, total_del, None, split_handle, cx);

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .when(!side_by_side, |d| d.flex_col())
            .child(summary_col)
            .child(files_col)
            .into_any_element()
    }

    fn render_detail_files_list(
        &self,
        files: &[GitCommitFile],
        total_add: usize,
        total_del: usize,
        selected_path: Option<&str>,
        split_handle: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = palette(cx);
        let tone = tones(cx);
        let tree = CommitFileTree::from_files(files);
        let tree_mode = self.git_graph.files_view_mode == CommitFilesViewMode::Tree;
        let has_folders = tree.has_folders();
        let any_expanded = tree.has_any_expanded(&self.git_graph.collapsed_dirs);

        let count_label = if files.len() == 1 {
            "1 changed file".to_owned()
        } else {
            format!("{} changed files", files.len())
        };

        let header = div()
            .flex_shrink_0()
            .px(px(12.))
            .py(px(4.))
            .min_h(px(30.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_b_1()
            .border_color(tone.hairline)
            .child(
                style::meta()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text.secondary)
                    .child(style::observed_text(count_label)),
            )
            .child(div().flex_1())
            .when(total_add > 0, |row| {
                row.child(
                    style::meta()
                        .flex_shrink_0()
                        .text_color(t.feedback.success)
                        .child(format!("+{total_add}")),
                )
            })
            .when(total_del > 0, |row| {
                row.child(
                    style::meta()
                        .flex_shrink_0()
                        .text_color(t.feedback.error)
                        .child(format!("−{total_del}")),
                )
            })
            .when(tree_mode && has_folders, |row| {
                row.child(
                    style::icon_button(
                        "git-graph-files-toggle-collapse",
                        if any_expanded {
                            Lucide::ChevronsDownUp
                        } else {
                            Lucide::ChevronsUpDown
                        },
                        if any_expanded {
                            "Collapse all folders"
                        } else {
                            "Expand all folders"
                        },
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_all_git_graph_folders(cx);
                    })),
                )
            })
            .when(!files.is_empty(), |row| {
                row.child(
                    style::icon_button(
                        "git-graph-files-toggle-view",
                        if tree_mode {
                            Lucide::ListTree
                        } else {
                            Lucide::List
                        },
                        if tree_mode {
                            "Switch to flat file list"
                        } else {
                            "Switch to file tree"
                        },
                    )
                    .selected(tree_mode)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.git_graph.files_view_mode = match this.git_graph.files_view_mode {
                            CommitFilesViewMode::Tree => CommitFilesViewMode::List,
                            CommitFilesViewMode::List => CommitFilesViewMode::Tree,
                        };
                        cx.notify();
                    })),
                )
            });

        let mut list = div()
            .id("git-graph-detail-files")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.git_graph.detail_files_scroll)
            .p(px(6.))
            .flex()
            .flex_col()
            .gap(px(if tree_mode { 0. } else { 2. }));

        if files.is_empty() {
            list = list.child(
                style::meta()
                    .px(px(8.))
                    .py(px(10.))
                    .text_color(t.text.muted)
                    .child("No files changed."),
            );
        } else if tree_mode {
            list = list.children(self.render_commit_file_tree_rows(
                files,
                &tree,
                selected_path,
                "git-graph-detail-folder",
                "git-graph-detail-file",
                DETAIL_TREE_INDENT,
                true,
                cx,
            ));
        } else {
            for (idx, file) in files.iter().enumerate() {
                let is_selected = selected_path == Some(file.repo_path.as_str());
                let ink = status_color(file.status, cx);
                let (dir, name) = split_display_path(&file.display_path);
                let tooltip = match &file.old_display_path {
                    Some(old) if old != &file.display_path => {
                        format!("{old} → {}\n{}", file.display_path, file.status.label())
                    }
                    _ => format!("{}\n{}", file.display_path, file.status.label()),
                };
                let clicked_file = file.clone();
                list = list.child(
                    Button::new(("git-graph-detail-file", idx))
                        .ghost()
                        .small()
                        .w_full()
                        .h(px(if dir.is_some() { 38. } else { 28. }))
                        .px(px(8.))
                        .justify_start()
                        .selected(is_selected)
                        .when(is_selected, |b| b.bg(tone.list_selected))
                        .tooltip(tooltip)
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
                                        .child(file.status.badge()),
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
                                                .text_color(t.text.primary)
                                                .child(style::observed_text(name.to_owned())),
                                        )
                                        .children(dir.map(|parent| {
                                            style::meta()
                                                .w_full()
                                                .truncate()
                                                .text_color(t.text.muted)
                                                .child(middle_path(
                                                    parent,
                                                    DETAIL_PARENT_PATH_CHARS,
                                                ))
                                        })),
                                )
                                .child(line_stats_view(file.stats, cx)),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_git_graph_file_diff(clicked_file.clone(), window, cx);
                        })),
                );
            }
        }

        div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .child(list)
            .children(split_handle)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_commit_file_tree_rows(
        &self,
        files: &[GitCommitFile],
        tree: &CommitFileTree,
        selected_path: Option<&str>,
        folder_id_prefix: &'static str,
        file_id_prefix: &'static str,
        indent: TreeIndent,
        show_stats: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = palette(cx);
        let tone = tones(cx);
        let folder_ids: HashMap<String, usize> = tree
            .all_folder_keys()
            .into_iter()
            .enumerate()
            .map(|(i, k)| (k, i))
            .collect();
        let rows = tree.flatten(&self.git_graph.collapsed_dirs);
        let mut elements = Vec::with_capacity(rows.len());

        for row in rows {
            let depth = row.depth;
            match row.kind {
                CommitFileTreeRowKind::Folder {
                    key,
                    segments,
                    expanded,
                    file_count,
                } => {
                    let folder_ix = folder_ids.get(&key).copied().unwrap_or(0);
                    let label = segments.join(" / ");
                    let tooltip = format!(
                        "{key} ({file_count} {})",
                        if file_count == 1 { "file" } else { "files" }
                    );
                    let toggle_key = key.clone();
                    elements.push(
                        div()
                            .id((folder_id_prefix, folder_ix))
                            .test_support()
                            .aria_label(label.clone())
                            .when(selected_path.is_some(), |row| {
                                row.focusable()
                                    .tab_stop(true)
                                    .role(accesskit::Role::Button)
                                    .aria_expanded(expanded)
                                    .focus_visible(move |s| s.border_1().border_color(tone.focus))
                            })
                            .relative()
                            .w_full()
                            .h(px(TreeIndent::ROW_HEIGHT))
                            .px(px(TreeIndent::INSET))
                            .rounded(px(style::RADIUS_S))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(tone.hover))
                            .tooltip(move |w, cx| Tooltip::new(tooltip.clone()).build(w, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_git_graph_folder(toggle_key.clone(), cx);
                            }))
                            .children(indent.guides(depth, tone.hairline))
                            .when(depth > 0, |r| {
                                r.child(div().w(px(indent.width(depth))).flex_shrink_0())
                            })
                            .child(
                                div()
                                    .w(px(TreeIndent::DISCLOSURE))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(if expanded {
                                            Lucide::ChevronDown
                                        } else {
                                            Lucide::ChevronRight
                                        })
                                        .size(px(TreeIndent::DISCLOSURE))
                                        .text_color(t.text.muted),
                                    ),
                            )
                            .child(
                                Icon::new(if expanded {
                                    Lucide::FolderOpen
                                } else {
                                    Lucide::Folder
                                })
                                .size(px(TreeIndent::FILE_ICON))
                                .ml(px(TreeIndent::ICON_GAP))
                                .flex_shrink_0()
                                .text_color(t.text.muted),
                            )
                            .child(
                                style::SECONDARY
                                    .apply(div())
                                    .flex_1()
                                    .min_w_0()
                                    .ml(px(5.))
                                    .truncate()
                                    .text_color(t.text.primary)
                                    .child(style::observed_text(label)),
                            )
                            .when(!expanded, |r| {
                                r.child(
                                    style::meta()
                                        .flex_shrink_0()
                                        .ml(px(6.))
                                        .text_color(t.text.muted)
                                        .child(format!("{file_count}")),
                                )
                            })
                            .into_any_element(),
                    );
                }
                CommitFileTreeRowKind::File { file_index, name } => {
                    let Some(file) = files.get(file_index) else {
                        continue;
                    };
                    let is_selected = selected_path == Some(file.repo_path.as_str());
                    let ink = status_color(file.status, cx);
                    let tooltip = match &file.old_display_path {
                        Some(old) if old != &file.display_path => {
                            format!("{old} → {}\n{}", file.display_path, file.status.label())
                        }
                        _ => format!("{}\n{}", file.display_path, file.status.label()),
                    };
                    let clicked_file = file.clone();
                    elements.push(
                        div()
                            .id((file_id_prefix, file_index))
                            .test_support()
                            .aria_label(file.display_path.clone())
                            .when(selected_path.is_some(), |row| {
                                row.focusable()
                                    .tab_stop(true)
                                    .role(accesskit::Role::Button)
                                    .focus_visible(move |s| s.border_1().border_color(tone.focus))
                            })
                            .relative()
                            .w_full()
                            .h(px(TreeIndent::ROW_HEIGHT))
                            .px(px(TreeIndent::INSET))
                            .rounded(px(style::RADIUS_S))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .when(is_selected, |r| r.bg(tone.list_selected))
                            .hover(move |s| {
                                s.bg(if is_selected {
                                    tone.list_selected
                                } else {
                                    tone.hover
                                })
                            })
                            .tooltip(move |w, cx| Tooltip::new(tooltip.clone()).build(w, cx))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_git_graph_file_diff(clicked_file.clone(), window, cx);
                            }))
                            .children(indent.guides(depth, tone.hairline))
                            .when(depth > 0, |r| {
                                r.child(div().w(px(indent.width(depth))).flex_shrink_0())
                            })
                            .child(div().w(px(TreeIndent::DISCLOSURE)).flex_shrink_0())
                            .child(
                                Icon::new(Lucide::File)
                                    .size(px(TreeIndent::FILE_ICON))
                                    .ml(px(TreeIndent::ICON_GAP))
                                    .flex_shrink_0()
                                    .text_color(t.text.muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .ml(px(5.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        style::SECONDARY
                                            .apply(div())
                                            .min_w_0()
                                            .truncate()
                                            .text_color(ink)
                                            .child(style::observed_text(name)),
                                    )
                                    .children(
                                        show_stats
                                            .then(|| tree_line_stats_view(file.stats, cx))
                                            .flatten(),
                                    ),
                            )
                            .child(
                                style::mono()
                                    .w(px(14.))
                                    .ml(px(6.))
                                    .flex_shrink_0()
                                    .text_center()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ink)
                                    .child(file.status.badge()),
                            )
                            .into_any_element(),
                    );
                }
            }
        }

        elements
    }

    pub(super) fn sync_git_graph_file_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.git_graph.file_diff_open() {
            // A background graph refresh can invalidate the focused file.
            if self.git_graph.file_diff_focus.contains_focused(window, cx) {
                let focus = if self
                    .git_graph
                    .snapshot()
                    .is_some_and(|s| !s.rows.is_empty())
                {
                    &self.git_graph.list_focus
                } else {
                    &self.window_focus
                };
                window.focus(focus, cx);
            }
            return;
        }
        if self.git_graph.diff_navigation() == Some(GraphDiffNavigation::Files)
            && !self
                .git_graph
                .file_diff_layout(f32::from(window.viewport_size().width))
                .files_float()
        {
            self.dismiss_git_graph_diff_navigation(window, cx);
        }
    }

    fn git_graph_diff_dismiss_area(&self, cx: &mut Context<Self>) -> Div {
        // Consume the first outside press (including a press on a resize handle)
        // and keep wheel input out of the diff until navigation is dismissed.
        div()
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                this.dismiss_git_graph_diff_navigation(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }))
    }

    fn git_graph_file_diff_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_svg_diff_scale(DiffSplitTarget::Graph, window, cx);
        let t = palette(cx);
        let tone = tones(cx);
        let Some(overlay) = self.git_graph.file_diff.as_ref() else {
            return div().into_any_element();
        };
        let svg_info = self
            .git_graph
            .svg_diff()
            .map(|svg| (svg.mode, svg.can_preview(), svg.auto_fell_back));
        let svg_preview_active = matches!(svg_info, Some((SvgDiffViewMode::Preview, _, _)));

        let layout = self
            .git_graph
            .file_diff_layout(f32::from(window.viewport_size().width));
        let files = self.git_graph.current_detail_files();
        let selected_file = files.iter().find(|f| f.repo_path == overlay.selected_path);

        let context_badge = match &self.git_graph.detail {
            CommitDetailState::Commit(c) => c.short_oid.clone(),
            CommitDetailState::Compare(cmp) => format!("{}..{}", cmp.base_short, cmp.target_short),
            _ => "Commit".into(),
        };

        let (has_loaded, can_toggle_context, fallback_context, loaded_counts) = match &overlay.diff
        {
            CommitFileDiffLoad::Loaded {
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

        let (additions, deletions) = loaded_counts
            .or_else(|| {
                selected_file
                    .and_then(|f| f.stats)
                    .filter(|s| !s.binary)
                    .map(|s| (s.additions, s.deletions))
            })
            .unwrap_or((0, 0));

        let path = selected_file.map_or(overlay.selected_path.as_str(), |f| &f.display_path);
        let (dir, name) = split_display_path(path);
        let mut prefix = selected_file
            .and_then(|f| f.old_display_path.as_deref())
            .filter(|old| *old != path)
            .map_or_else(String::new, |old| format!("{old} → "));
        if let Some(dir) = dir {
            prefix.push_str(dir);
            prefix.push('/');
        }
        let path_tooltip = format!("{prefix}{name}");
        let wide_header = layout.workspace_width >= 900.;

        let svg_toggle = svg_info.map(|(svg_mode, can_preview, _)| {
            render_svg_diff_mode_toggle(
                "git-graph-diff-svg-preview",
                "git-graph-diff-svg-code",
                svg_mode,
                can_preview,
                cx.listener(|this, _, _, cx| {
                    this.set_git_graph_file_diff_svg_mode(SvgDiffViewMode::Preview, cx);
                }),
                cx.listener(|this, _, _, cx| {
                    this.set_git_graph_file_diff_svg_mode(SvgDiffViewMode::Code, cx);
                }),
                cx,
            )
        });

        let controls = (!svg_preview_active).then(|| {
            render_diff_controls(
                DiffControlIds {
                    prev: "git-graph-diff-prev-change",
                    next: "git-graph-diff-next-change",
                    context: "git-graph-diff-toggle-context",
                    wrap: "git-graph-diff-toggle-wrap",
                    split: "git-graph-diff-mode-split",
                    unified: "git-graph-diff-mode-unified",
                },
                has_loaded,
                can_toggle_context,
                overlay.context_expanded,
                overlay.soft_wrap,
                overlay.mode,
                cx.listener(|this, _, _, cx| this.step_git_graph_file_diff_change(false, cx)),
                cx.listener(|this, _, _, cx| this.step_git_graph_file_diff_change(true, cx)),
                cx.listener(|this, _, _, cx| this.toggle_git_graph_file_diff_context(cx)),
                cx.listener(|this, _, _, cx| {
                    if let Some(o) = this.git_graph.file_diff.as_mut() {
                        o.soft_wrap = !o.soft_wrap;
                        cx.notify();
                    }
                }),
                cx.listener(|this, _, _, cx| {
                    this.set_git_graph_file_diff_mode(DiffMode::Split, cx)
                }),
                cx.listener(|this, _, _, cx| {
                    this.set_git_graph_file_diff_mode(DiffMode::Unified, cx)
                }),
                cx,
            )
        });

        let navigation = self.git_graph.diff_navigation();
        let files_expanded =
            layout.rail_width > 0. || navigation == Some(GraphDiffNavigation::Files);
        let files_button = layout.has_files_button().then(|| {
            Button::new("git-graph-diff-toggle-files")
                .ghost()
                .small()
                .h(px(28.))
                .px(px(8.))
                .flex_shrink_0()
                .label(format!("Files {}", layout.file_count))
                .aria_expanded(files_expanded)
                .selected(files_expanded)
                .tooltip(if files_expanded {
                    "Hide changed files"
                } else {
                    "Show changed files"
                })
                .on_click(
                    cx.listener(|this, _, window, cx| this.toggle_git_graph_diff_files(window, cx)),
                )
        });
        let header_tail = div()
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(style::tag(context_badge, t.workflow.plan, cx))
            .when(wide_header, |row| {
                row.children(
                    selected_file
                        .map(|f| style::tag(f.status.label(), status_color(f.status, cx), cx)),
                )
            })
            .child(
                style::mono()
                    .id("git-graph-diff-active-path")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .text_color(t.text.primary)
                    .aria_label(path_tooltip.clone())
                    .tooltip(move |w, cx| Tooltip::new(path_tooltip.clone()).build(w, cx))
                    // The directory (and rename source) yields space before the filename.
                    .when(!prefix.is_empty(), |path| {
                        path.child(div().min_w_0().truncate().child(prefix))
                    })
                    .child(
                        div()
                            .id("git-graph-diff-active-filename")
                            .test_support()
                            .max_w_full()
                            .flex_shrink_0()
                            .truncate()
                            .child(style::observed_text(name.to_owned())),
                    ),
            )
            .when(wide_header && (additions > 0 || deletions > 0), |row| {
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
            .when(
                wide_header && !svg_preview_active && fallback_context,
                |row| row.child(style::tag("3-line context", t.text.muted, cx)),
            )
            .children(svg_toggle)
            .children(controls)
            .children(navigation.map(|_| self.git_graph_diff_dismiss_area(cx)));

        let header = div()
            .id("git-graph-file-diff-header")
            .test_support()
            .flex_shrink_0()
            .min_h(px(44.))
            .px(px(12.))
            .py(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(t.surfaces.canvas)
            .border_b_1()
            .border_color(tone.hairline)
            .child(
                Button::new("git-graph-back-to-graph")
                    .ghost()
                    .small()
                    .h(px(28.))
                    .px(px(8.))
                    .flex_shrink_0()
                    .icon(Icon::new(Lucide::ArrowLeft).size(px(14.)))
                    .label("Graph")
                    .tooltip(if navigation.is_some() {
                        "Close navigation (Esc)"
                    } else {
                        "Back to commit graph (Esc)"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.back_from_git_graph_file_diff(window, cx);
                    })),
            )
            .children(files_button)
            .child(header_tail);

        let (_, surface_width) = layout.code_bounds();
        let fallback_banner = svg_info
            .is_some_and(|(mode, _, fell_back)| mode == SvgDiffViewMode::Code && fell_back)
            .then(|| svg_fallback_banner("git-graph-diff-svg-fallback", cx));

        let diff_body: AnyElement = match &overlay.diff {
            CommitFileDiffLoad::Loaded { svg: Some(svg), .. }
                if svg.mode == SvgDiffViewMode::Preview =>
            {
                render_svg_diff_surface(
                    "git-graph-diff-svg-surface",
                    svg,
                    surface_width,
                    cx.listener(|this, _, _, cx| {
                        this.set_git_graph_file_diff_svg_mode(SvgDiffViewMode::Code, cx);
                    }),
                    cx,
                )
            }
            CommitFileDiffLoad::Loaded {
                state,
                full_context,
                ..
            } => self.render_diff_surface(
                "git-graph-diff-surface",
                "git-graph-diff-split-resize",
                DiffSplitTarget::Graph,
                state,
                *full_context,
                overlay.soft_wrap,
                window,
                cx,
            ),
            CommitFileDiffLoad::Loading { .. } => centered_state(
                "git-graph-diff-empty",
                "Loading diff…",
                Some(overlay.selected_path.as_str()),
                None,
                cx,
            ),
            CommitFileDiffLoad::Empty(msg) => centered_state(
                "git-graph-diff-empty",
                "No changes to show",
                Some(msg.as_str()),
                None,
                cx,
            ),
            CommitFileDiffLoad::Notice { svg: Some(svg), .. }
                if svg.mode == SvgDiffViewMode::Preview =>
            {
                render_svg_diff_surface(
                    "git-graph-diff-svg-surface",
                    svg,
                    surface_width,
                    cx.listener(|this, _, _, cx| {
                        this.set_git_graph_file_diff_svg_mode(SvgDiffViewMode::Code, cx);
                    }),
                    cx,
                )
            }
            CommitFileDiffLoad::Notice { message, .. } => centered_state(
                "git-graph-diff-empty",
                "Diff unavailable",
                Some(message.as_str()),
                None,
                cx,
            ),
            CommitFileDiffLoad::Error(err) => centered_state(
                "git-graph-diff-empty",
                "Couldn't load commit diff",
                Some(err.as_str()),
                None,
                cx,
            ),
        };

        let show_file_rail = layout.rail_width > 0.;
        let rail_handle = show_file_rail.then(|| self.diff_file_rail_resize_handle(cx));

        let file_rail = |rail_width, cx: &mut Context<Self>| {
            let tree_mode = self.git_graph.files_view_mode == CommitFilesViewMode::Tree;
            let mut rail = div()
                .id("git-graph-diff-file-rail")
                .test_support()
                .w(px(rail_width))
                .h_full()
                .flex_shrink_0()
                .overflow_y_scroll()
                .track_scroll(&overlay.file_list_scroll)
                .bg(t.surfaces.panel)
                .p(px(6.))
                .flex()
                .flex_col()
                .gap(px(if tree_mode { 0. } else { 2. }));
            if tree_mode {
                let tree = CommitFileTree::from_files(files);
                rail = rail.children(self.render_commit_file_tree_rows(
                    files,
                    &tree,
                    Some(overlay.selected_path.as_str()),
                    "git-graph-diff-rail-folder",
                    "git-graph-diff-rail-file",
                    TreeIndent::COMPACT,
                    false,
                    cx,
                ));
            } else {
                for (idx, file) in files.iter().enumerate() {
                    let is_sel = file.repo_path == overlay.selected_path;
                    let ink = status_color(file.status, cx);
                    let (_, name) = split_display_path(&file.display_path);
                    let clicked = file.clone();
                    rail = rail.child(
                        Button::new(("git-graph-diff-rail-file", idx))
                            .ghost()
                            .xsmall()
                            .w_full()
                            .h(px(26.))
                            .px(px(6.))
                            .justify_start()
                            .selected(is_sel)
                            .when(is_sel, |b| b.bg(tone.list_selected))
                            .tooltip(file.display_path.clone())
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        style::mono()
                                            .w(px(12.))
                                            .flex_shrink_0()
                                            .text_center()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(ink)
                                            .child(file.status.badge()),
                                    )
                                    .child(
                                        style::SECONDARY
                                            .apply(div())
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(t.text.primary)
                                            .child(name.to_owned()),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_git_graph_file_diff(clicked.clone(), window, cx);
                            })),
                    );
                }
            }
            rail
        };
        let docked_files = show_file_rail.then(|| file_rail(layout.rail_width, cx));
        let floating_panel = match navigation {
            Some(GraphDiffNavigation::Branches) => Some(self.git_graph_sidebar(style::SIDEBAR, cx)),
            Some(GraphDiffNavigation::Files) => {
                Some(file_rail(style::SIDEBAR, cx).into_any_element())
            }
            None => None,
        };

        div()
            .id("git-graph-file-diff-workspace")
            .test_support()
            .track_focus(&self.git_graph.file_diff_focus)
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(t.surfaces.canvas)
            .on_drag_move(cx.listener(
                |this, event: &DragMoveEvent<GraphDiffFileRailResize>, window, cx| {
                    this.resize_git_graph_diff_file_rail(event.event.position.x, window, cx);
                },
            ))
            .child(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .children(docked_files)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .children(fallback_banner)
                            .child(diff_body)
                            .children(rail_handle),
                    )
                    .when_some(floating_panel, |body, panel| {
                        body.child(self.git_graph_diff_dismiss_area(cx)).child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(style::SIDEBAR))
                                .occlude()
                                .shadow_lg()
                                .tab_group()
                                .child(panel)
                                .focus_trap(
                                    "git-graph-diff-navigation",
                                    &self.git_graph.diff_navigation_focus,
                                )
                                .test_support(),
                        )
                    }),
            )
            .into_any_element()
    }
}

fn tree_line_stats_view(stats: Option<FileLineStats>, cx: &App) -> Option<Div> {
    let FileLineStats {
        additions,
        deletions,
        binary,
    } = stats?;
    let t = palette(cx);
    if binary {
        return Some(
            style::meta()
                .flex_shrink_0()
                .text_color(t.text.muted)
                .child("( BIN )"),
        );
    }
    if additions == 0 && deletions == 0 {
        return None;
    }
    let mut el = style::meta()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(3.))
        .child(div().text_color(t.text.muted).child("("));
    if additions > 0 {
        el = el.child(
            div()
                .text_color(t.feedback.success)
                .child(format!("+{additions}")),
        );
    }
    if additions > 0 && deletions > 0 {
        el = el.child(div().text_color(t.text.muted).child("|"));
    }
    if deletions > 0 {
        el = el.child(
            div()
                .text_color(t.feedback.error)
                .child(format!("−{deletions}")),
        );
    }
    Some(el.child(div().text_color(t.text.muted).child(")")))
}

fn format_uncommitted_counts(s: UncommittedSummary) -> String {
    let mut parts = Vec::new();
    if s.staged_count > 0 {
        parts.push(format!("{} staged", s.staged_count));
    }
    if s.unstaged_count > 0 {
        parts.push(format!("{} unstaged", s.unstaged_count));
    }
    if s.untracked_count > 0 {
        parts.push(format!("{} untracked", s.untracked_count));
    }
    if parts.is_empty() {
        format!("{} files", s.total_count)
    } else {
        parts.join(" · ")
    }
}

/// Only combine refs that actually point to this commit. If multiple remotes
/// share a local name, keep all but the paired one as separate badges.
fn render_ref_badges(
    refs: &[GitRef],
    filter: &GitGraphRefFilter,
    budget: f32,
    lane_color: Hsla,
    cx: &App,
) -> Vec<AnyElement> {
    if refs.is_empty() {
        return Vec::new();
    }
    let t = palette(cx);
    let tone = tones(cx);
    let mut remotes = HashMap::new();
    for r in refs {
        if r.kind == GitRefKind::RemoteBranch
            && let Some((prefix, name)) = r.name.split_once('/')
        {
            if filter.contains_ref(&r.full_name) {
                remotes.insert(name, (prefix, r));
            } else {
                remotes.entry(name).or_insert((prefix, r));
            }
        }
    }
    let mut paired = HashSet::new();
    let mut badges = Vec::new();
    for r in refs {
        let selected = filter.contains_ref(&r.full_name);
        if r.kind == GitRefKind::LocalBranch
            && let Some(&(prefix, remote)) = remotes.get(r.name.as_str())
        {
            paired.insert(remote.full_name.as_str());
            badges.push((
                r,
                format!("{} · {prefix}", r.name),
                format!("{}\n{}", r.name, remote.name),
                selected || filter.contains_ref(&remote.full_name),
            ));
        } else {
            badges.push((r, r.name.clone(), r.name.clone(), selected));
        }
    }
    badges.retain(|(r, ..)| !paired.contains(r.full_name.as_str()));
    badges.sort_by_key(|(_, _, _, selected)| !selected);
    // Estimate how many ref names will fit before reserving a +N overflow badge.
    const TYPICAL_BADGE_WIDTH: f32 = 108.;
    const MAX_VISIBLE_BADGES: usize = 3;
    const OVERFLOW_WIDTH: f32 = 42.;
    const MIN_BADGE_WIDTH: f32 = 64.;
    const MAX_BADGE_WIDTH: f32 = 160.;
    let count = ((budget / TYPICAL_BADGE_WIDTH) as usize)
        .clamp(1, MAX_VISIBLE_BADGES)
        .min(badges.len());
    let extra = badges.len() - count;
    let reserve = if extra > 0 { OVERFLOW_WIDTH } else { 0. };
    let badge_width =
        ((budget - reserve) / count as f32 - 5.).clamp(MIN_BADGE_WIDTH, MAX_BADGE_WIDTH);
    let mut elements = Vec::new();
    for (index, (r, label, tip, _)) in badges.iter().take(count).enumerate() {
        let kind = r.kind;
        let is_current = r.is_current;
        let tip = tip.clone();
        let (icon, fg, border, bg) = match kind {
            GitRefKind::Head => (
                Lucide::GitCommitHorizontal,
                lane_color,
                lane_color,
                t.surfaces.canvas.blend(lane_color.alpha(0.18)),
            ),
            GitRefKind::LocalBranch if is_current => (
                Lucide::GitBranch,
                lane_color,
                lane_color,
                t.surfaces.canvas.blend(lane_color.alpha(0.18)),
            ),
            GitRefKind::LocalBranch => (
                Lucide::GitBranch,
                t.text.primary,
                lane_color.alpha(0.55),
                t.surfaces.panel,
            ),
            GitRefKind::RemoteBranch => (
                Lucide::Cloud,
                t.text.secondary,
                tone.hairline,
                t.surfaces.panel,
            ),
            GitRefKind::Tag => (
                Lucide::Tag,
                t.workflow.review,
                t.workflow.review.alpha(0.6),
                t.surfaces.canvas.blend(t.workflow.review.alpha(0.14)),
            ),
            GitRefKind::Stash => (
                Lucide::Archive,
                t.text.secondary,
                tone.hairline,
                t.surfaces.panel,
            ),
        };
        elements.push(
            style::meta()
                .id(("git-graph-badge", index))
                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                .flex_shrink_0()
                .max_w(px(badge_width))
                .flex()
                .items_center()
                .gap(px(3.))
                .px(px(5.))
                .py(px(1.))
                .rounded(px(style::RADIUS_S))
                .bg(bg)
                .border_1()
                .border_color(border)
                .text_color(fg)
                .when(is_current, |pill| pill.font_weight(FontWeight::SEMIBOLD))
                .child(Icon::new(icon).size(px(10.)).flex_shrink_0())
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(style::observed_text(label.clone())),
                )
                .into_any_element(),
        );
    }

    if extra > 0 {
        let names = badges[count..]
            .iter()
            .map(|(_, _, tip, _)| tip.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        elements.push(
            style::meta()
                .id("git-graph-extra-refs")
                .test_support()
                .tooltip(move |w, cx| Tooltip::new(names.clone()).build(w, cx))
                .flex_shrink_0()
                .px(px(4.))
                .py(px(1.))
                .rounded(px(style::RADIUS_S))
                .bg(t.surfaces.panel)
                .border_1()
                .border_color(tone.hairline)
                .text_color(t.text.muted)
                .child(format!("+{extra}"))
                .into_any_element(),
        );
    }

    elements
}

#[allow(clippy::too_many_arguments)]
fn paint_graph_cell(
    bounds: Bounds<Pixels>,
    layout: &GraphRowLayout,
    filtered_mode: bool,
    row_bg: Hsla,
    lane_colors: &[Hsla; 8],
    warning_color: Hsla,
    review_color: Hsla,
    window: &mut Window,
) {
    let lane_x = |col: usize| -> Pixels {
        if filtered_mode {
            bounds.left() + bounds.size.width * 0.5
        } else {
            bounds.left() + px(GRAPH_PAD_X + col as f32 * LANE_WIDTH + LANE_WIDTH * 0.5)
        }
    };
    let y_top = bounds.top();
    let y_mid = bounds.top() + bounds.size.height * 0.5;
    let y_bottom = bounds.bottom();
    let half_h = bounds.size.height * 0.5;

    if !filtered_mode {
        for edge in &layout.edges {
            let color = if edge.dashed {
                warning_color
            } else {
                lane_colors[edge.color_index % lane_colors.len()]
            };
            let x_from = lane_x(edge.from_lane);
            let x_to = lane_x(edge.to_lane);

            let mut builder =
                PathBuilder::stroke(px(2.0)).with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: 2.0,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                }));
            if edge.dashed {
                builder = builder.dash_array(&[px(3.), px(3.)]);
            }

            match edge.kind {
                GraphEdgeKind::PassThrough => {
                    builder.move_to(point(x_from, y_top));
                    if edge.from_lane == edge.to_lane {
                        builder.line_to(point(x_from, y_bottom));
                    } else {
                        builder.line_to(point(x_from, y_mid));
                        builder.cubic_bezier_to(
                            point(x_to, y_bottom),
                            point(x_from, y_mid + half_h * 0.55),
                            point(x_to, y_bottom - half_h * 0.55),
                        );
                    }
                }
                GraphEdgeKind::IncomingMerge => {
                    builder.move_to(point(x_from, y_top));
                    if edge.from_lane == edge.to_lane {
                        builder.line_to(point(x_to, y_mid));
                    } else {
                        builder.cubic_bezier_to(
                            point(x_to, y_mid),
                            point(x_from, y_top + half_h * 0.6),
                            point(x_to, y_mid - half_h * 0.4),
                        );
                    }
                }
                GraphEdgeKind::OutgoingParent => {
                    builder.move_to(point(x_from, y_mid));
                    if edge.from_lane == edge.to_lane {
                        builder.line_to(point(x_to, y_bottom));
                    } else {
                        builder.cubic_bezier_to(
                            point(x_to, y_bottom),
                            point(x_from, y_mid + half_h * 0.4),
                            point(x_to, y_bottom - half_h * 0.6),
                        );
                    }
                }
            }

            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        }
    }

    // Paint commit node on top of edges with a background halo cutout for crisp separation.
    let cx_pt = lane_x(layout.node_lane);
    let node_color = lane_colors[layout.node_color % lane_colors.len()];
    let circle_bounds = |r: f32| {
        Bounds::new(
            point(cx_pt - px(r), y_mid - px(r)),
            size(px(r * 2.), px(r * 2.)),
        )
    };

    match layout.node_kind {
        GraphNodeKind::Commit => {
            window.paint_quad(quad(
                circle_bounds(5.5),
                Corners::all(px(5.5)),
                row_bg,
                Edges::default(),
                transparent_black(),
                BorderStyle::Solid,
            ));
            window.paint_quad(quad(
                circle_bounds(4.0),
                Corners::all(px(4.0)),
                node_color,
                Edges::default(),
                transparent_black(),
                BorderStyle::Solid,
            ));
        }
        GraphNodeKind::Merge => {
            window.paint_quad(quad(
                circle_bounds(6.5),
                Corners::all(px(6.5)),
                row_bg,
                Edges::default(),
                transparent_black(),
                BorderStyle::Solid,
            ));
            window.paint_quad(quad(
                circle_bounds(5.0),
                Corners::all(px(5.0)),
                row_bg,
                Edges::all(px(2.0)),
                node_color,
                BorderStyle::Solid,
            ));
            window.paint_quad(quad(
                circle_bounds(1.75),
                Corners::all(px(1.75)),
                node_color,
                Edges::default(),
                transparent_black(),
                BorderStyle::Solid,
            ));
        }
        GraphNodeKind::Head => {
            window.paint_quad(quad(
                circle_bounds(7.0),
                Corners::all(px(7.0)),
                row_bg,
                Edges::default(),
                transparent_black(),
                BorderStyle::Solid,
            ));
            window.paint_quad(quad(
                circle_bounds(5.75),
                Corners::all(px(5.75)),
                row_bg,
                Edges::all(px(2.0)),
                node_color,
                BorderStyle::Solid,
            ));
            window.paint_quad(quad(
                circle_bounds(2.75),
                Corners::all(px(2.75)),
                node_color,
                Edges::default(),
                transparent_black(),
                BorderStyle::Solid,
            ));
        }
        GraphNodeKind::Uncommitted => {
            window.paint_quad(quad(
                circle_bounds(6.25),
                Corners::all(px(6.25)),
                row_bg,
                Edges::default(),
                transparent_black(),
                BorderStyle::Solid,
            ));
            window.paint_quad(quad(
                circle_bounds(4.75),
                Corners::all(px(4.75)),
                row_bg,
                Edges::all(px(2.0)),
                warning_color,
                BorderStyle::Solid,
            ));
        }
        GraphNodeKind::Stash => {
            window.paint_quad(quad(
                circle_bounds(5.5),
                Corners::all(px(2.5)),
                row_bg,
                Edges::default(),
                transparent_black(),
                BorderStyle::Solid,
            ));
            window.paint_quad(quad(
                circle_bounds(4.25),
                Corners::all(px(2.0)),
                review_color,
                Edges::default(),
                transparent_black(),
                BorderStyle::Solid,
            ));
        }
    }
}
