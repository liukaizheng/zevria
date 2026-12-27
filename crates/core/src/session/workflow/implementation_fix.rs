//! Route the latest completed review reply into an ordinary linked Build turn.
use zevria_foundation::SessionMode;
use zevria_foundation::message::Message;
use zevria_session_api::{
    ImplementationFixRequest, ModelProvider, PlanEvent, ProgressReporter, SessionEvent,
    SessionEventSender, TurnContext, TurnEvent,
};
use zevria_transcript::{SessionReplayError, TranscriptItem};
use zevria_workflow::{PlanFixId, PlanRecord, plan::prompt_message_text};

use super::plan::PlanSubmissionGate;
use crate::session::{
    SessionEngine,
    kernel::records::{RecordChange, TurnAnchor},
    turn::{
        execution::{AcceptedKind, AcceptedTurn, Failure, Rejection, TurnCompletion},
        model_loop::FinalResponsePersistence,
    },
};

impl<P: ModelProvider> SessionEngine<P> {
    async fn latest_review_fix_request(
        &mut self,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<ImplementationFixRequest, Rejection> {
        self.admit_implementation_plan(events, turn).await?;
        let review = self.conversation.replay()?.plan_ledger.latest_review.as_ref()
            .filter(|review| !review.reply.trim().is_empty())
            .ok_or_else(|| Rejection::Rejected("No completed implementation review. Run /review-implementation from the linked Build session first.".into()))?;
        let build_transcript_path = self
            .implementation_service()?
            .session_transcript_path(&review.build_session_id)?
            .ok_or_else(|| {
                Rejection::Rejected(format!(
                    "The linked Build session ({}) could not be found.",
                    review.build_session_id
                ))
            })?;
        Ok(ImplementationFixRequest {
            review_id: review.review_id,
            implementation_id: review.implementation_id,
            plan_session_id: review.plan_session_id.clone(),
            build_session_id: review.build_session_id.clone(),
            build_transcript_path,
            prompt: review.reply.clone(),
        })
    }

    pub(in crate::session) async fn request_implementation_fix(
        &mut self,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        let request = match self.latest_review_fix_request(events, turn).await {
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
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<PlanFixId, Rejection> {
        let handoff = self.admit_linked_build_workflow(events, turn).await?;
        if handoff.implementation_id != request.implementation_id
            || handoff.source_session_id != request.plan_session_id
            || self.conversation.session_id() != request.build_session_id
        {
            return Err("The review does not match this linked Build session."
                .to_owned()
                .into());
        }
        if request.prompt.trim().is_empty() {
            return Err("The review reply is empty.".to_owned().into());
        }
        if matches!(
            self.plan_state()?,
            zevria_workflow::PlanWorkflowState::Ready { .. }
        ) {
            return Err("Decide the Ready Plan before starting another Build turn."
                .to_owned()
                .into());
        }
        let fix_id = PlanFixId::new();
        let prompt = Message::user(request.prompt.clone());
        let prompt_text = prompt_message_text(&prompt);
        let mut records = vec![TranscriptItem::Plan(Box::new(
            PlanRecord::ImplementationFixStarted {
                fix_id,
                review_id: request.review_id,
                implementation_id: request.implementation_id,
                build_session_id: request.build_session_id.clone(),
                prompt,
            },
        ))];
        records.extend(self.standard_request_boundary(self.policies.policy(SessionMode::Build)));
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        if let Err(error) = self.commit(RecordChange::anchored(
            TurnAnchor::Append,
            records,
            SessionMode::Build,
        )) {
            return Err(self
                .acceptance_failed("implementation fix", error, events)
                .await);
        }
        let _ = events
            .send(SessionEvent::Plan(PlanEvent::ImplementationFixStarted {
                turn_id: turn.id,
                fix_id,
                review_id: request.review_id,
                implementation_id: request.implementation_id,
                build_session_id: request.build_session_id.clone(),
                prompt: prompt_text,
            }))
            .await;
        Ok(fix_id)
    }

    pub(in crate::session) async fn execute_implementation_fix(
        &mut self,
        request: ImplementationFixRequest,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        let fix_id = match self.accept_build_fix(&request, events, turn).await {
            Ok(id) => id,
            Err(rejection) => return self.finish_rejected(turn, events, rejection).await,
        };
        let accepted = AcceptedTurn::new(AcceptedKind::ImplementationFix);
        let outcome: Result<TurnCompletion, Failure> = async {
            let policy = self.policies.policy(SessionMode::Build).clone();
            let progress = ProgressReporter::for_turn(
                events.clone(),
                turn.clone(),
                policy.model_role,
                self.context_policy(policy.model_role),
            );
            let output = self
                .run_model_tool_loop(
                    &accepted,
                    &policy,
                    progress,
                    PlanSubmissionGate::inert(None),
                    FinalResponsePersistence::Immediate,
                )
                .await
                .map_err(|failure| failure.during_work(turn))?;
            if turn.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            let ImplementationFixRequest {
                review_id,
                implementation_id,
                ..
            } = request;
            self.commit(TranscriptItem::Plan(Box::new(
                PlanRecord::ImplementationFixCompleted {
                    fix_id,
                    review_id,
                    implementation_id,
                },
            )))?;
            let _ = events
                .send(SessionEvent::Plan(PlanEvent::ImplementationFixCompleted {
                    turn_id: turn.id,
                    fix_id,
                    review_id,
                    implementation_id,
                }))
                .await;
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
        self.finish_accepted(&accepted, turn, events, outcome).await
    }
}
