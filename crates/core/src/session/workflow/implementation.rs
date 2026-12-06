//! Shared implementation admission and evidence extraction.
use std::{
    collections::{BTreeSet, HashMap},
    time::{SystemTime, UNIX_EPOCH},
};

use rig_core::message::{AssistantContent, Message, ToolResultContent, UserContent};
use zevria_foundation::{FileChange, SessionMode, ToolCallOutcome};
use zevria_session_api::{
    LoadedImplementation, ModelProvider, PlanImplementationService, SessionEventSender, TurnContext,
};
use zevria_transcript::TranscriptItem;
use zevria_workflow::{
    ExecutedCommandEvidence, ImplementationResult, ImplementationStatus, PlanHandoff,
    PlanImplementationRecord, PlanResolution, PlanWorkflowState, evidence_excerpt,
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
            return Err(Rejection::Rejected("implementation review and fix commands require the original, writable root Plan session in Plan mode".into()));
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

fn transcript_evidence(items: &[TranscriptItem]) -> (Vec<String>, Vec<ExecutedCommandEvidence>) {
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
