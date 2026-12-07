//! Shared implementation admission and evidence extraction.
use std::{
    collections::{BTreeSet, HashMap},
    time::{SystemTime, UNIX_EPOCH},
};

use rig_core::message::{AssistantContent, Message, ToolResultContent, UserContent};
use zevria_foundation::{FileChange, SessionMode, ToolCallOutcome};
use zevria_session_api::{
    ImplementationReviewRequest, LoadedImplementation, ModelProvider, PlanEvent,
    PlanImplementationService, SessionEvent, SessionEventSender, TurnContext, TurnEvent,
};
use zevria_transcript::TranscriptItem;
use zevria_workflow::{
    ExecutedCommandEvidence, ImplementationResult, ImplementationStatus, PlanHandoff,
    PlanImplementationRecord, PlanResolution, PlanWorkflowState, evidence_excerpt,
    matches_implementation_target,
};

use crate::session::{
    SessionEngine,
    turn::{execution::Rejection, tools::assistant_tool_calls},
};

pub(in crate::session) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

pub(super) fn implementation_status_label(entry: &LoadedImplementation) -> String {
    match &entry.record.status {
        ImplementationStatus::Approved { .. } => "approved; fresh Build not started".into(),
        ImplementationStatus::Started { .. } if entry.build_session_active => {
            "started; Build session is active".into()
        }
        ImplementationStatus::Started { .. } => {
            "started; Build session is no longer active and did not complete".into()
        }
        ImplementationStatus::Completed {
            completed_at_unix_ms,
        } => format!("completed at Unix ms {completed_at_unix_ms}"),
        ImplementationStatus::Failed { error, .. } => {
            format!("failed: {}", evidence_excerpt(error))
        }
        ImplementationStatus::Cancelled { .. } => "cancelled".into(),
    }
}

impl<P: ModelProvider> SessionEngine<P> {
    pub fn has_pending_fresh_handoff(&self) -> bool {
        let Ok(PlanWorkflowState::Resolved {
            artifact,
            resolution: PlanResolution::Implemented { implementation_id },
        }) = self.plan_state()
        else {
            return false;
        };
        let Some(service) = &self.capabilities.implementation_service else {
            return true;
        };
        let handoff = PlanHandoff::new(
            *implementation_id,
            artifact.clone(),
            self.conversation.session_id(),
        );
        service
            .load_for_plan_session(&handoff.source_session_id)
            .is_ok_and(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.record.implementation_id == *implementation_id)
                    .is_none_or(|entry| {
                        entry.record.matches_handoff(&handoff)
                            && matches!(entry.record.status, ImplementationStatus::Approved { .. })
                    })
            })
    }

    pub(super) async fn admit_implementation_workflow(
        &mut self,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<std::sync::Arc<dyn PlanImplementationService>, Rejection> {
        self.gate_persistence(events).await?;
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        if self.selected_mode() != SessionMode::Plan
            || self.side_chat.is_some()
            || self.conversation.is_read_only()
        {
            return Err(Rejection::Rejected("Implementation reviews and fix authorization require the original, writable root Plan session in Plan mode.".into()));
        }
        if matches!(self.plan_state()?, PlanWorkflowState::Ready { .. }) {
            return Err(Rejection::Rejected(
                "decide the Ready Plan before reviewing or fixing an implementation".into(),
            ));
        }
        self.capabilities
            .implementation_service
            .clone()
            .ok_or_else(|| {
                Rejection::Rejected("implementation tracking is unavailable in this session".into())
            })
    }

    pub(super) async fn admit_linked_build_workflow(
        &mut self,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), Rejection> {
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
        if matches!(self.plan_state()?, PlanWorkflowState::Ready { .. }) {
            return Err(
                "Decide the Ready Plan before reviewing or fixing an implementation."
                    .to_owned()
                    .into(),
            );
        }
        Ok(())
    }

    pub(super) fn load_linked_build_implementation(
        &self,
    ) -> Result<
        (
            std::sync::Arc<dyn PlanImplementationService>,
            PlanHandoff,
            LoadedImplementation,
        ),
        Rejection,
    > {
        let handoff = self
            .conversation
            .replay()?
            .plan_ledger
            .active_handoff
            .clone()
            .ok_or_else(|| {
                Rejection::Rejected(
                    "This Build session is not linked to an approved Plan implementation.".into(),
                )
            })?;
        let service = self
            .capabilities
            .implementation_service
            .clone()
            .ok_or_else(|| {
                Rejection::Rejected(
                    "Implementation tracking is unavailable in this session.".into(),
                )
            })?;
        let entry = service
            .load_for_plan_session(&handoff.source_session_id)?
            .into_iter()
            .find(|entry| {
                entry.record.matches_handoff(&handoff)
                    && entry.record.build_session_id.as_deref()
                        == Some(self.conversation.session_id())
            })
            .ok_or_else(|| {
                Rejection::Rejected(format!(
                    "This Build session does not match the saved link for implementation {}.",
                    handoff.implementation_id
                ))
            })?;
        Ok((service, handoff, entry))
    }

    async fn linked_review_request(
        &mut self,
        target: Option<&str>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<ImplementationReviewRequest, Rejection> {
        self.admit_linked_build_workflow(events, turn).await?;
        let (service, handoff, entry) = self.load_linked_build_implementation()?;
        let build_session_id = self.conversation.session_id();
        if let Some(target) = target
            && !matches_implementation_target(
                handoff.implementation_id,
                handoff.artifact.version,
                build_session_id,
                target,
            )
        {
            return Err(Rejection::Rejected(format!(
                "Target {target:?} does not match implementation {} (plan {}, Build session {}). This Build cannot route a review for a different Build session.",
                handoff.implementation_id, handoff.artifact.version, build_session_id
            )));
        }
        if !matches!(entry.record.status, ImplementationStatus::Completed { .. })
            || !entry
                .record
                .result
                .as_ref()
                .is_some_and(|result| result.build_session_id == build_session_id)
        {
            return Err(Rejection::Rejected(format!(
                "Build has no verified completed result ({}). Finish the implementation before requesting review.",
                implementation_status_label(&entry)
            )));
        }
        let plan_transcript_path = service
            .session_transcript_path(&handoff.source_session_id)?
            .ok_or_else(|| {
                Rejection::Rejected(format!(
                    "The original Plan session ({}) could not be found.",
                    handoff.source_session_id
                ))
            })?;
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        Ok(ImplementationReviewRequest {
            plan_session_id: handoff.source_session_id,
            plan_transcript_path,
            implementation_id: handoff.implementation_id,
            plan_version: handoff.artifact.version,
            build_session_id: build_session_id.to_owned(),
        })
    }

    pub(in crate::session) async fn request_implementation_review(
        &mut self,
        target: Option<String>,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), zevria_transcript::SessionReplayError> {
        let request = match self
            .linked_review_request(target.as_deref(), events, turn)
            .await
        {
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

    /// Intersect host storage with approvals in the effective (possibly edited)
    /// transcript. The ledger's order, not directory iteration or clock time,
    /// defines whether an approval is newer.
    pub(super) fn implementation_candidates(
        &self,
        service: &dyn PlanImplementationService,
    ) -> Result<Vec<LoadedImplementation>, Rejection> {
        let plan_session_id = self.conversation.session_id();
        let ledger = &self.conversation.replay()?.plan_ledger;
        let stored = service.load_for_plan_session(plan_session_id)?;
        let mut candidates = Vec::with_capacity(ledger.approved.len());
        for approval in &ledger.approved {
            let artifact = &ledger.artifacts[&approval.plan_version];
            let handoff = PlanHandoff::new(
                approval.implementation_id,
                artifact.clone(),
                plan_session_id,
            );
            let entry = match stored
                .iter()
                .find(|entry| entry.record.implementation_id == approval.implementation_id)
            {
                Some(entry)
                    if entry.record.matches_handoff(&handoff)
                        && entry.record.plan_digest == approval.plan_digest =>
                {
                    entry.clone()
                }
                Some(_) => {
                    return Err(Rejection::Rejected(format!(
                        "stored implementation {} does not match the approved plan version and digest",
                        approval.implementation_id
                    )));
                }
                None => LoadedImplementation {
                    record: PlanImplementationRecord::approved(&handoff, 0),
                    build_session_active: false,
                },
            };
            candidates.push(entry);
        }
        Ok(candidates)
    }

    pub(in crate::session) fn record_build_started(&self) -> anyhow::Result<()> {
        let Some((service, mut record)) = self.active_implementation()? else {
            return Ok(());
        };
        if !matches!(record.status, ImplementationStatus::Started { .. }) {
            record.status = ImplementationStatus::Started {
                started_at_unix_ms: unix_ms(),
            };
            service.save_implementation(record)?;
        }
        Ok(())
    }

    fn active_implementation(
        &self,
    ) -> anyhow::Result<Option<(&dyn PlanImplementationService, PlanImplementationRecord)>> {
        let Some(service) = self.capabilities.implementation_service.as_deref() else {
            return Ok(None);
        };
        let Some(handoff) = &self.conversation.replay()?.plan_ledger.active_handoff else {
            return Ok(None);
        };
        let record = service
            .load_for_plan_session(&handoff.source_session_id)?
            .into_iter()
            .map(|entry| entry.record)
            .find(|record| {
                record.matches_handoff(handoff)
                    && record.build_session_id.as_deref() == Some(self.conversation.session_id())
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "this Build session is not linked to implementation {}",
                    handoff.implementation_id
                )
            })?;
        Ok(Some((service, record)))
    }

    pub(in crate::session) fn record_build_terminal(
        &self,
        status: ImplementationStatus,
        final_message: Option<&Message>,
    ) -> anyhow::Result<()> {
        let Some((service, mut record)) = self.active_implementation()? else {
            return Ok(());
        };
        if matches!(status, ImplementationStatus::Completed { .. }) {
            let (changed_files, commands_run) = self.implementation_evidence();
            let head = record
                .baseline
                .as_ref()
                .and_then(|snapshot| snapshot.git_head.as_deref());
            let (completed_workspace, state) =
                service.capture_workspace_snapshot(&changed_files, head)?;
            record.result = Some(ImplementationResult {
                build_session_id: self.conversation.session_id().to_owned(),
                turn_count: self
                    .conversation
                    .items()
                    .iter()
                    .filter(|item| {
                        zevria_transcript::is_prompt_item(item)
                            || matches!(
                                item.plan_record(),
                                Some(zevria_workflow::PlanRecord::Handoff { .. })
                            )
                    })
                    .count()
                    .try_into()
                    .unwrap_or(u32::MAX),
                final_summary: final_message.map(assistant_summary).unwrap_or_default(),
                changed_files: state.files.into_iter().map(|file| file.path).collect(),
                commands_run,
                completed_workspace,
            });
        } else {
            record.result = None;
        }
        record.status = status;
        service.save_implementation(record)
    }

    /// Extract observed tool activity, not the model's claims about tests or edits.
    pub fn implementation_evidence(&self) -> (Vec<String>, Vec<ExecutedCommandEvidence>) {
        transcript_evidence(self.conversation.items())
    }
}

fn assistant_summary(message: &Message) -> String {
    let Message::Assistant(assistant) = message else {
        return String::new();
    };
    evidence_excerpt(
        &assistant
            .content
            .iter()
            .filter_map(|block| match block {
                AssistantContent::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

pub(in crate::session) fn transcript_evidence(
    items: &[TranscriptItem],
) -> (Vec<String>, Vec<ExecutedCommandEvidence>) {
    let mut files = BTreeSet::new();
    let mut commands = Vec::new();
    let mut pending = HashMap::new();
    let mut jobs = HashMap::new();
    for item in items {
        if let Some(message) = item.message() {
            for call in assistant_tool_calls(message) {
                if call.function.name == zevria_foundation::COMMAND_TOOL_NAME
                    && let Some(command) = call
                        .function
                        .arguments
                        .get("command")
                        .and_then(|value| value.as_str())
                {
                    pending.insert(call.id.to_string(), command.to_owned());
                }
            }
        }
        match item {
            TranscriptItem::ToolResults {
                metadata, message, ..
            } => {
                for result in metadata {
                    if let Some(detail) = &result.detail {
                        for file in detail.file_changes() {
                            files.insert(file.path.to_string_lossy().into_owned());
                            if let FileChange::Update {
                                move_path: Some(path),
                                ..
                            } = &file.change
                            {
                                files.insert(path.to_string_lossy().into_owned());
                            }
                        }
                    }
                    let Some(command) = pending.remove(&result.id) else {
                        continue;
                    };
                    if result.tool_name != zevria_foundation::COMMAND_TOOL_NAME
                        || matches!(
                            result.outcome,
                            ToolCallOutcome::Denied | ToolCallOutcome::Skipped
                        )
                    {
                        continue;
                    }
                    let output = match message {
                        Message::User { content } => content
                            .iter()
                            .find_map(|block| match block {
                                UserContent::ToolResult(tool)
                                    if tool.call.to_string() == result.id =>
                                {
                                    Some(
                                        tool.content
                                            .iter()
                                            .filter_map(|block| match block {
                                                ToolResultContent::Text(text) => {
                                                    Some(text.text.as_str())
                                                }
                                                _ => None,
                                            })
                                            .collect::<Vec<_>>()
                                            .join("\n"),
                                    )
                                }
                                _ => None,
                            })
                            .unwrap_or_default(),
                        _ => String::new(),
                    };
                    let job = result
                        .detail
                        .as_ref()
                        .and_then(|detail| detail.command_job());
                    if let Some(job) = job {
                        jobs.insert(job.id.clone(), commands.len());
                    }
                    commands.push(ExecutedCommandEvidence::new(
                        &command,
                        &job.map_or_else(
                            || command_outcome(result.outcome, &output),
                            |_| "background (no recorded exit yet)".to_owned(),
                        ),
                        &output,
                    ));
                }
            }
            TranscriptItem::CommandJobNotice(notice) => {
                for job in notice.jobs() {
                    if let Some(index) = jobs.get(&job.id) {
                        commands[*index] = ExecutedCommandEvidence::new(
                            &job.command,
                            &format!("{:?}", job.status),
                            notice.text(),
                        );
                    }
                }
            }
            _ => {}
        }
    }
    (files.into_iter().collect(), commands)
}

fn command_outcome(outcome: ToolCallOutcome, output: &str) -> String {
    // `command` reports status through its own deterministic renderer; a tool
    // invocation can succeed in executing a command with a nonzero exit code.
    if outcome.is_success()
        && let Some(status) = output.lines().next()
        && (status.starts_with("exit_code: ") || status.starts_with("signal: "))
    {
        return status.to_owned();
    }
    format!("{outcome:?}").to_ascii_lowercase()
}
