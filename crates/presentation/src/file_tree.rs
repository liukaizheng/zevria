//! Lazy, bounded, `.gitignore`-aware workspace file tree model and projection.
//! Renderer-free so it stays decoupled from GPUI and runs on all targets.
use crate::git_diff::{GitChangedFile, GitFileStatus};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Maximum direct children read from a single directory before truncating.
pub const MAX_DIR_ENTRIES: usize = 10_000;

/// Maximum matching paths projected when filtering the workspace tree.
pub const MAX_FILTER_MATCHES: usize = 200;

/// Kind of direct child in a workspace directory listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeEntryKind {
    Directory,
    File,
    SymlinkFile,
    SymlinkDirectory,
}

impl TreeEntryKind {
    pub const fn is_dir(self) -> bool {
        matches!(self, Self::Directory | Self::SymlinkDirectory)
    }

    pub const fn is_symlink(self) -> bool {
        matches!(self, Self::SymlinkFile | Self::SymlinkDirectory)
    }
}

/// One direct child of a workspace directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    /// Workspace-relative POSIX path (e.g. `"crates/desktop/src/lib.rs"`).
    pub path: String,
    /// Final path segment (e.g. `"lib.rs"`).
    pub name: String,
    pub kind: TreeEntryKind,
    /// True if matched by `.gitignore`, `.git/info/exclude`, global gitignore,
    /// or nested inside an already-ignored directory.
    pub ignored: bool,
    /// True if the basename starts with `.`.
    pub hidden: bool,
    /// True if a symlink resolves outside the canonical workspace root or forms a directory cycle.
    pub escapes_workspace: bool,
}

/// Result of reading a single directory level.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirListing {
    pub entries: Vec<TreeEntry>,
    pub truncated: bool,
    pub errors: usize,
}

/// Loading lifecycle for one directory in the lazy tree cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeLoadState {
    Unloaded,
    Loading,
    Loaded(DirListing),
    Error(String),
}

/// Aggregated Git status for files and ancestor directories inside the workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitTreeStatus {
    pub files: HashMap<String, GitFileStatus>,
    pub dirs: HashMap<String, GitFileStatus>,
}

impl GitTreeStatus {
    pub fn from_changed_files(changed: &[GitChangedFile]) -> Self {
        let mut files = HashMap::with_capacity(changed.len());
        let mut dirs: HashMap<String, GitFileStatus> = HashMap::new();
        for item in changed {
            let path = item.display_path.as_str();
            if path.is_empty() {
                continue;
            }
            let status = item.all_status;
            files
                .entry(path.to_owned())
                .and_modify(|existing| {
                    if status_priority(status) > status_priority(*existing) {
                        *existing = status;
                    }
                })
                .or_insert(status);
            for ancestor in ancestor_dirs(path) {
                dirs.entry(ancestor)
                    .and_modify(|existing| {
                        if status_priority(status) > status_priority(*existing) {
                            *existing = status;
                        }
                    })
                    .or_insert(status);
            }
        }
        Self { files, dirs }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.dirs.is_empty()
    }
}

const fn status_priority(status: GitFileStatus) -> u8 {
    match status {
        GitFileStatus::Conflicted => 6,
        GitFileStatus::Modified | GitFileStatus::TypeChanged => 5,
        GitFileStatus::Deleted => 4,
        GitFileStatus::Renamed | GitFileStatus::Copied => 3,
        GitFileStatus::Added => 2,
        GitFileStatus::Untracked => 1,
    }
}

/// Payload for one visible row in a flattened file tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlatTreeRowKind {
    Directory {
        expanded: bool,
        loading: bool,
        ignored: bool,
        symlink: bool,
        escapes_workspace: bool,
        git_status: Option<GitFileStatus>,
    },
    File {
        ignored: bool,
        symlink: bool,
        escapes_workspace: bool,
        git_status: Option<GitFileStatus>,
    },
    Notice {
        message: String,
    },
}

/// One visible row produced by [`flatten_tree`] or [`flatten_filtered_paths`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatTreeRow {
    /// Workspace-relative POSIX path (or synthetic key for `Notice` rows).
    pub path: String,
    /// Display basename.
    pub name: String,
    /// Workspace-relative parent directory path (`""` for top-level entries).
    pub parent_path: String,
    /// Zero-based indentation level.
    pub depth: usize,
    pub kind: FlatTreeRowKind,
}

impl FlatTreeRow {
    pub const fn is_selectable(&self) -> bool {
        !matches!(self.kind, FlatTreeRowKind::Notice { .. })
    }

    pub const fn is_dir(&self) -> bool {
        matches!(self.kind, FlatTreeRowKind::Directory { .. })
    }
}

/// Return every ancestor directory of a workspace-relative POSIX path, from shallowest to deepest.
///
/// For `"crates/desktop/src/lib.rs"`, returns `["crates", "crates/desktop", "crates/desktop/src"]`.
/// For `"Cargo.toml"`, returns `[]`.
pub fn ancestor_dirs(rel_path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut offset = 0;
    while let Some(pos) = rel_path[offset..].find('/') {
        let end = offset + pos;
        if end > 0 {
            out.push(rel_path[..end].to_owned());
        }
        offset = end + 1;
    }
    out
}

fn cmp_tree_name(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_ascii_lowercase()
        .cmp(&b.to_ascii_lowercase())
        .then_with(|| a.cmp(b))
}

fn collect_non_ignored_names(
    dir_path: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Option<HashSet<OsString>> {
    let mut builder = ignore::WalkBuilder::new(dir_path);
    builder
        .current_dir(dir_path)
        .max_depth(Some(1))
        .hidden(false)
        .parents(true)
        .git_global(true)
        .git_ignore(true)
        .git_exclude(true)
        .require_git(false)
        .follow_links(false);

    let mut allowed = HashSet::new();
    for (idx, result) in builder.build().enumerate() {
        if idx % 64 == 0 && cancelled() {
            return None;
        }
        let Ok(entry) = result else {
            continue;
        };
        if entry.depth() == 0 {
            continue;
        }
        allowed.insert(entry.file_name().to_os_string());
    }
    (!cancelled()).then_some(allowed)
}

fn ancestor_canonical_paths(canonical_root: &Path, rel_dir: &str) -> HashSet<PathBuf> {
    let mut set = HashSet::new();
    set.insert(canonical_root.to_path_buf());
    if rel_dir.is_empty() {
        return set;
    }
    let mut cursor = canonical_root.to_path_buf();
    for part in rel_dir.split('/').filter(|p| !p.is_empty()) {
        cursor.push(part);
        if let Ok(canonical) = cursor.canonicalize() {
            set.insert(canonical);
        }
    }
    set
}

/// Read one workspace directory level lazily, marking `.gitignore` matches without descending.
///
/// Returns `None` when `cancelled()` triggers before completion.
pub fn read_workspace_dir(
    workspace_root: &Path,
    rel_dir: &str,
    parent_ignored: bool,
    cancelled: &dyn Fn() -> bool,
) -> Option<Result<DirListing, String>> {
    if cancelled() {
        return None;
    }
    if !workspace_root.is_absolute() {
        return Some(Err("Workspace path is unavailable.".into()));
    }
    let canonical_root = match workspace_root.canonicalize() {
        Ok(root) if root.is_dir() => root,
        _ => return Some(Err("Workspace directory is unavailable.".into())),
    };

    let target_dir = if rel_dir.is_empty() {
        canonical_root.clone()
    } else {
        if zevria_foundation::validate_selection_path(rel_dir).is_err() {
            return Some(Err("Directory path is invalid.".into()));
        }
        let joined = canonical_root.join(rel_dir);
        match joined.canonicalize() {
            Ok(canonical) if canonical.starts_with(&canonical_root) && canonical.is_dir() => {
                canonical
            }
            Ok(canonical) if !canonical.starts_with(&canonical_root) => {
                return Some(Err("Directory is outside this workspace.".into()));
            }
            _ => return Some(Err("Directory cannot be read.".into())),
        }
    };

    let non_ignored = if parent_ignored {
        None
    } else {
        Some(collect_non_ignored_names(&target_dir, cancelled)?)
    };

    let read = match std::fs::read_dir(&target_dir) {
        Ok(read) => read,
        Err(err) => return Some(Err(format!("Unable to read directory: {err}"))),
    };

    let ancestor_canonicals = ancestor_canonical_paths(&canonical_root, rel_dir);
    let mut listing = DirListing::default();

    for (idx, item) in read.enumerate() {
        if idx % 64 == 0 && cancelled() {
            return None;
        }
        let entry = match item {
            Ok(entry) => entry,
            Err(_) => {
                listing.errors = listing.errors.saturating_add(1);
                continue;
            }
        };
        let os_name = entry.file_name();
        if os_name == ".git" {
            continue;
        }
        let Some(name_str) = os_name.to_str() else {
            continue;
        };
        if name_str.is_empty() || name_str.chars().any(char::is_control) {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => {
                listing.errors = listing.errors.saturating_add(1);
                continue;
            }
        };

        let (kind, escapes_workspace) = if file_type.is_dir() {
            (TreeEntryKind::Directory, false)
        } else if file_type.is_file() {
            (TreeEntryKind::File, false)
        } else if file_type.is_symlink() {
            match entry.path().canonicalize() {
                Ok(target) => {
                    let inside = target.starts_with(&canonical_root);
                    if target.is_dir() {
                        let cycle = ancestor_canonicals.contains(&target);
                        (TreeEntryKind::SymlinkDirectory, !inside || cycle)
                    } else if target.is_file() {
                        (TreeEntryKind::SymlinkFile, !inside)
                    } else {
                        continue;
                    }
                }
                Err(_) => (TreeEntryKind::SymlinkFile, true),
            }
        } else {
            continue;
        };

        if listing.entries.len() >= MAX_DIR_ENTRIES {
            listing.truncated = true;
            break;
        }

        let name = name_str.to_owned();
        let path = if rel_dir.is_empty() {
            name.clone()
        } else {
            format!("{rel_dir}/{name}")
        };
        let hidden = name.starts_with('.');
        let ignored = parent_ignored
            || non_ignored
                .as_ref()
                .is_some_and(|allowed| !allowed.contains(&os_name));

        listing.entries.push(TreeEntry {
            path,
            name,
            kind,
            ignored,
            hidden,
            escapes_workspace,
        });
    }

    if cancelled() {
        return None;
    }

    listing.entries.sort_by(|a, b| {
        b.kind
            .is_dir()
            .cmp(&a.kind.is_dir())
            .then_with(|| cmp_tree_name(&a.name, &b.name))
    });

    Some(Ok(listing))
}

/// Flatten loaded lazy-tree directories into visible rows in display order.
pub fn flatten_tree(
    dirs: &HashMap<String, TreeLoadState>,
    expanded: &HashSet<String>,
    show_ignored: bool,
    git_status: Option<&GitTreeStatus>,
) -> Vec<FlatTreeRow> {
    let mut rows = Vec::new();
    flatten_dir("", 0, dirs, expanded, show_ignored, git_status, &mut rows);
    rows
}

fn flatten_dir(
    rel_dir: &str,
    depth: usize,
    dirs: &HashMap<String, TreeLoadState>,
    expanded: &HashSet<String>,
    show_ignored: bool,
    git_status: Option<&GitTreeStatus>,
    rows: &mut Vec<FlatTreeRow>,
) {
    match dirs.get(rel_dir) {
        Some(TreeLoadState::Loaded(listing)) => {
            for entry in &listing.entries {
                if !show_ignored && entry.ignored {
                    continue;
                }
                if entry.kind.is_dir() {
                    let is_expanded = !entry.escapes_workspace && expanded.contains(&entry.path);
                    let loading = is_expanded
                        && matches!(
                            dirs.get(&entry.path),
                            None | Some(TreeLoadState::Unloaded | TreeLoadState::Loading)
                        );
                    let status = git_status.and_then(|s| s.dirs.get(&entry.path).copied());
                    rows.push(FlatTreeRow {
                        path: entry.path.clone(),
                        name: entry.name.clone(),
                        parent_path: rel_dir.to_owned(),
                        depth,
                        kind: FlatTreeRowKind::Directory {
                            expanded: is_expanded,
                            loading,
                            ignored: entry.ignored,
                            symlink: entry.kind.is_symlink(),
                            escapes_workspace: entry.escapes_workspace,
                            git_status: status,
                        },
                    });
                    if is_expanded {
                        flatten_dir(
                            &entry.path,
                            depth + 1,
                            dirs,
                            expanded,
                            show_ignored,
                            git_status,
                            rows,
                        );
                    }
                } else {
                    let status = git_status.and_then(|s| s.files.get(&entry.path).copied());
                    rows.push(FlatTreeRow {
                        path: entry.path.clone(),
                        name: entry.name.clone(),
                        parent_path: rel_dir.to_owned(),
                        depth,
                        kind: FlatTreeRowKind::File {
                            ignored: entry.ignored,
                            symlink: entry.kind.is_symlink(),
                            escapes_workspace: entry.escapes_workspace,
                            git_status: status,
                        },
                    });
                }
            }
            if listing.truncated {
                rows.push(FlatTreeRow {
                    path: format!("__notice_truncated__:{rel_dir}"),
                    name: String::new(),
                    parent_path: rel_dir.to_owned(),
                    depth,
                    kind: FlatTreeRowKind::Notice {
                        message: format!("Showing first {MAX_DIR_ENTRIES} entries"),
                    },
                });
            }
        }
        Some(TreeLoadState::Error(message)) => {
            if depth > 0 {
                rows.push(FlatTreeRow {
                    path: format!("__notice_error__:{rel_dir}"),
                    name: String::new(),
                    parent_path: rel_dir.to_owned(),
                    depth,
                    kind: FlatTreeRowKind::Notice {
                        message: message.clone(),
                    },
                });
            }
        }
        None | Some(TreeLoadState::Unloaded | TreeLoadState::Loading) => {
            if depth > 0 {
                rows.push(FlatTreeRow {
                    path: format!("__notice_loading__:{rel_dir}"),
                    name: String::new(),
                    parent_path: rel_dir.to_owned(),
                    depth,
                    kind: FlatTreeRowKind::Notice {
                        message: "Loading…".into(),
                    },
                });
            }
        }
    }
}

#[derive(Default)]
struct FilteredDirNode {
    dirs: BTreeMap<String, FilteredDirNode>,
    files: Vec<String>,
}

/// Build an expanded, pruned directory tree from matched workspace-relative file paths.
pub fn flatten_filtered_paths(
    paths: &[String],
    git_status: Option<&GitTreeStatus>,
) -> Vec<FlatTreeRow> {
    let mut root = FilteredDirNode::default();
    for path in paths.iter().take(MAX_FILTER_MATCHES) {
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let Some((&leaf, dir_parts)) = parts.split_last() else {
            continue;
        };
        let mut cursor = &mut root;
        for dir in dir_parts {
            cursor = cursor.dirs.entry((*dir).to_owned()).or_default();
        }
        if !cursor.files.iter().any(|existing| existing == leaf) {
            cursor.files.push(leaf.to_owned());
        }
    }

    let mut rows = Vec::new();
    flatten_filtered_node("", &root, 0, git_status, &mut rows);
    rows
}

fn flatten_filtered_node(
    parent_path: &str,
    node: &FilteredDirNode,
    depth: usize,
    git_status: Option<&GitTreeStatus>,
    rows: &mut Vec<FlatTreeRow>,
) {
    let mut dirs: Vec<(&String, &FilteredDirNode)> = node.dirs.iter().collect();
    dirs.sort_by(|(a, _), (b, _)| cmp_tree_name(a, b));
    for (name, child) in dirs {
        let path = if parent_path.is_empty() {
            name.clone()
        } else {
            format!("{parent_path}/{name}")
        };
        let status = git_status.and_then(|s| s.dirs.get(&path).copied());
        rows.push(FlatTreeRow {
            path: path.clone(),
            name: name.clone(),
            parent_path: parent_path.to_owned(),
            depth,
            kind: FlatTreeRowKind::Directory {
                expanded: true,
                loading: false,
                ignored: false,
                symlink: false,
                escapes_workspace: false,
                git_status: status,
            },
        });
        flatten_filtered_node(&path, child, depth + 1, git_status, rows);
    }

    let mut files: Vec<&String> = node.files.iter().collect();
    files.sort_by(|a, b| cmp_tree_name(a, b));
    for name in files {
        let path = if parent_path.is_empty() {
            name.clone()
        } else {
            format!("{parent_path}/{name}")
        };
        let status = git_status.and_then(|s| s.files.get(&path).copied());
        rows.push(FlatTreeRow {
            path,
            name: name.clone(),
            parent_path: parent_path.to_owned(),
            depth,
            kind: FlatTreeRowKind::File {
                ignored: false,
                symlink: false,
                escapes_workspace: false,
                git_status: status,
            },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn read_workspace_dir_sorts_folders_first_keeps_empty_and_marks_gitignore() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        fs::write(root.join(".gitignore"), "target/\n*.log\n!keep.log\n").unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join("target/debug/app"), "bin").unwrap();
        fs::create_dir_all(root.join("empty_dir")).unwrap();
        fs::create_dir_all(root.join("Alpha")).unwrap();
        fs::create_dir_all(root.join(".github")).unwrap();
        fs::write(root.join("zebra.rs"), "").unwrap();
        fs::write(root.join("Beta.rs"), "").unwrap();
        fs::write(root.join("debug.log"), "").unwrap();
        fs::write(root.join("keep.log"), "").unwrap();
        fs::write(root.join(".env"), "KEY=1\n").unwrap();

        let listing = read_workspace_dir(root, "", false, &|| false)
            .unwrap()
            .unwrap();
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                ".github",
                "Alpha",
                "empty_dir",
                "target",
                ".env",
                ".gitignore",
                "Beta.rs",
                "debug.log",
                "keep.log",
                "zebra.rs",
            ]
        );
        assert!(!names.contains(&".git"));

        let by_name = |n: &str| listing.entries.iter().find(|e| e.name == n).unwrap();
        assert!(by_name("target").ignored);
        assert!(by_name("debug.log").ignored);
        assert!(!by_name("keep.log").ignored);
        assert!(!by_name(".env").ignored);
        assert!(by_name(".env").hidden);
        assert!(!by_name(".github").ignored);
        assert!(by_name(".github").hidden);
        assert!(!by_name("empty_dir").ignored);

        // Expanding an already-ignored folder inherits ignored = true for its children.
        let target_listing = read_workspace_dir(root, "target", true, &|| false)
            .unwrap()
            .unwrap();
        assert_eq!(target_listing.entries.len(), 1);
        assert_eq!(target_listing.entries[0].path, "target/debug");
        assert!(target_listing.entries[0].ignored);
    }

    #[test]
    fn nested_gitignore_and_parent_gitignore_both_apply() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        fs::write(root.join(".gitignore"), "*.bak\n").unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/.gitignore"), "local.tmp\n").unwrap();
        fs::write(root.join("sub/root.bak"), "").unwrap();
        fs::write(root.join("sub/local.tmp"), "").unwrap();
        fs::write(root.join("sub/ok.rs"), "").unwrap();

        let sub = read_workspace_dir(root, "sub", false, &|| false)
            .unwrap()
            .unwrap();
        let ignored: Vec<&str> = sub
            .entries
            .iter()
            .filter(|e| e.ignored)
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(ignored, vec!["local.tmp", "root.bak"]);
        assert!(
            !sub.entries
                .iter()
                .find(|e| e.name == "ok.rs")
                .unwrap()
                .ignored
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_containment_and_cycle_detection() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = dir.path();

        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "").unwrap();
        fs::write(outside.path().join("secret.txt"), "x").unwrap();

        symlink(root.join("src"), root.join("src_link")).unwrap();
        symlink(root.join("src/lib.rs"), root.join("lib_link.rs")).unwrap();
        symlink(outside.path(), root.join("escape_dir")).unwrap();
        symlink(outside.path().join("secret.txt"), root.join("escape_file")).unwrap();
        symlink(root, root.join("src/loop_to_root")).unwrap();

        let top = read_workspace_dir(root, "", false, &|| false)
            .unwrap()
            .unwrap();
        let entry = |name: &str| top.entries.iter().find(|e| e.name == name).unwrap();

        assert_eq!(entry("src_link").kind, TreeEntryKind::SymlinkDirectory);
        assert!(!entry("src_link").escapes_workspace);
        assert_eq!(entry("lib_link.rs").kind, TreeEntryKind::SymlinkFile);
        assert!(!entry("lib_link.rs").escapes_workspace);
        assert_eq!(entry("escape_dir").kind, TreeEntryKind::SymlinkDirectory);
        assert!(entry("escape_dir").escapes_workspace);
        assert_eq!(entry("escape_file").kind, TreeEntryKind::SymlinkFile);
        assert!(entry("escape_file").escapes_workspace);

        // Cycle symlink pointing back to workspace root is marked non-expandable.
        let src = read_workspace_dir(root, "src", false, &|| false)
            .unwrap()
            .unwrap();
        let loop_entry = src
            .entries
            .iter()
            .find(|e| e.name == "loop_to_root")
            .unwrap();
        assert_eq!(loop_entry.kind, TreeEntryKind::SymlinkDirectory);
        assert!(loop_entry.escapes_workspace);

        // Attempting to read an escaping relative path fails.
        assert!(
            read_workspace_dir(root, "escape_dir", false, &|| false)
                .unwrap()
                .is_err()
        );
        assert!(
            read_workspace_dir(root, "../outside", false, &|| false)
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn flatten_tree_respects_show_ignored_expansion_and_git_rollup() {
        let mut dirs = HashMap::new();
        dirs.insert(
            String::new(),
            TreeLoadState::Loaded(DirListing {
                entries: vec![
                    TreeEntry {
                        path: "src".into(),
                        name: "src".into(),
                        kind: TreeEntryKind::Directory,
                        ignored: false,
                        hidden: false,
                        escapes_workspace: false,
                    },
                    TreeEntry {
                        path: "target".into(),
                        name: "target".into(),
                        kind: TreeEntryKind::Directory,
                        ignored: true,
                        hidden: false,
                        escapes_workspace: false,
                    },
                ],
                truncated: false,
                errors: 0,
            }),
        );
        dirs.insert(
            "src".into(),
            TreeLoadState::Loaded(DirListing {
                entries: vec![TreeEntry {
                    path: "src/main.rs".into(),
                    name: "main.rs".into(),
                    kind: TreeEntryKind::File,
                    ignored: false,
                    hidden: false,
                    escapes_workspace: false,
                }],
                truncated: false,
                errors: 0,
            }),
        );

        let status = GitTreeStatus::from_changed_files(&[GitChangedFile {
            repo_path: "src/main.rs".into(),
            display_path: "src/main.rs".into(),
            old_repo_path: None,
            old_display_path: None,
            staged_status: None,
            unstaged_status: Some(GitFileStatus::Modified),
            all_status: GitFileStatus::Modified,
            all_stats: None,
            staged_stats: None,
            unstaged_stats: None,
        }]);

        let mut expanded = HashSet::new();
        expanded.insert("src".to_owned());

        let shown = flatten_tree(&dirs, &expanded, true, Some(&status));
        assert_eq!(
            shown
                .iter()
                .map(|r| (r.path.as_str(), r.depth))
                .collect::<Vec<_>>(),
            vec![("src", 0), ("src/main.rs", 1), ("target", 0)]
        );
        assert!(matches!(
            shown[0].kind,
            FlatTreeRowKind::Directory {
                expanded: true,
                git_status: Some(GitFileStatus::Modified),
                ..
            }
        ));
        assert_eq!(shown[1].parent_path, "src");

        let hidden_ignored = flatten_tree(&dirs, &expanded, false, Some(&status));
        assert_eq!(
            hidden_ignored
                .iter()
                .map(|r| r.path.as_str())
                .collect::<Vec<_>>(),
            vec!["src", "src/main.rs"]
        );
    }

    #[test]
    fn flatten_filtered_paths_and_ancestor_dirs() {
        assert_eq!(
            ancestor_dirs("crates/desktop/src/ui/sidebar.rs"),
            vec![
                "crates",
                "crates/desktop",
                "crates/desktop/src",
                "crates/desktop/src/ui",
            ]
        );
        assert!(ancestor_dirs("Cargo.toml").is_empty());

        let rows = flatten_filtered_paths(
            &[
                "crates/desktop/src/lib.rs".into(),
                "Cargo.toml".into(),
                "crates/desktop/Cargo.toml".into(),
            ],
            None,
        );
        assert_eq!(
            rows.iter()
                .map(|r| (r.path.as_str(), r.depth, r.is_dir()))
                .collect::<Vec<_>>(),
            vec![
                ("crates", 0, true),
                ("crates/desktop", 1, true),
                ("crates/desktop/src", 2, true),
                ("crates/desktop/src/lib.rs", 3, false),
                ("crates/desktop/Cargo.toml", 2, false),
                ("Cargo.toml", 0, false),
            ]
        );
    }

    #[test]
    fn git_tree_status_rolls_up_highest_priority_to_ancestors() {
        let mk = |path: &str, status: GitFileStatus| GitChangedFile {
            repo_path: path.into(),
            display_path: path.into(),
            old_repo_path: None,
            old_display_path: None,
            staged_status: None,
            unstaged_status: Some(status),
            all_status: status,
            all_stats: None,
            staged_stats: None,
            unstaged_stats: None,
        };
        let status = GitTreeStatus::from_changed_files(&[
            mk("a/b/new.rs", GitFileStatus::Untracked),
            mk("a/b/mod.rs", GitFileStatus::Modified),
            mk("a/c/conflict.rs", GitFileStatus::Conflicted),
        ]);
        assert_eq!(
            status.files.get("a/b/new.rs"),
            Some(&GitFileStatus::Untracked)
        );
        assert_eq!(status.dirs.get("a/b"), Some(&GitFileStatus::Modified));
        assert_eq!(status.dirs.get("a/c"), Some(&GitFileStatus::Conflicted));
        assert_eq!(status.dirs.get("a"), Some(&GitFileStatus::Conflicted));
    }
}
