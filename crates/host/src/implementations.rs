//! Read-only Plan/Build reservation checks and linked session preflight.
use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use zevria_foundation::SessionMode;
use zevria_session_api::PlanImplementationService;
use zevria_transcript::{self as transcript, sessions_dir};
use zevria_workflow::{PlanHandoff, PlanWorkflowState};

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

impl LocalPlanImplementationService {
    fn session_directory(&self) -> anyhow::Result<PathBuf> {
        let directory = sessions_dir(&self.workspace);
        for dir in [
            directory.parent().context("missing state root")?,
            &directory,
        ] {
            anyhow::ensure!(
                fs::symlink_metadata(dir)?.is_dir(),
                "unsafe session directory {}",
                dir.display()
            );
        }
        Ok(directory)
    }

    fn load_reservation(directory: &Path, handoff: &PlanHandoff) -> anyhow::Result<String> {
        let source = validated_component(&handoff.source_session_id)?;
        let path = transcript::find_session_file(directory, source)?
            .with_context(|| format!("missing or unsafe source Plan session {source}"))?;
        // load_report validates the root header (including the filename/ID)
        // and replays typed facts without leasing or repairing the live Plan.
        let report = transcript::load_report(&path)?;
        report.ensure_resumable()?;
        anyhow::ensure!(
            report.recoverable_lines == 0,
            "incomplete source Plan session {source}; reopen it before retrying"
        );
        let replay = report.replay();
        Ok(replay
            .plan_ledger
            .reserved_build_id(&replay.plan, handoff)?
            .to_owned())
    }
}

impl PlanImplementationService for LocalPlanImplementationService {
    fn check_handoff(
        &self,
        handoff: &PlanHandoff,
        leased_build_id: Option<&str>,
    ) -> anyhow::Result<String> {
        let directory = self.session_directory()?;
        let target = Self::load_reservation(&directory, handoff)?;
        if let Some(leased) = leased_build_id {
            anyhow::ensure!(
                leased == target,
                "implementation is reserved for Build session {target}, not {leased}"
            );
        }
        let path = directory.join(format!("{target}.jsonl"));
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("cannot inspect reserved Build session {target}"));
            }
            Ok(metadata) => {
                anyhow::ensure!(
                    metadata.is_file(),
                    "unsafe reserved Build path {}",
                    path.display()
                );
                let existing = transcript::load_report(&path)?;
                existing.ensure_resumable()?;
                if existing.replay().plan_ledger.active_handoff.as_ref() == Some(handoff) {
                    anyhow::bail!(
                        "Implementation already linked to Build session {target}; resume it or run /review-implementation there when idle."
                    );
                }
                anyhow::bail!(
                    "Reserved Build session {target} is occupied by another history; it was not overwritten."
                );
            }
        }
        anyhow::ensure!(
            leased_build_id.is_some() || !RootSessionLease::is_active(&path)?,
            "Reserved Build session {target} is busy; wait for startup to finish before retrying."
        );
        Ok(target)
    }

    fn build_target_available(&self, build_session_id: &str) -> anyhow::Result<bool> {
        let id = validated_component(build_session_id)?;
        let path = self.session_directory()?.join(format!("{id}.jsonl"));
        match fs::symlink_metadata(&path) {
            Ok(_) => Ok(false), // Any entry, including a dangling symlink, blocks retry.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(!RootSessionLease::is_active(&path)?)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn session_transcript_path(&self, session_id: &str) -> anyhow::Result<Option<PathBuf>> {
        Ok(transcript::find_session_file(
            &sessions_dir(&self.workspace),
            validated_component(session_id)?,
        )?
        .filter(|path| !transcript::is_abandoned_root(path)))
    }
}

/// After a frontend startup error, recheck rather than guessing whether the
/// Build published or another client acquired its lease.
pub async fn can_retry_handoff(workspace: PathBuf, handoff: PlanHandoff) -> bool {
    tokio::task::spawn_blocking(move || {
        let service = LocalPlanImplementationService { workspace };
        let target = LocalPlanImplementationService::load_reservation(
            &service.session_directory()?,
            &handoff,
        )?;
        service.build_target_available(&target)
    })
    .await
    .is_ok_and(|result| result.unwrap_or(false))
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
