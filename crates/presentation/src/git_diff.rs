//! Frontend-neutral Git status and diff loading for read-only workspace review.
use crate::file_view::is_svg_path;
use crate::git_process::{
    GIT_TIMEOUT, RepoInfo, RepoResolution, load_git_blob_text, load_worktree_text, resolve_repo,
    run_git, run_unified_diff_with_fallback,
};
pub use crate::git_process::{MAX_DIFF_BYTES, MAX_STATUS_BYTES};
use anyhow::{Context as _, Result, anyhow};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use zevria_foundation::contained_read::{OpenedRoot, ReadError, RelativePath, read_regular};

/// Which Git comparison range the diff view inspects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GitDiffScope {
    /// Combined uncommitted changes (`HEAD` vs working tree, plus untracked files).
    #[default]
    All,
    /// Staged changes only (`HEAD` vs index).
    Staged,
    /// Unstaged changes (`index` vs working tree, plus untracked files).
    Unstaged,
}

impl GitDiffScope {
    pub const ALL: [Self; 3] = [Self::All, Self::Staged, Self::Unstaged];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Staged => "Staged",
            Self::Unstaged => "Unstaged",
        }
    }

    pub const fn empty_message(self) -> &'static str {
        match self {
            Self::All => "Working tree is clean.",
            Self::Staged => "No staged changes.",
            Self::Unstaged => "No unstaged changes.",
        }
    }
}

/// High-level change status for a file in a given scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GitFileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    Untracked,
    Conflicted,
    TypeChanged,
}

impl GitFileStatus {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Copied => "C",
            Self::Untracked => "U",
            Self::Conflicted => "!",
            Self::TypeChanged => "T",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Modified => "Modified",
            Self::Added => "Added",
            Self::Deleted => "Deleted",
            Self::Renamed => "Renamed",
            Self::Copied => "Copied",
            Self::Untracked => "Untracked",
            Self::Conflicted => "Conflicted",
            Self::TypeChanged => "Type changed",
        }
    }
}

/// Per-file line count summary reported by `git diff --numstat`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileLineStats {
    pub additions: usize,
    pub deletions: usize,
    pub binary: bool,
}

/// One changed file in the repository (filtered to the active workspace prefix).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitChangedFile {
    /// Repository-root-relative POSIX path used when invoking `git diff`.
    pub repo_path: String,
    /// Workspace-relative display path (stripped of `workspace_prefix` when inside a subdirectory).
    pub display_path: String,
    /// Original repository-root-relative path for renames and copies.
    pub old_repo_path: Option<String>,
    /// Original workspace-relative path for display.
    pub old_display_path: Option<String>,
    pub staged_status: Option<GitFileStatus>,
    pub unstaged_status: Option<GitFileStatus>,
    pub all_status: GitFileStatus,
    pub all_stats: Option<FileLineStats>,
    pub staged_stats: Option<FileLineStats>,
    pub unstaged_stats: Option<FileLineStats>,
}

impl GitChangedFile {
    pub fn in_scope(&self, scope: GitDiffScope) -> bool {
        match scope {
            GitDiffScope::All => true,
            GitDiffScope::Staged => self.staged_status.is_some(),
            GitDiffScope::Unstaged => {
                self.unstaged_status.is_some()
                    || self.all_status == GitFileStatus::Untracked
                    || self.all_status == GitFileStatus::Conflicted
            }
        }
    }

    pub fn status_for(&self, scope: GitDiffScope) -> GitFileStatus {
        match scope {
            GitDiffScope::All => self.all_status,
            GitDiffScope::Staged => self.staged_status.unwrap_or(self.all_status),
            GitDiffScope::Unstaged => self.unstaged_status.unwrap_or(self.all_status),
        }
    }

    pub fn stats_for(&self, scope: GitDiffScope) -> Option<FileLineStats> {
        match scope {
            GitDiffScope::All => self.all_stats,
            GitDiffScope::Staged => self.staged_stats,
            GitDiffScope::Unstaged => self.unstaged_stats,
        }
    }

    pub fn is_untracked(&self) -> bool {
        self.all_status == GitFileStatus::Untracked
    }

    pub fn is_conflicted(&self) -> bool {
        self.all_status == GitFileStatus::Conflicted
    }
}

/// Snapshot of the Git repository state for a workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitRepoSnapshot {
    pub repo_root: PathBuf,
    pub workspace_prefix: String,
    pub branch: String,
    pub has_head: bool,
    pub empty_tree_oid: Option<String>,
    pub files: Vec<GitChangedFile>,
}

impl GitRepoSnapshot {
    pub fn count_for(&self, scope: GitDiffScope) -> usize {
        self.files.iter().filter(|f| f.in_scope(scope)).count()
    }

    pub fn files_for(&self, scope: GitDiffScope) -> impl Iterator<Item = &GitChangedFile> {
        self.files.iter().filter(move |f| f.in_scope(scope))
    }

    pub fn totals_for(&self, scope: GitDiffScope) -> (usize, usize) {
        self.files_for(scope)
            .filter_map(|f| f.stats_for(scope))
            .filter(|s| !s.binary)
            .fold((0, 0), |(a, d), s| (a + s.additions, d + s.deletions))
    }
}

/// Result of inspecting a workspace's Git status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitStatusResult {
    Ready(GitRepoSnapshot),
    NotAGitRepo,
    GitUnavailable(String),
}

/// Result of loading the diff for a single changed file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadedFileDiff {
    Patch { patch: String, full_context: bool },
    Empty(String),
    Binary(String),
    TooLarge { limit_bytes: usize },
}

/// Content of one side (Before or After) of an SVG diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SvgBlobContent {
    Missing,
    Text(Arc<str>),
    TooLarge { limit_bytes: usize },
    Invalid(String),
}

impl SvgBlobContent {
    pub fn is_present(&self) -> bool {
        !matches!(self, Self::Missing)
    }

    pub fn text(&self) -> Option<&Arc<str>> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }
}

/// Bounded before/after SVG text snapshots for visual diff preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SvgDiffSources {
    pub before_path: Option<String>,
    pub after_path: Option<String>,
    pub before: SvgBlobContent,
    pub after: SvgBlobContent,
}

impl SvgDiffSources {
    pub fn has_any_side(&self) -> bool {
        self.before.is_present() || self.after.is_present()
    }

    pub fn has_any_text(&self) -> bool {
        self.before.text().is_some() || self.after.text().is_some()
    }
}

/// Parse a local `/diff [all|staged|unstaged]` command.
/// Only matches when the entire single-line draft is the command itself.
pub fn diff_command(input: &str) -> Option<Option<GitDiffScope>> {
    let tail = input.strip_prefix("/diff")?;
    if tail.contains(['\r', '\n']) || (!tail.is_empty() && !tail.starts_with(char::is_whitespace)) {
        return None;
    }
    let arg = tail.trim();
    if arg.is_empty() {
        return Some(None);
    }
    match arg.to_ascii_lowercase().as_str() {
        "all" => Some(Some(GitDiffScope::All)),
        "staged" | "cached" => Some(Some(GitDiffScope::Staged)),
        "unstaged" => Some(Some(GitDiffScope::Unstaged)),
        _ => None,
    }
}

/// Lightweight Git file & directory status query for the workspace file tree.
/// Runs only a single `git status --porcelain=v1 -z` without line-stat diffs.
/// Returns `Ok(None)` when `workspace` is not a Git repository or Git is unavailable.
pub fn load_tree_status(workspace: &Path) -> Result<Option<crate::file_tree::GitTreeStatus>> {
    let RepoInfo {
        repo_root,
        workspace_prefix,
        ..
    } = match resolve_repo(workspace, false)? {
        RepoResolution::Ready(info) => info,
        RepoResolution::NotAGitRepo | RepoResolution::GitUnavailable(_) => return Ok(None),
    };

    let mut status_args: Vec<&str> = vec![
        "-c",
        "core.quotepath=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
    ];
    if !workspace_prefix.is_empty() {
        status_args.push("--");
        status_args.push(&workspace_prefix);
    }

    let status_out = run_git(&repo_root, status_args, MAX_STATUS_BYTES, GIT_TIMEOUT)
        .map_err(|err| anyhow!("Failed to read git status: {err}"))?;
    if !status_out.status.success() {
        let stderr = String::from_utf8_lossy(&status_out.stderr);
        return Err(anyhow!("git status failed: {}", stderr.trim()));
    }

    let files = parse_porcelain_z(&status_out.stdout, &workspace_prefix);
    Ok(Some(crate::file_tree::GitTreeStatus::from_changed_files(
        &files,
    )))
}

/// Inspect the Git repository and working-tree status for `workspace`.
pub fn load_status(workspace: &Path) -> Result<GitStatusResult> {
    let RepoInfo {
        repo_root,
        workspace_prefix,
        has_head,
        empty_tree_oid,
        branch,
        ..
    } = match resolve_repo(workspace, false)? {
        RepoResolution::Ready(info) => info,
        RepoResolution::NotAGitRepo => return Ok(GitStatusResult::NotAGitRepo),
        RepoResolution::GitUnavailable(msg) => return Ok(GitStatusResult::GitUnavailable(msg)),
    };

    let mut status_args: Vec<&str> = vec![
        "-c",
        "core.quotepath=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
    ];
    if !workspace_prefix.is_empty() {
        status_args.push("--");
        status_args.push(&workspace_prefix);
    }

    let status_out = run_git(&repo_root, status_args, MAX_STATUS_BYTES, GIT_TIMEOUT)
        .map_err(|err| anyhow!("Failed to read git status: {err}"))?;
    if !status_out.status.success() {
        let stderr = String::from_utf8_lossy(&status_out.stderr);
        return Err(anyhow!("git status failed: {}", stderr.trim()));
    }

    let mut files = parse_porcelain_z(&status_out.stdout, &workspace_prefix);

    let has_tracked = files.iter().any(|f| !f.is_untracked());
    let has_staged = files.iter().any(|f| f.staged_status.is_some());
    let has_unstaged_tracked = files
        .iter()
        .any(|f| f.unstaged_status.is_some() && !f.is_untracked());

    let all_numstats = if has_tracked {
        let base_ref = if has_head {
            Some("HEAD")
        } else {
            empty_tree_oid.as_deref()
        };
        base_ref
            .map(|rev| load_numstats(&repo_root, &[rev], &workspace_prefix))
            .unwrap_or_default()
    } else {
        HashMap::new()
    };

    let staged_numstats = if has_staged {
        load_numstats(&repo_root, &["--cached"], &workspace_prefix)
    } else {
        HashMap::new()
    };

    let unstaged_numstats = if has_unstaged_tracked {
        load_numstats(&repo_root, &[], &workspace_prefix)
    } else {
        HashMap::new()
    };

    for file in &mut files {
        file.all_stats = all_numstats.get(&file.repo_path).copied();
        file.staged_stats = staged_numstats.get(&file.repo_path).copied();
        file.unstaged_stats = unstaged_numstats.get(&file.repo_path).copied();
    }

    files.sort_by(|a, b| a.display_path.cmp(&b.display_path));

    Ok(GitStatusResult::Ready(GitRepoSnapshot {
        repo_root,
        workspace_prefix,
        branch,
        has_head,
        empty_tree_oid,
        files,
    }))
}

fn load_numstats(
    repo_root: &Path,
    extra_args: &[&str],
    workspace_prefix: &str,
) -> HashMap<String, FileLineStats> {
    let mut args: Vec<&str> = vec![
        "-c",
        "core.quotepath=false",
        "diff",
        "--numstat",
        "-z",
        "-M",
        "--no-ext-diff",
    ];
    args.extend_from_slice(extra_args);
    if !workspace_prefix.is_empty() {
        args.push("--");
        args.push(workspace_prefix);
    }
    match run_git(repo_root, args, MAX_STATUS_BYTES, GIT_TIMEOUT) {
        Ok(out) if out.status.success() => parse_numstat_z(&out.stdout),
        _ => HashMap::new(),
    }
}

pub(crate) fn status_from_char(ch: u8) -> Option<GitFileStatus> {
    match ch {
        b'M' => Some(GitFileStatus::Modified),
        b'A' => Some(GitFileStatus::Added),
        b'D' => Some(GitFileStatus::Deleted),
        b'R' => Some(GitFileStatus::Renamed),
        b'C' => Some(GitFileStatus::Copied),
        b'T' => Some(GitFileStatus::TypeChanged),
        _ => None,
    }
}

fn is_conflict_pair(x: u8, y: u8) -> bool {
    matches!(
        (x, y),
        (b'D', b'D')
            | (b'A', b'U')
            | (b'U', b'D')
            | (b'U', b'A')
            | (b'D', b'U')
            | (b'A', b'A')
            | (b'U', b'U')
    )
}

pub(crate) fn strip_workspace_prefix(path: &str, workspace_prefix: &str) -> String {
    if workspace_prefix.is_empty() {
        path.to_owned()
    } else {
        path.strip_prefix(workspace_prefix)
            .unwrap_or(path)
            .to_owned()
    }
}

/// Parse `git status --porcelain=v1 -z` bytes.
pub(crate) fn parse_porcelain_z(bytes: &[u8], workspace_prefix: &str) -> Vec<GitChangedFile> {
    let mut files = Vec::new();
    let mut tokens = bytes.split(|&b| b == 0);
    while let Some(token) = tokens.next() {
        if token.len() < 4 || token[2] != b' ' {
            continue;
        }
        let x = token[0];
        let y = token[1];
        if x == b'!' && y == b'!' {
            continue;
        }
        let repo_path = String::from_utf8_lossy(&token[3..]).into_owned();
        let has_rename_origin = matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C');
        let old_repo_path = if has_rename_origin {
            tokens
                .next()
                .map(|raw| String::from_utf8_lossy(raw).into_owned())
        } else {
            None
        };

        let (staged_status, unstaged_status, all_status) = if x == b'?' && y == b'?' {
            (
                None,
                Some(GitFileStatus::Untracked),
                GitFileStatus::Untracked,
            )
        } else if is_conflict_pair(x, y) {
            (
                None,
                Some(GitFileStatus::Conflicted),
                GitFileStatus::Conflicted,
            )
        } else {
            let staged = status_from_char(x);
            let unstaged = status_from_char(y);
            let combined = match (staged, unstaged) {
                (Some(GitFileStatus::Added), Some(GitFileStatus::Deleted)) => {
                    GitFileStatus::Deleted
                }
                (Some(GitFileStatus::Added), _) => GitFileStatus::Added,
                (Some(GitFileStatus::Renamed), Some(GitFileStatus::Deleted))
                | (Some(GitFileStatus::Copied), Some(GitFileStatus::Deleted)) => {
                    GitFileStatus::Deleted
                }
                (Some(GitFileStatus::Renamed), _) => GitFileStatus::Renamed,
                (Some(GitFileStatus::Copied), _) => GitFileStatus::Copied,
                (Some(GitFileStatus::Deleted), _) | (_, Some(GitFileStatus::Deleted)) => {
                    GitFileStatus::Deleted
                }
                (Some(GitFileStatus::TypeChanged), _) | (_, Some(GitFileStatus::TypeChanged)) => {
                    GitFileStatus::TypeChanged
                }
                (Some(s), _) => s,
                (None, Some(u)) => u,
                (None, None) => GitFileStatus::Modified,
            };
            (staged, unstaged, combined)
        };

        let display_path = strip_workspace_prefix(&repo_path, workspace_prefix);
        let old_display_path = old_repo_path
            .as_deref()
            .map(|p| strip_workspace_prefix(p, workspace_prefix));

        files.push(GitChangedFile {
            repo_path,
            display_path,
            old_repo_path,
            old_display_path,
            staged_status,
            unstaged_status,
            all_status,
            all_stats: None,
            staged_stats: None,
            unstaged_stats: None,
        });
    }
    files
}

/// Parse `git diff --numstat -z -M` bytes into a map keyed by destination repo path.
pub(crate) fn parse_numstat_z(bytes: &[u8]) -> HashMap<String, FileLineStats> {
    let mut map = HashMap::new();
    let mut tokens = bytes.split(|&b| b == 0);
    while let Some(token) = tokens.next() {
        if token.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(token);
        let mut parts = text.splitn(3, '\t');
        let (Some(add_str), Some(del_str), Some(path_part)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let stats = if add_str == "-" || del_str == "-" {
            FileLineStats {
                additions: 0,
                deletions: 0,
                binary: true,
            }
        } else {
            FileLineStats {
                additions: add_str.parse().unwrap_or(0),
                deletions: del_str.parse().unwrap_or(0),
                binary: false,
            }
        };
        let key = if path_part.is_empty() {
            // Rename/copy entry in `-z`: `<add>\t<del>\t\0<old_path>\0<new_path>\0`.
            let _old = tokens.next();
            let Some(new_raw) = tokens.next() else {
                break;
            };
            String::from_utf8_lossy(new_raw).into_owned()
        } else {
            path_part.to_owned()
        };
        map.insert(key, stats);
    }
    map
}

/// Load the unified diff patch for a single file in `scope`.
pub fn load_file_diff(
    snapshot: &GitRepoSnapshot,
    file: &GitChangedFile,
    scope: GitDiffScope,
) -> Result<LoadedFileDiff> {
    if file.is_untracked() {
        if scope == GitDiffScope::Staged {
            return Ok(LoadedFileDiff::Empty(
                "This file is untracked and has no staged changes.".into(),
            ));
        }
        return load_untracked_file_diff(&snapshot.repo_root, file);
    }

    if scope == GitDiffScope::Staged && file.staged_status.is_none() {
        return Ok(LoadedFileDiff::Empty(
            "No staged changes for this file.".into(),
        ));
    }

    let mut extra_args: Vec<String> = Vec::new();
    match scope {
        GitDiffScope::All => {
            if snapshot.has_head {
                extra_args.push("HEAD".into());
            } else if let Some(empty_tree) = &snapshot.empty_tree_oid {
                extra_args.push(empty_tree.clone());
            } else {
                extra_args.push("--cached".into());
            }
        }
        GitDiffScope::Staged => {
            extra_args.push("--cached".into());
        }
        GitDiffScope::Unstaged => {
            if file.is_conflicted() {
                // Force standard 2-way diff instead of combined 3-way `@@@` diff.
                extra_args.push("--ours".into());
            }
        }
    }

    extra_args.push("--".into());
    if let Some(old_path) = &file.old_repo_path {
        extra_args.push(old_path.clone());
    }
    extra_args.push(file.repo_path.clone());

    let cancels_head = scope == GitDiffScope::All
        && file.staged_status.is_some()
        && file.unstaged_status.is_some();
    run_unified_diff_with_fallback(&snapshot.repo_root, &extra_args, move || {
        if cancels_head {
            "No net difference against HEAD (staged and unstaged edits cancel out). Switch to Staged or Unstaged to inspect.".into()
        } else {
            "No differences to display in this scope.".into()
        }
    })
}

fn format_git_header_path(prefix: &str, path: &str) -> String {
    let combined = format!("{prefix}{path}");
    let needs_quote = combined
        .bytes()
        .any(|b| matches!(b, b'"' | b'\\' | b'\t' | b'\r' | b'\n') || b < 0x20 || b == 0x7f);
    if !needs_quote {
        return combined;
    }
    let mut quoted = String::with_capacity(combined.len() + 2);
    quoted.push('"');
    for ch in combined.chars() {
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\t' => quoted.push_str("\\t"),
            '\r' => quoted.push_str("\\r"),
            '\n' => quoted.push_str("\\n"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                quoted.push_str(&format!("\\{:03o}", c as u32));
            }
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

fn load_untracked_file_diff(repo_root: &Path, file: &GitChangedFile) -> Result<LoadedFileDiff> {
    let canonical_root = repo_root
        .canonicalize()
        .context("Cannot access repository root")?;
    let opened = OpenedRoot::open_absolute(&canonical_root)?;
    let relative = RelativePath::new(Path::new(&file.repo_path))?;
    let handle = opened
        .open_file(&relative)
        .context("File missing or unreadable")?;
    let bytes = match read_regular(handle, MAX_DIFF_BYTES) {
        Ok(bytes) => bytes,
        Err(ReadError::Oversized { .. }) => {
            return Ok(LoadedFileDiff::TooLarge {
                limit_bytes: MAX_DIFF_BYTES,
            });
        }
        Err(err) => return Err(err.into()),
    };

    if bytes.contains(&0) {
        return Ok(LoadedFileDiff::Binary("Untracked binary file.".into()));
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(LoadedFileDiff::Binary("Untracked non-UTF-8 file.".into()));
    };

    let a_path = format_git_header_path("a/", &file.repo_path);
    let b_path = format_git_header_path("b/", &file.repo_path);
    let mut patch = format!("diff --git {a_path} {b_path}\nnew file mode 100644\n");
    if text.is_empty() {
        return Ok(LoadedFileDiff::Patch {
            patch,
            full_context: true,
        });
    }

    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    patch.push_str(&format!(
        "--- /dev/null\n+++ {b_path}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    ));
    for line in lines {
        patch.push('+');
        patch.push_str(line);
        if !line.ends_with('\n') {
            patch.push_str("\n\\ No newline at end of file\n");
        }
    }

    Ok(LoadedFileDiff::Patch {
        patch,
        full_context: true,
    })
}

/// Load bounded before/after SVG text for visual preview in the working-tree diff view.
pub fn load_svg_diff_sources(
    snapshot: &GitRepoSnapshot,
    file: &GitChangedFile,
    scope: GitDiffScope,
) -> SvgDiffSources {
    let old_repo_path = file.old_repo_path.as_deref().unwrap_or(&file.repo_path);
    let old_display_path = file
        .old_display_path
        .as_deref()
        .unwrap_or(&file.display_path);

    let (before_repo, before_display, before) = match scope {
        GitDiffScope::All => {
            let content = if snapshot.has_head && !file.is_untracked() && is_svg_path(old_repo_path)
            {
                load_git_blob_text(
                    &snapshot.repo_root,
                    &format!("HEAD:{old_repo_path}"),
                    MAX_DIFF_BYTES,
                )
            } else {
                SvgBlobContent::Missing
            };
            (old_repo_path, old_display_path, content)
        }
        GitDiffScope::Staged => {
            let content = if snapshot.has_head && !file.is_untracked() && is_svg_path(old_repo_path)
            {
                load_git_blob_text(
                    &snapshot.repo_root,
                    &format!("HEAD:{old_repo_path}"),
                    MAX_DIFF_BYTES,
                )
            } else {
                SvgBlobContent::Missing
            };
            (old_repo_path, old_display_path, content)
        }
        GitDiffScope::Unstaged => {
            if file.is_untracked() {
                (old_repo_path, old_display_path, SvgBlobContent::Missing)
            } else if file.is_conflicted() {
                let content = if is_svg_path(&file.repo_path) {
                    load_git_blob_text(
                        &snapshot.repo_root,
                        &format!(":2:{}", file.repo_path),
                        MAX_DIFF_BYTES,
                    )
                } else {
                    SvgBlobContent::Missing
                };
                (file.repo_path.as_str(), file.display_path.as_str(), content)
            } else {
                // For staged-renamed files with subsequent unstaged edits, the index already
                // holds `file.repo_path`. Fall back to `old_repo_path` if missing in index.
                let primary = if is_svg_path(&file.repo_path) {
                    load_git_blob_text(
                        &snapshot.repo_root,
                        &format!(":{}", file.repo_path),
                        MAX_DIFF_BYTES,
                    )
                } else {
                    SvgBlobContent::Missing
                };
                if primary.is_present() || old_repo_path == file.repo_path {
                    (file.repo_path.as_str(), file.display_path.as_str(), primary)
                } else if is_svg_path(old_repo_path) {
                    let fallback = load_git_blob_text(
                        &snapshot.repo_root,
                        &format!(":{old_repo_path}"),
                        MAX_DIFF_BYTES,
                    );
                    (old_repo_path, old_display_path, fallback)
                } else {
                    (old_repo_path, old_display_path, SvgBlobContent::Missing)
                }
            }
        }
    };
    let _ = before_repo;

    let after = match scope {
        GitDiffScope::All | GitDiffScope::Unstaged => {
            if is_svg_path(&file.repo_path) {
                load_worktree_text(&snapshot.repo_root, &file.repo_path, MAX_DIFF_BYTES)
            } else {
                SvgBlobContent::Missing
            }
        }
        GitDiffScope::Staged => {
            if !file.is_untracked() && is_svg_path(&file.repo_path) {
                load_git_blob_text(
                    &snapshot.repo_root,
                    &format!(":{}", file.repo_path),
                    MAX_DIFF_BYTES,
                )
            } else {
                SvgBlobContent::Missing
            }
        }
    };

    SvgDiffSources {
        before_path: before.is_present().then(|| before_display.to_owned()),
        after_path: after.is_present().then(|| file.display_path.clone()),
        before,
        after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(dir: &Path, args: &[&str]) {
        let out = run_git(dir, args, MAX_STATUS_BYTES, GIT_TIMEOUT).expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init"]);
        git(dir.path(), &["config", "user.name", "Test User"]);
        git(dir.path(), &["config", "user.email", "test@example.com"]);
        dir
    }

    #[test]
    fn diff_command_parses_exact_single_line_invocations() {
        assert_eq!(diff_command("/diff"), Some(None));
        assert_eq!(diff_command("/diff   "), Some(None));
        assert_eq!(diff_command("/diff all"), Some(Some(GitDiffScope::All)));
        assert_eq!(
            diff_command("/diff staged"),
            Some(Some(GitDiffScope::Staged))
        );
        assert_eq!(
            diff_command("/diff cached"),
            Some(Some(GitDiffScope::Staged))
        );
        assert_eq!(
            diff_command("/diff unstaged"),
            Some(Some(GitDiffScope::Unstaged))
        );
        assert_eq!(
            diff_command("/diff STAGED"),
            Some(Some(GitDiffScope::Staged))
        );
        assert_eq!(diff_command(" /diff"), None);
        assert_eq!(diff_command("/diff\nextra"), None);
        assert_eq!(diff_command("/diffstat"), None);
        assert_eq!(diff_command("/diff unknown"), None);
    }

    #[test]
    fn non_git_directory_reports_not_a_git_repo() {
        let dir = tempfile::tempdir().unwrap();
        let result = load_status(dir.path()).unwrap();
        assert_eq!(result, GitStatusResult::NotAGitRepo);
    }

    #[test]
    fn unborn_repository_lists_staged_and_untracked_files_and_loads_diffs() {
        let dir = init_repo();
        fs::write(dir.path().join("staged.rs"), "fn a() {}\n").unwrap();
        fs::write(dir.path().join("untracked.txt"), "hello\nworld").unwrap();
        git(dir.path(), &["add", "staged.rs"]);

        let GitStatusResult::Ready(snapshot) = load_status(dir.path()).unwrap() else {
            panic!("expected ready snapshot");
        };
        assert!(!snapshot.has_head);
        assert_eq!(snapshot.files.len(), 2);

        let staged = snapshot
            .files
            .iter()
            .find(|f| f.display_path == "staged.rs")
            .unwrap();
        assert_eq!(staged.all_status, GitFileStatus::Added);
        assert_eq!(staged.staged_status, Some(GitFileStatus::Added));
        assert_eq!(staged.staged_stats.unwrap().additions, 1);

        let untracked = snapshot
            .files
            .iter()
            .find(|f| f.display_path == "untracked.txt")
            .unwrap();
        assert_eq!(untracked.all_status, GitFileStatus::Untracked);

        let LoadedFileDiff::Patch {
            patch: staged_patch,
            full_context,
        } = load_file_diff(&snapshot, staged, GitDiffScope::All).unwrap()
        else {
            panic!("expected patch for staged file on unborn branch");
        };
        assert!(full_context);
        assert!(staged_patch.contains("+fn a() {}"));

        let LoadedFileDiff::Patch {
            patch: untracked_patch,
            ..
        } = load_file_diff(&snapshot, untracked, GitDiffScope::All).unwrap()
        else {
            panic!("expected synthetic patch for untracked file");
        };
        assert!(untracked_patch.contains("+++ b/untracked.txt"));
        assert!(untracked_patch.contains("+hello\n+world\n\\ No newline at end of file"));
    }

    #[test]
    fn tracks_staged_unstaged_both_renamed_deleted_and_untracked_files() {
        let dir = init_repo();
        fs::write(dir.path().join("keep.rs"), "line1\nline2\nline3\n").unwrap();
        fs::write(dir.path().join("both.rs"), "base\n").unwrap();
        fs::write(dir.path().join("rename_me.rs"), "alpha\nbeta\ngamma\n").unwrap();
        fs::write(dir.path().join("delete_me.rs"), "bye\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "initial"]);

        // Staged + unstaged (MM)
        fs::write(dir.path().join("both.rs"), "base\nstaged\n").unwrap();
        git(dir.path(), &["add", "both.rs"]);
        fs::write(dir.path().join("both.rs"), "base\nstaged\nunstaged\n").unwrap();

        // Staged rename with modification
        git(dir.path(), &["mv", "rename_me.rs", "renamed.rs"]);
        fs::write(dir.path().join("renamed.rs"), "alpha\nBETA\ngamma\n").unwrap();
        git(dir.path(), &["add", "renamed.rs"]);

        // Unstaged delete
        fs::remove_file(dir.path().join("delete_me.rs")).unwrap();

        // Untracked binary and empty files
        fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        fs::write(dir.path().join("empty.txt"), "").unwrap();

        // Spaces and UTF-8 in filename
        fs::write(dir.path().join("hello 世界.txt"), "你好\n").unwrap();

        let GitStatusResult::Ready(snapshot) = load_status(dir.path()).unwrap() else {
            panic!("expected ready snapshot");
        };
        assert!(snapshot.has_head);
        assert_eq!(snapshot.count_for(GitDiffScope::All), 6);
        assert_eq!(snapshot.count_for(GitDiffScope::Staged), 2); // both.rs, renamed.rs
        assert_eq!(snapshot.count_for(GitDiffScope::Unstaged), 5); // both.rs, delete_me.rs, blob.bin, empty.txt, hello 世界.txt

        let both = snapshot
            .files
            .iter()
            .find(|f| f.display_path == "both.rs")
            .unwrap();
        assert_eq!(both.all_stats.unwrap().additions, 2);
        assert_eq!(both.staged_stats.unwrap().additions, 1);
        assert_eq!(both.unstaged_stats.unwrap().additions, 1);

        let LoadedFileDiff::Patch { patch: all_p, .. } =
            load_file_diff(&snapshot, both, GitDiffScope::All).unwrap()
        else {
            panic!("expected all patch");
        };
        assert!(all_p.contains("+staged") && all_p.contains("+unstaged"));

        let LoadedFileDiff::Patch {
            patch: staged_p, ..
        } = load_file_diff(&snapshot, both, GitDiffScope::Staged).unwrap()
        else {
            panic!("expected staged patch");
        };
        assert!(staged_p.contains("+staged") && !staged_p.contains("+unstaged"));

        let LoadedFileDiff::Patch {
            patch: unstaged_p, ..
        } = load_file_diff(&snapshot, both, GitDiffScope::Unstaged).unwrap()
        else {
            panic!("expected unstaged patch");
        };
        assert!(!unstaged_p.contains("+staged") && unstaged_p.contains("+unstaged"));

        let renamed = snapshot
            .files
            .iter()
            .find(|f| f.display_path == "renamed.rs")
            .unwrap();
        assert_eq!(renamed.old_display_path.as_deref(), Some("rename_me.rs"));
        assert_eq!(renamed.all_status, GitFileStatus::Renamed);
        let LoadedFileDiff::Patch {
            patch: rename_p, ..
        } = load_file_diff(&snapshot, renamed, GitDiffScope::All).unwrap()
        else {
            panic!("expected rename patch");
        };
        assert!(rename_p.contains("rename from rename_me.rs"));
        assert!(rename_p.contains("rename to renamed.rs"));

        let binary = snapshot
            .files
            .iter()
            .find(|f| f.display_path == "blob.bin")
            .unwrap();
        assert!(matches!(
            load_file_diff(&snapshot, binary, GitDiffScope::All).unwrap(),
            LoadedFileDiff::Binary(_)
        ));

        let empty = snapshot
            .files
            .iter()
            .find(|f| f.display_path == "empty.txt")
            .unwrap();
        let LoadedFileDiff::Patch { patch: empty_p, .. } =
            load_file_diff(&snapshot, empty, GitDiffScope::All).unwrap()
        else {
            panic!("expected empty patch");
        };
        assert!(empty_p.contains("new file mode 100644"));

        let utf8_file = snapshot
            .files
            .iter()
            .find(|f| f.display_path == "hello 世界.txt")
            .unwrap();
        let LoadedFileDiff::Patch { patch: utf8_p, .. } =
            load_file_diff(&snapshot, utf8_file, GitDiffScope::All).unwrap()
        else {
            panic!("expected utf8 patch");
        };
        assert!(utf8_p.contains("hello 世界.txt"));
        assert!(utf8_p.contains("+你好"));
    }

    #[test]
    fn subdirectory_workspace_scopes_files_and_strips_prefix() {
        let dir = init_repo();
        let sub = dir.path().join("crates/app");
        fs::create_dir_all(&sub).unwrap();
        fs::write(dir.path().join("root.txt"), "root\n").unwrap();
        fs::write(sub.join("lib.rs"), "pub fn x() {}\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "initial"]);

        fs::write(dir.path().join("root.txt"), "root changed\n").unwrap();
        fs::write(sub.join("lib.rs"), "pub fn x() -> i32 { 1 }\n").unwrap();

        let GitStatusResult::Ready(snapshot) = load_status(&sub).unwrap() else {
            panic!("expected ready snapshot");
        };
        assert_eq!(snapshot.workspace_prefix, "crates/app/");
        assert_eq!(snapshot.files.len(), 1);
        assert_eq!(snapshot.files[0].repo_path, "crates/app/lib.rs");
        assert_eq!(snapshot.files[0].display_path, "lib.rs");

        let LoadedFileDiff::Patch { patch, .. } =
            load_file_diff(&snapshot, &snapshot.files[0], GitDiffScope::All).unwrap()
        else {
            panic!("expected patch");
        };
        assert!(patch.contains("pub fn x() -> i32 { 1 }"));
    }

    #[test]
    fn mm_edits_cancelling_head_explain_empty_net_diff() {
        let dir = init_repo();
        fs::write(dir.path().join("f.txt"), "same\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "init"]);

        fs::write(dir.path().join("f.txt"), "different\n").unwrap();
        git(dir.path(), &["add", "f.txt"]);
        fs::write(dir.path().join("f.txt"), "same\n").unwrap();

        let GitStatusResult::Ready(snapshot) = load_status(dir.path()).unwrap() else {
            panic!("expected ready snapshot");
        };
        let file = &snapshot.files[0];
        let LoadedFileDiff::Empty(msg) =
            load_file_diff(&snapshot, file, GitDiffScope::All).unwrap()
        else {
            panic!("expected empty net diff");
        };
        assert!(msg.contains("cancel out"));
        assert!(matches!(
            load_file_diff(&snapshot, file, GitDiffScope::Staged).unwrap(),
            LoadedFileDiff::Patch { .. }
        ));
    }

    #[test]
    fn parse_numstat_z_handles_normal_binary_and_renames() {
        let raw = b"10\t2\tsrc/main.rs\0-\t-\tassets/logo.png\x003\t1\t\0old/a.rs\0new/b.rs\0";
        let stats = parse_numstat_z(raw);
        assert_eq!(
            stats["src/main.rs"],
            FileLineStats {
                additions: 10,
                deletions: 2,
                binary: false
            }
        );
        assert_eq!(
            stats["assets/logo.png"],
            FileLineStats {
                additions: 0,
                deletions: 0,
                binary: true
            }
        );
        assert_eq!(
            stats["new/b.rs"],
            FileLineStats {
                additions: 3,
                deletions: 1,
                binary: false
            }
        );
    }

    #[test]
    fn load_svg_diff_sources_covers_scopes_renames_deletes_and_untracked() {
        let dir = init_repo();
        let v1 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\">\n  <g>\n    <rect width=\"10\" height=\"10\"/>\n  </g>\n</svg>\n";
        let v2 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\">\n  <g>\n    <rect width=\"20\" height=\"10\"/>\n  </g>\n</svg>\n";
        let v3 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\">\n  <g>\n    <rect width=\"30\" height=\"10\"/>\n  </g>\n</svg>\n";

        fs::write(dir.path().join("both.svg"), v1).unwrap();
        fs::write(dir.path().join("rename_old.svg"), v1).unwrap();
        fs::write(dir.path().join("delete_me.svg"), v1).unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "init svgs"]);

        // Staged + unstaged edits on both.svg
        fs::write(dir.path().join("both.svg"), v2).unwrap();
        git(dir.path(), &["add", "both.svg"]);
        fs::write(dir.path().join("both.svg"), v3).unwrap();

        // Staged rename + subsequent unstaged edit
        git(dir.path(), &["mv", "rename_old.svg", "rename_new.svg"]);
        fs::write(dir.path().join("rename_new.svg"), v2).unwrap();
        git(dir.path(), &["add", "rename_new.svg"]);
        fs::write(dir.path().join("rename_new.svg"), v3).unwrap();

        // Unstaged delete
        fs::remove_file(dir.path().join("delete_me.svg")).unwrap();

        // Untracked new svg
        fs::write(dir.path().join("added.svg"), v2).unwrap();

        let GitStatusResult::Ready(snapshot) = load_status(dir.path()).unwrap() else {
            panic!("expected ready snapshot");
        };

        let find = |name: &str| {
            snapshot
                .files
                .iter()
                .find(|f| f.display_path == name)
                .unwrap()
        };

        // both.svg across All / Staged / Unstaged
        let both = find("both.svg");
        let all = load_svg_diff_sources(&snapshot, both, GitDiffScope::All);
        assert_eq!(all.before.text().map(AsRef::as_ref), Some(v1));
        assert_eq!(all.after.text().map(AsRef::as_ref), Some(v3));

        let staged = load_svg_diff_sources(&snapshot, both, GitDiffScope::Staged);
        assert_eq!(staged.before.text().map(AsRef::as_ref), Some(v1));
        assert_eq!(staged.after.text().map(AsRef::as_ref), Some(v2));

        let unstaged = load_svg_diff_sources(&snapshot, both, GitDiffScope::Unstaged);
        assert_eq!(unstaged.before.text().map(AsRef::as_ref), Some(v2));
        assert_eq!(unstaged.after.text().map(AsRef::as_ref), Some(v3));

        // Renamed SVG: HEAD has rename_old.svg, index has rename_new.svg (v2), worktree has v3
        let renamed = find("rename_new.svg");
        let ren_all = load_svg_diff_sources(&snapshot, renamed, GitDiffScope::All);
        assert_eq!(ren_all.before_path.as_deref(), Some("rename_old.svg"));
        assert_eq!(ren_all.after_path.as_deref(), Some("rename_new.svg"));
        assert_eq!(ren_all.before.text().map(AsRef::as_ref), Some(v1));
        assert_eq!(ren_all.after.text().map(AsRef::as_ref), Some(v3));

        let ren_unstaged = load_svg_diff_sources(&snapshot, renamed, GitDiffScope::Unstaged);
        assert_eq!(ren_unstaged.before_path.as_deref(), Some("rename_new.svg"));
        assert_eq!(ren_unstaged.before.text().map(AsRef::as_ref), Some(v2));
        assert_eq!(ren_unstaged.after.text().map(AsRef::as_ref), Some(v3));

        // Deleted SVG
        let deleted = find("delete_me.svg");
        let del = load_svg_diff_sources(&snapshot, deleted, GitDiffScope::All);
        assert_eq!(del.before.text().map(AsRef::as_ref), Some(v1));
        assert_eq!(del.after, SvgBlobContent::Missing);

        // Untracked SVG
        let added = find("added.svg");
        let add = load_svg_diff_sources(&snapshot, added, GitDiffScope::All);
        assert_eq!(add.before, SvgBlobContent::Missing);
        assert_eq!(add.after.text().map(AsRef::as_ref), Some(v2));
    }

    #[test]
    fn load_tree_status_reports_workspace_relative_files_and_ancestor_rollup() {
        let non_git = tempfile::tempdir().unwrap();
        assert_eq!(load_tree_status(non_git.path()).unwrap(), None);

        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init"]);
        git(dir.path(), &["config", "user.email", "test@example.com"]);
        git(dir.path(), &["config", "user.name", "Test"]);
        fs::create_dir_all(dir.path().join("crates/app/src")).unwrap();
        fs::write(dir.path().join("crates/app/src/lib.rs"), "fn a() {}\n").unwrap();
        fs::write(dir.path().join("README.md"), "root\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "init"]);

        fs::write(dir.path().join("crates/app/src/lib.rs"), "fn b() {}\n").unwrap();
        fs::write(dir.path().join("crates/app/src/new.rs"), "fn c() {}\n").unwrap();

        let root_status = load_tree_status(dir.path()).unwrap().unwrap();
        assert_eq!(
            root_status.files.get("crates/app/src/lib.rs"),
            Some(&GitFileStatus::Modified)
        );
        assert_eq!(
            root_status.files.get("crates/app/src/new.rs"),
            Some(&GitFileStatus::Untracked)
        );
        assert_eq!(
            root_status.dirs.get("crates/app/src"),
            Some(&GitFileStatus::Modified)
        );
        assert_eq!(
            root_status.dirs.get("crates"),
            Some(&GitFileStatus::Modified)
        );

        // Subdirectory workspace strips workspace_prefix automatically.
        let sub_status = load_tree_status(&dir.path().join("crates/app"))
            .unwrap()
            .unwrap();
        assert_eq!(
            sub_status.files.get("src/lib.rs"),
            Some(&GitFileStatus::Modified)
        );
        assert_eq!(
            sub_status.files.get("src/new.rs"),
            Some(&GitFileStatus::Untracked)
        );
        assert_eq!(sub_status.dirs.get("src"), Some(&GitFileStatus::Modified));
    }
}
