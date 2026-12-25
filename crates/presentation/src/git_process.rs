//! Shared bounded, read-only Git subprocess execution for presentation models.
use crate::git_diff::{LoadedFileDiff, SvgBlobContent};
use anyhow::{Result, anyhow};
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};
use zevria_foundation::contained_read::{OpenedRoot, ReadError, RelativePath, read_regular};

pub const MAX_STATUS_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_GRAPH_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_STDERR_BYTES: usize = 64 * 1024;
pub(crate) const GIT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub(crate) struct GitOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum GitRunError {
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

#[derive(Default)]
struct PipeWaitState {
    done_pipes: u8,
    stdout_overflow: bool,
    stderr_overflow: bool,
}

struct PipeWait {
    state: Mutex<PipeWaitState>,
    changed: Condvar,
}

impl PipeWait {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PipeWaitState::default()),
            changed: Condvar::new(),
        })
    }

    fn mark_overflow(&self, is_stdout: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_stdout {
            state.stdout_overflow = true;
        } else {
            state.stderr_overflow = true;
        }
        self.changed.notify_all();
    }

    fn mark_done(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.done_pipes = state.done_pipes.saturating_add(1);
        self.changed.notify_all();
    }
}

struct PipeDoneGuard(Arc<PipeWait>);

impl Drop for PipeDoneGuard {
    fn drop(&mut self) {
        self.0.mark_done();
    }
}

fn read_bounded(
    mut stream: impl io::Read,
    cap: usize,
    wait: Arc<PipeWait>,
    is_stdout: bool,
) -> io::Result<Result<Vec<u8>, usize>> {
    let _done = PipeDoneGuard(Arc::clone(&wait));
    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(Ok(out));
        }
        if out.len().saturating_add(n) > cap {
            wait.mark_overflow(is_stdout);
            return Ok(Err(cap));
        }
        out.extend_from_slice(&chunk[..n]);
    }
}

pub(crate) fn run_git<I, S>(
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
    let wait = PipeWait::new();

    let out_wait = Arc::clone(&wait);
    let stdout_thread =
        thread::spawn(move || read_bounded(stdout_pipe, stdout_cap, out_wait, true));
    let err_wait = Arc::clone(&wait);
    let stderr_thread =
        thread::spawn(move || read_bounded(stderr_pipe, MAX_STDERR_BYTES, err_wait, false));

    let deadline = Instant::now() + timeout;
    {
        let mut guard = wait.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if guard.stdout_overflow {
                drop(guard);
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(GitRunError::OutputLimit(stdout_cap));
            }
            if guard.stderr_overflow {
                drop(guard);
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(GitRunError::OutputLimit(MAX_STDERR_BYTES));
            }
            if guard.done_pipes >= 2 {
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                drop(guard);
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(GitRunError::TimedOut(timeout));
            }
            let (next_guard, _) = wait
                .changed
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
        }
    }

    let mut sleep_ms = 1u64;
    let status = loop {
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
                sleep_ms = (sleep_ms * 2).min(5);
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoLayout {
    pub repo_root: PathBuf,
    pub workspace_prefix: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RepoLayoutResolution {
    Ready(RepoLayout),
    NotAGitRepo,
    GitUnavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoInfo {
    pub repo_root: PathBuf,
    pub workspace_prefix: String,
    pub has_head: bool,
    pub head_oid: Option<String>,
    pub empty_tree_oid: Option<String>,
    pub branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RepoResolution {
    Ready(RepoInfo),
    NotAGitRepo,
    GitUnavailable(String),
}

pub(crate) fn compute_empty_tree_oid(repo_root: &Path) -> Option<String> {
    // Compute empty tree OID dynamically so both SHA-1 and SHA-256 repositories work.
    run_git(
        repo_root,
        ["hash-object", "-t", "tree", "--stdin"],
        1024,
        GIT_TIMEOUT,
    )
    .ok()
    .filter(|out| out.status.success())
    .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    .filter(|s| !s.is_empty())
}

pub(crate) fn resolve_branch(repo_root: &Path, has_head: bool) -> String {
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

pub(crate) fn resolve_repo_layout(workspace: &Path) -> Result<RepoLayoutResolution> {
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
            return Ok(RepoLayoutResolution::GitUnavailable(
                "Git is not installed or could not be found on PATH.".into(),
            ));
        }
        Err(err) => return Err(err.into()),
    };

    if !rev_parse.status.success() {
        return Ok(RepoLayoutResolution::NotAGitRepo);
    }

    let rev_text = String::from_utf8_lossy(&rev_parse.stdout);
    let mut lines = rev_text
        .trim_end_matches(['\n', '\r'])
        .split('\n')
        .map(|l| l.trim_end_matches('\r'));
    let Some(toplevel) = lines.next().filter(|s| !s.is_empty()) else {
        return Ok(RepoLayoutResolution::NotAGitRepo);
    };
    let workspace_prefix = lines.next().unwrap_or_default().to_owned();
    let inside = lines.next().unwrap_or_default();
    if inside != "true" {
        return Ok(RepoLayoutResolution::NotAGitRepo);
    }
    Ok(RepoLayoutResolution::Ready(RepoLayout {
        repo_root: PathBuf::from(toplevel),
        workspace_prefix,
    }))
}

pub(crate) fn resolve_repo(workspace: &Path, always_empty_tree: bool) -> Result<RepoResolution> {
    let RepoLayout {
        repo_root,
        workspace_prefix,
    } = match resolve_repo_layout(workspace)? {
        RepoLayoutResolution::Ready(layout) => layout,
        RepoLayoutResolution::NotAGitRepo => return Ok(RepoResolution::NotAGitRepo),
        RepoLayoutResolution::GitUnavailable(msg) => {
            return Ok(RepoResolution::GitUnavailable(msg));
        }
    };

    let head_oid = run_git(
        &repo_root,
        ["rev-parse", "--verify", "--quiet", "HEAD"],
        1024,
        GIT_TIMEOUT,
    )
    .ok()
    .filter(|out| out.status.success())
    .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    .filter(|s| !s.is_empty());
    let has_head = head_oid.is_some();

    let empty_tree_oid = if !has_head || always_empty_tree {
        compute_empty_tree_oid(&repo_root)
    } else {
        None
    };

    let branch = resolve_branch(&repo_root, has_head);

    Ok(RepoResolution::Ready(RepoInfo {
        repo_root,
        workspace_prefix,
        has_head,
        head_oid,
        empty_tree_oid,
        branch,
    }))
}

enum UnifiedDiffError {
    FullContextOverflow,
    DiffOverflow,
    Other(anyhow::Error),
}

fn run_unified_diff_once(
    repo_root: &Path,
    extra_args: &[String],
    unified_context: Option<usize>,
    empty_message: &dyn Fn() -> String,
) -> std::result::Result<LoadedFileDiff, UnifiedDiffError> {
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
    args.extend(extra_args.iter().cloned());

    let output =
        run_git(repo_root, &args, MAX_DIFF_BYTES, GIT_TIMEOUT).map_err(|err| match err {
            GitRunError::OutputLimit(_) => {
                if full_context {
                    UnifiedDiffError::FullContextOverflow
                } else {
                    UnifiedDiffError::DiffOverflow
                }
            }
            other => UnifiedDiffError::Other(anyhow!("Failed to load diff: {other}")),
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(UnifiedDiffError::Other(anyhow!(
            "git diff failed: {}",
            stderr.trim()
        )));
    }

    if output.stdout.is_empty() {
        return Ok(LoadedFileDiff::Empty(empty_message()));
    }

    let patch = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok(LoadedFileDiff::Patch {
        patch,
        full_context,
    })
}

/// Run `git diff` with full context (`-U999999`) first, gracefully falling back to
/// 3-line context (`-U3`) or `LoadedFileDiff::TooLarge` when hitting `MAX_DIFF_BYTES`.
pub(crate) fn run_unified_diff_with_fallback(
    repo_root: &Path,
    extra_args: &[String],
    empty_message: impl Fn() -> String,
) -> Result<LoadedFileDiff> {
    match run_unified_diff_once(repo_root, extra_args, Some(999_999), &empty_message) {
        Ok(result) => Ok(result),
        Err(UnifiedDiffError::FullContextOverflow) => {
            match run_unified_diff_once(repo_root, extra_args, None, &empty_message) {
                Ok(result) => Ok(result),
                Err(UnifiedDiffError::FullContextOverflow | UnifiedDiffError::DiffOverflow) => {
                    Ok(LoadedFileDiff::TooLarge {
                        limit_bytes: MAX_DIFF_BYTES,
                    })
                }
                Err(UnifiedDiffError::Other(err)) => Err(err),
            }
        }
        Err(UnifiedDiffError::DiffOverflow) => Ok(LoadedFileDiff::TooLarge {
            limit_bytes: MAX_DIFF_BYTES,
        }),
        Err(UnifiedDiffError::Other(err)) => Err(err),
    }
}

fn classify_blob_bytes(bytes: Vec<u8>) -> SvgBlobContent {
    if bytes.contains(&0) {
        return SvgBlobContent::Invalid("Binary file cannot be previewed as SVG.".into());
    }
    match String::from_utf8(bytes) {
        Ok(text) => SvgBlobContent::Text(Arc::from(text)),
        Err(_) => SvgBlobContent::Invalid("Non-UTF-8 file cannot be previewed as SVG.".into()),
    }
}

/// Read a single Git object blob (`<rev>:<path>` or `:<path>`) with strict size & timeout bounds.
pub(crate) fn load_git_blob_text(repo_root: &Path, spec: &str, max_bytes: usize) -> SvgBlobContent {
    match run_git(
        repo_root,
        ["cat-file", "blob", spec],
        max_bytes,
        GIT_TIMEOUT,
    ) {
        Ok(output) if output.status.success() => classify_blob_bytes(output.stdout),
        Ok(_) => SvgBlobContent::Missing,
        Err(GitRunError::OutputLimit(limit_bytes)) => SvgBlobContent::TooLarge { limit_bytes },
        Err(err) => SvgBlobContent::Invalid(err.to_string()),
    }
}

/// Read a regular working-tree file inside `repo_root` with symlink containment and a byte limit.
pub(crate) fn load_worktree_text(
    repo_root: &Path,
    repo_path: &str,
    max_bytes: usize,
) -> SvgBlobContent {
    let Ok(canonical_root) = repo_root.canonicalize() else {
        return SvgBlobContent::Invalid("Cannot access repository root.".into());
    };
    let Ok(opened) = OpenedRoot::open_absolute(&canonical_root) else {
        return SvgBlobContent::Invalid("Cannot open repository root.".into());
    };
    let Ok(relative) = RelativePath::new(Path::new(repo_path)) else {
        return SvgBlobContent::Invalid("Invalid workspace path.".into());
    };
    let handle = match opened.open_file(&relative) {
        Ok(handle) => handle,
        Err(ReadError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            return SvgBlobContent::Missing;
        }
        Err(err) => return SvgBlobContent::Invalid(err.to_string()),
    };
    match read_regular(handle, max_bytes) {
        Ok(bytes) => classify_blob_bytes(bytes),
        Err(ReadError::Oversized { .. }) => SvgBlobContent::TooLarge {
            limit_bytes: max_bytes,
        },
        Err(err) => SvgBlobContent::Invalid(err.to_string()),
    }
}
