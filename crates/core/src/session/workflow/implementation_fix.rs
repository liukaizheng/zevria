//! Authorize in Plan; claim and execute the restricted turn in the original Build.
use rig_core::message::Message;
use zevria_foundation::{
    RequestBehavior, RequestMetadata, SUBMIT_FIX_RESULT_TOOL_NAME, SessionMode,
};
use zevria_instructions::RequestDirective;
use zevria_session_api::{
    ImplementationFixRequest, ModelProvider, PlanEvent, PlanImplementationService,
    ProgressReporter, SessionEvent, SessionEventSender, TurnContext, TurnEvent,
};
use zevria_transcript::{SessionReplayError, TranscriptItem};
use zevria_workflow::{
    ImplementationFixRecord, ImplementationFixScope, ImplementationFixStatus,
    ImplementationReviewVerdict, ImplementationStatus, PendingImplementationFix, PlanFixId,
    PlanRecord, ValidatedImplementationFix,
};

use super::{
    implementation::{transcript_evidence, unix_ms},
    plan::PlanSubmissionGate,
};
use crate::session::{
    SessionEngine,
    kernel::{
        records::{RecordChange, TurnAnchor},
        request_plan::{HistoryView, fix_tool_update},
    },
    turn::{
        execution::{AcceptedKind, AcceptedTurn, Failure, Rejection},
        model_loop::{FinalResponsePersistence, has_hosted_search},
    },
};

fn re_review_diagnostic(details: &str) -> String {
    format!(
        "{details} Run /review-implementation again from the linked Build session before fixing."
    )
}

#[derive(Debug, Clone)]
pub(in crate::session) struct ImplementationFixGate {
    pub(in crate::session) scope: ImplementationFixScope,
    pub(in crate::session) submission: Option<ValidatedImplementationFix>,
    pub(in crate::session) corrected: bool,
}

impl<P: ModelProvider> SessionEngine<P> {
    async fn authorize_implementation_fix(
        &mut self,
        scope: Option<&str>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<ImplementationFixRequest, Rejection> {
        let service = self.admit_implementation_workflow(events, turn).await?;
        let candidates = self.implementation_candidates(service.as_ref())?;
        let ledger = &self.conversation.replay()?.plan_ledger;
        let Some(review) = ledger.reviews.last() else {
            return Err(re_review_diagnostic("No completed implementation review.").into());
        };
        let candidate = candidates
            .iter()
            .find(|entry| entry.record.implementation_id == review.implementation_id)
            .ok_or_else(|| {
                anyhow::anyhow!("the reviewed implementation is no longer in this Plan history")
            })?;
        if review.plan_session_id != candidate.record.plan_session_id
            || candidate.record.build_session_id.as_deref() != Some(&review.build_session_id)
            || candidate.record.plan_version != review.plan_version
        {
            return Err(re_review_diagnostic(
                "The review does not match the approved Plan and Build session.",
            )
            .into());
        }
        if ledger.fix_was_started(review.review_id)
            || candidate.record.has_fix_for_review(review.review_id)
        {
            return Err(
                re_review_diagnostic("A fix has already been attempted for this review.").into(),
            );
        }
        if candidate.record.reviews.last() != Some(review) {
            return Err(re_review_diagnostic("This authorization no longer refers to the latest completed review of this implementation.").into());
        }
        if review.verdict == ImplementationReviewVerdict::Aligned {
            return Err(
                "The latest review is aligned with the plan; no findings need fixing."
                    .to_owned()
                    .into(),
            );
        }
        if !review.explicit_target
            && candidates.iter().any(|entry| {
                entry.record.implementation_id != review.implementation_id
                    && ledger
                        .reviews
                        .iter()
                        .rev()
                        .find(|other| other.implementation_id == entry.record.implementation_id)
                        .is_some_and(|other| {
                            other.verdict == ImplementationReviewVerdict::NeedsFixes
                                && !ledger.fix_was_started(other.review_id)
                                && !entry.record.has_fix_for_review(other.review_id)
                        })
            })
        {
            return Err("Multiple implementations have unresolved reviews. Run /review-implementation from the linked Build session you want to fix first.".to_owned().into());
        }
        if !matches!(candidate.record.status, ImplementationStatus::Completed { .. }) || candidates.iter().any(|entry|
            matches!(entry.record.status, ImplementationStatus::Completed { completed_at_unix_ms } if completed_at_unix_ms > review.completed_at_unix_ms)
            || matches!(entry.record.status, ImplementationStatus::Started { .. }) && entry.build_session_active) {
            return Err(re_review_diagnostic("The Build state changed after the review or an implementation is still running.").into());
        }
        let (authorized_findings, authorized_scope) =
            zevria_workflow::parse_fix_scope(scope, &review.findings)?;
        let drift = service.check_code_drift(&review.reviewed_code_state);
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        if let Some(drift) = drift? {
            return Err(re_review_diagnostic(&drift.to_string()).into());
        }
        let build_transcript_path = service.session_transcript_path(&review.build_session_id)?.ok_or_else(|| {
            Rejection::Rejected(format!("The original Build session ({}) could not be found; no replacement session was created.", review.build_session_id))
        })?;
        Ok(ImplementationFixRequest {
            fix_id: PlanFixId::new(),
            plan_session_id: review.plan_session_id.clone(),
            build_session_id: review.build_session_id.clone(),
            build_transcript_path,
            implementation_id: review.implementation_id,
            review_id: review.review_id,
            plan_artifact: ledger.artifacts[&review.plan_version].clone(),
            authorized_findings,
            authorized_scope,
            reviewed_code_state: review.reviewed_code_state.clone(),
        })
    }

    pub(in crate::session) async fn fix_implementation(
        &mut self,
        scope: Option<String>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        let request = match self
            .authorize_implementation_fix(scope.as_deref(), events, turn)
            .await
        {
            Ok(request) if !turn.is_cancelled() => request,
            Ok(_) => {
                return self
                    .finish_rejected(turn, events, Rejection::Cancelled)
                    .await;
            }
            Err(rejection) => return self.finish_rejected(turn, events, rejection).await,
        };
        let _ = events
            .send(SessionEvent::Plan(PlanEvent::ImplementationFixRequested {
                request: Box::new(request),
            }))
            .await;
        let _ = events
            .send(SessionEvent::Turn(TurnEvent::Recovered {
                turn_id: turn.id,
            }))
            .await;
        Ok(())
    }

    async fn accept_build_fix(
        &mut self,
        request: &ImplementationFixRequest,
        fix: &mut ImplementationFixRecord,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<
        (
            AcceptedTurn,
            std::sync::Arc<dyn PlanImplementationService>,
            zevria_workflow::WorkspaceCodeState,
        ),
        Rejection,
    > {
        self.admit_linked_build_workflow(events, turn).await?;
        let (service, handoff, candidate) = self.load_linked_build_implementation()?;
        if self.conversation.session_id() != request.build_session_id
            || handoff.implementation_id != request.implementation_id
            || handoff.source_session_id != request.plan_session_id
            || handoff.artifact != request.plan_artifact
        {
            return Err(
                "Fix authorization does not match this Build session and its approved plan."
                    .to_owned()
                    .into(),
            );
        }
        let record = &candidate.record;
        if record.has_fix_for_review(request.review_id) || record.has_fix_id(request.fix_id) {
            return Err(
                re_review_diagnostic("A fix has already been attempted for this review.").into(),
            );
        }
        // Review order is the store's append order, not timestamps. The claim
        // checks it again under lock in case a review is saved after this read.
        let Some(review) = record
            .reviews
            .last()
            .filter(|review| review.review_id == request.review_id)
        else {
            return Err(re_review_diagnostic("This authorization no longer refers to the latest completed review of this implementation.").into());
        };
        // Never trust a routed payload to expand the findings or substitute its own
        // drift baseline. The validated Plan transcript saved the original review.
        let matches_authorization = review.implementation_id == request.implementation_id
            && review.plan_version == request.plan_artifact.version
            && review.plan_session_id == request.plan_session_id
            && review.build_session_id == request.build_session_id
            && review.verdict == ImplementationReviewVerdict::NeedsFixes
            && matches!(record.status, ImplementationStatus::Completed { completed_at_unix_ms }
                    if completed_at_unix_ms <= review.completed_at_unix_ms)
            && record
                .result
                .as_ref()
                .is_some_and(|result| result.build_session_id == request.build_session_id)
            && review.reviewed_code_state == request.reviewed_code_state
            && !request.authorized_findings.is_empty()
            && request
                .authorized_findings
                .iter()
                .all(|finding| review.findings.contains(finding))
            && fix
                .authorized_finding_ids
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == fix.authorized_finding_ids.len();
        if !matches_authorization {
            return Err(re_review_diagnostic(
                "The review or completed Build result no longer matches this fix authorization.",
            )
            .into());
        }
        let policy = self.policies.policy(SessionMode::Build);
        if !policy.allows_tool(SUBMIT_FIX_RESULT_TOOL_NAME)
            || !self.tools.snapshot().contains(SUBMIT_FIX_RESULT_TOOL_NAME)
        {
            return Err(
                "The Build session cannot submit an implementation fix result."
                    .to_owned()
                    .into(),
            );
        }
        let (snapshot, before) = service
            .capture_workspace_snapshot(&fingerprint_paths(&request.reviewed_code_state), None)?;
        let drift = service.check_code_drift(&request.reviewed_code_state);
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        if let Some(drift) = drift? {
            return Err(re_review_diagnostic(&drift.to_string()).into());
        }
        let metadata = RequestMetadata::new(RequestBehavior::FixImplementation);
        let prompt = Message::user(format!(
            "Fix the authorized implementation findings.\n\nPlan version: {}\n\nApproved plan (verbatim):\n{}\n\nAuthorized scope: {}\nAuthorized findings:\n{}",
            request.plan_artifact.version,
            request.plan_artifact.markdown,
            if request.authorized_scope.is_empty() {
                "Repair only the listed findings"
            } else {
                &request.authorized_scope
            },
            serde_json::to_string_pretty(&request.authorized_findings)
                .map_err(anyhow::Error::from)?
        ));
        let mut records = vec![
            TranscriptItem::Plan(Box::new(PlanRecord::ImplementationFixStarted {
                fix_id: request.fix_id,
                review_id: request.review_id,
                implementation_id: request.implementation_id,
                plan_version: request.plan_artifact.version,
                build_session_id: request.build_session_id.clone(),
                authorized_finding_ids: fix.authorized_finding_ids.clone(),
                authorized_scope: request.authorized_scope.clone(),
                request: metadata.clone(),
                prompt,
            })),
            TranscriptItem::RequestDirective(Box::new(
                RequestDirective::boundary_with_file_mutation_scope(
                    metadata.clone(),
                    policy.file_mutation_scope,
                ),
            )),
        ];
        records.extend(self.instruction_updates_from_state(
            self.directive_state()?,
            policy,
            self.active_skills()?,
        )?);
        records.extend(fix_tool_update(
            self.tool_declaration_update(HistoryView::Committed, policy),
        ));
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        service.claim_fix(
            &request.plan_session_id,
            request.implementation_id,
            PendingImplementationFix {
                fix_id: request.fix_id,
                review_id: request.review_id,
                build_session_id: request.build_session_id.clone(),
                started_at_unix_ms: unix_ms(),
            },
        )?;
        fix.post_fix_workspace = snapshot;
        if let Err(error) = self.commit(RecordChange::anchored(
            TurnAnchor::Append,
            records,
            SessionMode::Build,
        )) {
            // A claim that reached durable storage cannot be re-used after an
            // ambiguous transcript write. Settle it without executing any tools.
            fix.summary = format!("Could not save the start of the fix: {error}");
            fix.completed_at_unix_ms = unix_ms();
            if let Err(store_error) = service.finish_fix(fix.clone()) {
                tracing::error!(%store_error, "could not settle the implementation fix claim");
            }
            return Err(self
                .acceptance_failed("implementation fix", error, events)
                .await);
        }
        let _ = events
            .send(SessionEvent::Plan(PlanEvent::ImplementationFixStarted {
                turn_id: turn.id,
                fix_id: request.fix_id,
                review_id: request.review_id,
                implementation_id: request.implementation_id,
                plan_version: request.plan_artifact.version,
                build_session_id: request.build_session_id.clone(),
                authorized_scope: request.authorized_scope.clone(),
            }))
            .await;
        let mut accepted = AcceptedTurn::new(AcceptedKind::ImplementationFix);
        accepted.request = Some(metadata);
        Ok((accepted, service, before))
    }

    pub(in crate::session) async fn execute_implementation_fix(
        &mut self,
        request: ImplementationFixRequest,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        let mut fix = ImplementationFixRecord {
            fix_id: request.fix_id,
            review_id: request.review_id,
            implementation_id: request.implementation_id,
            plan_session_id: request.plan_session_id.clone(),
            build_session_id: request.build_session_id.clone(),
            plan_version: request.plan_artifact.version,
            authorized_finding_ids: request
                .authorized_findings
                .iter()
                .map(|finding| finding.id.clone())
                .collect(),
            authorized_scope: request.authorized_scope.clone(),
            status: ImplementationFixStatus::Failed,
            summary: String::new(),
            addressed_finding_ids: vec![],
            stale_finding_ids: vec![],
            changed_files: vec![],
            commands_run: vec![],
            post_fix_workspace: Default::default(),
            completed_at_unix_ms: 0,
        };
        let fix_start_index = self.conversation.items().len();
        let (accepted, service, before) = match self
            .accept_build_fix(&request, &mut fix, events, turn)
            .await
        {
            Ok(accepted) => accepted,
            Err(rejection) => return self.finish_rejected(turn, events, rejection).await,
        };
        let policy = self.policies.policy(SessionMode::Build).clone();
        let progress = ProgressReporter::for_turn(
            events.clone(),
            turn.clone(),
            policy.model_role,
            self.context_policy(policy.model_role),
        );
        let mut gate = PlanSubmissionGate::inert(None);
        gate.fix = Some(ImplementationFixGate {
            scope: ImplementationFixScope {
                fix_id: fix.fix_id,
                review_id: fix.review_id,
                authorized_finding_ids: fix.authorized_finding_ids.clone(),
            },
            submission: None,
            corrected: false,
        });
        let mut outcome = self
            .run_model_tool_loop(
                &accepted,
                &policy,
                progress.clone(),
                gate,
                FinalResponsePersistence::Deferred,
            )
            .await
            .map_err(|failure| failure.during_work(turn));
        if outcome.is_ok() && turn.is_cancelled() {
            outcome = Err(Failure::Cancelled);
        }
        let (structured_edits, commands) =
            transcript_evidence(&self.conversation.items()[fix_start_index..]);
        let mut paths = fingerprint_paths(&before);
        paths.extend_from_slice(&structured_edits);
        fix.commands_run = commands;
        match service.capture_workspace_snapshot(&paths, before.git_head.as_deref()) {
            Ok((snapshot, after)) => {
                fix.post_fix_workspace = snapshot;
                fix.changed_files = service.changed_paths(&structured_edits, &before, &after);
            }
            Err(error) => {
                fix.changed_files = service.changed_paths(&structured_edits, &before, &before);
                if outcome.is_ok() {
                    outcome = Err(error
                        .context("cannot capture post-fix workspace evidence")
                        .into());
                }
            }
        }
        if let Ok(output) = &mut outcome {
            match output
                .submission_gate
                .fix
                .take()
                .and_then(|gate| gate.submission)
            {
                Some(valid) => {
                    let submission = valid.into_submission();
                    fix.status = submission.status.into();
                    fix.summary = submission.summary;
                    fix.addressed_finding_ids = submission.addressed_finding_ids;
                    fix.stale_finding_ids = submission.stale_finding_ids;
                }
                None => {
                    outcome = Err(anyhow::anyhow!("Fix ended without an accepted result.").into())
                }
            }
        }
        if let Err(failure) = &outcome {
            fix.summary = match failure {
                Failure::Cancelled => {
                    fix.status = ImplementationFixStatus::Cancelled;
                    "Fix cancelled.".into()
                }
                Failure::Failed { error, .. } => format!("Fix failed: {error:#}"),
                Failure::Fatal(error) => format!("Fix failed: {error}"),
            };
        }
        fix.completed_at_unix_ms = unix_ms();
        let completion = async {
            service.finish_fix(fix.clone())?;
            let terminal_status = fix.status;
            let re_review = (terminal_status == ImplementationFixStatus::StaleNeedsReReview)
                .then(|| re_review_diagnostic(&fix.summary));
            let blocked =
                (terminal_status == ImplementationFixStatus::Blocked).then(|| fix.summary.clone());
            let mut records = vec![TranscriptItem::Plan(Box::new(
                PlanRecord::ImplementationFixCompleted { fix: fix.clone() },
            ))];
            let mut display = None;
            let mut hosted_search = false;
            if let Ok(output) = &mut outcome
                && let Some(final_item) = output.final_item.take()
            {
                hosted_search = has_hosted_search(&final_item);
                display = zevria_transcript::restored_attempt(
                    &final_item,
                    self.conversation.items().len() + 1,
                );
                if let Some(attempt) = &mut display {
                    attempt.id = output
                        .attempt_id
                        .get_or_insert_with(|| attempt.id.clone())
                        .clone();
                }
                records.push(final_item);
            }
            self.commit(RecordChange::anchored(
                TurnAnchor::Append,
                records,
                SessionMode::Build,
            ))?;
            let _ = events
                .send(SessionEvent::Plan(PlanEvent::ImplementationFixCompleted {
                    turn_id: turn.id,
                    fix: Box::new(fix),
                }))
                .await;
            if let Some(attempt) = display {
                let _ = events
                    .send(SessionEvent::Turn(TurnEvent::ResponseAttemptUpdated {
                        turn_id: turn.id,
                        attempt: Box::new(attempt),
                    }))
                    .await;
            }
            let mut output = outcome?;
            if let Some(usage) = output.usage.take() {
                if !hosted_search {
                    self.report_provider_usage(&policy, usage.total_tokens)?;
                }
                progress.usage_updated(usage).await;
                self.publish_usage_projection(&policy, &progress).await?;
            }
            if let Some(error) = re_review.or(blocked) {
                return Err(anyhow::Error::msg(error).into());
            }
            self.finalize_turn(
                &accepted,
                output,
                FinalResponsePersistence::Immediate,
                events,
                turn,
            )
            .await
        }
        .await;
        self.finish_accepted(&accepted, turn, events, completion)
            .await
    }
}

fn fingerprint_paths(state: &zevria_workflow::WorkspaceCodeState) -> Vec<String> {
    state.files.iter().map(|file| file.path.clone()).collect()
}
