//! Bounded, cancellable workspace discovery shared by completion and Quick Open.
use std::{borrow::Cow, collections::BinaryHeap, path::Path};
/// Bounded diagnostics: no filesystem errors or paths are accumulated here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileSearchStatus {
    pub loading: bool,
    pub unavailable: bool,
    pub incomplete: bool,
    pub omitted: usize,
    pub errors: usize,
}

#[derive(Clone, Copy, Debug)]
struct Limits {
    files: usize,
    path_bytes: usize,
    entries: usize,
    depth: usize,
    matches: usize,
}

const LIMITS: Limits = Limits {
    files: 100_000,
    path_bytes: 32 * 1024 * 1024,
    entries: 200_000,
    depth: 64,
    matches: 50,
};

#[derive(Default)]
pub struct Index {
    pub paths: Vec<String>,
    pub status: FileSearchStatus,
}

#[derive(Clone, Copy)]
struct ScanOptions {
    limits: Limits,
    parents: bool,
    global: bool,
    for_viewer: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            limits: LIMITS,
            parents: true,
            global: true,
            for_viewer: false,
        }
    }
}

fn selectable_path(path: &Path) -> Option<Cow<'_, str>> {
    let path = path
        .to_str()
        .filter(|path| !path.chars().any(char::is_control))?;
    // Generated references always use '/', but Unix backslashes are literal
    // filename characters. Filesystem traversal keeps using native paths.
    Some(if cfg!(windows) && path.contains('\\') {
        Cow::Owned(path.replace('\\', "/"))
    } else {
        Cow::Borrowed(path)
    })
}

fn scan(root: &Path, options: ScanOptions, cancelled: &dyn Fn() -> bool) -> Option<Index> {
    if cancelled() {
        return None;
    }
    let mut index = Index::default();
    // SessionViews captures relative constructor inputs at startup. Never
    // resolve one against a process cwd that may have changed since then.
    if !root.is_absolute() {
        index.status.unavailable = true;
        return Some(index);
    }
    let root = match root.canonicalize() {
        Ok(root) if root.is_dir() => root,
        _ => {
            index.status.unavailable = true;
            return Some(index);
        }
    };
    let limits = options.limits;
    let mut builder = ignore::WalkBuilder::new(&root);
    builder
        .current_dir(&root)
        .hidden(false)
        .parents(options.parents)
        .git_global(options.global)
        .require_git(false)
        .follow_links(false)
        .max_depth(Some(limits.depth))
        .filter_entry(|entry| entry.depth() == 0 || entry.file_name() != ".git");
    let mut bytes = 0usize;
    let mut yielded = 0usize;
    for result in builder.build().take(limits.entries) {
        if cancelled() {
            return None;
        }
        yielded += 1;
        let entry = match result {
            Ok(entry) => entry,
            Err(_) => {
                index.status.unavailable |= yielded == 1;
                index.status.errors = index.status.errors.saturating_add(1);
                continue;
            }
        };
        if entry.error().is_some() {
            index.status.errors = index.status.errors.saturating_add(1);
        }
        let Some(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            // Conservatively disclose the depth boundary, even if the directory
            // happens to be empty. We never descend to find out.
            index.status.incomplete |= entry.depth() >= limits.depth;
            continue;
        }
        if kind.is_symlink() {
            match entry.path().canonicalize() {
                Ok(target) if target.starts_with(&root) && target.is_file() => {}
                _ => {
                    index.status.omitted = index.status.omitted.saturating_add(1);
                    continue;
                }
            }
        } else if !kind.is_file() {
            continue;
        }
        let Some(path) = entry
            .path()
            .strip_prefix(&root)
            .ok()
            .and_then(selectable_path)
            .filter(|path| {
                !options.for_viewer || zevria_foundation::validate_selection_path(path).is_ok()
            })
        else {
            index.status.omitted = index.status.omitted.saturating_add(1);
            continue;
        };
        if index.paths.len() >= limits.files || path.len() > limits.path_bytes.saturating_sub(bytes)
        {
            index.status.incomplete = true;
            break;
        }
        bytes += path.len();
        index.paths.push(path.into_owned());
    }
    index.status.incomplete |= yielded >= limits.entries;
    if cancelled() {
        return None;
    }
    index.paths.sort_unstable();
    Some(index)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    kind: u8,
    looseness: usize,
    offset: usize,
    length: usize,
}

fn rank(
    path: &str,
    query: &str,
    query_chars: &[char],
    cancelled: &dyn Fn() -> bool,
) -> Option<Rank> {
    let folded = path.to_lowercase();
    let basename = folded.rsplit('/').next().unwrap_or(&folded);
    let length = folded.len();
    if basename == query {
        return Some(Rank {
            kind: 0,
            looseness: 0,
            offset: 0,
            length,
        });
    }
    if basename.starts_with(query) {
        return Some(Rank {
            kind: 1,
            looseness: basename.len() - query.len(),
            offset: 0,
            length,
        });
    }
    if let Some(offset) = folded.find(query) {
        return Some(Rank {
            kind: 2,
            looseness: length - query.len(),
            offset,
            length,
        });
    }
    // Greedy subsequence windows with a backward tightening pass. Continue
    // after each window's END, so windows do not overlap and total work stays
    // linear even for long, repetitive fuzzy queries. Rank the tightest of
    // these windows rather than exhaustively searching overlapping windows.
    let path_chars: Vec<char> = folded.chars().collect();
    if query_chars.len() > path_chars.len() {
        return None;
    }
    let mut best = None;
    let (mut offset, mut matched) = (0usize, 0usize);
    while offset < path_chars.len() {
        if offset % 128 == 0 && cancelled() {
            return None;
        }
        if path_chars[offset] == query_chars[matched] {
            matched += 1;
            if matched == query_chars.len() {
                let end = offset;
                matched -= 1;
                while matched > 0 {
                    if offset % 128 == 0 && cancelled() {
                        return None;
                    }
                    offset -= 1;
                    if path_chars[offset] == query_chars[matched - 1] {
                        matched -= 1;
                    }
                }
                let candidate = Rank {
                    kind: 3,
                    looseness: end - offset + 1 - query_chars.len(),
                    offset,
                    length,
                };
                best = Some(best.map_or(candidate, |previous: Rank| previous.min(candidate)));
                offset = end;
            }
        }
        offset += 1;
    }
    best
}

fn matches(
    index: &Index,
    query: &str,
    limit: usize,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<String>> {
    if query.is_empty() {
        return (!cancelled()).then(|| index.paths.iter().take(limit).cloned().collect());
    }
    let query = query.to_lowercase();
    let query_chars: Vec<char> = query.chars().collect();
    let mut best = BinaryHeap::with_capacity(limit.saturating_add(1));
    for path in &index.paths {
        if cancelled() {
            return None;
        }
        if let Some(rank) = rank(path, &query, &query_chars, cancelled) {
            best.push((rank, path.as_str()));
            if best.len() > limit {
                best.pop();
            }
        }
    }
    (!cancelled()).then(|| {
        best.into_sorted_vec()
            .into_iter()
            .map(|(_, path)| path.to_owned())
            .collect()
    })
}

impl Index {
    pub fn scan(root: &Path, cancelled: &dyn Fn() -> bool) -> Option<Self> {
        scan(root, ScanOptions::default(), cancelled)
    }
    /// Quick Open only advertises paths representable by a file snapshot.
    /// `@` completion uses `scan` and keeps its broader path policy.
    pub fn scan_for_viewer(root: &Path, cancelled: &dyn Fn() -> bool) -> Option<Self> {
        scan(
            root,
            ScanOptions {
                for_viewer: true,
                ..Default::default()
            },
            cancelled,
        )
    }
    pub fn search(&self, query: &str, cancelled: &dyn Fn() -> bool) -> Option<Vec<String>> {
        matches(self, query, LIMITS.matches, cancelled)
    }
    pub fn search_limit(
        &self,
        query: &str,
        limit: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Vec<String>> {
        matches(self, query, limit, cancelled)
    }
}
#[cfg(test)]
mod tests;
