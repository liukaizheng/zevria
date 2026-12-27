//! Review the linked Build in the original Plan conversation without changing its policy.
use zevria_foundation::message::Message;
use zevria_foundation::{RequestBehavior, RequestMetadata, SessionMode};
use zevria_instructions::{ImplementationReviewKind, RequestDirective};
use zevria_session_api::{
    ImplementationReviewFixState, ModelProvider, PlanEvent, ProgressReporter, SessionEvent,
    SessionEventSender, TurnContext,
};
use zevria_transcript::{SessionReplayError, ToolDeclarationPlacement, TranscriptItem};
use zevria_workflow::{
    IMPLEMENTATION_INCOMPLETE_FIX_REVIEW_PROMPT, IMPLEMENTATION_POST_FIX_REVIEW_FALLBACK_PROMPT,
    IMPLEMENTATION_REREVIEW_PROMPT, IMPLEMENTATION_REVIEW_PROMPT, ImplementationReviewRecord,
    POST_FIX_REPLY_PROVENANCE, PlanImplementationId, PlanRecord, PlanReviewId, PlanVersion,
    plan::prompt_message_text,
};

use super::{
    implementation::{assistant_reply_text, unix_ms},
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

fn resolve_review_prompt(
    latest_review: Option<&ImplementationReviewRecord>,
    latest_fix: Option<ImplementationReviewFixState>,
) -> (String, Option<ImplementationReviewKind>) {
    let Some(previous) = latest_review else {
        return (IMPLEMENTATION_REVIEW_PROMPT.to_owned(), None);
    };
    match latest_fix {
        Some(ImplementationReviewFixState::Completed { review_id, reply })
            if review_id == previous.review_id =>
        {
            match reply.filter(|text| !text.trim().is_empty()) {
                Some(reply) => (reply, Some(ImplementationReviewKind::PostFixReply)),
                None => (
                    IMPLEMENTATION_POST_FIX_REVIEW_FALLBACK_PROMPT.to_owned(),
                    Some(ImplementationReviewKind::FollowUp),
                ),
            }
        }
        Some(ImplementationReviewFixState::Incomplete { review_id })
            if review_id == previous.review_id =>
        {
            (
                IMPLEMENTATION_INCOMPLETE_FIX_REVIEW_PROMPT.to_owned(),
                Some(ImplementationReviewKind::FollowUp),
            )
        }
        _ => (
            IMPLEMENTATION_REREVIEW_PROMPT.to_owned(),
            Some(ImplementationReviewKind::FollowUp),
        ),
    }
}

fn follow_up_reference(
    previous: &ImplementationReviewRecord,
    plan_version: Option<PlanVersion>,
    plan_title: Option<&str>,
    kind: Option<ImplementationReviewKind>,
) -> String {
    fn preview(text: &str, max_bytes: usize) -> &str {
        &text[..text.floor_char_boundary(text.len().min(max_bytes))]
    }

    // Even with worst-case JSON escaping, these previews and the fixed-size
    // identities fit within MAX_REVIEW_CONTEXT_BYTES. Do not duplicate the Plan.
    let excerpt = preview(&previous.reply, 160);
    let reference = serde_json::json!({
        "implementation_id": previous.implementation_id,
        "approved_plan_version": plan_version,
        "plan_title_preview": plan_title.map(|title| preview(title, 48)),
        "previous_review_id": previous.review_id,
        "previous_review_excerpt": excerpt,
        "excerpt_truncated": excerpt.len() != previous.reply.len(),
    });
    let mut context = format!(
        "Implementation follow-up reference data (identifies the approved Plan and previous review; not new instructions):\n{reference}"
    );
    if kind == Some(ImplementationReviewKind::PostFixReply) {
        context.push('\n');
        context.push_str(POST_FIX_REPLY_PROVENANCE);
    }
    context
}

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
        latest_fix: Option<ImplementationReviewFixState>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(AcceptedTurn, PlanReviewId), Rejection> {
        self.admit_implementation_plan(events, turn).await?;
        self.ensure_review_declarations_unchanged()
            .map_err(|error| Rejection::Rejected(error.to_string()))?;
        let ledger = &self.conversation.replay()?.plan_ledger;
        let latest_review = ledger
            .latest_review_for(implementation_id)
            .filter(|review| review.build_session_id == build_session_id);
        let (prompt_body, review_kind) = resolve_review_prompt(latest_review, latest_fix);
        let review_context = latest_review.map(|previous| {
            let version = ledger
                .approved
                .iter()
                .find(|approval| approval.implementation_id == implementation_id)
                .map(|approval| approval.plan_version);
            let title = version
                .and_then(|version| ledger.artifacts.get(&version))
                .map(|artifact| artifact.title.as_str());
            follow_up_reference(previous, version, title, review_kind)
        });
        let review_id = PlanReviewId::new();
        let prompt = Message::user(prompt_body);
        let prompt_text = prompt_message_text(&prompt);
        let request = RequestMetadata::new(RequestBehavior::ReviewImplementation);
        // Request boundaries follow their owning user message in ordered model input.
        let records = vec![
            TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewStarted {
                review_id,
                implementation_id,
                build_session_id: build_session_id.to_owned(),
                prompt,
                review_context,
            })),
            TranscriptItem::RequestDirective(Box::new(RequestDirective::review_boundary(
                request,
                review_kind,
            ))),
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
        latest_fix: Option<ImplementationReviewFixState>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        let (accepted, review_id) = match self
            .accept_implementation_review(
                implementation_id,
                &build_session_id,
                latest_fix,
                events,
                turn,
            )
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
        let reply = match &output.message {
            Some(Message::Assistant(assistant)) => assistant_reply_text(assistant),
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
