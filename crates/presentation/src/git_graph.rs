//! Frontend-neutral Git commit graph loading, DAG lane layout, commit detail,
//! and two-commit comparison for read-only repository history inspection.
use crate::{
    file_view::is_svg_path,
    git_diff::{
        FileLineStats, GitFileStatus, LoadedFileDiff, SvgBlobContent, SvgDiffSources,
        parse_numstat_z, parse_porcelain_z, status_from_char, strip_workspace_prefix,
    },
    git_process::{
        GIT_TIMEOUT, MAX_DIFF_BYTES, MAX_GRAPH_BYTES, MAX_STATUS_BYTES, RepoInfo, RepoResolution,
        compute_empty_tree_oid, load_git_blob_text, resolve_repo, run_git,
        run_unified_diff_with_fallback,
    },
};
use anyhow::{Result, anyhow};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};

pub const DEFAULT_GRAPH_LIMIT: usize = 300;
pub const GRAPH_PAGE_STEP: usize = 300;
pub const MAX_GRAPH_LIMIT: usize = 5000;
pub const LANE_COLOR_COUNT: usize = 8;

/// Parse a local `/graph [ref]` or `/gitgraph [ref]` command.
/// Only matches when the entire single-line draft is the command itself.
pub fn graph_command(input: &str) -> Option<Option<String>> {
    if input.contains(['\r', '\n']) {
        return None;
    }
    let rest = input.strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let cmd = &rest[..end];
    if !cmd.eq_ignore_ascii_case("graph") && !cmd.eq_ignore_ascii_case("gitgraph") {
        return None;
    }
    let arg = rest[end..].trim();
    if arg.is_empty() {
        Some(None)
    } else {
        Some(Some(arg.to_owned()))
    }
}

/// Classification of a Git reference attached to a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GitRefKind {
    Head,
    LocalBranch,
    RemoteBranch,
    Tag,
    Stash,
}

impl GitRefKind {
    pub const fn sort_rank(self) -> u8 {
        match self {
            Self::Head => 0,
            Self::LocalBranch => 1,
            Self::RemoteBranch => 2,
            Self::Tag => 3,
            Self::Stash => 4,
        }
    }
}

/// One Git branch, tag, HEAD, or stash ref pointing to a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitRef {
    pub name: String,
    pub full_name: String,
    pub kind: GitRefKind,
    pub commit_oid: String,
    pub is_current: bool,
}

/// Which refs/branches the graph log traverses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GitGraphRefFilter {
    /// All local branches and tags (plus remote branches when `include_remotes` is true).
    #[default]
    All,
    /// Current `HEAD` history only.
    Head,
    /// A specific branch or tag (stored as its full ref name, e.g. `refs/heads/main`).
    Ref(String),
    /// Two or more explicit local or remote-tracking branch tips, by full ref name.
    Branches(BTreeSet<String>),
}

impl GitGraphRefFilter {
    pub fn from_branches(names: impl IntoIterator<Item = String>) -> Self {
        let mut names: BTreeSet<_> = names.into_iter().collect();
        match names.len() {
            0 => Self::All,
            1 => Self::Ref(names.pop_first().unwrap()),
            _ => Self::Branches(names),
        }
    }

    pub fn contains_ref(&self, full_name: &str) -> bool {
        match self {
            Self::Ref(name) => name == full_name,
            Self::Branches(names) => names.contains(full_name),
            Self::All | Self::Head => false,
        }
    }

    /// All, HEAD and tags are independent modes, not members of a branch selection.
    pub fn toggle_branch(&self, full_name: &str) -> Self {
        let mut names = match self {
            Self::Ref(name) if !name.starts_with("refs/tags/") => BTreeSet::from([name.clone()]),
            Self::Branches(names) => names.clone(),
            _ => BTreeSet::new(),
        };
        if !names.remove(full_name) {
            names.insert(full_name.to_owned());
        }
        Self::from_branches(names)
    }

    fn selects_remote(&self) -> bool {
        match self {
            Self::Ref(name) => name.starts_with("refs/remotes/"),
            Self::Branches(names) => names.iter().any(|name| name.starts_with("refs/remotes/")),
            _ => false,
        }
    }

    pub fn without_remotes(&self) -> Self {
        match self {
            Self::Ref(name) if name.starts_with("refs/remotes/") => Self::All,
            Self::Branches(names) => Self::from_branches(
                names
                    .iter()
                    .filter(|name| !name.starts_with("refs/remotes/"))
                    .cloned(),
            ),
            _ => self.clone(),
        }
    }

    /// Intersect with the current ref inventory before passing any revision to Git.
    fn resolve(&self, local: &[GitRef], remote: &[GitRef], tags: &[GitRef]) -> Self {
        match self {
            Self::All | Self::Head => self.clone(),
            Self::Ref(name) if tags.iter().any(|tag| tag.full_name == *name) => self.clone(),
            Self::Ref(_) | Self::Branches(_) => Self::from_branches(
                local
                    .iter()
                    .chain(remote)
                    .filter(|branch| self.contains_ref(&branch.full_name))
                    .map(|branch| branch.full_name.clone()),
            ),
        }
    }
}

/// Query parameters for loading the repository commit graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitGraphQuery {
    pub ref_filter: GitGraphRefFilter,
    pub include_remotes: bool,
    pub first_parent_only: bool,
    pub limit: usize,
}

impl GitGraphQuery {
    pub fn select_ref(&mut self, filter: GitGraphRefFilter) {
        if self.ref_filter != filter {
            self.include_remotes |= filter.selects_remote();
            self.ref_filter = filter;
            self.limit = DEFAULT_GRAPH_LIMIT;
        }
    }
}

impl Default for GitGraphQuery {
    fn default() -> Self {
        Self {
            ref_filter: GitGraphRefFilter::All,
            include_remotes: true,
            first_parent_only: false,
            limit: DEFAULT_GRAPH_LIMIT,
        }
    }
}

/// Compact summary for one commit row in the graph list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommitSummary {
    pub oid: String,
    pub short_oid: String,
    pub parents: Vec<String>,
    pub subject: String,
    pub author_name: String,
    pub author_email: String,
    pub committer_timestamp: i64,
    pub refs: Vec<GitRef>,
    pub is_head: bool,
    pub is_merge: bool,
    pub is_stash: bool,
}

/// Synthetic top-row summary when the working tree has uncommitted changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UncommittedSummary {
    pub staged_count: usize,
    pub unstaged_count: usize,
    pub untracked_count: usize,
    pub total_count: usize,
}

/// Payload of one row in the commit graph table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitGraphRowKind {
    Uncommitted(UncommittedSummary),
    Commit(GitCommitSummary),
}

/// Visual glyph type for a graph row's commit node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphNodeKind {
    Commit,
    Merge,
    Head,
    Uncommitted,
    Stash,
}

/// Segment geometry type drawn inside a single graph row cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphEdgeKind {
    /// Continuous lane from top edge (`y = 0`) to bottom edge (`y = h`).
    /// When `from_lane != to_lane`, curves smoothly left in the bottom half of the row.
    PassThrough,
    /// Branch line entering from top (`from_lane, y = 0`) into this row's node (`to_lane, y = mid`).
    IncomingMerge,
    /// Edge leaving this row's node (`from_lane, y = mid`) to parent lane at bottom (`to_lane, y = h`).
    OutgoingParent,
}

/// One colored stroke segment within a graph row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphEdge {
    pub from_lane: usize,
    pub to_lane: usize,
    pub color_index: usize,
    pub kind: GraphEdgeKind,
    pub dashed: bool,
}

/// Precomputed lane geometry for rendering one row of the DAG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphRowLayout {
    pub node_lane: usize,
    pub node_color: usize,
    pub node_kind: GraphNodeKind,
    pub edges: Vec<GraphEdge>,
    pub max_lane: usize,
}

/// One renderable row in the commit graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitGraphRow {
    pub kind: GitGraphRowKind,
    pub layout: GraphRowLayout,
}

impl GitGraphRow {
    pub fn commit(&self) -> Option<&GitCommitSummary> {
        match &self.kind {
            GitGraphRowKind::Commit(commit) => Some(commit),
            GitGraphRowKind::Uncommitted(_) => None,
        }
    }

    pub fn oid(&self) -> Option<&str> {
        self.commit().map(|c| c.oid.as_str())
    }
}

/// Loaded snapshot of the repository commit graph and refs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitGraphSnapshot {
    /// Actual log roots after dropping hidden or deleted branches.
    pub ref_filter: GitGraphRefFilter,
    pub repo_root: PathBuf,
    pub workspace_prefix: String,
    pub branch: String,
    pub head_oid: Option<String>,
    pub empty_tree_oid: Option<String>,
    pub local_branches: Vec<GitRef>,
    pub remote_branches: Vec<GitRef>,
    pub tags: Vec<GitRef>,
    pub uncommitted: Option<UncommittedSummary>,
    pub rows: Vec<GitGraphRow>,
    pub max_lanes: usize,
    pub has_more: bool,
}

impl GitGraphSnapshot {
    pub fn commit_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| matches!(r.kind, GitGraphRowKind::Commit(_)))
            .count()
    }

    pub fn find_oid_index(&self, oid: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.oid() == Some(oid))
    }

    /// Resolve a user-provided short/full ref name (e.g. `"main"`, `"origin/main"`, `"v0.8.0"`)
    /// to a `GitGraphRefFilter`.
    pub fn resolve_ref_filter(&self, query: &str) -> Option<GitGraphRefFilter> {
        resolve_ref_arg(
            query,
            &self.local_branches,
            &self.remote_branches,
            &self.tags,
        )
    }
}

fn resolve_ref_arg(
    query: &str,
    local: &[GitRef],
    remote: &[GitRef],
    tags: &[GitRef],
) -> Option<GitGraphRefFilter> {
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
        return Some(GitGraphRefFilter::All);
    }
    if trimmed.eq_ignore_ascii_case("head") {
        return Some(GitGraphRefFilter::Head);
    }
    local
        .iter()
        .chain(remote)
        .chain(tags)
        .find(|r| r.name == trimmed || r.full_name == trimmed)
        .map(|r| GitGraphRefFilter::Ref(r.full_name.clone()))
}

/// Result of loading a workspace's Git commit graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitGraphResult {
    Ready(Box<GitGraphSnapshot>),
    NotAGitRepo,
    GitUnavailable(String),
}

/// One changed file in a commit or two-commit comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommitFile {
    pub repo_path: String,
    pub display_path: String,
    pub old_repo_path: Option<String>,
    pub old_display_path: Option<String>,
    pub status: GitFileStatus,
    pub stats: Option<FileLineStats>,
}

/// Full metadata and changed files for one commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommitDetail {
    pub oid: String,
    pub short_oid: String,
    pub parents: Vec<String>,
    pub subject: String,
    pub body: String,
    pub author_name: String,
    pub author_email: String,
    pub author_timestamp: i64,
    pub committer_name: String,
    pub committer_email: String,
    pub committer_timestamp: i64,
    pub files: Vec<GitCommitFile>,
}

impl GitCommitDetail {
    pub fn totals(&self) -> (usize, usize) {
        self.files
            .iter()
            .filter_map(|f| f.stats)
            .filter(|s| !s.binary)
            .fold((0, 0), |(a, d), s| (a + s.additions, d + s.deletions))
    }
}

/// Aggregated changed files between two arbitrary commits (`base_oid..target_oid`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCompareDetail {
    pub base_oid: String,
    pub base_short: String,
    pub base_subject: String,
    pub target_oid: String,
    pub target_short: String,
    pub target_subject: String,
    pub files: Vec<GitCommitFile>,
}

impl GitCompareDetail {
    pub fn totals(&self) -> (usize, usize) {
        self.files
            .iter()
            .filter_map(|f| f.stats)
            .filter(|s| !s.binary)
            .fold((0, 0), |(a, d), s| (a + s.additions, d + s.deletions))
    }
}

/// One file leaf in a [`CommitFileTree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFileTreeLeaf {
    /// Index into the source `&[GitCommitFile]` slice.
    pub file_index: usize,
    /// Leaf filename (final path segment).
    pub name: String,
}

/// One (possibly single-child compacted) directory node in a [`CommitFileTree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFileTreeFolder {
    /// Canonical relative path key (e.g. `"include/gpf/predicates"`), unique within a tree.
    pub key: String,
    /// Compacted path segments (e.g. `["include", "gpf", "predicates"]`).
    pub segments: Vec<String>,
    /// Total number of changed files nested anywhere under this folder.
    pub file_count: usize,
    pub folders: Vec<CommitFileTreeFolder>,
    pub files: Vec<CommitFileTreeLeaf>,
}

/// Payload of one visible row emitted by [`CommitFileTree::flatten`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitFileTreeRowKind {
    Folder {
        key: String,
        segments: Vec<String>,
        expanded: bool,
        file_count: usize,
    },
    File {
        file_index: usize,
        name: String,
    },
}

/// One visible row in a flattened commit file tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFileTreeRow {
    pub depth: usize,
    pub kind: CommitFileTreeRowKind,
}

/// Hierarchical, compact-folder representation of changed files in a commit or comparison.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitFileTree {
    pub folders: Vec<CommitFileTreeFolder>,
    pub files: Vec<CommitFileTreeLeaf>,
}

#[derive(Default)]
struct RawFileTreeDir {
    dirs: BTreeMap<String, RawFileTreeDir>,
    files: Vec<(String, usize)>,
}

fn cmp_tree_name(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_ascii_lowercase()
        .cmp(&b.to_ascii_lowercase())
        .then_with(|| a.cmp(b))
}

impl CommitFileTree {
    /// Build a folders-first, single-child compacted file tree from `files`.
    pub fn from_files(files: &[GitCommitFile]) -> Self {
        let mut root = RawFileTreeDir::default();
        for (file_index, file) in files.iter().enumerate() {
            let source = if file.display_path.is_empty() {
                file.repo_path.as_str()
            } else {
                file.display_path.as_str()
            };
            let parts: Vec<&str> = source.split('/').filter(|s| !s.is_empty()).collect();
            let Some((&leaf_name, dir_parts)) = parts.split_last() else {
                if !source.is_empty() {
                    root.files.push((source.to_owned(), file_index));
                }
                continue;
            };
            let mut cursor = &mut root;
            for dir in dir_parts {
                cursor = cursor.dirs.entry((*dir).to_owned()).or_default();
            }
            cursor.files.push((leaf_name.to_owned(), file_index));
        }

        let (folders, root_files) = Self::finalize_children("", root);
        Self {
            folders,
            files: root_files,
        }
    }

    fn finalize_children(
        parent_prefix: &str,
        raw: RawFileTreeDir,
    ) -> (Vec<CommitFileTreeFolder>, Vec<CommitFileTreeLeaf>) {
        let mut folders: Vec<CommitFileTreeFolder> = raw
            .dirs
            .into_iter()
            .map(|(name, dir)| Self::build_folder(parent_prefix, name, dir))
            .collect();
        folders.sort_by(|a, b| {
            let a_first = a.segments.first().map(String::as_str).unwrap_or("");
            let b_first = b.segments.first().map(String::as_str).unwrap_or("");
            cmp_tree_name(a_first, b_first).then_with(|| a.key.cmp(&b.key))
        });

        let mut files: Vec<CommitFileTreeLeaf> = raw
            .files
            .into_iter()
            .map(|(name, file_index)| CommitFileTreeLeaf { file_index, name })
            .collect();
        files.sort_by(|a, b| {
            cmp_tree_name(&a.name, &b.name).then_with(|| a.file_index.cmp(&b.file_index))
        });

        (folders, files)
    }

    fn build_folder(
        parent_prefix: &str,
        name: String,
        mut raw: RawFileTreeDir,
    ) -> CommitFileTreeFolder {
        let mut segments = vec![name];
        while raw.dirs.len() == 1 && raw.files.is_empty() {
            let (child_name, child_dir) = raw.dirs.into_iter().next().expect("single child dir");
            segments.push(child_name);
            raw = child_dir;
        }
        let joined = segments.join("/");
        let key = if parent_prefix.is_empty() {
            joined
        } else {
            format!("{parent_prefix}/{joined}")
        };
        let (folders, files) = Self::finalize_children(&key, raw);
        let file_count = files.len() + folders.iter().map(|f| f.file_count).sum::<usize>();
        CommitFileTreeFolder {
            key,
            segments,
            file_count,
            folders,
            files,
        }
    }

    /// Returns `true` if the tree contains at least one folder node.
    pub fn has_folders(&self) -> bool {
        !self.folders.is_empty()
    }

    /// Returns canonical keys for every folder node in depth-first order.
    pub fn all_folder_keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        fn collect(folders: &[CommitFileTreeFolder], out: &mut Vec<String>) {
            for folder in folders {
                out.push(folder.key.clone());
                collect(&folder.folders, out);
            }
        }
        collect(&self.folders, &mut out);
        out
    }

    /// Returns `true` if at least one currently visible folder is expanded.
    pub fn has_any_expanded(&self, collapsed_dirs: &HashSet<String>) -> bool {
        fn check(folders: &[CommitFileTreeFolder], collapsed: &HashSet<String>) -> bool {
            for folder in folders {
                if !collapsed.contains(&folder.key) {
                    return true;
                }
            }
            false
        }
        check(&self.folders, collapsed_dirs)
    }

    /// Flatten visible rows in display order, omitting descendants of collapsed folders.
    pub fn flatten(&self, collapsed_dirs: &HashSet<String>) -> Vec<CommitFileTreeRow> {
        let mut rows = Vec::new();
        fn walk(
            folders: &[CommitFileTreeFolder],
            files: &[CommitFileTreeLeaf],
            depth: usize,
            collapsed: &HashSet<String>,
            rows: &mut Vec<CommitFileTreeRow>,
        ) {
            for folder in folders {
                let expanded = !collapsed.contains(&folder.key);
                rows.push(CommitFileTreeRow {
                    depth,
                    kind: CommitFileTreeRowKind::Folder {
                        key: folder.key.clone(),
                        segments: folder.segments.clone(),
                        expanded,
                        file_count: folder.file_count,
                    },
                });
                if expanded {
                    walk(&folder.folders, &folder.files, depth + 1, collapsed, rows);
                }
            }
            for file in files {
                rows.push(CommitFileTreeRow {
                    depth,
                    kind: CommitFileTreeRowKind::File {
                        file_index: file.file_index,
                        name: file.name.clone(),
                    },
                });
            }
        }
        walk(&self.folders, &self.files, 0, collapsed_dirs, &mut rows);
        rows
    }
}

#[derive(Clone, Debug)]
struct ActiveLane {
    target_oid: String,
    color_idx: usize,
    dashed: bool,
}

#[derive(Clone, Debug)]
struct TentativeLane {
    lane: ActiveLane,
    origin_pass_through: Option<usize>,
}

fn alloc_lane_color(avoid: &[Option<usize>], next_color: &mut usize) -> usize {
    for _ in 0..LANE_COLOR_COUNT {
        let candidate = *next_color % LANE_COLOR_COUNT;
        *next_color = next_color.wrapping_add(1);
        if !avoid.contains(&Some(candidate)) {
            return candidate;
        }
    }
    let fallback = *next_color % LANE_COLOR_COUNT;
    *next_color = next_color.wrapping_add(1);
    fallback
}

/// Compute a deterministic, compact, row-boundary-continuous multi-lane DAG layout.
pub fn compute_graph_layout(
    commits: Vec<GitCommitSummary>,
    uncommitted: Option<UncommittedSummary>,
    head_oid: Option<&str>,
    first_parent_only: bool,
) -> (Vec<GitGraphRow>, usize) {
    let mut rows = Vec::with_capacity(commits.len() + usize::from(uncommitted.is_some()));
    let mut lanes: Vec<Option<ActiveLane>> = Vec::new();
    let mut next_color: usize = 0;
    let mut global_max_lane: usize = 0;

    let head_in_commits = head_oid.is_some_and(|head| commits.iter().any(|c| c.oid == head));

    if let Some(summary) = uncommitted {
        let mut edges = Vec::new();
        if let Some(head) = head_oid
            && head_in_commits
        {
            lanes.push(Some(ActiveLane {
                target_oid: head.to_owned(),
                color_idx: 0,
                dashed: true,
            }));
            next_color = 1;
            edges.push(GraphEdge {
                from_lane: 0,
                to_lane: 0,
                color_index: 0,
                kind: GraphEdgeKind::OutgoingParent,
                dashed: true,
            });
        }
        rows.push(GitGraphRow {
            kind: GitGraphRowKind::Uncommitted(summary),
            layout: GraphRowLayout {
                node_lane: 0,
                node_color: 0,
                node_kind: GraphNodeKind::Uncommitted,
                edges,
                max_lane: 0,
            },
        });
    }

    for commit in commits {
        let matching: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                slot.as_ref()
                    .is_some_and(|l| l.target_oid == commit.oid)
                    .then_some(idx)
            })
            .collect();

        let (node_lane, node_color) = if let Some(&first_col) = matching.first() {
            let color = lanes[first_col].as_ref().expect("matched lane").color_idx;
            (first_col, color)
        } else {
            let col = lanes.len();
            let left_color = col
                .checked_sub(1)
                .and_then(|i| lanes.get(i))
                .and_then(|s| s.as_ref())
                .map(|l| l.color_idx);
            let color = alloc_lane_color(&[left_color], &mut next_color);
            (col, color)
        };

        let mut edges = Vec::new();
        let mut row_max_lane = node_lane.max(lanes.len().saturating_sub(1));

        // Incoming edges (top -> mid) for lanes targeting this commit.
        for &col in &matching {
            let lane = lanes[col].take().expect("matched lane");
            row_max_lane = row_max_lane.max(col);
            edges.push(GraphEdge {
                from_lane: col,
                to_lane: node_lane,
                color_index: lane.color_idx,
                kind: GraphEdgeKind::IncomingMerge,
                dashed: lane.dashed,
            });
        }

        // Build tentative outgoing lanes (mid -> bottom) prior to left-compaction.
        let mut tentative: Vec<Option<TentativeLane>> = lanes
            .into_iter()
            .enumerate()
            .map(|(col, slot)| {
                slot.map(|lane| TentativeLane {
                    lane,
                    origin_pass_through: Some(col),
                })
            })
            .collect();
        if tentative.len() <= node_lane {
            tentative.resize(node_lane + 1, None);
        }

        // Deduplicate parent OIDs while preserving parent order.
        let mut seen_parents = HashSet::new();
        // `%P` still lists all parents with --first-parent. Keep the merge metadata
        // but don't open lanes for edges that Git didn't traverse.
        let parents = commit
            .parents
            .iter()
            .take(if first_parent_only {
                1
            } else {
                commit.parents.len()
            })
            .map(String::as_str)
            .filter(|p| seen_parents.insert(*p));

        let mut outgoing_targets: Vec<(usize, usize)> = Vec::new();
        for (p_idx, parent_oid) in parents.enumerate() {
            let existing = tentative.iter().position(|slot| {
                slot.as_ref()
                    .is_some_and(|t| t.lane.target_oid == parent_oid)
            });

            if let Some(existing_slot) = existing {
                let edge_color = if p_idx == 0 {
                    node_color
                } else {
                    tentative[existing_slot]
                        .as_ref()
                        .expect("existing slot")
                        .lane
                        .color_idx
                };
                outgoing_targets.push((existing_slot, edge_color));
            } else if p_idx == 0 && tentative[node_lane].is_none() {
                tentative[node_lane] = Some(TentativeLane {
                    lane: ActiveLane {
                        target_oid: parent_oid.to_owned(),
                        color_idx: node_color,
                        dashed: false,
                    },
                    origin_pass_through: None,
                });
                outgoing_targets.push((node_lane, node_color));
            } else {
                let slot = (node_lane..tentative.len())
                    .find(|&i| tentative[i].is_none())
                    .or_else(|| tentative.iter().position(Option::is_none))
                    .unwrap_or_else(|| {
                        tentative.push(None);
                        tentative.len() - 1
                    });
                let left_color = slot
                    .checked_sub(1)
                    .and_then(|i| tentative.get(i))
                    .and_then(|s| s.as_ref())
                    .map(|t| t.lane.color_idx);
                let right_color = tentative
                    .get(slot + 1)
                    .and_then(|s| s.as_ref())
                    .map(|t| t.lane.color_idx);
                let color = alloc_lane_color(
                    &[Some(node_color), left_color, right_color],
                    &mut next_color,
                );
                tentative[slot] = Some(TentativeLane {
                    lane: ActiveLane {
                        target_oid: parent_oid.to_owned(),
                        color_idx: color,
                        dashed: false,
                    },
                    origin_pass_through: None,
                });
                outgoing_targets.push((slot, color));
            }
        }

        // Order-preserving left-compaction: removes gaps without crossing pass-through lines.
        let mut slot_map: Vec<Option<usize>> = vec![None; tentative.len()];
        let mut next_lanes: Vec<Option<ActiveLane>> = Vec::with_capacity(tentative.len());
        for (old_slot, maybe) in tentative.into_iter().enumerate() {
            if let Some(item) = maybe {
                let new_col = next_lanes.len();
                slot_map[old_slot] = Some(new_col);
                if let Some(pass_from) = item.origin_pass_through {
                    row_max_lane = row_max_lane.max(pass_from).max(new_col);
                    edges.push(GraphEdge {
                        from_lane: pass_from,
                        to_lane: new_col,
                        color_index: item.lane.color_idx,
                        kind: GraphEdgeKind::PassThrough,
                        dashed: item.lane.dashed,
                    });
                }
                next_lanes.push(Some(item.lane));
            }
        }

        for (tentative_slot, edge_color) in outgoing_targets {
            let to_lane = slot_map[tentative_slot].expect("mapped outgoing slot");
            row_max_lane = row_max_lane.max(to_lane);
            edges.push(GraphEdge {
                from_lane: node_lane,
                to_lane,
                color_index: edge_color,
                kind: GraphEdgeKind::OutgoingParent,
                dashed: false,
            });
        }

        let node_kind = if commit.is_head {
            GraphNodeKind::Head
        } else if commit.is_stash {
            GraphNodeKind::Stash
        } else if commit.is_merge {
            GraphNodeKind::Merge
        } else {
            GraphNodeKind::Commit
        };

        global_max_lane = global_max_lane.max(row_max_lane);
        rows.push(GitGraphRow {
            kind: GitGraphRowKind::Commit(commit),
            layout: GraphRowLayout {
                node_lane,
                node_color,
                node_kind,
                edges,
                max_lane: row_max_lane,
            },
        });
        lanes = next_lanes;
    }

    let max_lanes = if rows.is_empty() {
        0
    } else {
        global_max_lane + 1
    };
    (rows, max_lanes)
}

/// Inspect the Git repository commit graph, refs, and dirty summary for `workspace`.
pub fn load_graph(workspace: &Path, query: &GitGraphQuery) -> Result<GitGraphResult> {
    load_graph_with_ref(workspace, query.clone(), None)
}

/// Resolve an optional `/graph <ref>` against the same inventory as the log,
/// so opening a specific ref doesn't first walk the whole repository.
pub fn load_graph_with_ref(
    workspace: &Path,
    mut query: GitGraphQuery,
    ref_arg: Option<&str>,
) -> Result<GitGraphResult> {
    let RepoInfo {
        repo_root,
        workspace_prefix,
        has_head,
        head_oid,
        empty_tree_oid,
        branch,
    } = match resolve_repo(workspace, true)? {
        RepoResolution::Ready(info) => info,
        RepoResolution::NotAGitRepo => return Ok(GitGraphResult::NotAGitRepo),
        RepoResolution::GitUnavailable(msg) => return Ok(GitGraphResult::GitUnavailable(msg)),
    };

    let (local_branches, remote_branches, tags, mut refs_by_oid) =
        load_refs(&repo_root, head_oid.as_deref())?;

    let uncommitted = load_uncommitted_summary(&repo_root, &workspace_prefix);
    if let Some(filter) =
        ref_arg.and_then(|arg| resolve_ref_arg(arg, &local_branches, &remote_branches, &tags))
    {
        query.select_ref(filter);
    }

    let visible_remotes = if query.include_remotes {
        remote_branches.as_slice()
    } else {
        &[]
    };
    query.select_ref(
        query
            .ref_filter
            .resolve(&local_branches, visible_remotes, &tags),
    );
    // An unborn checkout can still have other branch tips (e.g. a local orphan).
    let has_refs = !local_branches.is_empty() || !visible_remotes.is_empty() || !tags.is_empty();
    let (mut commits, has_more) =
        if has_head || (has_refs && query.ref_filter != GitGraphRefFilter::Head) {
            load_commits(&repo_root, &query, has_head)?
        } else {
            (Vec::new(), false)
        };

    for commit in &mut commits {
        if let Some(mut commit_refs) = refs_by_oid.remove(&commit.oid) {
            if !query.include_remotes {
                commit_refs.retain(|r| r.kind != GitRefKind::RemoteBranch);
            }
            commit_refs.sort_by(|a, b| {
                b.is_current
                    .cmp(&a.is_current)
                    .then_with(|| a.kind.sort_rank().cmp(&b.kind.sort_rank()))
                    .then_with(|| a.name.cmp(&b.name))
            });
            commit.is_stash = commit_refs.iter().any(|r| r.kind == GitRefKind::Stash);
            commit.refs = commit_refs;
        }
        commit.is_head = head_oid.as_deref() == Some(commit.oid.as_str());
    }

    let (rows, max_lanes) = compute_graph_layout(
        commits,
        uncommitted,
        head_oid.as_deref(),
        query.first_parent_only,
    );

    Ok(GitGraphResult::Ready(Box::new(GitGraphSnapshot {
        ref_filter: query.ref_filter,
        repo_root,
        workspace_prefix,
        branch,
        head_oid,
        empty_tree_oid,
        local_branches,
        remote_branches,
        tags,
        uncommitted,
        rows,
        max_lanes,
        has_more,
    })))
}

fn load_uncommitted_summary(
    repo_root: &Path,
    workspace_prefix: &str,
) -> Option<UncommittedSummary> {
    let mut args = vec![
        "-c",
        "core.quotepath=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
    ];
    if !workspace_prefix.is_empty() {
        args.push("--");
        args.push(workspace_prefix);
    }
    let out = run_git(repo_root, args, MAX_STATUS_BYTES, GIT_TIMEOUT).ok()?;
    if !out.status.success() {
        return None;
    }
    let files = parse_porcelain_z(&out.stdout, workspace_prefix);
    if files.is_empty() {
        return None;
    }
    let staged_count = files.iter().filter(|f| f.staged_status.is_some()).count();
    let untracked_count = files.iter().filter(|f| f.is_untracked()).count();
    let unstaged_count = files
        .iter()
        .filter(|f| f.unstaged_status.is_some() && !f.is_untracked())
        .count();
    Some(UncommittedSummary {
        staged_count,
        unstaged_count,
        untracked_count,
        total_count: files.len(),
    })
}

type LoadedRefs = (
    Vec<GitRef>,
    Vec<GitRef>,
    Vec<GitRef>,
    HashMap<String, Vec<GitRef>>,
);

fn load_refs(repo_root: &Path, head_oid: Option<&str>) -> Result<LoadedRefs> {
    let out = run_git(
        repo_root,
        [
            "-c",
            "core.quotepath=false",
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%00%(refname:short)%00%(objectname)%00%(HEAD)%00%(*objectname)%00%(symref)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
        MAX_STATUS_BYTES,
        GIT_TIMEOUT,
    )
    .map_err(|err| anyhow!("Failed to load Git refs: {err}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(anyhow!("git for-each-ref failed: {}", stderr.trim()));
    }

    let mut local_branches = Vec::new();
    let mut remote_branches = Vec::new();
    let mut tags = Vec::new();
    let mut by_oid: HashMap<String, Vec<GitRef>> = HashMap::new();
    let mut has_current_branch = false;

    for git_ref in parse_for_each_ref(&out.stdout) {
        if git_ref.is_current {
            has_current_branch = true;
        }
        by_oid
            .entry(git_ref.commit_oid.clone())
            .or_default()
            .push(git_ref.clone());
        match git_ref.kind {
            GitRefKind::LocalBranch => local_branches.push(git_ref),
            GitRefKind::RemoteBranch => remote_branches.push(git_ref),
            GitRefKind::Tag => tags.push(git_ref),
            GitRefKind::Head | GitRefKind::Stash => {}
        }
    }

    // Detached HEAD: attach an explicit HEAD badge so the commit is unmistakably marked.
    if !has_current_branch && let Some(oid) = head_oid {
        by_oid.entry(oid.to_owned()).or_default().push(GitRef {
            name: "HEAD".into(),
            full_name: "HEAD".into(),
            kind: GitRefKind::Head,
            commit_oid: oid.to_owned(),
            is_current: true,
        });
    }

    // Best-effort stash refs (ignored when there are no stashes).
    if let Ok(stash_out) = run_git(
        repo_root,
        [
            "-c",
            "core.quotepath=false",
            "stash",
            "list",
            "--format=%H%x1f%gd%x1e",
        ],
        256 * 1024,
        GIT_TIMEOUT,
    ) && stash_out.status.success()
    {
        for record in stash_out.stdout.split(|&b| b == 0x1e) {
            let text = String::from_utf8_lossy(record);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((oid, name)) = trimmed.split_once('\x1f')
                && !oid.is_empty()
                && !name.is_empty()
            {
                by_oid.entry(oid.to_owned()).or_default().push(GitRef {
                    name: name.to_owned(),
                    full_name: name.to_owned(),
                    kind: GitRefKind::Stash,
                    commit_oid: oid.to_owned(),
                    is_current: false,
                });
            }
        }
    }

    // Put the current branch first in local_branches for quick scanning.
    local_branches.sort_by_key(|branch| std::cmp::Reverse(branch.is_current));

    Ok((local_branches, remote_branches, tags, by_oid))
}

pub(crate) fn parse_for_each_ref(bytes: &[u8]) -> Vec<GitRef> {
    let mut out = Vec::new();
    for line in bytes.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split(|&b| b == 0);
        let (Some(full_raw), Some(short_raw), Some(oid_raw), Some(head_raw), Some(peeled_raw)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let symref_raw = parts.next().unwrap_or_default();
        if !symref_raw.is_empty() {
            // Skip symbolic refs such as `refs/remotes/origin/HEAD`.
            continue;
        }
        let full_name = String::from_utf8_lossy(full_raw).into_owned();
        let name = String::from_utf8_lossy(short_raw).into_owned();
        let oid = String::from_utf8_lossy(oid_raw).into_owned();
        let peeled = String::from_utf8_lossy(peeled_raw).into_owned();
        let commit_oid = if peeled.is_empty() { oid } else { peeled };
        if full_name.is_empty() || name.is_empty() || commit_oid.is_empty() {
            continue;
        }
        let kind = if full_name.starts_with("refs/heads/") {
            GitRefKind::LocalBranch
        } else if full_name.starts_with("refs/remotes/") {
            GitRefKind::RemoteBranch
        } else if full_name.starts_with("refs/tags/") {
            GitRefKind::Tag
        } else {
            continue;
        };
        let is_current = head_raw == b"*";
        out.push(GitRef {
            name,
            full_name,
            kind,
            commit_oid,
            is_current,
        });
    }
    out
}

fn load_commits(
    repo_root: &Path,
    query: &GitGraphQuery,
    has_head: bool,
) -> Result<(Vec<GitCommitSummary>, bool)> {
    let limit = query.limit.clamp(1, MAX_GRAPH_LIMIT);
    let mut args: Vec<String> = vec![
        "-c".into(),
        "core.quotepath=false".into(),
        "log".into(),
        "--date-order".into(),
        format!("--max-count={}", limit + 1),
        "--format=%H%x1f%h%x1f%P%x1f%an%x1f%ae%x1f%ct%x1f%s%x1e".into(),
    ];
    if query.first_parent_only {
        args.push("--first-parent".into());
    }

    match &query.ref_filter {
        GitGraphRefFilter::All => {
            args.push("--branches".into());
            args.push("--tags".into());
            if query.include_remotes {
                args.push("--remotes".into());
            }
            if has_head {
                args.push("HEAD".into());
            }
        }
        GitGraphRefFilter::Head => args.push("HEAD".into()),
        GitGraphRefFilter::Ref(target) => args.push(target.clone()),
        GitGraphRefFilter::Branches(names) => args.extend(names.iter().cloned()),
    }
    args.push("--".into());

    let out = run_git(repo_root, &args, MAX_GRAPH_BYTES, GIT_TIMEOUT)
        .map_err(|err| anyhow!("Failed to load Git log: {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(anyhow!("git log failed: {}", stderr.trim()));
    }

    let mut commits = parse_log_records(&out.stdout);
    let has_more = commits.len() > limit;
    commits.truncate(limit);
    Ok((commits, has_more))
}

pub(crate) fn parse_log_records(bytes: &[u8]) -> Vec<GitCommitSummary> {
    let mut commits = Vec::new();
    for raw_record in bytes.split(|&b| b == 0x1e) {
        let text = String::from_utf8_lossy(raw_record);
        let trimmed = text.trim_start_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let mut fields = trimmed.split('\x1f');
        let (
            Some(oid),
            Some(short_oid),
            Some(parents_str),
            Some(author_name),
            Some(author_email),
            Some(ts_str),
            Some(subject),
        ) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        )
        else {
            continue;
        };
        if oid.is_empty() {
            continue;
        }
        let parents: Vec<String> = parents_str
            .split_whitespace()
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        let is_merge = parents.len() > 1;
        let committer_timestamp = ts_str.trim().parse::<i64>().unwrap_or(0);
        commits.push(GitCommitSummary {
            oid: oid.to_owned(),
            short_oid: short_oid.to_owned(),
            parents,
            subject: subject.trim_end_matches(['\r', '\n']).to_owned(),
            author_name: author_name.to_owned(),
            author_email: author_email.to_owned(),
            committer_timestamp,
            refs: Vec::new(),
            is_head: false,
            is_merge,
            is_stash: false,
        });
    }
    commits
}

/// Parse `git diff --name-status -z -M` or `git diff-tree --name-status -z -M` bytes.
pub(crate) fn parse_name_status_z(
    bytes: &[u8],
    numstats: &HashMap<String, FileLineStats>,
    workspace_prefix: &str,
) -> Vec<GitCommitFile> {
    let mut files = Vec::new();
    let mut tokens = bytes.split(|&b| b == 0);
    while let Some(status_raw) = tokens.next() {
        if status_raw.is_empty() {
            continue;
        }
        let code = status_raw[0];
        let Some(status) = status_from_char(code) else {
            continue;
        };
        let (old_repo_path, repo_path) = if matches!(code, b'R' | b'C') {
            let Some(old_raw) = tokens.next() else {
                break;
            };
            let Some(new_raw) = tokens.next() else {
                break;
            };
            (
                Some(String::from_utf8_lossy(old_raw).into_owned()),
                String::from_utf8_lossy(new_raw).into_owned(),
            )
        } else {
            let Some(path_raw) = tokens.next() else {
                break;
            };
            (None, String::from_utf8_lossy(path_raw).into_owned())
        };
        if repo_path.is_empty() {
            continue;
        }
        let stats = numstats.get(&repo_path).copied();
        let display_path = strip_workspace_prefix(&repo_path, workspace_prefix);
        let old_display_path = old_repo_path
            .as_deref()
            .map(|p| strip_workspace_prefix(p, workspace_prefix));
        files.push(GitCommitFile {
            repo_path,
            display_path,
            old_repo_path,
            old_display_path,
            status,
            stats,
        });
    }
    files.sort_by(|a, b| a.display_path.cmp(&b.display_path));
    files
}

fn validate_oid(oid: &str) -> Result<()> {
    if oid.is_empty() || oid.len() > 64 || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(anyhow!("Invalid Git object ID: {oid}"));
    }
    Ok(())
}

/// Load full commit metadata and changed files for `oid`.
pub fn load_commit_detail(
    repo_root: &Path,
    workspace_prefix: &str,
    oid: &str,
) -> Result<GitCommitDetail> {
    validate_oid(oid)?;

    let show_out = run_git(
        repo_root,
        [
            "-c",
            "core.quotepath=false",
            "show",
            "--no-patch",
            "--format=%H%x1f%h%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%cn%x1f%ce%x1f%ct%x1f%s%x1f%b",
            oid,
        ],
        MAX_STATUS_BYTES,
        GIT_TIMEOUT,
    )
    .map_err(|err| anyhow!("Failed to load commit details: {err}"))?;
    if !show_out.status.success() {
        let stderr = String::from_utf8_lossy(&show_out.stderr);
        return Err(anyhow!("git show failed: {}", stderr.trim()));
    }

    let text = String::from_utf8_lossy(&show_out.stdout);
    let mut fields = text.splitn(11, '\x1f');
    let (
        Some(full_oid),
        Some(short_oid),
        Some(parents_str),
        Some(author_name),
        Some(author_email),
        Some(author_ts),
        Some(committer_name),
        Some(committer_email),
        Some(committer_ts),
        Some(subject),
        Some(body),
    ) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    )
    else {
        return Err(anyhow!("Unexpected git show output format for {oid}"));
    };

    let parents: Vec<String> = parents_str
        .split_whitespace()
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();

    let name_status_out = run_git(
        repo_root,
        [
            "-c",
            "core.quotepath=false",
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "-z",
            "-M",
            "--root",
            "-m",
            "--first-parent",
            oid,
        ],
        MAX_STATUS_BYTES,
        GIT_TIMEOUT,
    )
    .map_err(|err| anyhow!("Failed to list commit files: {err}"))?;
    if !name_status_out.status.success() {
        let stderr = String::from_utf8_lossy(&name_status_out.stderr);
        return Err(anyhow!("git diff-tree failed: {}", stderr.trim()));
    }

    let numstats = run_git(
        repo_root,
        [
            "-c",
            "core.quotepath=false",
            "diff-tree",
            "--no-commit-id",
            "--numstat",
            "-r",
            "-z",
            "-M",
            "--root",
            "-m",
            "--first-parent",
            oid,
        ],
        MAX_STATUS_BYTES,
        GIT_TIMEOUT,
    )
    .ok()
    .filter(|out| out.status.success())
    .map(|out| parse_numstat_z(&out.stdout))
    .unwrap_or_default();

    let files = parse_name_status_z(&name_status_out.stdout, &numstats, workspace_prefix);

    Ok(GitCommitDetail {
        oid: full_oid.trim().to_owned(),
        short_oid: short_oid.to_owned(),
        parents,
        subject: subject.trim_end_matches(['\r', '\n']).to_owned(),
        body: body.trim().to_owned(),
        author_name: author_name.to_owned(),
        author_email: author_email.to_owned(),
        author_timestamp: author_ts.trim().parse().unwrap_or(0),
        committer_name: committer_name.to_owned(),
        committer_email: committer_email.to_owned(),
        committer_timestamp: committer_ts.trim().parse().unwrap_or(0),
        files,
    })
}

/// Load aggregated changed files between `base_oid` and `target_oid`.
pub fn load_compare_detail(
    repo_root: &Path,
    workspace_prefix: &str,
    base_oid: &str,
    target_oid: &str,
) -> Result<GitCompareDetail> {
    validate_oid(base_oid)?;
    validate_oid(target_oid)?;

    let fetch_meta = |oid: &str| -> Result<(String, String)> {
        let out = run_git(
            repo_root,
            ["show", "--no-patch", "--format=%h%x1f%s", oid],
            64 * 1024,
            GIT_TIMEOUT,
        )
        .map_err(|err| anyhow!("Failed to load commit {oid}: {err}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(anyhow!("git show {oid} failed: {}", stderr.trim()));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let (short, subject) = text
            .trim_end_matches(['\r', '\n'])
            .split_once('\x1f')
            .unwrap_or((&oid[..oid.len().min(7)], ""));
        Ok((short.to_owned(), subject.to_owned()))
    };

    let (base_short, base_subject) = fetch_meta(base_oid)?;
    let (target_short, target_subject) = fetch_meta(target_oid)?;

    let name_status_out = run_git(
        repo_root,
        [
            "-c",
            "core.quotepath=false",
            "diff",
            "--name-status",
            "-z",
            "-M",
            "--no-ext-diff",
            base_oid,
            target_oid,
        ],
        MAX_STATUS_BYTES,
        GIT_TIMEOUT,
    )
    .map_err(|err| anyhow!("Failed to compare commits: {err}"))?;
    if !name_status_out.status.success() {
        let stderr = String::from_utf8_lossy(&name_status_out.stderr);
        return Err(anyhow!("git diff failed: {}", stderr.trim()));
    }

    let numstats = run_git(
        repo_root,
        [
            "-c",
            "core.quotepath=false",
            "diff",
            "--numstat",
            "-z",
            "-M",
            "--no-ext-diff",
            base_oid,
            target_oid,
        ],
        MAX_STATUS_BYTES,
        GIT_TIMEOUT,
    )
    .ok()
    .filter(|out| out.status.success())
    .map(|out| parse_numstat_z(&out.stdout))
    .unwrap_or_default();

    let files = parse_name_status_z(&name_status_out.stdout, &numstats, workspace_prefix);

    Ok(GitCompareDetail {
        base_oid: base_oid.to_owned(),
        base_short,
        base_subject,
        target_oid: target_oid.to_owned(),
        target_short,
        target_subject,
        files,
    })
}

/// Load the unified diff patch for one file in a single commit (against its first parent,
/// or against the empty tree for root commits).
pub fn load_commit_file_diff(
    repo_root: &Path,
    empty_tree_oid: Option<&str>,
    commit: &GitCommitDetail,
    file: &GitCommitFile,
) -> Result<LoadedFileDiff> {
    validate_oid(&commit.oid)?;
    let base_oid = if let Some(first_parent) = commit.parents.first() {
        validate_oid(first_parent)?;
        first_parent.clone()
    } else if let Some(empty) = empty_tree_oid {
        validate_oid(empty)?;
        empty.to_owned()
    } else {
        compute_empty_tree_oid(repo_root)
            .ok_or_else(|| anyhow!("Could not determine empty tree OID for root commit"))?
    };
    load_range_file_diff(repo_root, &base_oid, &commit.oid, file)
}

/// Load the unified diff patch for one file between `base_oid` and `target_oid`.
pub fn load_range_file_diff(
    repo_root: &Path,
    base_oid: &str,
    target_oid: &str,
    file: &GitCommitFile,
) -> Result<LoadedFileDiff> {
    validate_oid(base_oid)?;
    validate_oid(target_oid)?;

    let mut extra_args = vec![base_oid.to_owned(), target_oid.to_owned(), "--".into()];
    if let Some(old_path) = &file.old_repo_path {
        extra_args.push(old_path.clone());
    }
    extra_args.push(file.repo_path.clone());

    run_unified_diff_with_fallback(repo_root, &extra_args, || {
        "No textual differences to display for this file.".into()
    })
}

/// Load bounded before/after SVG text for one file in a single commit (against its first parent,
/// or against nothing for root commits).
pub fn load_commit_svg_diff_sources(
    repo_root: &Path,
    commit: &GitCommitDetail,
    file: &GitCommitFile,
) -> Result<SvgDiffSources> {
    validate_oid(&commit.oid)?;
    if let Some(first_parent) = commit.parents.first() {
        return load_range_svg_diff_sources(repo_root, first_parent, &commit.oid, file);
    }
    let after = if file.status != GitFileStatus::Deleted && is_svg_path(&file.repo_path) {
        load_git_blob_text(
            repo_root,
            &format!("{}:{}", commit.oid, file.repo_path),
            MAX_DIFF_BYTES,
        )
    } else {
        SvgBlobContent::Missing
    };
    Ok(SvgDiffSources {
        before_path: None,
        after_path: after.is_present().then(|| file.display_path.clone()),
        before: SvgBlobContent::Missing,
        after,
    })
}

/// Load bounded before/after SVG text for one file between `base_oid` and `target_oid`.
pub fn load_range_svg_diff_sources(
    repo_root: &Path,
    base_oid: &str,
    target_oid: &str,
    file: &GitCommitFile,
) -> Result<SvgDiffSources> {
    validate_oid(base_oid)?;
    validate_oid(target_oid)?;

    let old_repo_path = file.old_repo_path.as_deref().unwrap_or(&file.repo_path);
    let old_display_path = file
        .old_display_path
        .as_deref()
        .unwrap_or(&file.display_path);

    let before = if file.status != GitFileStatus::Added && is_svg_path(old_repo_path) {
        load_git_blob_text(
            repo_root,
            &format!("{base_oid}:{old_repo_path}"),
            MAX_DIFF_BYTES,
        )
    } else {
        SvgBlobContent::Missing
    };
    let after = if file.status != GitFileStatus::Deleted && is_svg_path(&file.repo_path) {
        load_git_blob_text(
            repo_root,
            &format!("{target_oid}:{}", file.repo_path),
            MAX_DIFF_BYTES,
        )
    } else {
        SvgBlobContent::Missing
    };
    Ok(SvgDiffSources {
        before_path: before.is_present().then(|| old_display_path.to_owned()),
        after_path: after.is_present().then(|| file.display_path.clone()),
        before,
        after,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = run_git(dir, args, MAX_STATUS_BYTES, GIT_TIMEOUT).expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init"]);
        git(dir.path(), &["config", "user.name", "Test User"]);
        git(dir.path(), &["config", "user.email", "test@example.com"]);
        dir
    }

    fn synthetic_commit(oid: &str, parents: &[&str], is_head: bool) -> GitCommitSummary {
        GitCommitSummary {
            oid: oid.into(),
            short_oid: oid[..oid.len().min(7)].into(),
            parents: parents.iter().map(|s| (*s).into()).collect(),
            subject: format!("commit {oid}"),
            author_name: "Alice".into(),
            author_email: "alice@example.com".into(),
            committer_timestamp: 1_700_000_000,
            refs: Vec::new(),
            is_head,
            is_merge: parents.len() > 1,
            is_stash: false,
        }
    }

    /// Mathematical continuity invariant: for every adjacent pair of rows `(r, r+1)`,
    /// every `(lane, color, dashed)` exiting the bottom of row `r` must appear at the
    /// top entry of row `r+1`, and vice versa (aside from converging secondary curves
    /// that merge onto an already-exiting pass-through lane).
    fn assert_boundary_continuity(rows: &[GitGraphRow]) {
        for pair in rows.windows(2) {
            let prev = &pair[0].layout;
            let next = &pair[1].layout;

            let next_top: BTreeSet<(usize, usize, bool)> = next
                .edges
                .iter()
                .filter(|e| {
                    matches!(
                        e.kind,
                        GraphEdgeKind::PassThrough | GraphEdgeKind::IncomingMerge
                    )
                })
                .map(|e| (e.from_lane, e.color_index, e.dashed))
                .collect();

            let prev_bottom_lanes: BTreeSet<usize> = prev
                .edges
                .iter()
                .filter(|e| {
                    matches!(
                        e.kind,
                        GraphEdgeKind::PassThrough | GraphEdgeKind::OutgoingParent
                    )
                })
                .map(|e| e.to_lane)
                .collect();

            let next_top_lanes: BTreeSet<usize> =
                next_top.iter().map(|(lane, _, _)| *lane).collect();

            assert_eq!(
                prev_bottom_lanes, next_top_lanes,
                "lane mismatch between rows:\nprev={prev:?}\nnext={next:?}"
            );

            // Every incoming top segment in `next` must have an exact color+dashed match
            // exiting the bottom of `prev`.
            let prev_bottom_exact: BTreeSet<(usize, usize, bool)> = prev
                .edges
                .iter()
                .filter(|e| {
                    matches!(
                        e.kind,
                        GraphEdgeKind::PassThrough | GraphEdgeKind::OutgoingParent
                    )
                })
                .map(|e| (e.to_lane, e.color_index, e.dashed))
                .collect();
            for entry in &next_top {
                assert!(
                    prev_bottom_exact.contains(entry),
                    "missing matching bottom exit {entry:?} in prev={prev:?} for next={next:?}"
                );
            }

            // Pass-through lanes must never cross each other.
            let pass_throughs: Vec<(usize, usize)> = prev
                .edges
                .iter()
                .filter(|e| e.kind == GraphEdgeKind::PassThrough)
                .map(|e| (e.from_lane, e.to_lane))
                .collect();
            for i in 0..pass_throughs.len() {
                for j in (i + 1)..pass_throughs.len() {
                    let (a_from, a_to) = pass_throughs[i];
                    let (b_from, b_to) = pass_throughs[j];
                    assert_eq!(
                        a_from.cmp(&b_from),
                        a_to.cmp(&b_to),
                        "pass-through crossing detected: ({a_from}->{a_to}) vs ({b_from}->{b_to})"
                    );
                }
            }
        }
    }

    #[test]
    fn graph_command_parses_single_line_invocations() {
        assert_eq!(graph_command("/graph"), Some(None));
        assert_eq!(graph_command("/GRAPH   "), Some(None));
        assert_eq!(graph_command("/gitgraph"), Some(None));
        assert_eq!(graph_command("/GitGraph main"), Some(Some("main".into())));
        assert_eq!(
            graph_command("/graph origin/release-1.0"),
            Some(Some("origin/release-1.0".into()))
        );
        assert_eq!(graph_command(" /graph"), None);
        assert_eq!(graph_command("/graph\nnext"), None);
        assert_eq!(graph_command("/graphs"), None);
        assert_eq!(graph_command("/diff"), None);
    }

    #[test]
    fn layout_preserves_continuity_across_linear_merge_octopus_crisscross_and_uncommitted() {
        // 1. Complex diamond + merge + second branch + octopus merge + orphan root + uncommitted
        let commits = vec![
            synthetic_commit("c8", &["c7", "c6"], true), // HEAD merge
            synthetic_commit("c7", &["c5"], false),      // mainline
            synthetic_commit("c6", &["c5", "c4", "c3"], false), // octopus merge (3 parents!)
            synthetic_commit("c5", &["c2"], false),
            synthetic_commit("c4", &["c2"], false),
            synthetic_commit("c3", &["c1"], false),
            synthetic_commit("c2", &["c1"], false),
            synthetic_commit("c1", &[], false),     // root 1
            synthetic_commit("orphan", &[], false), // disconnected orphan branch root
        ];
        let dirty = UncommittedSummary {
            staged_count: 1,
            unstaged_count: 2,
            untracked_count: 0,
            total_count: 3,
        };
        let (rows, max_lanes) = compute_graph_layout(commits, Some(dirty), Some("c8"), false);
        assert_eq!(rows.len(), 10);
        assert!(max_lanes >= 3);
        assert_eq!(rows[0].layout.node_kind, GraphNodeKind::Uncommitted);
        assert_eq!(rows[1].layout.node_kind, GraphNodeKind::Head);
        // Uncommitted node connects to HEAD via dashed edge.
        assert!(rows[0].layout.edges.iter().all(|e| e.dashed));
        assert!(
            rows[1]
                .layout
                .edges
                .iter()
                .any(|e| e.kind == GraphEdgeKind::IncomingMerge && e.dashed)
        );
        assert_boundary_continuity(&rows);

        // 2. Crisscross merge where HEAD is NOT row 0 (another branch has newer commit)
        let commits = vec![
            synthetic_commit("side_tip", &["b1"], false),
            synthetic_commit("head_commit", &["m1", "b1"], true),
            synthetic_commit("b1", &["base"], false),
            synthetic_commit("m1", &["base"], false),
            synthetic_commit("base", &[], false),
        ];
        let (rows, _) = compute_graph_layout(commits, Some(dirty), Some("head_commit"), false);
        assert_eq!(rows[0].layout.node_kind, GraphNodeKind::Uncommitted);
        assert_eq!(rows[2].layout.node_kind, GraphNodeKind::Head);
        assert_boundary_continuity(&rows);
    }

    #[test]
    fn non_git_and_unborn_repositories_degrade_cleanly() {
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(
            load_graph(plain.path(), &GitGraphQuery::default()).unwrap(),
            GitGraphResult::NotAGitRepo
        );

        let unborn = init_repo();
        fs::write(unborn.path().join("hello.txt"), "hi\n").unwrap();
        let GitGraphResult::Ready(snap) =
            load_graph(unborn.path(), &GitGraphQuery::default()).unwrap()
        else {
            panic!("expected ready graph for unborn repo");
        };
        assert!(snap.head_oid.is_none());
        assert_eq!(snap.commit_count(), 0);
        assert_eq!(snap.rows.len(), 1);
        assert!(matches!(rows_first(&snap), GitGraphRowKind::Uncommitted(_)));
    }

    fn rows_first(snap: &GitGraphSnapshot) -> &GitGraphRowKind {
        &snap.rows[0].kind
    }

    fn ready(dir: &Path, query: &GitGraphQuery) -> Box<GitGraphSnapshot> {
        let GitGraphResult::Ready(snapshot) = load_graph(dir, query).unwrap() else {
            panic!("expected graph snapshot");
        };
        assert_boundary_continuity(&snapshot.rows);
        snapshot
    }

    #[test]
    fn selected_histories_interleave_by_committer_time_across_one_global_page() {
        let repo = init_repo();
        let dir = repo.path();
        let tree = git(dir, &["write-tree"]);
        let commit = |subject: &str, second: i64, parent: Option<&str>| {
            let mut cmd = std::process::Command::new(zevria_foundation::shell::git_executable());
            #[cfg(windows)]
            zevria_foundation::windows_process::configure_captured_std_command(&mut cmd);
            cmd.current_dir(dir)
                .env(
                    "GIT_COMMITTER_DATE",
                    format!("{} +0000", 1_700_000_000 + second),
                )
                .env(
                    "GIT_AUTHOR_DATE",
                    format!("{} +0000", 1_690_000_000 - second),
                )
                .args(["commit-tree", &tree, "-m", subject]);
            if let Some(parent) = parent {
                cmd.args(["-p", parent]);
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        // Deliberately skew the root's clock: children must still precede it.
        let root = commit("root", 60, None);
        let a1 = commit("a1", 10, Some(&root));
        let b1 = commit("b1", 20, Some(&root));
        let a2 = commit("a2", 30, Some(&a1));
        let b2 = commit("b2", 40, Some(&b1));
        let other = commit("not selected", 50, Some(&root));
        let orphan = commit("disconnected", 25, None);
        git(dir, &["symbolic-ref", "HEAD", "refs/heads/other"]);
        for (name, tip) in [
            ("refs/heads/other", &other),
            ("refs/heads/a", &a2),
            ("refs/heads/b", &b2),
            ("refs/remotes/origin/a", &a2),
            ("refs/remotes/origin/orphan", &orphan),
            ("refs/tags/other", &other),
        ] {
            git(dir, &["update-ref", name, tip]);
        }
        fs::write(dir.join("untracked"), "dirty").unwrap();
        let branches = GitGraphRefFilter::All
            .toggle_branch("refs/heads/b")
            .toggle_branch("refs/heads/a");
        assert_eq!(
            branches,
            GitGraphRefFilter::from_branches([
                "refs/heads/a".into(),
                "refs/heads/b".into(),
                "refs/heads/a".into()
            ])
        );
        let mut query = GitGraphQuery {
            ref_filter: branches.clone(),
            limit: 3,
            ..Default::default()
        };
        let first = ready(dir, &query);
        assert!(first.has_more);
        assert_eq!(first.commit_count(), 3);
        assert!(first.rows[0].layout.edges.is_empty()); // dirty, but HEAD isn't in this graph
        query.limit = 5;
        let full = ready(dir, &query);
        assert!(!full.has_more);
        assert_eq!(first.rows, full.rows[..first.rows.len()]);
        let commits: Vec<_> = full.rows.iter().filter_map(GitGraphRow::commit).collect();
        assert_eq!(
            commits
                .iter()
                .map(|c| c.subject.as_str())
                .collect::<Vec<_>>(),
            ["b2", "a2", "b1", "a1", "root"]
        );
        assert_eq!(commits[0].committer_timestamp, 1_700_000_040);
        let detail = load_commit_detail(dir, "", &b2).unwrap();
        assert_eq!(detail.author_timestamp, 1_689_999_960);
        assert_eq!(detail.committer_timestamp, commits[0].committer_timestamp);
        assert_eq!(full.max_lanes, 2);
        assert!(full.find_oid_index(&other).is_none());

        query.ref_filter =
            GitGraphRefFilter::Ref("refs/heads/a".into()).toggle_branch("refs/remotes/origin/a");
        let same_tip = ready(dir, &query);
        assert_eq!(same_tip.max_lanes, 1);
        assert_eq!(same_tip.commit_count(), 3);
        assert_eq!(same_tip.rows[1].commit().unwrap().refs.len(), 2);
        query.ref_filter = query.ref_filter.toggle_branch("refs/remotes/origin/orphan");
        let disconnected = ready(dir, &query);
        let row = &disconnected.rows[disconnected.find_oid_index(&orphan).unwrap()];
        assert!(
            row.layout
                .edges
                .iter()
                .all(|e| e.kind == GraphEdgeKind::PassThrough)
        );
        assert_eq!(disconnected.commit_count(), 4);

        query.include_remotes = false;
        let local = ready(dir, &query);
        assert_eq!(
            local.ref_filter,
            GitGraphRefFilter::Ref("refs/heads/a".into())
        );
        assert_eq!(local.commit_count(), 3);
        assert_eq!(local.rows[1].commit().unwrap().refs.len(), 1);
        assert_eq!(local.remote_branches.len(), 2); // still selectable in the picker
        git(dir, &["update-ref", "-d", "refs/heads/b"]);
        query.ref_filter = branches
            .toggle_branch("refs/tags/other")
            .toggle_branch("--all");
        assert_eq!(ready(dir, &query).ref_filter, local.ref_filter);
        git(dir, &["update-ref", "-d", "refs/heads/a"]);
        let all_local = ready(dir, &query);
        assert_eq!(all_local.ref_filter, GitGraphRefFilter::All);
        assert_eq!(all_local.commit_count(), 2);
        assert!(all_local.find_oid_index(&orphan).is_none());
    }

    #[test]
    fn real_repo_branches_merge_annotated_tag_detail_compare_and_diffs() {
        let dir = init_repo();
        fs::write(
            dir.path().join("main.rs"),
            "fn main() { println!(\"v1\"); }\n",
        )
        .unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "root commit"]);
        let root_oid = git(dir.path(), &["rev-parse", "HEAD"]);
        git(dir.path(), &["tag", "-a", "v0.1.0", "-m", "first release"]);

        // Create feature branch
        git(dir.path(), &["checkout", "-b", "feature/graph"]);
        fs::write(dir.path().join("graph.rs"), "pub fn draw() {}\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(
            dir.path(),
            &["commit", "-m", "add graph module\n\nDetailed body text."],
        );
        let feat_oid = git(dir.path(), &["rev-parse", "HEAD"]);

        // Advance default branch and merge feature
        git(dir.path(), &["checkout", "-"]);
        fs::write(
            dir.path().join("main.rs"),
            "fn main() { println!(\"v2\"); }\n",
        )
        .unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "update main"]);
        git(
            dir.path(),
            &[
                "merge",
                "--no-ff",
                "feature/graph",
                "-m",
                "Merge feature/graph",
            ],
        );
        let merge_oid = git(dir.path(), &["rev-parse", "HEAD"]);

        let mut query = GitGraphQuery {
            ref_filter: GitGraphRefFilter::Head,
            ..Default::default()
        };
        let merged = ready(dir.path(), &query);
        assert_eq!(merged.commit_count(), 4);
        assert_eq!(merged.rows[0].layout.edges.len(), 2);
        query.first_parent_only = true;
        let line = ready(dir.path(), &query);
        assert_eq!(line.commit_count(), 3);
        assert!(line.find_oid_index(&feat_oid).is_none());
        assert_eq!(line.max_lanes, 1);
        assert!(line.rows[0].commit().unwrap().is_merge);
        assert_eq!(line.rows[0].layout.edges.len(), 1);
        query.ref_filter = GitGraphRefFilter::All;
        let separate = ready(dir.path(), &query);
        assert!(separate.find_oid_index(&feat_oid).is_some());
        assert_eq!(separate.rows[0].layout.edges.len(), 1);

        // Dirty working tree file
        fs::write(dir.path().join("dirty.txt"), "uncommitted\n").unwrap();

        let GitGraphResult::Ready(snap) =
            load_graph(dir.path(), &GitGraphQuery::default()).unwrap()
        else {
            panic!("expected ready graph");
        };

        assert_boundary_continuity(&snap.rows);
        assert_eq!(snap.head_oid.as_deref(), Some(merge_oid.as_str()));
        assert_eq!(snap.commit_count(), 4);
        assert!(snap.uncommitted.is_some());
        assert_eq!(snap.rows.len(), 5); // 1 uncommitted + 4 commits
        assert!(
            snap.tags
                .iter()
                .any(|t| t.name == "v0.1.0" && t.commit_oid == root_oid)
        );

        // Annotated tag should attach directly to the peeled root commit!
        let root_row = snap
            .rows
            .iter()
            .find(|r| r.oid() == Some(&root_oid))
            .unwrap();
        assert!(
            root_row
                .commit()
                .unwrap()
                .refs
                .iter()
                .any(|r| r.kind == GitRefKind::Tag && r.name == "v0.1.0")
        );

        // Commit detail on root commit (0 parents) + file diff against empty tree
        let root_detail = load_commit_detail(&snap.repo_root, "", &root_oid).unwrap();
        assert!(root_detail.parents.is_empty());
        assert_eq!(root_detail.files.len(), 1);
        assert_eq!(root_detail.files[0].status, GitFileStatus::Added);
        let LoadedFileDiff::Patch { patch, .. } = load_commit_file_diff(
            &snap.repo_root,
            snap.empty_tree_oid.as_deref(),
            &root_detail,
            &root_detail.files[0],
        )
        .unwrap() else {
            panic!("expected root commit patch");
        };
        assert!(patch.contains("fn main()"));

        // Commit detail on feature commit preserves multi-line body
        let feat_detail = load_commit_detail(&snap.repo_root, "", &feat_oid).unwrap();
        assert_eq!(feat_detail.subject, "add graph module");
        assert_eq!(feat_detail.body, "Detailed body text.");

        // Commit detail on merge commit lists merged file via --first-parent
        let merge_detail = load_commit_detail(&snap.repo_root, "", &merge_oid).unwrap();
        assert_eq!(merge_detail.parents.len(), 2);
        assert!(merge_detail.files.iter().any(|f| f.repo_path == "graph.rs"));

        // Two-commit comparison: root..merge shows both main.rs modified and graph.rs added
        let cmp = load_compare_detail(&snap.repo_root, "", &root_oid, &merge_oid).unwrap();
        assert_eq!(cmp.files.len(), 2);
        let graph_file = cmp
            .files
            .iter()
            .find(|f| f.repo_path == "graph.rs")
            .unwrap();
        let LoadedFileDiff::Patch { patch, .. } =
            load_range_file_diff(&snap.repo_root, &root_oid, &merge_oid, graph_file).unwrap()
        else {
            panic!("expected compare patch");
        };
        assert!(patch.contains("+pub fn draw()"));

        // Filter to feature/graph branch only -> sees feature + root (2 commits)
        let feat_ref = snap.resolve_ref_filter("feature/graph").unwrap();
        let GitGraphResult::Ready(filtered) = load_graph(
            dir.path(),
            &GitGraphQuery {
                ref_filter: feat_ref,
                ..Default::default()
            },
        )
        .unwrap() else {
            panic!("expected filtered graph");
        };
        assert_eq!(filtered.commit_count(), 2);
        assert_boundary_continuity(&filtered.rows);
    }

    fn synthetic_file(path: &str, status: GitFileStatus) -> GitCommitFile {
        GitCommitFile {
            repo_path: path.into(),
            display_path: path.into(),
            old_repo_path: None,
            old_display_path: None,
            status,
            stats: None,
        }
    }

    #[test]
    fn commit_file_tree_compacts_single_child_folders_and_sorts_folders_first() {
        let files = vec![
            synthetic_file("Cargo.toml", GitFileStatus::Modified),
            synthetic_file(
                "include/gpf/predicates/filter/semi_static.hpp",
                GitFileStatus::Modified,
            ),
            synthetic_file(
                "include/gpf/predicates/core/sign.hpp",
                GitFileStatus::Modified,
            ),
            synthetic_file(
                "include/gpf/predicates/core/binary64.hpp",
                GitFileStatus::Added,
            ),
            synthetic_file(
                "include/gpf/predicates/arithmetic/interval.hpp",
                GitFileStatus::Modified,
            ),
            synthetic_file("src/detail/grouped.hpp", GitFileStatus::Modified),
            synthetic_file("src/lib.cpp", GitFileStatus::Modified),
        ];

        let tree = CommitFileTree::from_files(&files);
        assert!(tree.has_folders());
        assert_eq!(tree.folders.len(), 2);
        assert_eq!(tree.files.len(), 1);
        assert_eq!(tree.files[0].name, "Cargo.toml");
        assert_eq!(tree.files[0].file_index, 0);

        // `include/gpf/predicates` compacts into one folder because each step has 1 subfolder and 0 files.
        let inc = &tree.folders[0];
        assert_eq!(inc.key, "include/gpf/predicates");
        assert_eq!(inc.segments, vec!["include", "gpf", "predicates"]);
        assert_eq!(inc.file_count, 4);
        assert_eq!(
            inc.folders
                .iter()
                .map(|f| f.key.as_str())
                .collect::<Vec<_>>(),
            vec![
                "include/gpf/predicates/arithmetic",
                "include/gpf/predicates/core",
                "include/gpf/predicates/filter",
            ]
        );

        // `src` has both a subfolder (`detail`) and a direct file (`lib.cpp`), so it does NOT compact.
        let src = &tree.folders[1];
        assert_eq!(src.key, "src");
        assert_eq!(src.segments, vec!["src"]);
        assert_eq!(src.file_count, 2);
        assert_eq!(src.folders.len(), 1);
        assert_eq!(src.folders[0].key, "src/detail");
        assert_eq!(src.files.len(), 1);
        assert_eq!(src.files[0].name, "lib.cpp");

        // Expanded flatten emits folders before files at every level with exact depths.
        let expanded = tree.flatten(&HashSet::new());
        let labels: Vec<(usize, String)> = expanded
            .iter()
            .map(|row| match &row.kind {
                CommitFileTreeRowKind::Folder { segments, .. } => {
                    (row.depth, format!("D:{}", segments.join(" / ")))
                }
                CommitFileTreeRowKind::File { name, .. } => (row.depth, format!("F:{name}")),
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                (0, "D:include / gpf / predicates".into()),
                (1, "D:arithmetic".into()),
                (2, "F:interval.hpp".into()),
                (1, "D:core".into()),
                (2, "F:binary64.hpp".into()),
                (2, "F:sign.hpp".into()),
                (1, "D:filter".into()),
                (2, "F:semi_static.hpp".into()),
                (0, "D:src".into()),
                (1, "D:detail".into()),
                (2, "F:grouped.hpp".into()),
                (1, "F:lib.cpp".into()),
                (0, "F:Cargo.toml".into()),
            ]
        );
    }

    #[test]
    fn commit_file_tree_flatten_respects_collapse_and_unique_nested_keys() {
        let files = vec![
            synthetic_file("a/common/mod.rs", GitFileStatus::Modified),
            synthetic_file("a/lib.rs", GitFileStatus::Modified),
            synthetic_file("b/common/mod.rs", GitFileStatus::Added),
            synthetic_file("b/lib.rs", GitFileStatus::Modified),
        ];

        let tree = CommitFileTree::from_files(&files);
        assert_eq!(
            tree.all_folder_keys(),
            vec!["a", "a/common", "b", "b/common"]
        );

        let mut collapsed = HashSet::new();
        collapsed.insert("a/common".to_owned());
        assert!(tree.has_any_expanded(&collapsed));

        let rows = tree.flatten(&collapsed);
        // `a/common` is collapsed (its `mod.rs` hidden), while `b/common/mod.rs` stays visible.
        assert!(
            !rows
                .iter()
                .any(|r| matches!(r.kind, CommitFileTreeRowKind::File { file_index: 0, .. }))
        );
        assert!(
            rows.iter()
                .any(|r| matches!(r.kind, CommitFileTreeRowKind::File { file_index: 2, .. }))
        );

        // Collapsing all top-level folders makes `has_any_expanded` return false.
        let all: HashSet<String> = tree.all_folder_keys().into_iter().collect();
        assert!(!tree.has_any_expanded(&all));
        let top_only = tree.flatten(&all);
        assert_eq!(top_only.len(), 2);
    }

    #[test]
    fn commit_file_tree_handles_empty_and_root_only_lists() {
        let empty = CommitFileTree::from_files(&[]);
        assert!(!empty.has_folders());
        assert!(empty.flatten(&HashSet::new()).is_empty());

        let root_only = CommitFileTree::from_files(&[
            synthetic_file("README.md", GitFileStatus::Modified),
            synthetic_file("Cargo.toml", GitFileStatus::Modified),
        ]);
        assert!(!root_only.has_folders());
        let rows = root_only.flatten(&HashSet::new());
        assert_eq!(rows.len(), 2);
        assert!(matches!(
            &rows[0],
            CommitFileTreeRow {
                depth: 0,
                kind: CommitFileTreeRowKind::File { name, file_index: 1 }
            } if name == "Cargo.toml"
        ));
    }

    #[test]
    fn commit_and_range_svg_diff_sources_cover_root_modify_and_delete() {
        let dir = init_repo();
        let v1 =
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle r="6"/></svg>"#;
        let v2 = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32"/></svg>"#;

        fs::write(dir.path().join("logo.svg"), v1).unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "root svg"]);
        let root_oid = git(dir.path(), &["rev-parse", "HEAD"]);

        fs::write(dir.path().join("logo.svg"), v2).unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "update svg"]);
        let mod_oid = git(dir.path(), &["rev-parse", "HEAD"]);

        fs::remove_file(dir.path().join("logo.svg")).unwrap();
        git(dir.path(), &["add", "-A"]);
        git(dir.path(), &["commit", "-m", "delete svg"]);
        let del_oid = git(dir.path(), &["rev-parse", "HEAD"]);

        let root_detail = load_commit_detail(dir.path(), "", &root_oid).unwrap();
        let root_svg =
            load_commit_svg_diff_sources(dir.path(), &root_detail, &root_detail.files[0]).unwrap();
        assert_eq!(root_svg.before, SvgBlobContent::Missing);
        assert_eq!(root_svg.after.text().map(AsRef::as_ref), Some(v1));

        let mod_detail = load_commit_detail(dir.path(), "", &mod_oid).unwrap();
        let mod_svg =
            load_commit_svg_diff_sources(dir.path(), &mod_detail, &mod_detail.files[0]).unwrap();
        assert_eq!(mod_svg.before.text().map(AsRef::as_ref), Some(v1));
        assert_eq!(mod_svg.after.text().map(AsRef::as_ref), Some(v2));

        let del_detail = load_commit_detail(dir.path(), "", &del_oid).unwrap();
        let del_svg =
            load_commit_svg_diff_sources(dir.path(), &del_detail, &del_detail.files[0]).unwrap();
        assert_eq!(del_svg.before.text().map(AsRef::as_ref), Some(v2));
        assert_eq!(del_svg.after, SvgBlobContent::Missing);

        let cmp = load_compare_detail(dir.path(), "", &root_oid, &mod_oid).unwrap();
        let range_svg =
            load_range_svg_diff_sources(dir.path(), &root_oid, &mod_oid, &cmp.files[0]).unwrap();
        assert_eq!(range_svg.before.text().map(AsRef::as_ref), Some(v1));
        assert_eq!(range_svg.after.text().map(AsRef::as_ref), Some(v2));
    }
}
