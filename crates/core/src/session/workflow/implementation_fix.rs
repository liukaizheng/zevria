//! Authorize a fix in the Plan session; run the model only in a private Build engine.
use rig_core::message::Message;
use zevria_foundation::{RequestBehavior, RequestMetadata, SessionMode};
use zevria_instructions::RequestDirective;
use zevria_session_api::{
    ImplementationFixOutcome, ImplementationFixRequest, LoadedImplementation, ModelProvider,
    PlanEvent, PlanImplementationService, ProgressReporter, SessionEvent, SessionEventSender,
    TurnContext, TurnEvent,
};
use zevria_transcript::{SessionReplayError, TranscriptItem};
use zevria_workflow::{
    ImplementationFixRecord, ImplementationFixScope, ImplementationFixStatus,
    ImplementationFixSubmission, ImplementationReviewVerdict, ImplementationStatus, PlanFixId,
    PlanRecord, ValidatedImplementationFix, parse_fix_scope,
};

use super::{implementation::unix_ms, plan::PlanSubmissionGate};
use crate::session::{
    SessionEngine,
    kernel::records::{RecordChange, TurnAnchor},
    turn::{
        execution::{AcceptedKind, AcceptedTurn, Failure, Rejection, TurnCompletion},
        model_loop::FinalResponsePersistence,
    },
};

fn re_review_diagnostic(details: &str) -> String {
    const HINT: &str = "Run /review-implementation again before fixing.";
    match details.trim() {
        "" => HINT.into(),
        details => format!("{details} {HINT}"),
    }
}

#[derive(Debug, Clone)]
pub(in crate::session) struct ImplementationFixGate {
    pub(in crate::session) scope: ImplementationFixScope,
    pub(in crate::session) submission: Option<ValidatedImplementationFix>,
    pub(in crate::session) corrected: bool,
}

impl<P: ModelProvider> SessionEngine<P> {
    async fn accept_implementation_fix(
        &mut self,
        scope: Option<&str>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<
        (
            ImplementationFixRequest,
            LoadedImplementation,
            std::sync::Arc<dyn PlanImplementationService>,
        ),
        Rejection,
    > {
        let service = self.admit_implementation_workflow(events, turn).await?;
        let candidates = self.implementation_candidates(service.as_ref())?;
        let ledger = &self.conversation.replay()?.plan_ledger;
        let Some(review) = ledger.reviews.last() else {
            return Err(Rejection::Rejected(
                "No completed implementation review. Run /review-implementation first.".into(),
            ));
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
            return Err(Rejection::Rejected("The review does not match the approved Plan and Build session. Run /review-implementation again.".into()));
        }
        if ledger.fix_was_started(review.review_id)
            || candidate
                .record
                .fixes
                .iter()
                .any(|fix| fix.review_id == review.review_id)
        {
            return Err(Rejection::Rejected("A fix has already been attempted for this review. Run /review-implementation again before fixing.".into()));
        }
        if review.verdict == ImplementationReviewVerdict::Aligned {
            return Err(Rejection::Rejected(
                "The latest review is aligned with the plan; no findings need fixing.".into(),
            ));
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
                                && !entry
                                    .record
                                    .fixes
                                    .iter()
                                    .any(|fix| fix.review_id == other.review_id)
                        })
            })
        {
            return Err(Rejection::Rejected("Multiple implementations have unresolved reviews. Explicitly review the one you want to fix with /review-implementation <id> first.".into()));
        }
        if !matches!(candidate.record.status, ImplementationStatus::Completed { .. }) || candidates.iter().any(|entry|
            matches!(entry.record.status, ImplementationStatus::Completed { completed_at_unix_ms } if completed_at_unix_ms > review.completed_at_unix_ms)
            || matches!(entry.record.status, ImplementationStatus::Started { .. }) && entry.build_session_active) {
            return Err(Rejection::Rejected("The Build state changed after the review or an implementation is still running. Run /review-implementation again when Build is finished.".into()));
        }
        let (authorized_findings, authorized_scope) = parse_fix_scope(scope, &review.findings)?;
        if let Some(drift) = service.check_code_drift(&review.reviewed_code_state)? {
            return Err(Rejection::Rejected(re_review_diagnostic(
                &drift.to_string(),
            )));
        }
        let request = ImplementationFixRequest {
            fix_id: PlanFixId::new(),
            plan_session_id: candidate.record.plan_session_id.clone(),
            implementation_id: review.implementation_id,
            review_id: review.review_id,
            plan_artifact: ledger.artifacts[&review.plan_version].clone(),
            authorized_findings,
            authorized_scope,
            reviewed_code_state: review.reviewed_code_state.clone(),
            build_model: self
                .provider
                .model_selection(zevria_foundation::ModelRole::Build)
                .ok_or_else(|| {
                    anyhow::anyhow!("no Build model is available for the isolated fix")
                })?,
        };
        let candidate = candidate.clone();
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        let record = PlanRecord::ImplementationFixStarted {
            fix_id: request.fix_id,
            review_id: request.review_id,
            implementation_id: request.implementation_id,
            plan_version: request.plan_artifact.version,
            authorized_finding_ids: request
                .authorized_findings
                .iter()
                .map(|f| f.id.clone())
                .collect(),
            authorized_scope: request.authorized_scope.clone(),
        };
        if let Err(error) = self.commit(RecordChange::anchored(
            TurnAnchor::Append,
            vec![TranscriptItem::Plan(Box::new(record))],
            SessionMode::Plan,
        )) {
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
                authorized_scope: request.authorized_scope.clone(),
            }))
            .await;
        Ok((request, candidate, service))
    }

    pub(in crate::session) async fn fix_implementation(
        &mut self,
        scope: Option<String>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        let (request, candidate, service) = match self
            .accept_implementation_fix(scope.as_deref(), events, turn)
            .await
        {
            Ok(accepted) => accepted,
            Err(rejection) => return self.finish_rejected(turn, events, rejection).await,
        };
        let accepted = AcceptedTurn::new(AcceptedKind::ImplementationFix);
        let outcome = self
            .run_parent_fix(request, candidate, service.as_ref(), events, turn)
            .await;
        self.finish_accepted(&accepted, turn, events, outcome).await
    }

    async fn run_parent_fix(
        &mut self,
        request: ImplementationFixRequest,
        candidate: LoadedImplementation,
        service: &dyn PlanImplementationService,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<TurnCompletion, Failure> {
        let outcome = match service
            .run_fix(request.clone(), events.clone(), turn.clone())
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => ImplementationFixOutcome {
                status: if turn.is_cancelled() {
                    ImplementationFixStatus::Cancelled
                } else {
                    ImplementationFixStatus::Failed
                },
                summary: format!("Could not execute isolated fix: {error:#}"),
                addressed_finding_ids: vec![],
                stale_finding_ids: vec![],
                changed_files: vec![],
                commands_run: vec![],
                fix_transcript_path: None,
                post_fix_workspace: service
                    .capture_workspace_snapshot(&[], None)
                    .map(|(snapshot, _)| snapshot)
                    .unwrap_or_default(),
            },
        };
        let mut record = candidate.record;
        let fix = ImplementationFixRecord {
            fix_id: request.fix_id,
            review_id: request.review_id,
            implementation_id: request.implementation_id,
            plan_session_id: request.plan_session_id,
            plan_version: request.plan_artifact.version,
            authorized_finding_ids: request
                .authorized_findings
                .into_iter()
                .map(|f| f.id)
                .collect(),
            authorized_scope: request.authorized_scope,
            status: outcome.status,
            summary: outcome.summary,
            addressed_finding_ids: outcome.addressed_finding_ids,
            stale_finding_ids: outcome.stale_finding_ids,
            changed_files: outcome.changed_files,
            commands_run: outcome.commands_run,
            post_fix_workspace: outcome.post_fix_workspace,
            fix_transcript_path: outcome.fix_transcript_path,
            completed_at_unix_ms: unix_ms(),
        };
        self.commit(TranscriptItem::Plan(Box::new(
            PlanRecord::ImplementationFixCompleted { fix: fix.clone() },
        )))?;
        record.fixes.push(fix.clone());
        let saved = service.save_implementation(record);
        let status = fix.status;
        let summary = fix.summary.clone();
        let _ = events
            .send(SessionEvent::Plan(PlanEvent::ImplementationFixCompleted {
                turn_id: turn.id,
                fix: Box::new(fix),
            }))
            .await;
        saved?;
        match status {
            ImplementationFixStatus::Applied => {
                // The typed result card is the durable display. No extra assistant
                // or user message is injected into the parent model conversation.
                let _ = events
                    .send(SessionEvent::Turn(TurnEvent::Recovered {
                        turn_id: turn.id,
                    }))
                    .await;
                Ok(TurnCompletion)
            }
            ImplementationFixStatus::Cancelled => Err(Failure::Cancelled),
            ImplementationFixStatus::StaleNeedsReReview => {
                Err(anyhow::Error::msg(re_review_diagnostic(&summary)).into())
            }
            ImplementationFixStatus::Failed | ImplementationFixStatus::Blocked => {
                Err(anyhow::anyhow!("{summary}").into())
            }
        }
    }

    /// Host-only entry point on the newly composed private Build engine. It
    /// cannot be activated by model calls, user prompt text, or root turn commands.
    pub async fn execute_isolated_implementation_fix(
        &mut self,
        request: &ImplementationFixRequest,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> anyhow::Result<Option<ImplementationFixSubmission>> {
        self.ensure_replay_valid()?;
        anyhow::ensure!(
            self.capabilities.implementation_service.is_none()
                && self.side_chat.is_none()
                && self
                    .conversation
                    .items()
                    .iter()
                    .all(zevria_transcript::transcript::is_leading_metadata)
                && self
                    .policies
                    .policy(SessionMode::Build)
                    .allows_tool(zevria_foundation::SUBMIT_FIX_RESULT_TOOL_NAME),
            "fix execution requires an empty, isolated Build engine with the private submission tool"
        );
        if turn.is_cancelled() {
            return Ok(None);
        }
        let policy = self.policies.policy(SessionMode::Build).clone();
        let metadata = RequestMetadata::new(RequestBehavior::FixImplementation);
        let message = Message::user(format!(
            "Fix the authorized implementation findings.\n\nPlan version: {}\n\nApproved plan (verbatim):\n{}\n\nAuthorized scope: {}\nAuthorized findings:\n{}",
            request.plan_artifact.version,
            request.plan_artifact.markdown,
            if request.authorized_scope.is_empty() {
                "Repair only the listed findings"
            } else {
                &request.authorized_scope
            },
            serde_json::to_string_pretty(&request.authorized_findings)?
        ));
        let mut records = vec![
            TranscriptItem::RequestPrompt {
                message,
                request: metadata.clone(),
                references: None,
            },
            TranscriptItem::RequestDirective(Box::new(
                RequestDirective::boundary_with_file_mutation_scope(
                    metadata.clone(),
                    policy.file_mutation_scope,
                ),
            )),
        ];
        records.extend(self.instruction_updates_from_state(
            self.directive_state()?,
            &policy,
            self.active_skills()?,
        )?);
        self.commit(RecordChange::anchored(
            TurnAnchor::Append,
            records,
            SessionMode::Build,
        ))?;
        let mut accepted = AcceptedTurn::new(AcceptedKind::IsolatedImplementationFix);
        accepted.request = Some(metadata);
        let progress = ProgressReporter::for_turn(
            events.clone(),
            turn.clone(),
            policy.model_role,
            self.context_policy(policy.model_role),
        );
        let mut gate = PlanSubmissionGate::inert(None);
        gate.fix = Some(ImplementationFixGate {
            scope: ImplementationFixScope {
                fix_id: request.fix_id,
                review_id: request.review_id,
                authorized_finding_ids: request
                    .authorized_findings
                    .iter()
                    .map(|f| f.id.clone())
                    .collect(),
            },
            submission: None,
            corrected: false,
        });
        match self
            .run_model_tool_loop(
                &accepted,
                &policy,
                progress,
                gate,
                FinalResponsePersistence::Immediate,
            )
            .await
        {
            Ok(mut output) => {
                let submission = output
                    .submission_gate
                    .fix
                    .take()
                    .and_then(|gate| gate.submission)
                    .map(ValidatedImplementationFix::into_submission);
                let result = self
                    .finalize_turn(
                        &accepted,
                        output,
                        FinalResponsePersistence::Immediate,
                        events,
                        turn,
                    )
                    .await;
                if let Err(failure) = result {
                    self.finish_accepted(&accepted, turn, events, Err(failure))
                        .await?;
                    return Ok(None);
                }
                Ok(submission)
            }
            Err(failure) => {
                self.finish_accepted(&accepted, turn, events, Err(failure.during_work(turn)))
                    .await?;
                Ok(None)
            }
        }
    }
}
