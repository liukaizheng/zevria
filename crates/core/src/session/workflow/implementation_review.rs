//! Review the completed Build in the original Plan conversation without changing its policy.
use rig_core::message::Message;
use zevria_foundation::{RequestBehavior, RequestMetadata, SessionMode};
use zevria_instructions::RequestDirective;
use zevria_session_api::{
    LoadedImplementation, ModelProvider, PlanEvent, PlanImplementationService, ProgressReporter,
    SessionEvent, SessionEventSender, TurnContext,
};
use zevria_transcript::{SessionReplayError, TranscriptItem};
use zevria_workflow::{
    ImplementationReviewRecord, ImplementationReviewScope, ImplementationStatus, PlanRecord,
    PlanReviewId, ValidatedImplementationReview, WorkspaceCodeState, evidence_excerpt,
    matches_implementation_target,
};

use super::{
    implementation::{implementation_status_label, unix_ms},
    plan::PlanSubmissionGate,
};
use crate::session::{
    SessionEngine,
    kernel::records::{RecordChange, TurnAnchor},
    turn::{
        execution::{AcceptedKind, AcceptedTurn, Failure, Rejection, TurnCompletion},
        model_loop::{FinalResponsePersistence, has_hosted_search},
    },
};

#[derive(Debug, Clone)]
pub(in crate::session) struct ImplementationReviewGate {
    pub(in crate::session) scope: ImplementationReviewScope,
    pub(in crate::session) submission: Option<ValidatedImplementationReview>,
    pub(in crate::session) corrected: bool,
}

fn select_candidate(
    candidates: &[LoadedImplementation],
    target: Option<&str>,
) -> Result<usize, String> {
    let list = || {
        candidates
            .iter()
            .map(|entry| {
                let record = &entry.record;
                format!(
                    "- {} · {} · {} · Build {} · {}",
                    record.implementation_id.short_id(),
                    record.plan_version,
                    record.plan_title,
                    record.build_session_id.as_deref().unwrap_or("not started"),
                    implementation_status_label(entry)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    if candidates.is_empty() {
        return Err(
            "No implementation approved in this Plan history. Run /implement first.".into(),
        );
    }
    let completed = |entry: &LoadedImplementation| {
        matches!(entry.record.status, ImplementationStatus::Completed { .. })
    };
    let explicit_hint = || {
        format!(
            "Run /review-implementation from the linked Build session. The optional target must match its implementation ID, Build session ID, or exact plan version.\n{}",
            list()
        )
    };
    if let Some(target) = target {
        let matches = candidates
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                let record = &entry.record;
                matches_implementation_target(
                    record.implementation_id,
                    record.plan_version,
                    record.build_session_id.as_deref().unwrap_or_default(),
                    target,
                )
            })
            .collect::<Vec<_>>();
        return match matches.as_slice() {
            [(index, entry)] if completed(entry) => Ok(*index),
            [(_, entry)] => Err(format!(
                "The selected implementation is not completed ({}).\n{}",
                implementation_status_label(entry),
                list()
            )),
            [] => Err(format!(
                "No implementation matches {target:?}. {}",
                explicit_hint()
            )),
            _ => Err(format!(
                "Ambiguous implementation target {target:?}. {}",
                explicit_hint()
            )),
        };
    }
    let done = candidates
        .iter()
        .enumerate()
        .filter(|(_, entry)| completed(entry))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    match done.as_slice() {
        [] => Err(format!(
            "No completed implementation to review.\n{}",
            list()
        )),
        [index]
            if candidates[index + 1..].iter().any(|entry| {
                matches!(
                    entry.record.status,
                    ImplementationStatus::Approved { .. } | ImplementationStatus::Started { .. }
                )
            }) =>
        {
            Err(format!(
                "A newer implementation is not finished. Wait or explicitly select the completed implementation. {}",
                explicit_hint()
            ))
        }
        [index] => Ok(*index),
        _ => Err(format!(
            "Multiple completed implementations; no target was selected. {}",
            explicit_hint()
        )),
    }
}

impl<P: ModelProvider> SessionEngine<P> {
    pub(in crate::session) fn ensure_review_declarations_unchanged(&self) -> anyhow::Result<()> {
        let policy = self.policies.policy(SessionMode::Plan);
        let plan = self.request_plan_for(
            crate::session::kernel::request_plan::HistoryView::Committed,
            policy,
        );
        anyhow::ensure!(
            !matches!(&plan.tool_update, Some(TranscriptItem::ToolDeclarations(record))
            if record.placement == zevria_transcript::ToolDeclarationPlacement::Additional),
            "the Plan tool catalog changed; run an ordinary Plan turn to refresh it before reviewing"
        );
        Ok(())
    }

    async fn accept_implementation_review(
        &mut self,
        target: Option<&str>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<
        (
            AcceptedTurn,
            LoadedImplementation,
            ImplementationReviewScope,
            WorkspaceCodeState,
            std::sync::Arc<dyn PlanImplementationService>,
        ),
        Rejection,
    > {
        let service = self.admit_implementation_workflow(events, turn).await?;
        let mut candidates = self.implementation_candidates(service.as_ref())?;
        let index = select_candidate(&candidates, target)?;
        let candidate = candidates.remove(index);
        let record = &candidate.record;
        let result = record
            .result
            .as_ref()
            .filter(|result| {
                Some(result.build_session_id.as_str()) == record.build_session_id.as_deref()
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "completed implementation is missing verified Build result evidence"
                )
            })?;
        let ledger = &self.conversation.replay()?.plan_ledger;
        let artifact = &ledger.artifacts[&record.plan_version];
        let head = record
            .baseline
            .as_ref()
            .and_then(|snapshot| snapshot.git_head.as_deref());
        let mut seen = std::collections::HashSet::new();
        let fixes = record
            .fixes
            .iter()
            .chain(&ledger.fixes)
            .filter(|fix| {
                fix.implementation_id == record.implementation_id && seen.insert(fix.fix_id)
            })
            .collect::<Vec<_>>();
        let files = result
            .changed_files
            .iter()
            .chain(fixes.iter().flat_map(|fix| &fix.changed_files))
            .cloned()
            .collect::<Vec<_>>();
        let (workspace, start_state) = service.capture_workspace_snapshot(&files, head)?;
        let commands = result
            .commands_run
            .iter()
            .rev()
            .take(12)
            .rev()
            .collect::<Vec<_>>();
        let fix_evidence = fixes.iter().rev().take(8).rev().map(|fix| {
            serde_json::json!({"status": fix.status, "summary": evidence_excerpt(&fix.summary), "addressed": fix.addressed_finding_ids,
                "changed_files": fix.changed_files, "commands": fix.commands_run.iter().rev().take(4).collect::<Vec<_>>()})
        }).collect::<Vec<_>>();
        let scope = ImplementationReviewScope {
            review_id: PlanReviewId::new(),
            implementation_id: record.implementation_id,
            plan_version: artifact.version,
        };
        let request = RequestMetadata::new(RequestBehavior::ReviewImplementation);
        let prompt = Message::user(format!(
            "Review implementation {} (Build {}) against approved Plan version {}.\n\n\
            Start-of-Build git HEAD: {}\nCurrent workspace: {}\nBuild summary: {}\nObserved changed paths: {}\nRecent command evidence: {}\nRecent fix results: {}\n\n\
            Approved plan (verbatim):\n{}",
            record.implementation_id,
            result.build_session_id,
            artifact.version,
            head.unwrap_or("unavailable"),
            evidence_excerpt(&serde_json::to_string(&workspace).map_err(anyhow::Error::from)?),
            result.final_summary,
            evidence_excerpt(&serde_json::to_string(&files).map_err(anyhow::Error::from)?),
            serde_json::to_string(&commands).map_err(anyhow::Error::from)?,
            serde_json::to_string(&fix_evidence).map_err(anyhow::Error::from)?,
            artifact.markdown
        ));
        let mut records = vec![
            TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewStarted {
                review_id: scope.review_id,
                implementation_id: scope.implementation_id,
                plan_version: scope.plan_version,
                build_session_id: result.build_session_id.clone(),
                request: request.clone(),
                prompt,
            })),
            TranscriptItem::RequestDirective(Box::new(RequestDirective::boundary(request.clone()))),
        ];
        self.ensure_review_declarations_unchanged()
            .map_err(|error| Rejection::Rejected(error.to_string()))?;
        let policy = self.policies.policy(SessionMode::Plan);
        records.extend(self.instruction_updates_from_state(
            self.directive_state()?,
            policy,
            self.active_skills()?,
        )?);
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        if let Err(error) = self.commit(RecordChange::anchored(
            TurnAnchor::Append,
            records,
            SessionMode::Plan,
        )) {
            return Err(self
                .acceptance_failed("implementation review", error, events)
                .await);
        }
        let _ = events
            .send(SessionEvent::Plan(PlanEvent::ImplementationReviewStarted {
                turn_id: turn.id,
                review_id: scope.review_id,
                implementation_id: scope.implementation_id,
                plan_version: scope.plan_version,
                build_session_id: result.build_session_id.clone(),
            }))
            .await;
        let mut accepted = AcceptedTurn::new(AcceptedKind::ImplementationReview);
        accepted.request = Some(request);
        Ok((accepted, candidate, scope, start_state, service))
    }

    pub(in crate::session) async fn review_implementation(
        &mut self,
        target: Option<String>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        let (accepted, candidate, scope, start_state, service) = match self
            .accept_implementation_review(target.as_deref(), events, turn)
            .await
        {
            Ok(accepted) => accepted,
            Err(rejection) => return self.finish_rejected(turn, events, rejection).await,
        };
        let outcome = self
            .run_implementation_review(
                &accepted,
                scope,
                candidate,
                start_state,
                target.is_some(),
                service.as_ref(),
                events,
                turn,
            )
            .await;
        self.finish_accepted(&accepted, turn, events, outcome).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_implementation_review(
        &mut self,
        accepted: &AcceptedTurn,
        scope: ImplementationReviewScope,
        candidate: LoadedImplementation,
        start_state: WorkspaceCodeState,
        explicit_target: bool,
        service: &dyn PlanImplementationService,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<TurnCompletion, Failure> {
        let policy = self.policies.policy(SessionMode::Plan).clone();
        let progress = ProgressReporter::for_turn(
            events.clone(),
            turn.clone(),
            policy.model_role,
            self.context_policy(policy.model_role),
        );
        let mut gate = PlanSubmissionGate::inert(None);
        gate.review = Some(ImplementationReviewGate {
            scope: scope.clone(),
            submission: None,
            corrected: false,
        });
        let mut output = self
            .run_model_tool_loop(
                accepted,
                &policy,
                progress.clone(),
                gate,
                FinalResponsePersistence::Deferred,
            )
            .await
            .map_err(|failure| failure.during_work(turn))?;
        if turn.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        let submission = output
            .submission_gate
            .review
            .take()
            .and_then(|gate| gate.submission)
            .ok_or_else(|| anyhow::anyhow!("implementation review did not submit a report"))?
            .into_submission();
        let mut record = candidate.record;
        let mut files = start_state
            .files
            .iter()
            .map(|file| file.path.clone())
            .collect::<Vec<_>>();
        files.extend(
            submission
                .inspected_files
                .iter()
                .chain(
                    submission
                        .findings
                        .iter()
                        .flat_map(|finding| &finding.files),
                )
                .cloned(),
        );
        let (_, reviewed_code_state) = service.capture_workspace_snapshot(&files, None)?;
        // A review must not silently bless a moving Build result or different bytes
        // than those available when it began inspecting known paths.
        let state_changed = reviewed_code_state.git_head != start_state.git_head
            || reviewed_code_state.status_digest != start_state.status_digest
            || start_state
                .files
                .iter()
                .any(|file| !reviewed_code_state.files.contains(file));
        let still_current = service
            .load_for_plan_session(&record.plan_session_id)?
            .into_iter()
            .any(|entry| {
                entry.record.implementation_id == record.implementation_id
                    && entry.record.status == record.status
                    && entry.record.result == record.result
                    && entry.record.fixes == record.fixes
                    && entry.record.pending_fixes == record.pending_fixes
            });
        if state_changed || !still_current {
            return Err(anyhow::anyhow!("The workspace or Build result changed during review. Run /review-implementation again from the linked Build session.").into());
        }
        let review = ImplementationReviewRecord {
            review_id: scope.review_id,
            implementation_id: scope.implementation_id,
            plan_version: scope.plan_version,
            plan_session_id: record.plan_session_id.clone(),
            build_session_id: record
                .build_session_id
                .clone()
                .expect("validated Build session"),
            verdict: submission.verdict,
            summary: submission.summary,
            findings: submission.findings,
            inspected_files: submission.inspected_files,
            validation_evidence: submission.validation_evidence,
            reviewed_code_state,
            explicit_target,
            completed_at_unix_ms: unix_ms(),
        };
        // The store rechecks the Build result under its update lock. A rejected
        // save must not install a completed review in the authoritative history.
        record.reviews.push(review.clone());
        service.save_implementation(record)?;

        // Commit the card before the summary, in the same order as the live events.
        let final_item = output.final_item.take().expect("deferred review response");
        let hosted_search = has_hosted_search(&final_item);
        let mut final_display =
            zevria_transcript::restored_attempt(&final_item, self.conversation.items().len() + 1);
        if let Some(attempt) = &mut final_display {
            attempt.id = output
                .attempt_id
                .get_or_insert_with(|| attempt.id.clone())
                .clone();
        }
        self.commit(RecordChange::anchored(
            TurnAnchor::Append,
            vec![
                TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewCompleted {
                    review: review.clone(),
                })),
                final_item,
            ],
            SessionMode::Plan,
        ))?;
        if let Some(usage) = output.usage.take() {
            if !hosted_search {
                self.report_provider_usage(&policy, usage.total_tokens)?;
            }
            progress.usage_updated(usage).await;
            self.publish_usage_projection(&policy, &progress).await?;
        }
        let _ = events
            .send(SessionEvent::Plan(
                PlanEvent::ImplementationReviewCompleted {
                    turn_id: turn.id,
                    review: Box::new(review),
                },
            ))
            .await;
        if let Some(attempt) = final_display {
            let _ = events
                .send(SessionEvent::Turn(
                    zevria_session_api::TurnEvent::ResponseAttemptUpdated {
                        turn_id: turn.id,
                        attempt: Box::new(attempt),
                    },
                ))
                .await;
        }
        self.finalize_turn(
            accepted,
            output,
            FinalResponsePersistence::Immediate,
            events,
            turn,
        )
        .await
    }
}
