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
    CodeDriftReport, ImplementationFixRecord, ImplementationReviewVerdict, ImplementationStatus,
    PendingImplementationFix, PlanImplementationId, PlanImplementationRecord, PlanWorkflowState,
    WorkspaceCodeState, WorkspaceSnapshot,
};

use crate::session_lease::RootSessionLease;

#[cfg(test)]
mod routing_tests;
#[cfg(test)]
mod tests;
mod workspace;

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

    fn update(&self, mut record: PlanImplementationRecord, approval: bool) -> anyhow::Result<()> {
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
                let new_reviews = record
                    .reviews
                    .into_iter()
                    .filter(|review| {
                        !saved
                            .reviews
                            .iter()
                            .any(|old| old.review_id == review.review_id)
                    })
                    .collect::<Vec<_>>();
                if !new_reviews.is_empty() {
                    anyhow::ensure!(
                        saved.status == record.status
                            && saved.result == record.result
                            && saved.fixes == record.fixes
                            && saved.pending_fixes == record.pending_fixes,
                        "Build changed while the review was being saved; re-review the implementation"
                    );
                    record = saved;
                    record.reviews.extend(new_reviews);
                } else {
                    anyhow::ensure!(
                        saved.build_session_id == record.build_session_id
                            || (matches!(saved.status, ImplementationStatus::Approved { .. })
                                && saved.build_session_id.is_none()
                                && matches!(record.status, ImplementationStatus::Started { .. })
                                && record.build_session_id.is_some()),
                        "implementation is already linked to another Build session"
                    );
                    record.reviews = saved.reviews;
                    record.fixes = saved.fixes;
                    record.pending_fixes = saved.pending_fixes;
                }
            }
        }
        replace_record(&path, &record)
    }

    fn amend_fix(
        &self,
        plan_session_id: &str,
        implementation_id: PlanImplementationId,
        amend: impl FnOnce(&mut PlanImplementationRecord) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let path = self.record_path(plan_session_id, implementation_id)?;
        let _lock = lock_record(&path)?;
        let mut saved = read_record(&path)?.context("the linked implementation does not exist")?;
        anyhow::ensure!(
            saved.plan_session_id == plan_session_id,
            "implementation has the wrong source session"
        );
        amend(&mut saved)?;
        replace_record(&path, &saved)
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

    fn capture_workspace_snapshot(
        &self,
        files_to_fingerprint: &[String],
        baseline_git_head: Option<&str>,
    ) -> anyhow::Result<(WorkspaceSnapshot, WorkspaceCodeState)> {
        workspace::capture(&self.workspace, files_to_fingerprint, baseline_git_head)
    }

    fn check_code_drift(
        &self,
        reviewed_state: &WorkspaceCodeState,
    ) -> anyhow::Result<Option<CodeDriftReport>> {
        let paths = reviewed_state
            .files
            .iter()
            .map(|file| file.path.clone())
            .collect::<Vec<_>>();
        let (_, current) = self.capture_workspace_snapshot(&paths, None)?;
        Ok(workspace::compare(reviewed_state, &current))
    }

    fn session_transcript_path(&self, session_id: &str) -> anyhow::Result<Option<PathBuf>> {
        Ok(transcript::find_session_file(
            &sessions_dir(&self.workspace),
            validated_component(session_id)?,
        )?
        .filter(|path| !transcript::is_abandoned_root(path)))
    }

    fn claim_fix(
        &self,
        plan_session_id: &str,
        implementation_id: PlanImplementationId,
        pending: PendingImplementationFix,
    ) -> anyhow::Result<()> {
        self.amend_fix(plan_session_id, implementation_id, |saved| {
            anyhow::ensure!(!saved.has_fix_for_review(pending.review_id) && !saved.has_fix_id(pending.fix_id),
                "A fix has already been attempted for this review. Run /review-implementation from the linked Build session before fixing again.");
            // Review saves append under this same lock. Do not search past a
            // newer review even when its code snapshot and timestamp match.
            let review = saved.reviews.last().filter(|review| review.review_id == pending.review_id)
                .context("This authorization no longer refers to the latest completed review of this implementation. Run /review-implementation from the linked Build session again.")?;
            anyhow::ensure!(saved.build_session_id.as_deref() == Some(&pending.build_session_id)
                    && saved.result.as_ref().is_some_and(|result| result.build_session_id == pending.build_session_id)
                    && review.verdict == ImplementationReviewVerdict::NeedsFixes
                    && review.plan_session_id == saved.plan_session_id
                    && review.implementation_id == saved.implementation_id
                    && review.plan_version == saved.plan_version
                    && review.build_session_id == pending.build_session_id
                    && matches!(saved.status, ImplementationStatus::Completed { completed_at_unix_ms }
                        if completed_at_unix_ms <= review.completed_at_unix_ms),
                "The saved review or completed Build result no longer matches the fix. Run /review-implementation from the linked Build session again.");
            saved.pending_fixes.push(pending);
            Ok(())
        })
    }

    fn finish_fix(&self, fix: ImplementationFixRecord) -> anyhow::Result<()> {
        let plan_session_id = fix.plan_session_id.clone();
        self.amend_fix(&plan_session_id, fix.implementation_id, |saved| {
            anyhow::ensure!(
                saved.plan_version == fix.plan_version
                    && saved.build_session_id.as_deref() == Some(&fix.build_session_id)
                    && !saved
                        .fixes
                        .iter()
                        .any(|old| old.fix_id == fix.fix_id || old.review_id == fix.review_id),
                "fix result does not match the saved implementation or has already been recorded"
            );
            let index = saved
                .pending_fixes
                .iter()
                .position(|pending| {
                    pending.fix_id == fix.fix_id
                        && pending.review_id == fix.review_id
                        && pending.build_session_id == fix.build_session_id
                })
                .context("fix result has no matching authorization claim")?;
            saved.pending_fixes.remove(index);
            saved.fixes.push(fix);
            Ok(())
        })
    }

    fn changed_paths(
        &self,
        structured_edits: &[String],
        before: &WorkspaceCodeState,
        after: &WorkspaceCodeState,
    ) -> Vec<String> {
        workspace::changed_paths(&self.workspace, structured_edits, before, after)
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
