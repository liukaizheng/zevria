//! Tagged JSONL loading and recovery.
use super::sessions::read_record_line;
use super::{
    ParentPrefix, TranscriptItem,
    disk::{self, Base, Header, Scope},
    fork::ValidatedFork,
};
use crate::models::SessionModels;
use anyhow::Context as _;
use std::path::Path;
use std::path::PathBuf;
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};
use uuid::Uuid;

#[cfg(test)]
#[allow(unused_imports)]
use super::test_prelude::*;

/// Classification of an inspection diagnostic. Only an incomplete final
/// JSON line is eligible for automatic crash recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptDamage {
    IncompleteTail,
    InvalidRecord,
    IncompatibleLifecycle,
    InvalidSessionModels,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptDiagnostic {
    /// Original one-based physical line, or None for a cross-record failure.
    pub line: Option<usize>,
    pub kind: TranscriptDamage,
    pub message: String,
}

/// Validated projection of a current transcript, including recoverable tail
/// diagnostics. Unsupported histories return an error instead of a projection.
#[derive(Debug, Clone)]
pub struct TranscriptLoadOutcome {
    pub(super) path: PathBuf,
    checked_lengths: Option<HashMap<Uuid, usize>>,
    // Immutable seed only; a live suffix is never cached for subsequent opens.
    side_seed: Option<Arc<ValidatedFork>>,
    pub(super) header: Arc<Header>,
    pub(super) items: super::history::History,
    /// One-based physical lines for this file only; inherited facts belong to their parent.
    pub source_lines: Vec<usize>,
    pub diagnostics: Vec<TranscriptDiagnostic>,
    pub omitted_diagnostics: usize,
    pub recoverable_lines: usize,
    pub blocked: bool,
    pub(super) needs_newline: bool,
    pub(super) recoverable_tail_offset: Option<u64>,
    pub(super) replay: Option<crate::ValidatedSessionReplay>,
}

impl TranscriptLoadOutcome {
    /// Only the host at writable startup, holding the root lease after all
    /// dependency checks, may reclaim orphan snapshots.
    pub fn reclaim_orphans(&self, writer: &super::TranscriptWriter) -> anyhow::Result<()> {
        if let Some(checked) = &self.checked_lengths
            && self.recoverable_lines == 0
            && writer.path() == self.path
            && writer.header == self.header
            && !writer.is_read_only()
        {
            super::archive::reclaim(&self.path, &self.header, checked)?;
        }
        Ok(())
    }
    pub fn side_seed(&self) -> Option<Arc<ValidatedFork>> {
        self.side_seed.clone()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn items(&self) -> super::Items<'_> {
        self.items.view()
    }
    pub fn into_items(self) -> Vec<TranscriptItem> {
        self.items.into_vec()
    }

    pub fn replay(&self) -> &crate::ValidatedSessionReplay {
        self.replay
            .as_ref()
            .expect("successful transcript loads have validated replay")
    }

    fn diagnose(&mut self, line: Option<usize>, kind: TranscriptDamage, message: impl AsRef<str>) {
        self.blocked |= kind != TranscriptDamage::IncompleteTail;
        if self.diagnostics.len() == 256 {
            self.omitted_diagnostics += 1;
        } else {
            self.diagnostics.push(TranscriptDiagnostic {
                line,
                kind,
                message: message.as_ref().chars().take(1024).collect(),
            });
        }
    }

    /// Read validated selection metadata. Production root and native-worker
    /// resume additionally require Some; ordinary child logs do not.
    pub fn session_models(&self) -> anyhow::Result<Option<&SessionModels>> {
        Ok(self.replay().instructions.session_models())
    }

    pub fn ensure_resumable(&self) -> anyhow::Result<()> {
        if self.blocked {
            let detail = self
                .diagnostics
                .iter()
                .filter(|entry| entry.kind != TranscriptDamage::IncompleteTail)
                .take(8)
                .map(|entry| match entry.line {
                    Some(line) => format!("line {line}: {}", entry.message),
                    None => entry.message.clone(),
                })
                .collect::<Vec<_>>()
                .join("; ");
            return Err(UnsupportedHistory::new(&self.path, None, detail).into());
        }
        Ok(())
    }
}

/// Load a current resumable history. Unsupported records reject the entire load;
/// [`load_report`] additionally returns diagnostics for recoverable trailing damage.
pub fn load(path: &Path) -> anyhow::Result<Vec<TranscriptItem>> {
    let outcome = load_report(path)?;
    outcome.ensure_resumable()?;
    Ok(outcome.items.into_vec())
}

/// Compatibility projection for callers that explicitly request owned output.
pub fn load_prefix_items(
    path: &Path,
    exact_item_count: usize,
) -> anyhow::Result<Vec<TranscriptItem>> {
    if exact_item_count == 0 {
        return Ok(Vec::new());
    }
    let report = decode(path, None, Some(exact_item_count), &BTreeSet::new())?.0;
    Ok(report.items().range(..exact_item_count).to_vec())
}

type Cuts = HashMap<usize, ParentPrefix>;

pub fn load_report(path: &Path) -> anyhow::Result<TranscriptLoadOutcome> {
    if path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .is_some_and(|n| n == "side-chats")
    {
        let header = Arc::new(disk::read(path)?);
        let directory = path.parent().unwrap();
        super::archive::check_side_directory(directory)?;
        let root = super::archive::root_for(directory)?;
        let prefix = match header.base.as_ref().context("missing Side Chat base")? {
            Base::Empty { .. } => None,
            Base::ParentPrefix {
                generation,
                prefix_len,
                ..
            } => {
                // Pin a file handle under the publication gate, not the entire
                // decode. Renames cannot redirect reads on this handle.
                let gate = super::archive::gate(&root)?;
                let guard = gate
                    .lock()
                    .map_err(|_| anyhow::anyhow!("publication coordinator unavailable"))?;
                let snapshot = super::archive::snapshot_path(directory, *generation)?;
                let source =
                    if root.try_exists()? && disk::read(&root)?.generation == Some(*generation) {
                        &root
                    } else {
                        &snapshot
                    };
                let limit = (source == &root).then_some(*prefix_len);
                let file = disk::regular(source)?;
                drop(guard);
                let (_, mut cuts) =
                    decode_file(file, source, None, limit, &BTreeSet::from([*prefix_len]))?;
                cuts.remove(prefix_len)
            }
        };
        return load_side(path, header, prefix.as_ref());
    }
    Ok(decode(path, None, None, &BTreeSet::new())?.0)
}
fn load_side(
    path: &Path,
    header: Arc<Header>,
    prefix: Option<&ParentPrefix>,
) -> anyhow::Result<TranscriptLoadOutcome> {
    Arc::new(ValidatedFork::from_header(header, prefix)?).reopen(path)
}
impl ValidatedFork {
    /// The root lease and immutable generation/cut keep this seed valid even
    /// after replacement. Re-read the local header and every local commit,
    /// refusing a missing or changed file instead of falling back to a draft.
    pub fn reopen(self: &Arc<Self>, path: &Path) -> anyhow::Result<TranscriptLoadOutcome> {
        super::archive::check_side_directory(
            path.parent().context("missing Side Chat directory")?,
        )?;
        let outcome = decode(path, Some(self.clone()), None, &BTreeSet::new())?.0;
        anyhow::ensure!(
            outcome.replay().instructions.side_prompt_count() > 0,
            "missing first Side Chat prompt"
        );
        Ok(outcome)
    }
}

/// Read all authoritative headers first. Each generation is then decoded once,
/// reducing the sorted distinct cuts in order, followed by local suffixes.
pub fn load_family(
    root: &Path,
) -> anyhow::Result<(TranscriptLoadOutcome, Vec<TranscriptLoadOutcome>)> {
    let header = disk::read(root)?;
    anyhow::ensure!(header.scope == Scope::Root, "expected a root session");
    // Preserve the supplied source path in replay diagnostics, but resolve
    // relatives of the root from the same identity used during publication.
    let key = super::archive::canonical_root(root)?;
    if !super::archive::is_family_root(&key)? {
        // Standalone roots have no family and must not authorize reclamation.
        return Ok((load_report(root)?, Vec::new()));
    }
    let sides = super::archive::side_directory(&key)?;
    let files = super::archive::headers(&sides)?;
    let mut groups = HashMap::<Uuid, BTreeSet<usize>>::new();
    for (_, header) in &files {
        if let Some(Base::ParentPrefix {
            generation,
            prefix_len,
            ..
        }) = &header.base
        {
            groups.entry(*generation).or_default().insert(*prefix_len);
        }
    }
    let current = header.generation.unwrap();
    let (mut report, root_cuts) = decode(
        root,
        None,
        None,
        &groups.remove(&current).unwrap_or_default(),
    )?;
    anyhow::ensure!(
        report.header.as_ref() == &header,
        "root changed during preflight"
    );
    let mut cuts = HashMap::from([(current, root_cuts)]);
    for (generation, lengths) in groups {
        let path = super::archive::snapshot_path(&sides, generation)?;
        cuts.insert(generation, decode(&path, None, None, &lengths)?.1);
    }
    let mut reports = Vec::with_capacity(files.len());
    for (path, header) in files {
        let prefix = match &header.base {
            Some(Base::ParentPrefix {
                generation,
                prefix_len,
                ..
            }) => cuts.get(generation).and_then(|c| c.get(prefix_len)),
            _ => None,
        };
        reports.push(load_side(&path, header, prefix)?);
    }
    if reports.iter().all(|child| child.recoverable_lines == 0) {
        report.checked_lengths = Some(
            cuts.iter()
                .filter_map(|(g, cuts)| cuts.keys().max().map(|n| (*g, *n)))
                .collect(),
        );
    }
    Ok((report, reports))
}

pub(super) fn decode(
    path: &Path,
    fork: Option<Arc<ValidatedFork>>,
    limit: Option<usize>,
    cuts: &BTreeSet<usize>,
) -> anyhow::Result<(TranscriptLoadOutcome, Cuts)> {
    let file = disk::regular(path)
        .with_context(|| format!("failed to read the session file at {}", path.display()))?;
    decode_file(file, path, fork, limit, cuts)
}
fn decode_file(
    file: std::fs::File,
    path: &Path,
    fork: Option<Arc<ValidatedFork>>,
    limit: Option<usize>,
    cuts: &BTreeSet<usize>,
) -> anyhow::Result<(TranscriptLoadOutcome, Cuts)> {
    #[cfg(feature = "test-support")]
    crate::replay_probe::record(|counts| counts.loads += 1);
    let mut reader = std::io::BufReader::new(file);
    let mut line = Vec::new();
    read_record_line(&mut reader, &mut line)?;
    let header = Arc::new(disk::parse(path, &line)?);
    let (items, replay) = if let Some(fork) = &fork {
        anyhow::ensure!(
            fork.header == header,
            "Side Chat header changed during preflight"
        );
        (fork.items.clone(), Some(fork.replay.clone()))
    } else {
        anyhow::ensure!(header.scope != Scope::SideChat, "missing Side Chat prefix");
        (Default::default(), None)
    };
    let mut outcome = TranscriptLoadOutcome {
        path: path.into(),
        checked_lengths: None,
        side_seed: fork,
        items,
        source_lines: Vec::new(),
        diagnostics: Vec::new(),
        omitted_diagnostics: 0,
        recoverable_lines: 0,
        blocked: false,
        needs_newline: !line.ends_with(b"\n"),
        recoverable_tail_offset: None,
        replay,
        header: header.clone(),
    };
    let source = Arc::new(path.to_path_buf());
    let mut line_number = 1;
    let mut byte_offset = line.len() as u64;
    while limit.is_none_or(|n| outcome.items.len() < n) && read_record_line(&mut reader, &mut line)?
    {
        line_number += 1;
        let offset = byte_offset;
        byte_offset += line.len() as u64;
        outcome.needs_newline = !line.ends_with(b"\n");
        match serde_json::from_slice::<disk::v3::Decoded>(&line) {
            Ok(disk::v3::Decoded(items)) => {
                outcome
                    .source_lines
                    .extend(std::iter::repeat_n(line_number, items.len()));
                outcome
                    .items
                    .seal(items, Some((source.clone(), line_number)));
            }
            Err(error)
                if header.scope != Scope::Snapshot
                    && outcome.needs_newline
                    && error.is_eof()
                    && !line.iter().all(u8::is_ascii_whitespace) =>
            {
                outcome.recoverable_lines = 1;
                outcome.recoverable_tail_offset = Some(offset);
                outcome.diagnose(
                    Some(line_number),
                    TranscriptDamage::IncompleteTail,
                    "incomplete ZT3 commit",
                );
            }
            Err(error) => {
                return Err(UnsupportedHistory::decoding(path, line_number, &error).into());
            }
        }
    }
    let len = outcome.items.len();
    anyhow::ensure!(
        header.prefix_len.is_none_or(|n| n == len)
            && limit.is_none_or(|n| n <= len)
            && cuts.last().is_none_or(|n| *n <= len),
        "transcript prefix length mismatch: {}",
        path.display()
    );
    let mut captured = Cuts::new();
    let mut start = header.local_start();
    for end in cuts.iter().copied().chain(std::iter::once(len)) {
        if start < end || outcome.replay.is_none() {
            let range = outcome.items.view().range(start..end);
            let mut at = None;
            // Only a full independent reduction can classify invalid evidence.
            // A failed cut may also hide a higher-priority error later on.
            let incremental = outcome.replay.is_some() || end != len;
            let result = if incremental {
                let advanced = match outcome.replay.take() {
                    Some(state) => state.extend(range, true),
                    None => crate::replay::validate_replay(range, true).map_err(anyhow::Error::new),
                };
                match advanced {
                    Ok(state) => Ok(state),
                    Err(_) => match crate::replay::validate_located(outcome.items(), true, &mut at)
                    {
                        Err(error) => Err(error),
                        Ok(_) => {
                            return Err(UnsupportedHistory::new(
                                path,
                                None,
                                "a complete replay at the requested cut",
                            )
                            .into());
                        }
                    },
                }
            } else {
                crate::replay::validate_located(range, true, &mut at)
            };
            outcome.replay = Some(result.map_err(|error| {
                let location = at.and_then(|index| outcome.items().source_location(index));
                let mut context = UnsupportedHistory::new(
                    location.map_or(path, |l| l.path),
                    location.map(|l| l.line),
                    "valid current session lifecycle",
                );
                context.event = location.map(|l| l.event);
                anyhow::Error::new(error).context(context)
            })?);
            start = end;
        }
        if cuts.contains(&end) && !captured.contains_key(&end) {
            anyhow::ensure!(
                outcome.items().safe_cut(end),
                "unsafe cut inside a business group"
            );
            let prefix = ParentPrefix::new(
                header.clone(),
                outcome.items.prefix(end),
                outcome.replay().clone(),
            );
            prefix.verify()?;
            captured.insert(end, prefix);
        }
    }
    if header.scope == Scope::Snapshot && !captured.contains_key(&len) {
        ParentPrefix::new(header, outcome.items.clone(), outcome.replay().clone()).verify()?;
    }
    Ok((outcome, captured))
}

/// Safe structured context for a persisted-record failure. Decoder messages can
/// contain arbitrary record values, so only categories and fixed descriptions
/// are retained, never the raw Serde error or JSON payload.
#[derive(Debug)]
pub enum HistoryFailure {
    Decode {
        category: serde_json::error::Category,
        record_line: usize,
        record_column: usize,
        detail: &'static str,
    },
    Validation {
        /// Locally generated constraint explanation, not a protocol payload.
        detail: String,
    },
    Version {
        expected: u32,
        found: u32,
    },
}

/// A persisted format failure, never recoverable crash debris or a model conversion request.
#[derive(Debug)]
pub struct UnsupportedHistory {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub event: Option<usize>,
    pub expected: String,
    pub failure: Option<HistoryFailure>,
}

impl UnsupportedHistory {
    pub fn new(path: &Path, line: Option<usize>, expected: impl Into<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            line,
            event: None,
            expected: expected.into(),
            failure: None,
        }
    }

    pub fn with_failure(mut self, failure: HistoryFailure) -> Self {
        self.failure = Some(failure);
        self
    }

    pub fn decoding(path: &Path, line: usize, error: &serde_json::Error) -> Self {
        let message = error.to_string();
        let detail = if message.starts_with("invalid type:") {
            "invalid value type"
        } else if message.starts_with("unknown variant") {
            "unknown record, event, or enum variant"
        } else if message.starts_with("unknown field") {
            "unknown field"
        } else if message.starts_with("missing field") {
            "missing required field"
        } else if message.starts_with("duplicate field") {
            "duplicate field"
        } else {
            "record does not match the current schema"
        };
        Self::new(path, Some(line), "a decodable current record").with_failure(
            HistoryFailure::Decode {
                category: error.classify(),
                record_line: error.line(),
                record_column: error.column(),
                detail,
            },
        )
    }
}

impl std::fmt::Display for UnsupportedHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unsupported history at {}", self.path.display())?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
            if let Some(event) = self.event {
                write!(f, ", event {event}")?;
            }
        }
        match &self.failure {
            Some(HistoryFailure::Decode {
                category,
                record_line,
                record_column,
                detail,
            }) => {
                write!(f, "; decoding failure ({category:?}: {detail}")?;
                if *record_line != 0 || *record_column != 0 {
                    write!(f, ", record line {record_line}, column {record_column}")?;
                }
                write!(f, ")")?;
            }
            Some(HistoryFailure::Validation { detail }) => {
                // Validation explanations are authored by the local validators.
                // Bound and sanitize them even if a future constraint is longer.
                let detail = zevria_content::readable::sanitize_readable(detail)
                    .chars()
                    .take(256)
                    .collect::<String>();
                write!(f, "; validation failure: {detail}")?;
            }
            Some(HistoryFailure::Version { expected, found }) => {
                write!(
                    f,
                    "; worker version mismatch: found v{found}, expected v{expected}"
                )?;
            }
            None => {}
        }
        write!(
            f,
            "; expected {}. Original bytes were preserved; preserve the logs and resolve the reported history issue before resuming",
            self.expected
        )
    }
}
impl std::error::Error for UnsupportedHistory {}

#[cfg(test)]
#[path = "load_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "history_format_tests.rs"]
mod format_tests;

#[cfg(test)]
#[path = "batch_tests.rs"]
mod batch_tests;
