//! Atomic cross-session implementation storage and private fix runtime.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context as _;
use zevria_core::SessionEngine;
use zevria_foundation::{
    FileMutationScope, ModelRole, SessionMode, SessionPolicies, TurnId, TurnPolicy,
};
use zevria_instructions::{SkillCatalog, prompts::IMPLEMENTATION_FIX_INSTRUCTIONS};
use zevria_provider::{ProviderRouterFactory, ResolvedModelProfile};
use zevria_session_api::{
    ImplementationFixOutcome, ImplementationFixRequest, LoadedImplementation, PlanEvent,
    PlanImplementationService, SessionEvent, SessionEventSender, SessionUpdate, TurnContext,
    TurnEvent, WebSearchExecutor, session_event_channel,
};
use zevria_transcript::transcript::{TranscriptWriter, implementation_session_dir, sessions_dir};
use zevria_workflow::{
    CodeDriftReport, ImplementationFixStatus, ImplementationStatus, PlanImplementationRecord,
    WorkspaceCodeState, WorkspaceSnapshot,
};

use crate::{
    config::CommandConfig, runtime::tools::build_implementation_fix_tools,
    session_lease::RootSessionLease,
};

#[cfg(test)]
mod tests;
mod workspace;

pub(crate) struct LocalPlanImplementationService {
    pub(crate) workspace: PathBuf,
    pub(crate) profiles: Vec<ResolvedModelProfile>,
    pub(crate) preamble: String,
    pub(crate) command: CommandConfig,
    pub(crate) web_search: Option<Arc<dyn WebSearchExecutor>>,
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

impl LocalPlanImplementationService {
    fn update(&self, mut record: PlanImplementationRecord, approval: bool) -> anyhow::Result<()> {
        let dir = implementation_session_dir(
            &self.workspace,
            validated_component(&record.plan_session_id)?,
        );
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.json", record.implementation_id));
        // A permanent, separate locking inode serializes updates across runtime
        // instances even while the data file is being atomically replaced.
        let _lock = zevria_foundation::open_lock_file(&path.with_extension("lock"), true)?;
        _lock.lock()?;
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
                let new_fixes = record
                    .fixes
                    .into_iter()
                    .filter(|fix| !saved.fixes.iter().any(|old| old.fix_id == fix.fix_id))
                    .collect::<Vec<_>>();
                if !new_reviews.is_empty() || !new_fixes.is_empty() {
                    anyhow::ensure!(
                        new_reviews.is_empty()
                            || (saved.status == record.status && saved.result == record.result),
                        "Build changed while the review was being saved; re-review the implementation"
                    );
                    record = saved;
                    record.reviews.extend(new_reviews);
                    record.fixes.extend(new_fixes);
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
                }
            }
        }
        zevria_foundation::atomic_file::replace(&path, &serde_json::to_vec_pretty(&record)?)
    }

    async fn execute_fix(
        &self,
        request: ImplementationFixRequest,
        events: SessionEventSender,
        turn: TurnContext,
    ) -> anyhow::Result<ImplementationFixOutcome> {
        let (snapshot, before) = self.capture_workspace_snapshot(
            &request
                .reviewed_code_state
                .files
                .iter()
                .map(|f| f.path.clone())
                .collect::<Vec<_>>(),
            None,
        )?;
        let preflight_stop = if turn.is_cancelled() {
            Some((
                ImplementationFixStatus::Cancelled,
                "Fix cancelled before startup.".into(),
            ))
        } else {
            workspace::compare(&request.reviewed_code_state, &before).map(|drift| {
                (
                    ImplementationFixStatus::StaleNeedsReReview,
                    drift.to_string(),
                )
            })
        };
        if let Some((status, summary)) = preflight_stop {
            return Ok(ImplementationFixOutcome {
                status,
                summary,
                addressed_finding_ids: vec![],
                stale_finding_ids: vec![],
                changed_files: vec![],
                commands_run: vec![],
                post_fix_workspace: snapshot,
                fix_transcript_path: None,
            });
        }
        let profile = self
            .profiles
            .iter()
            .find(|profile| profile.profile == request.build_model.profile)
            .with_context(|| {
                format!(
                    "Build profile {} is unavailable for the isolated fix",
                    request.build_model.profile
                )
            })?;
        let id = request.fix_id.to_string();
        let provider = ProviderRouterFactory::new(
            ModelRole::Build,
            profile.clone(),
            request.build_model.reasoning_level,
            request.build_model.service_tier,
            &self.preamble,
        )
        .create(&id)?;
        let tools =
            build_implementation_fix_tools(&self.workspace, self.command, self.web_search.clone())?;
        let policy = TurnPolicy::new(
            IMPLEMENTATION_FIX_INSTRUCTIONS,
            None,
            ModelRole::Build,
            false,
        )
        .with_scope("implementation-fix")
        .with_file_mutation_scope(FileMutationScope::ProcessFilesystem);
        let policies = SessionPolicies::new(
            policy,
            TurnPolicy::new("", Some(Vec::new()), ModelRole::Build, false),
        );
        let dir = implementation_session_dir(
            &self.workspace,
            validated_component(&request.plan_session_id)?,
        )
        .join("fixes");
        let writer = TranscriptWriter::allocate_with_id(&dir, &id)?;
        let path = writer.path().to_owned();
        let mut engine = SessionEngine::builder(
            provider,
            tools,
            policies,
            writer,
            Arc::new(SkillCatalog::default()),
        )?
        .build()?;
        let child_turn = TurnContext::new(
            TurnId::new(1),
            SessionMode::Build,
            turn.cancellation().child_token(),
        );
        let (tx, mut rx) = session_event_channel(32);
        let fix_id = request.fix_id;
        let turn_id = turn.id;
        let relay = async {
            let mut error = None;
            while let Some(update) = rx.recv().await {
                let SessionUpdate::Lifecycle(SessionEvent::Turn(event)) = update else {
                    continue;
                };
                let detail = match event {
                    TurnEvent::ModelCallStarted { call, .. } => format!("Build round {call}"),
                    TurnEvent::ToolResults { metadata, .. } => metadata
                        .iter()
                        .map(|result| format!("{}: {:?}", result.tool_name, result.outcome))
                        .collect::<Vec<_>>()
                        .join(", "),
                    TurnEvent::Failed { error: failure, .. } => {
                        error = Some(failure.clone());
                        failure
                    }
                    _ => continue,
                };
                let _ = events
                    .send(SessionEvent::Plan(PlanEvent::ImplementationFixProgress {
                        turn_id,
                        fix_id,
                        detail,
                    }))
                    .await;
            }
            error
        };
        let execute = async {
            let result = engine
                .execute_isolated_implementation_fix(&request, &tx, &child_turn)
                .await;
            drop(tx);
            result
        };
        let (submission, terminal_error) = tokio::join!(execute, relay);
        let (observed_edits, commands_run) = engine.implementation_evidence();
        let mut files_to_fingerprint = observed_edits.clone();
        files_to_fingerprint.extend(before.files.iter().map(|file| file.path.clone()));
        let (post_fix_workspace, after) =
            self.capture_workspace_snapshot(&files_to_fingerprint, before.git_head.as_deref())?;
        let changed_files =
            workspace::changed_paths(&self.workspace, &observed_edits, &before, &after);
        let (status, summary, addressed_finding_ids, stale_finding_ids) = match submission {
            Ok(Some(submission)) => (
                submission.status.into(),
                submission.summary,
                submission.addressed_finding_ids,
                submission.stale_finding_ids,
            ),
            _ if turn.is_cancelled() => (
                ImplementationFixStatus::Cancelled,
                "Fix cancelled.".into(),
                vec![],
                vec![],
            ),
            result => (
                ImplementationFixStatus::Failed,
                terminal_error
                    .or_else(|| result.err().map(|error| format!("{error:#}")))
                    .unwrap_or_else(|| "Fix ended without an accepted result.".into()),
                vec![],
                vec![],
            ),
        };
        Ok(ImplementationFixOutcome {
            status,
            summary,
            addressed_finding_ids,
            stale_finding_ids,
            changed_files,
            commands_run,
            post_fix_workspace,
            fix_transcript_path: path.is_file().then_some(path),
        })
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

    fn run_fix<'a>(
        &'a self,
        request: ImplementationFixRequest,
        events: SessionEventSender,
        turn: TurnContext,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = anyhow::Result<ImplementationFixOutcome>> + Send + 'a>,
    > {
        Box::pin(self.execute_fix(request, events, turn))
    }
}
