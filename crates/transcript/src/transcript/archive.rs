//! Copy-on-rewrite. The workspace lease excludes other processes. Within it,
//! publication of a child name and replacement of its root name linearize on
//! the same gate. The registry contains no durable reference counts.
use super::{
    Items,
    disk::{self, Base, Header, Scope},
    load,
    writer::write_items,
};
use anyhow::Context;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
};
use uuid::Uuid;
use zevria_foundation::sync_directory;

#[cfg(test)]
thread_local! { pub(super) static FAIL: std::cell::Cell<&'static str> = const {std::cell::Cell::new("")}; }
#[cfg(test)]
pub(super) fn fail(stage: &str) -> std::io::Result<()> {
    if FAIL.get() == stage {
        FAIL.set("");
        return Err(std::io::Error::other("injected publication fault"));
    }
    Ok(())
}

type Gate = Mutex<()>;
static GATES: LazyLock<Mutex<HashMap<PathBuf, Weak<Gate>>>> = LazyLock::new(Default::default);

/// Family discovery and publication must resolve the same directory, even
/// for a direct writer opened through `subdir/..`. Never follow the file
/// itself: it can be pending, and a symlink is not a regular transcript.
pub(super) fn canonical_root(root: &Path) -> anyhow::Result<PathBuf> {
    Ok(root
        .parent()
        .context("missing session directory")?
        .canonicalize()?
        .join(root.file_name().context("missing session filename")?))
}

pub(super) fn gate(root: &Path) -> anyhow::Result<Arc<Gate>> {
    gate_for_key(&canonical_root(root)?)
}

fn gate_for_key(key: &Path) -> anyhow::Result<Arc<Gate>> {
    let mut gates = GATES
        .lock()
        .map_err(|_| anyhow::anyhow!("publication registry unavailable"))?;
    if let Some(existing) = gates.get(key).and_then(Weak::upgrade) {
        return Ok(existing);
    }
    gates.retain(|_, g| g.strong_count() > 0);
    let gate = Arc::new(Gate::default());
    gates.insert(key.to_owned(), Arc::downgrade(&gate));
    Ok(gate)
}

fn directory(path: &Path) -> anyhow::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            anyhow::ensure!(
                meta.is_dir(),
                "expected a real directory at {}",
                path.display()
            );
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
pub(super) fn check_side_directory(dir: &Path) -> anyhow::Result<()> {
    directory(dir.parent().context("missing Side Chat directory")?)?;
    directory(dir)?;
    Ok(())
}
/// A standalone writer outside the interactive namespace can also have
/// Scope::Root. Resolve the directory used by root_for rather than comparing
/// its spelling (even canonical names can differ in case).
pub(super) fn is_family_root(key: &Path) -> anyhow::Result<bool> {
    let Some(state) = key.ancestors().nth(2) else {
        return Ok(false);
    };
    let sessions = state.join("sessions");
    Ok(directory(&sessions)? && key.parent() == Some(sessions.canonicalize()?.as_path()))
}

pub(super) fn side_directory(root: &Path) -> anyhow::Result<PathBuf> {
    let sid = root
        .file_stem()
        .and_then(|s| s.to_str())
        .context("invalid root session id")?;
    disk::check_id(sid)?;
    Ok(root
        .ancestors()
        .nth(2)
        .context("invalid sessions directory")?
        .join("side-chats")
        .join(sid))
}
pub(super) fn root_for(dir: &Path) -> anyhow::Result<PathBuf> {
    let sid = dir
        .file_name()
        .and_then(|s| s.to_str())
        .context("invalid Side Chat root")?;
    disk::check_id(sid)?;
    let sessions = dir
        .ancestors()
        .nth(2)
        .context("invalid side chat directory")?
        .join("sessions");
    directory(&sessions)?;
    Ok(sessions.join(format!("{sid}.jsonl")))
}
pub(super) fn snapshot_path(dir: &Path, generation: Uuid) -> anyhow::Result<PathBuf> {
    check_side_directory(dir)?;
    let snapshots = dir.join("snapshots");
    directory(&snapshots)?;
    Ok(snapshots.join(format!("{generation}.jsonl")))
}
/// Unlike picker discovery, an unreadable or irregular candidate is fatal.
pub(super) fn headers(dir: &Path) -> anyhow::Result<Vec<(PathBuf, Arc<Header>)>> {
    check_side_directory(dir)?;
    if !directory(dir)? {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.extension().is_some_and(|e| e == "jsonl") {
            continue;
        }
        let header = disk::read(&path)?;
        anyhow::ensure!(
            header.scope == Scope::SideChat,
            "unexpected Side Chat scope"
        );
        files.push((entry.metadata()?.modified()?, path, Arc::new(header)));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(files
        .into_iter()
        .map(|(_, path, header)| (path, header))
        .collect())
}

fn ensure_snapshot(
    dir: &Path,
    sid: &str,
    generation: Uuid,
    prefix: Items<'_>,
) -> anyhow::Result<()> {
    let path = snapshot_path(dir, generation)?;
    let parent = path.parent().unwrap();
    if !directory(parent)? {
        fs::create_dir(parent)?;
    }
    // Retry this sync even if a previous interrupted publication created it.
    sync_directory(dir)?;
    let existing = match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
        Ok(_) => {
            let old = load::load_report(&path)?;
            let common = prefix.len().min(old.items().len());
            anyhow::ensure!(
                old.items().range(..common) == prefix.range(..common),
                "conflicting snapshot prefix for generation {generation}"
            );
            if old.items().len() >= prefix.len() {
                sync_directory(parent)?;
                return Ok(());
            }
            true
        }
    };
    publish_snapshot(&path, sid, generation, prefix, existing)
}

// Both extension and reclamation replace an entire snapshot. A failed stage
// leaves the old name intact, never a partially rewritten prefix.
fn publish_snapshot(
    path: &Path,
    sid: &str,
    generation: Uuid,
    prefix: Items<'_>,
    existing: bool,
) -> anyhow::Result<()> {
    let parent = path.parent().context("missing snapshot directory")?;
    let header = Header::snapshot(sid, generation, prefix.len());
    #[cfg(test)]
    fail("stage")?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    write_items(staged.as_file_mut(), path, &mut Vec::new(), prefix, &header)?;
    #[cfg(test)]
    fail("sync")?;
    staged.as_file().sync_all()?;
    #[cfg(test)]
    fail("publish")?;
    if existing {
        staged.persist(path)
    } else {
        staged.persist_noclobber(path)
    }
    .map_err(|e| e.error)?;
    #[cfg(test)]
    fail("snapshot_directory")?;
    sync_directory(parent)?;
    Ok(())
}

/// The committed in-memory cut is a durability witness while the generation
/// matches: append never changes it. A late draft can extend an older archive.
pub(super) fn publish_side<T>(
    path: &Path,
    header: &Header,
    items: Items<'_>,
    inherited_bytes: u64,
    publish: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let Some(base) = &header.base else {
        return publish();
    };
    let dir = path.parent().context("missing Side Chat directory")?;
    check_side_directory(dir)?;
    let root = root_for(dir)?;
    let gate = gate(&root)?;
    let _guard = gate
        .lock()
        .map_err(|_| anyhow::anyhow!("publication lock unavailable"))?;
    if let Base::ParentPrefix {
        parent_session_id,
        generation,
        prefix_len,
    } = base
    {
        let current = disk::read(&root)?;
        anyhow::ensure!(
            current.scope == Scope::Root && current.sid == *parent_session_id,
            "wrong parent session"
        );
        if current.generation == Some(*generation) {
            anyhow::ensure!(
                inherited_bytes > 0 && fs::metadata(&root)?.len() >= inherited_bytes,
                "parent transcript is shorter than the committed fork"
            );
        } else {
            ensure_snapshot(
                dir,
                parent_session_id,
                *generation,
                items.range(1..1 + prefix_len),
            )?;
        }
    }
    #[cfg(test)]
    fail("side")?;
    publish()
}

pub(super) fn replace<T>(
    path: &Path,
    old: &Header,
    replace: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    if old.scope != Scope::Root {
        #[cfg(test)]
        fail("side_edit")?;
        return replace();
    }
    let path = &canonical_root(path)?;
    let gate = gate_for_key(path)?;
    let _guard = gate
        .lock()
        .map_err(|_| anyhow::anyhow!("publication lock unavailable"))?;
    anyhow::ensure!(
        disk::read(path)? == *old,
        "session changed before replacement"
    );
    if is_family_root(path)? {
        let sides = side_directory(path)?;
        let mut groups = HashMap::<Uuid, BTreeSet<usize>>::new();
        for (_, child) in headers(&sides)? {
            if let Some(Base::ParentPrefix {
                generation,
                prefix_len,
                ..
            }) = &child.base
            {
                groups.entry(*generation).or_default().insert(*prefix_len);
            }
        }
        let generation = old.generation.context("root has no generation")?;
        let current = groups.remove(&generation);
        for (g, cuts) in groups {
            load::decode(&snapshot_path(&sides, g)?, None, None, &cuts)?;
        }
        if let Some(cuts) = current {
            let max = *cuts.last().unwrap();
            let (committed, _) = load::decode(path, None, Some(max), &cuts)?;
            ensure_snapshot(&sides, &old.sid, generation, committed.items().range(..max))?;
        }
    }
    #[cfg(test)]
    fail("root")?;
    replace()
}

/// Called after the actors have stopped and while the root lease is still held.
/// Never delete an unsupported or incomplete file, or orphan a child.
pub fn remove_abandoned_root(path: &Path) -> anyhow::Result<()> {
    if !super::is_abandoned_root(path) || !path.try_exists()? {
        return Ok(());
    }
    let path = &canonical_root(path)?;
    let gate = gate_for_key(path)?;
    let _guard = gate
        .lock()
        .map_err(|_| anyhow::anyhow!("publication lock unavailable"))?;
    let report = load::load_report(path)?;
    if report.recoverable_lines == 0
        && report.items().iter().all(super::is_leading_metadata)
        && (report.header.scope != Scope::Root
            || !is_family_root(path)?
            || headers(&side_directory(path)?)?.is_empty())
    {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// Startup only, after the entire family and the other dependencies passed
/// preflight. The host owns the root lease and has not started any actors.
/// Check every candidate before deleting anything. A current-generation
/// snapshot can be left by an interrupted replacement; keep it on uncertainty.
pub(super) fn reclaim(
    root: &Path,
    header: &Header,
    checked: &HashMap<Uuid, usize>,
) -> anyhow::Result<()> {
    let root = &canonical_root(root)?;
    let sides = side_directory(root)?;
    check_side_directory(&sides)?;
    let snapshots = sides.join("snapshots");
    if !directory(&snapshots)? {
        return Ok(());
    }
    let gate = gate_for_key(root)?;
    let _guard = gate
        .lock()
        .map_err(|_| anyhow::anyhow!("publication lock unavailable"))?;
    anyhow::ensure!(&disk::read(root)? == header, "root generation changed");
    let mut keep = HashMap::<Uuid, usize>::new();
    for (_, side) in headers(&sides)? {
        if let Some(Base::ParentPrefix {
            generation,
            prefix_len,
            ..
        }) = &side.base
        {
            let max = keep.entry(*generation).or_default();
            *max = (*max).max(*prefix_len);
        }
    }
    anyhow::ensure!(
        &keep == checked,
        "Side Chat references changed after preflight"
    );
    let mut orphans = Vec::new();
    let mut trims = Vec::new();
    for file in fs::read_dir(&snapshots)? {
        let path = file?.path();
        if !path.extension().is_some_and(|e| e == "jsonl") {
            continue;
        }
        let candidate = disk::read(&path)?;
        anyhow::ensure!(
            candidate.scope == Scope::Snapshot && candidate.sid == header.sid,
            "unrecognized snapshot"
        );
        let generation = candidate.generation.context("missing generation")?;
        let Some(max) = keep.remove(&generation) else {
            load::load_report(&path)?;
            orphans.push(path);
            continue;
        };
        let len = candidate.prefix_len.context("missing snapshot length")?;
        if header.generation == Some(generation) {
            // Interrupted root replacement. The live root supplies these
            // references; a shorter archive is legitimate here.
            let snapshot = load::load_report(&path)?;
            let live = load::decode(root, None, Some(len), &BTreeSet::new())?.0;
            anyhow::ensure!(
                live.items().range(..len) == snapshot.items(),
                "conflicting snapshot"
            );
        } else {
            anyhow::ensure!(len >= max, "referenced snapshot is too short");
        }
        if len > max {
            // An extension made for a late draft can outlive a failed child
            // publication. Validate the entire file and the exact surviving
            // cut before *any* destructive operation in this sweep.
            let (_, mut cuts) = load::decode(&path, None, None, &BTreeSet::from([max]))?;
            let prefix = cuts.remove(&max).context("missing retained cut")?;
            trims.push((path, generation, prefix.items));
        }
    }
    anyhow::ensure!(
        keep.keys().all(|g| Some(*g) == header.generation),
        "missing referenced snapshot"
    );
    for (path, generation, prefix) in trims {
        publish_snapshot(&path, &header.sid, generation, prefix.view(), true)?;
    }
    if !orphans.is_empty() {
        for path in orphans {
            fs::remove_file(path)?;
        }
        sync_directory(&snapshots)?;
    }
    Ok(())
}
