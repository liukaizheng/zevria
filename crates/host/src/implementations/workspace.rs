//! Read-only Git evidence and deterministic file fingerprints for fix admission.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Component, Path},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::Context as _;
use sha2::{Digest, Sha256};
use zevria_workflow::{
    CodeDriftReport, FileDigestState, FileFingerprint, WorkspaceCodeState, WorkspaceSnapshot,
    evidence_excerpt,
};

const WORKSPACE_PATHSPEC: [&str; 3] = ["--", ".", ":(exclude).zevria"];

fn git(root: &Path, args: &[&str]) -> io::Result<Output> {
    let mut command = Command::new("git");
    #[cfg(windows)]
    zevria_foundation::windows_process::configure_captured_std_command(&mut command);
    command
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .args(["-c", "core.fsmonitor=false", "--no-pager"])
        .args(args)
        .output()
}

fn git_ok(root: &Path, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let output = git(root, args)?;
    anyhow::ensure!(
        output.status.success(),
        "git {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

pub(super) fn capture(
    root: &Path,
    files: &[String],
    baseline: Option<&str>,
) -> anyhow::Result<(WorkspaceSnapshot, WorkspaceCodeState)> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX);
    let mut keys = files
        .iter()
        .filter_map(|file| normalize(root, file))
        .collect::<BTreeSet<_>>();
    let mut snapshot = WorkspaceSnapshot {
        captured_at_unix_ms: now,
        ..WorkspaceSnapshot::default()
    };
    let mut status_digest = None;
    let inside_git = match git(root, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(output) if !output.status.success() => {
            anyhow::ensure!(
                String::from_utf8_lossy(&output.stderr).contains("not a git repository"),
                "cannot inspect Git workspace: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            false
        }
        Ok(output) => output.stdout.starts_with(b"true"),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && !root.ancestors().any(|path| path.join(".git").exists()) =>
        {
            false
        }
        Err(error) => return Err(error.into()),
    };
    if inside_git {
        let head = git(root, &["rev-parse", "--verify", "HEAD"])?;
        // An unborn branch has no HEAD, but status still returns its staged
        // and untracked paths (and is included in the drift fingerprint).
        if head.status.success() {
            snapshot.git_head = Some(String::from_utf8(head.stdout)?.trim().to_owned());
        }
        let prefix = String::from_utf8(git_ok(root, &["rev-parse", "--show-prefix"])?)?;
        let prefix = prefix.trim_end_matches('\n');
        let status = git_ok(
            root,
            &[
                &["status", "--porcelain=v1", "-z", "-uall"][..],
                &WORKSPACE_PATHSPEC,
            ]
            .concat(),
        )?;
        let mut entries = std::str::from_utf8(&status)?
            .split('\0')
            .filter(|entry| !entry.is_empty());
        let mut summaries = Vec::new();
        while let Some(entry) = entries.next() {
            let path = entry.get(3..).context("malformed git status entry")?;
            let code = entry.get(..2).context("malformed git status code")?;
            let source = if code.contains(['R', 'C']) {
                entries.next()
            } else {
                None
            };
            if let Some(key) = path
                .strip_prefix(prefix)
                .and_then(|path| normalize(root, path))
            {
                summaries.push(format!("{code} {key}"));
                keys.insert(key);
            }
            if let Some(source) = source.and_then(|source| source.strip_prefix(prefix))
                && let Some(key) = normalize(root, source)
            {
                summaries.push(format!("{code} (from) {key}"));
                keys.insert(key);
            }
        }
        snapshot.git_dirty = !summaries.is_empty();
        // Hash the NUL-separated porcelain form, not a lossy display projection.
        status_digest = Some(hex(&Sha256::digest(&status)));
        snapshot.status_summary = summaries.into_iter().take(128).collect();
        if let Some(base) = baseline
            && let Some((stat, paths)) = baseline_diff(root, base)?
        {
            keys.extend(
                std::str::from_utf8(&paths)?
                    .split('\0')
                    .filter_map(|path| normalize(root, path)),
            );
            snapshot.diff_stat = Some(evidence_excerpt(&String::from_utf8_lossy(&stat)));
        }
    }
    let files = keys
        .into_iter()
        .map(|path| {
            let state =
                fingerprint(root, &path).unwrap_or_else(|error| FileDigestState::Unreadable {
                    error: error.to_string(),
                });
            FileFingerprint { path, state }
        })
        .collect();
    let state = WorkspaceCodeState {
        git_head: snapshot.git_head.clone(),
        status_digest,
        files,
        captured_at_unix_ms: now,
    };
    Ok((snapshot, state))
}

type BaselineDiff = (Vec<u8>, Vec<u8>);

fn baseline_diff(root: &Path, base: &str) -> anyhow::Result<Option<BaselineDiff>> {
    anyhow::ensure!(
        matches!(base.len(), 40 | 64) && base.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid baseline Git HEAD"
    );
    let commit = format!("{base}^{{commit}}");
    let available =
        || git(root, &["cat-file", "-e", &commit]).map(|output| output.status.success());
    // A rewritten branch can lose its recorded baseline after GC. Only the
    // historical diff is optional; current Git status and files still matter.
    if !available()? {
        return Ok(None);
    }
    let diff = |flags: &[&str]| {
        git_ok(
            root,
            &[
                &["diff", "--relative", "--no-ext-diff", "--no-renames"][..],
                flags,
                &[base],
                &WORKSPACE_PATHSPEC,
            ]
            .concat(),
        )
    };
    match diff(&["--stat"]).and_then(|stat| diff(&["--name-only", "-z"]).map(|paths| (stat, paths)))
    {
        Err(_) if !available()? => Ok(None), // The object can disappear during capture.
        result => result.map(Some),
    }
}

/// Workspace snapshots never follow references outside the project. Edit tools
/// may legitimately report external paths; those remain in the tool transcript.
fn normalize(root: &Path, raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let path = Path::new(raw);
    let path = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            _ => return None,
        }
    }
    (!parts.is_empty() && parts[0] != ".zevria").then(|| parts.join("/"))
}

fn fingerprint(root: &Path, key: &str) -> anyhow::Result<FileDigestState> {
    let path = root.join(key);
    let target = match path.canonicalize() {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Preserve broken symlinks as unverifiable, not missing files.
            anyhow::ensure!(
                !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink()),
                "broken symbolic link"
            );
            return Ok(FileDigestState::Missing);
        }
        Err(error) => return Err(error.into()),
    };
    let canonical_root = root.canonicalize()?;
    let relative = target
        .strip_prefix(&canonical_root)
        .context("symbolic link leaves workspace")?;
    anyhow::ensure!(
        !relative.starts_with(".zevria"),
        "symbolic link resolves to internal session storage"
    );
    let metadata = fs::metadata(&target)?;
    if metadata.is_dir() {
        return Ok(FileDigestState::Directory);
    }
    anyhow::ensure!(metadata.is_file(), "not a regular file");
    let mut reader = fs::File::open(target)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 8192];
    let mut bytes = 0;
    loop {
        let len = reader.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        bytes += len as u64;
        hasher.update(&buffer[..len]);
    }
    Ok(FileDigestState::File {
        sha256: hex(&hasher.finalize()),
        bytes,
    })
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut output, "{byte:02x}").expect("String write");
    }
    output
}

pub(super) fn compare(
    before: &WorkspaceCodeState,
    current: &WorkspaceCodeState,
) -> Option<CodeDriftReport> {
    let head_changed = (before.git_head != current.git_head)
        .then(|| (before.git_head.clone(), current.git_head.clone()));
    let status_changed = before.status_digest != current.status_digest;
    let current_files = path_states(current);
    let changed_files = before
        .files
        .iter()
        .filter(|old| {
            matches!(old.state, FileDigestState::Unreadable { .. })
                || current_files.get(old.path.as_str()).copied() != Some(&old.state)
        })
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();
    (head_changed.is_some() || status_changed || !changed_files.is_empty()).then_some(
        CodeDriftReport {
            head_changed,
            status_changed,
            changed_files,
        },
    )
}

fn path_states(state: &WorkspaceCodeState) -> BTreeMap<&str, &FileDigestState> {
    state
        .files
        .iter()
        .map(|file| (file.path.as_str(), &file.state))
        .collect()
}

pub(super) fn changed_paths(
    root: &Path,
    structured: &[String],
    before: &WorkspaceCodeState,
    after: &WorkspaceCodeState,
) -> Vec<String> {
    let mut paths = structured
        .iter()
        .filter_map(|path| normalize(root, path))
        .collect::<BTreeSet<_>>();
    let before_paths = path_states(before);
    let after_paths = path_states(after);
    for path in before_paths.keys().chain(after_paths.keys()) {
        if before_paths.get(path) != after_paths.get(path) {
            paths.insert((*path).into());
        }
    }
    paths.into_iter().collect()
}
