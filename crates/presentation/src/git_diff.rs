//! Frontend-neutral Git status and diff loading for read-only workspace review.
use anyhow::{Context as _, Result, anyhow};
use std::{
    collections::HashMap,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use zevria_foundation::contained_read::{OpenedRoot, ReadError, RelativePath, read_regular};

pub const MAX_STATUS_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_secs(10);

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

#[derive(Debug)]
struct GitOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

#[derive(Debug)]
enum GitRunError {
    NotFound,
    TimedOut(Duration),
    OutputLimit(usize),
    Io(io::Error),
}

impl std::fmt::Display for GitRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "Git is not installed or could not be found on PATH."),
            Self::TimedOut(d) => write!(f, "git timed out after {} seconds", d.as_secs()),
            Self::OutputLimit(cap) => write!(f, "git output exceeded {cap}-byte limit"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for GitRunError {}

fn read_bounded(
    mut stream: impl io::Read,
    cap: usize,
    overflow: Arc<AtomicBool>,
) -> io::Result<Result<Vec<u8>, usize>> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(Ok(out));
        }
        if out.len().saturating_add(n) > cap {
            overflow.store(true, Ordering::Relaxed);
            return Ok(Err(cap));
        }
        out.extend_from_slice(&chunk[..n]);
    }
}

fn run_git<I, S>(
    cwd: &Path,
    args: I,
    stdout_cap: usize,
    timeout: Duration,
) -> std::result::Result<GitOutput, GitRunError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new(zevria_foundation::shell::git_executable());
    #[cfg(windows)]
    zevria_foundation::windows_process::configure_captured_std_command(&mut cmd);
    cmd.current_dir(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            GitRunError::NotFound
        } else {
            GitRunError::Io(err)
        }
    })?;

    let stdout_pipe = child.stdout.take().expect("piped stdout");
    let stderr_pipe = child.stderr.take().expect("piped stderr");
    let stdout_overflow = Arc::new(AtomicBool::new(false));
    let stderr_overflow = Arc::new(AtomicBool::new(false));

    let out_flag = Arc::clone(&stdout_overflow);
    let stdout_thread = thread::spawn(move || read_bounded(stdout_pipe, stdout_cap, out_flag));
    let err_flag = Arc::clone(&stderr_overflow);
    let stderr_thread =
        thread::spawn(move || read_bounded(stderr_pipe, MAX_STDERR_BYTES, err_flag));

    let deadline = Instant::now() + timeout;
    let mut sleep_ms = 1u64;
    let status = loop {
        if stdout_overflow.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            return Err(GitRunError::OutputLimit(stdout_cap));
        }
        if stderr_overflow.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            return Err(GitRunError::OutputLimit(MAX_STDERR_BYTES));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return Err(GitRunError::TimedOut(timeout));
                }
                thread::sleep(Duration::from_millis(sleep_ms));
                sleep_ms = (sleep_ms * 2).min(10);
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(GitRunError::Io(err));
            }
        }
    };

    let stdout = match stdout_thread
        .join()
        .map_err(|_| GitRunError::Io(io::Error::other("stdout reader panicked")))?
    {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(cap)) => return Err(GitRunError::OutputLimit(cap)),
        Err(err) => return Err(GitRunError::Io(err)),
    };
    let stderr = match stderr_thread
        .join()
        .map_err(|_| GitRunError::Io(io::Error::other("stderr reader panicked")))?
    {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(cap)) => return Err(GitRunError::OutputLimit(cap)),
        Err(err) => return Err(GitRunError::Io(err)),
    };

    Ok(GitOutput {
        status,
        stdout,
        stderr,
    })
}

/// Inspect the Git repository and working-tree status for `workspace`.
pub fn load_status(workspace: &Path) -> Result<GitStatusResult> {
    let rev_parse = match run_git(
        workspace,
        [
            "rev-parse",
            "--show-toplevel",
            "--show-prefix",
            "--is-inside-work-tree",
        ],
        64 * 1024,
        GIT_TIMEOUT,
    ) {
        Ok(output) => output,
        Err(GitRunError::NotFound) => {
            return Ok(GitStatusResult::GitUnavailable(
                "Git is not installed or could not be found on PATH.".into(),
            ));
        }
        Err(err) => return Err(err.into()),
    };

    if !rev_parse.status.success() {
        return Ok(GitStatusResult::NotAGitRepo);
    }

    let rev_text = String::from_utf8_lossy(&rev_parse.stdout);
    let mut lines = rev_text
        .trim_end_matches(['\n', '\r'])
        .split('\n')
        .map(|l| l.trim_end_matches('\r'));
    let Some(toplevel) = lines.next().filter(|s| !s.is_empty()) else {
        return Ok(GitStatusResult::NotAGitRepo);
    };
    let workspace_prefix = lines.next().unwrap_or_default().to_owned();
    let inside = lines.next().unwrap_or_default();
    if inside != "true" {
        return Ok(GitStatusResult::NotAGitRepo);
    }
    let repo_root = PathBuf::from(toplevel);

    let has_head = run_git(
        &repo_root,
        ["rev-parse", "--verify", "--quiet", "HEAD"],
        1024,
        GIT_TIMEOUT,
    )
    .map(|out| out.status.success())
    .unwrap_or(false);

    let empty_tree_oid = if has_head {
        None
    } else {
        // Compute empty tree OID dynamically so both SHA-1 and SHA-256 repositories work.
        run_git(
            &repo_root,
            ["hash-object", "-t", "tree", "--stdin"],
            1024,
            GIT_TIMEOUT,
        )
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
    };

    let branch = resolve_branch(&repo_root, has_head);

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

fn resolve_branch(repo_root: &Path, has_head: bool) -> String {
    if let Ok(out) = run_git(
        repo_root,
        ["symbolic-ref", "--quiet", "--short", "HEAD"],
        1024,
        GIT_TIMEOUT,
    ) && out.status.success()
    {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !name.is_empty() {
            return name;
        }
    }
    if has_head
        && let Ok(out) = run_git(
            repo_root,
            ["rev-parse", "--short", "HEAD"],
            1024,
            GIT_TIMEOUT,
        )
        && out.status.success()
    {
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !sha.is_empty() {
            return format!("detached @ {sha}");
        }
    }
    "Unborn branch".into()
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

fn status_from_char(ch: u8) -> Option<GitFileStatus> {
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

fn strip_workspace_prefix(path: &str, workspace_prefix: &str) -> String {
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

    match run_tracked_diff(snapshot, file, scope, Some(999_999)) {
        Ok(result) => Ok(result),
        Err(TrackedDiffError::FullContextOverflow) => {
            match run_tracked_diff(snapshot, file, scope, None) {
                Ok(result) => Ok(result),
                Err(TrackedDiffError::FullContextOverflow | TrackedDiffError::DiffOverflow) => {
                    Ok(LoadedFileDiff::TooLarge {
                        limit_bytes: MAX_DIFF_BYTES,
                    })
                }
                Err(TrackedDiffError::Other(err)) => Err(err),
            }
        }
        Err(TrackedDiffError::DiffOverflow) => Ok(LoadedFileDiff::TooLarge {
            limit_bytes: MAX_DIFF_BYTES,
        }),
        Err(TrackedDiffError::Other(err)) => Err(err),
    }
}

enum TrackedDiffError {
    FullContextOverflow,
    DiffOverflow,
    Other(anyhow::Error),
}

fn run_tracked_diff(
    snapshot: &GitRepoSnapshot,
    file: &GitChangedFile,
    scope: GitDiffScope,
    unified_context: Option<usize>,
) -> std::result::Result<LoadedFileDiff, TrackedDiffError> {
    let full_context = unified_context.is_some();
    let unified_flag = format!("-U{}", unified_context.unwrap_or(3));

    let mut args: Vec<String> = vec![
        "-c".into(),
        "core.quotepath=false".into(),
        "-c".into(),
        "diff.mnemonicPrefix=false".into(),
        "-c".into(),
        "diff.noprefix=false".into(),
        "diff".into(),
        "--no-color".into(),
        "--no-ext-diff".into(),
        "--src-prefix=a/".into(),
        "--dst-prefix=b/".into(),
        "-M".into(),
        unified_flag,
    ];

    match scope {
        GitDiffScope::All => {
            if snapshot.has_head {
                args.push("HEAD".into());
            } else if let Some(empty_tree) = &snapshot.empty_tree_oid {
                args.push(empty_tree.clone());
            } else {
                args.push("--cached".into());
            }
        }
        GitDiffScope::Staged => {
            args.push("--cached".into());
        }
        GitDiffScope::Unstaged => {
            if file.is_conflicted() {
                // Force standard 2-way diff instead of combined 3-way `@@@` diff.
                args.push("--ours".into());
            }
        }
    }

    args.push("--".into());
    if let Some(old_path) = &file.old_repo_path {
        args.push(old_path.clone());
    }
    args.push(file.repo_path.clone());

    let output = run_git(&snapshot.repo_root, &args, MAX_DIFF_BYTES, GIT_TIMEOUT).map_err(
        |err| match err {
            GitRunError::OutputLimit(_) => {
                if full_context {
                    TrackedDiffError::FullContextOverflow
                } else {
                    TrackedDiffError::DiffOverflow
                }
            }
            other => TrackedDiffError::Other(anyhow!("Failed to load diff: {other}")),
        },
    )?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(TrackedDiffError::Other(anyhow!(
            "git diff failed: {}",
            stderr.trim()
        )));
    }

    if output.stdout.is_empty() {
        let message = if scope == GitDiffScope::All
            && file.staged_status.is_some()
            && file.unstaged_status.is_some()
        {
            "No net difference against HEAD (staged and unstaged edits cancel out). Switch to Staged or Unstaged to inspect."
        } else {
            "No differences to display in this scope."
        };
        return Ok(LoadedFileDiff::Empty(message.into()));
    }

    let patch = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok(LoadedFileDiff::Patch {
        patch,
        full_context,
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
}
