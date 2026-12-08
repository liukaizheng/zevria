//! Atomic cross-session implementation storage and read-only target preflight.
use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use zevria_foundation::SessionMode;
use zevria_session_api::{LoadedImplementation, PlanImplementationService};
use zevria_transcript::{
    self as transcript,
    transcript::{implementation_session_dir, sessions_dir},
};
use zevria_workflow::{
    ImplementationStatus, PlanImplementationId, PlanImplementationRecord, PlanWorkflowState,
};

use crate::session_lease::RootSessionLease;

#[cfg(test)]
mod routing_tests;
#[cfg(test)]
mod tests;

pub(crate) struct LocalPlanImplementationService {
    pub(crate) workspace: PathBuf,
}

fn validated_component(id: &str) -> anyhow::Result<&str> {
    anyhow::ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "invalid implementation session identity: {id:?}"
    );
    Ok(id)
}

fn read_record(path: &Path) -> anyhow::Result<Option<PlanImplementationRecord>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    };
    let record: PlanImplementationRecord =
        serde_json::from_slice(&bytes).with_context(|| format!("decode {}", path.display()))?;
    anyhow::ensure!(
        record.schema_version == PlanImplementationRecord::SCHEMA_VERSION,
        "unsupported implementation record version at {}",
        path.display()
    );
    anyhow::ensure!(
        path.file_stem().and_then(|name| name.to_str())
            == Some(record.implementation_id.to_string().as_str()),
        "implementation identity does not match {}",
        path.display()
    );
    Ok(Some(record))
}

fn lock_record(path: &Path) -> anyhow::Result<fs::File> {
    // This separate locking inode survives atomic replacement of the data file.
    let lock = zevria_foundation::open_lock_file(&path.with_extension("lock"), true)?;
    lock.lock()?;
    Ok(lock)
}

fn replace_record(path: &Path, record: &PlanImplementationRecord) -> anyhow::Result<()> {
    zevria_foundation::atomic_file::replace(path, &serde_json::to_vec_pretty(record)?)
}

impl LocalPlanImplementationService {
    fn record_path(
        &self,
        plan_session_id: &str,
        implementation_id: PlanImplementationId,
    ) -> anyhow::Result<PathBuf> {
        Ok(
            implementation_session_dir(&self.workspace, validated_component(plan_session_id)?)
                .join(format!("{implementation_id}.json")),
        )
    }

    fn update(&self, record: PlanImplementationRecord, approval: bool) -> anyhow::Result<()> {
        let path = self.record_path(&record.plan_session_id, record.implementation_id)?;
        fs::create_dir_all(path.parent().expect("implementation directory"))?;
        let _lock = lock_record(&path)?;
        match read_record(&path)? {
            None if approval && matches!(record.status, ImplementationStatus::Approved { .. }) => {}
            None => anyhow::bail!(
                "implementation {} has no saved approval",
                record.implementation_id
            ),
            Some(saved) => {
                anyhow::ensure!(
                    saved.plan_session_id == record.plan_session_id
                        && saved.plan_version == record.plan_version
                        && saved.plan_title == record.plan_title
                        && saved.plan_digest == record.plan_digest,
                    "implementation approval does not match the saved Plan"
                );
                if approval {
                    anyhow::ensure!(
                        matches!(saved.status, ImplementationStatus::Approved { .. }),
                        "the approved implementation has already started"
                    );
                    return Ok(());
                }
                anyhow::ensure!(
                    saved.build_session_id == record.build_session_id
                        || (matches!(saved.status, ImplementationStatus::Approved { .. })
                            && saved.build_session_id.is_none()
                            && matches!(record.status, ImplementationStatus::Started { .. })
                            && record.build_session_id.is_some()),
                    "implementation is already linked to another Build session"
                );
            }
        }
        replace_record(&path, &record)
    }
}

impl PlanImplementationService for LocalPlanImplementationService {
    fn record_approved(&self, record: PlanImplementationRecord) -> anyhow::Result<()> {
        self.update(record, true)
    }

    fn save_implementation(&self, record: PlanImplementationRecord) -> anyhow::Result<()> {
        self.update(record, false)
    }

    fn load_for_plan_session(
        &self,
        plan_session_id: &str,
    ) -> anyhow::Result<Vec<LoadedImplementation>> {
        let directory =
            implementation_session_dir(&self.workspace, validated_component(plan_session_id)?);
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut records = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file()
                || entry.path().extension().is_none_or(|ext| ext != "json")
            {
                continue;
            }
            let Some(record) = read_record(&entry.path())? else {
                continue;
            };
            anyhow::ensure!(
                record.plan_session_id == plan_session_id,
                "implementation has the wrong source session"
            );
            let build_session_active = if let (ImplementationStatus::Started { .. }, Some(id)) =
                (&record.status, &record.build_session_id)
            {
                RootSessionLease::is_active(
                    &sessions_dir(&self.workspace)
                        .join(format!("{}.jsonl", validated_component(id)?)),
                )?
            } else {
                false
            };
            records.push(LoadedImplementation {
                record,
                build_session_active,
            });
        }
        records.sort_by_key(|entry| entry.record.implementation_id);
        Ok(records)
    }

    fn session_transcript_path(&self, session_id: &str) -> anyhow::Result<Option<PathBuf>> {
        Ok(transcript::find_session_file(
            &sessions_dir(&self.workspace),
            validated_component(session_id)?,
        )?
        .filter(|path| !transcript::is_abandoned_root(path)))
    }
}

/// Check a closed root without acquiring a lease or repairing/writing history.
pub fn preflight_session_target(
    workspace: &Path,
    transcript_path: &Path,
    expected_mode: SessionMode,
) -> Result<(), String> {
    let check = || -> anyhow::Result<()> {
        let id = transcript_path
            .file_stem()
            .and_then(|id| id.to_str())
            .context("Invalid target session identity")?;
        let workspace = crate::runtime::canonical_workspace(workspace)?;
        let target =
            transcript::find_session_file(&sessions_dir(&workspace), validated_component(id)?)?;
        anyhow::ensure!(
            target.as_deref() == Some(transcript_path)
                && !transcript::is_abandoned_root(transcript_path),
            "The original {expected_mode:?} session ({id}) could not be found; no replacement session was created."
        );
        anyhow::ensure!(
            !RootSessionLease::is_active(transcript_path)?,
            "Target session ({id}) is busy or held by another runtime; finish its current work before switching."
        );
        validate_linked_target(&transcript::load_report(transcript_path)?, expected_mode)
    };
    check().map_err(|error| format!("{error:#}"))
}

pub(crate) fn validate_linked_target(
    report: &transcript::TranscriptLoadOutcome,
    expected_mode: SessionMode,
) -> anyhow::Result<()> {
    report.ensure_resumable()?;
    let id = report
        .path()
        .file_stem()
        .and_then(|id| id.to_str())
        .unwrap_or_default();
    let replay = report.replay();
    anyhow::ensure!(
        !matches!(*replay.plan, PlanWorkflowState::Ready { .. }),
        "Target session ({id}) has a Ready Plan awaiting a decision."
    );
    let selected = replay
        .instructions
        .persisted_mode()
        .unwrap_or_else(|| match *replay.plan {
            PlanWorkflowState::Planning { .. }
            | PlanWorkflowState::Published { .. }
            | PlanWorkflowState::Resolved { .. } => SessionMode::Plan,
            _ => SessionMode::Build,
        });
    anyhow::ensure!(
        selected == expected_mode,
        "Target session ({id}) is in {selected:?} mode; switch it to {expected_mode:?} mode before routing this command."
    );
    Ok(())
}
