//! Read-only Plan/Build session lookup and review/fix routing.
use std::time::{SystemTime, UNIX_EPOCH};

use zevria_foundation::SessionMode;
use zevria_foundation::message::{AssistantContent, AssistantMessage, Message};
use zevria_instructions::RequestDirectiveKind;
use zevria_session_api::{
    ImplementationReviewFixState, ImplementationReviewRequest, ModelProvider, PlanEvent,
    SessionEvent, SessionEventSender, TurnContext, TurnEvent,
};
use zevria_transcript::{TranscriptItem, is_prompt_item};
use zevria_workflow::{
    EnsembleRecord, PlanHandoff, PlanImplementationId, PlanRecord, PlanResolution,
    PlanWorkflowState,
};

use crate::session::{SessionEngine, turn::execution::Rejection};

pub(in crate::session) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

impl<P: ModelProvider> SessionEngine<P> {
    pub async fn has_pending_fresh_handoff(&mut self) -> bool {
        let Ok(replay) = self.conversation.replay() else {
            return false;
        };
        let PlanWorkflowState::Resolved {
            resolution: PlanResolution::Implemented { implementation_id },
            ..
        } = replay.plan.as_ref()
        else {
            return false;
        };
        let Some(approval) = replay.plan_ledger.approved.get(implementation_id) else {
            return false;
        };
        let Ok(id) = approval.unused_build_id(self.conversation.session_id()) else {
            return false;
        };
        let Ok(service) = self.implementation_service() else {
            return false;
        };
        let id = id.to_owned();
        matches!(
            tokio::task::spawn_blocking(move || service.build_target_available(&id)).await,
            Ok(Ok(true))
        )
    }

    pub(super) async fn check_unused_handoff(
        &mut self,
        handoff: &PlanHandoff,
    ) -> Result<(), Rejection> {
        let replay = self.conversation.replay()?;
        let reserved = replay
            .plan_ledger
            .reserved_build_id(&replay.plan, handoff)?
            .to_owned();
        let target = self.check_handoff(handoff.clone(), None).await?;
        if target != reserved {
            return Err(Rejection::Rejected(
                "The saved Build reservation changed; reopen the Plan session.".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn check_handoff(
        &mut self,
        handoff: PlanHandoff,
        leased_id: Option<String>,
    ) -> Result<String, Rejection> {
        let service = self.implementation_service()?;
        Ok(tokio::task::spawn_blocking(move || {
            service.check_handoff(&handoff, leased_id.as_deref())
        })
        .await
        .map_err(anyhow::Error::from)??)
    }

    pub(super) async fn admit_implementation_plan(
        &mut self,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), Rejection> {
        self.gate_persistence(events).await?;
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        if self.selected_mode() != SessionMode::Plan
            || self.side_chat.is_some()
            || self.conversation.is_read_only()
        {
            return Err(
                "This operation requires the original writable root Plan session in Plan mode."
                    .to_owned()
                    .into(),
            );
        }
        Ok(())
    }

    pub(super) async fn admit_linked_build_workflow(
        &mut self,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<&PlanHandoff, Rejection> {
        self.gate_persistence(events).await?;
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        if self.selected_mode() != SessionMode::Build
            || self.side_chat.is_some()
            || self.conversation.is_read_only()
        {
            return Err(
                "This operation requires the writable linked Build session in Build mode."
                    .to_owned()
                    .into(),
            );
        }
        self.conversation
            .replay()?
            .plan_ledger
            .active_handoff
            .as_ref()
            .ok_or_else(|| {
                Rejection::Rejected(
                    "This Build session is not linked to an approved Plan implementation.".into(),
                )
            })
    }

    fn implementation_service(
        &self,
    ) -> Result<std::sync::Arc<dyn zevria_session_api::PlanImplementationService>, Rejection> {
        self.capabilities
            .implementation_service
            .clone()
            .ok_or_else(|| {
                Rejection::Rejected("Plan session lookup is unavailable in this session.".into())
            })
    }

    pub(super) async fn linked_session_path(
        &mut self,
        id: String,
    ) -> Result<Option<std::path::PathBuf>, Rejection> {
        let service = self.implementation_service()?;
        Ok(
            tokio::task::spawn_blocking(move || service.session_transcript_path(&id))
                .await
                .map_err(anyhow::Error::from)??,
        )
    }

    async fn linked_review_request(
        &mut self,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<ImplementationReviewRequest, Rejection> {
        let handoff = self.admit_linked_build_workflow(events, turn).await?;
        let plan_session_id = handoff.source_session_id.clone();
        let implementation_id = handoff.implementation_id;
        let plan_transcript_path = self
            .linked_session_path(plan_session_id.clone())
            .await?
            .ok_or_else(|| {
                Rejection::Rejected(format!(
                    "The original Plan session ({}) could not be found.",
                    plan_session_id
                ))
            })?;
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        Ok(ImplementationReviewRequest {
            plan_session_id,
            plan_transcript_path,
            implementation_id,
            build_session_id: self.conversation.session_id().to_owned(),
            latest_fix: latest_build_fix_state(self.conversation.items(), implementation_id),
        })
    }

    pub(in crate::session) async fn request_implementation_review(
        &mut self,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), zevria_transcript::SessionReplayError> {
        let request = match self.linked_review_request(events, turn).await {
            Ok(request) => request,
            Err(rejection) => return self.finish_rejected(turn, events, rejection).await,
        };
        let _ = events
            .send(SessionEvent::Plan(
                PlanEvent::ImplementationReviewRequested {
                    request: Box::new(request),
                },
            ))
            .await;
        let _ = events
            .send(SessionEvent::Turn(TurnEvent::Recovered {
                turn_id: turn.id,
            }))
            .await;
        Ok(())
    }

    pub(in crate::session) fn has_implementation_approval(
        &self,
    ) -> Result<bool, zevria_transcript::SessionReplayError> {
        Ok(!self.conversation.replay()?.plan_ledger.approved.is_empty())
    }

    pub(in crate::session) async fn emit_implementation_approval_if_changed(
        &mut self,
        previous: bool,
        events: &SessionEventSender,
    ) -> Result<(), zevria_transcript::SessionReplayError> {
        let has_approval = self.has_implementation_approval()?;
        if has_approval != previous {
            let _ = events
                .send(SessionEvent::Plan(
                    PlanEvent::ImplementationApprovalChanged { has_approval },
                ))
                .await;
        }
        Ok(())
    }
}

pub(in crate::session) fn latest_build_fix_state<'h>(
    items: impl Into<zevria_transcript::Items<'h>>,
    implementation_id: PlanImplementationId,
) -> Option<ImplementationReviewFixState> {
    let items = items.into();
    let (start, fix_id, review_id) =
        items
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, item)| match item.plan_record() {
                Some(PlanRecord::ImplementationFixStarted {
                    fix_id,
                    review_id,
                    implementation_id: started_impl,
                    ..
                }) if *started_impl == implementation_id => Some((index, *fix_id, *review_id)),
                _ => None,
            })?;

    let mut fix_completed = false;
    let mut in_fix_reply = None;
    let mut latest_reply = None;
    // Fix starts under Build. Ordinary turn acceptance records its execution
    // mode before its prompt; idle selections do not themselves start a turn.
    let mut mode = SessionMode::Build;
    for item in items.range(start + 1..) {
        if let TranscriptItem::SessionMode(selected) = item {
            mode = *selected;
            continue;
        }
        if mode != SessionMode::Build {
            continue;
        }
        if matches!(item.plan_record(), Some(PlanRecord::ImplementationFixCompleted {
            fix_id: completed_fix,
            review_id: completed_review,
            implementation_id: completed_impl,
        }) if (*completed_fix, *completed_review, *completed_impl) == (fix_id, review_id, implementation_id))
        {
            fix_completed = true;
            latest_reply = in_fix_reply.take();
            continue;
        }

        // Reset on new work or interruption rather than falling back to a stale
        // reply. Maintenance records, including failed compaction, do not
        // affect the candidate.
        let reply = match item {
            TranscriptItem::Error { .. }
            | TranscriptItem::IncompleteResponse(_)
            | TranscriptItem::ToolResults(_)
            | TranscriptItem::CommandJobNotice(_) => None,
            TranscriptItem::RequestDirective(d) if d.kind == RequestDirectiveKind::Correction => {
                None
            }
            TranscriptItem::Ensemble(record)
                if matches!(record.as_ref(), EnsembleRecord::Failed { .. })
                    || (fix_completed
                        && matches!(
                            record.as_ref(),
                            EnsembleRecord::Started { .. } | EnsembleRecord::ReportsReady { .. }
                        )) =>
            {
                None
            }
            _ if fix_completed && is_prompt_item(item) => None,
            _ => match item.message() {
                Some(Message::Assistant(assistant)) => (!assistant
                    .content
                    .iter()
                    .any(|part| matches!(part, AssistantContent::ToolCall(_))))
                .then_some(assistant),
                _ => continue,
            },
        };
        if fix_completed {
            latest_reply = reply;
        } else {
            in_fix_reply = reply;
        }
    }

    Some(if fix_completed {
        ImplementationReviewFixState::Completed {
            review_id,
            reply: latest_reply
                .map(assistant_reply_text)
                .filter(|text| !text.trim().is_empty()),
        }
    } else {
        ImplementationReviewFixState::Incomplete { review_id }
    })
}

pub(super) fn assistant_reply_text(assistant: &AssistantMessage) -> String {
    assistant
        .content
        .iter()
        .filter_map(|part| match part {
            AssistantContent::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect()
}
