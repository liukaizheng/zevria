//! Review the linked Build in the original Plan conversation without changing its policy.
use rig_core::message::{AssistantContent, Message};
use zevria_foundation::{RequestBehavior, RequestMetadata, SessionMode};
use zevria_instructions::RequestDirective;
use zevria_session_api::{
    ModelProvider, PlanEvent, ProgressReporter, SessionEvent, SessionEventSender, TurnContext,
};
use zevria_transcript::{SessionReplayError, ToolDeclarationPlacement, TranscriptItem};
use zevria_workflow::{
    IMPLEMENTATION_REVIEW_PROMPT, ImplementationReviewRecord, PlanImplementationId, PlanRecord,
    PlanReviewId, plan::prompt_message_text,
};

use super::{implementation::unix_ms, plan::PlanSubmissionGate};
use crate::session::{
    SessionEngine,
    kernel::records::{RecordChange, TurnAnchor},
    turn::{
        execution::{AcceptedKind, AcceptedTurn, Failure, Rejection, TurnCompletion},
        model_loop::{FinalResponsePersistence, has_hosted_search},
    },
};

impl<P: ModelProvider> SessionEngine<P> {
    pub(in crate::session) fn ensure_review_declarations_unchanged(&self) -> anyhow::Result<()> {
        let plan = self.request_plan(self.policies.policy(SessionMode::Plan));
        anyhow::ensure!(
            !matches!(&plan.tool_update, Some(TranscriptItem::ToolDeclarations(record))
            if record.placement == ToolDeclarationPlacement::Additional),
            "the Plan tool catalog changed; run an ordinary Plan turn to refresh it before reviewing"
        );
        Ok(())
    }

    async fn accept_implementation_review(
        &mut self,
        implementation_id: PlanImplementationId,
        build_session_id: &str,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(AcceptedTurn, PlanReviewId), Rejection> {
        self.admit_implementation_plan(events, turn).await?;
        self.ensure_review_declarations_unchanged()
            .map_err(|error| Rejection::Rejected(error.to_string()))?;
        let review_id = PlanReviewId::new();
        let prompt = Message::user(IMPLEMENTATION_REVIEW_PROMPT);
        let prompt_text = prompt_message_text(&prompt);
        let request = RequestMetadata::new(RequestBehavior::ReviewImplementation);
        // Request boundaries follow their owning user message in ordered model input.
        let records = vec![
            TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewStarted {
                review_id,
                implementation_id,
                build_session_id: build_session_id.to_owned(),
                prompt,
            })),
            TranscriptItem::RequestDirective(Box::new(RequestDirective::boundary(request))),
        ];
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
                review_id,
                implementation_id,
                build_session_id: build_session_id.to_owned(),
                prompt: prompt_text,
            }))
            .await;
        Ok((
            AcceptedTurn::new(AcceptedKind::ImplementationReview),
            review_id,
        ))
    }

    pub(in crate::session) async fn review_implementation(
        &mut self,
        implementation_id: PlanImplementationId,
        build_session_id: String,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        let (accepted, review_id) = match self
            .accept_implementation_review(implementation_id, &build_session_id, events, turn)
            .await
        {
            Ok(accepted) => accepted,
            Err(rejection) => return self.finish_rejected(turn, events, rejection).await,
        };
        let outcome = self
            .run_implementation_review(
                &accepted,
                review_id,
                implementation_id,
                build_session_id,
                events,
                turn,
            )
            .await;
        self.finish_accepted(&accepted, turn, events, outcome).await
    }

    async fn run_implementation_review(
        &mut self,
        accepted: &AcceptedTurn,
        review_id: PlanReviewId,
        implementation_id: PlanImplementationId,
        build_session_id: String,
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
        let mut output = self
            .run_model_tool_loop(
                accepted,
                &policy,
                progress.clone(),
                PlanSubmissionGate::inert(None),
                FinalResponsePersistence::Deferred,
            )
            .await
            .map_err(|failure| failure.during_work(turn))?;
        if turn.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        let reply: String = match &output.message {
            Some(Message::Assistant(assistant)) => assistant
                .content
                .iter()
                .filter_map(|part| match part {
                    AssistantContent::Text(text) => Some(text.text.as_str()),
                    _ => None,
                })
                .collect(),
            _ => String::new(),
        };
        if reply.trim().is_empty() {
            return Err(Failure::Failed {
                error: anyhow::anyhow!("implementation review returned no review comments"),
                retained: output.final_item.take().into_iter().collect(),
                usage: output.usage.take(),
            });
        }
        let review = Box::new(ImplementationReviewRecord {
            review_id,
            implementation_id,
            plan_session_id: self.conversation.session_id().to_owned(),
            build_session_id,
            reply,
            completed_at_unix_ms: unix_ms().try_into().unwrap_or(i64::MAX),
        });
        // The reply and the routing record become durable together.
        let final_item = output.final_item.take().expect("deferred review response");
        let hosted_search = has_hosted_search(&final_item);
        self.commit(RecordChange::anchored(
            TurnAnchor::Append,
            vec![
                final_item,
                TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewCompleted {
                    review: review.clone(),
                })),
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
                    review,
                },
            ))
            .await;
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
