//! Typed acceptance boundary and the sole rejection/failure terminal path.

use crate::session::SessionEngine;
use crate::session::kernel::records::{RecordError, TurnAnchor, recoverable};
use crate::session::workflow::prompt::PromptTurnInput;
use zevria_foundation::policy::{SessionMode, TurnId};
use zevria_model::telemetry::TokenUsage;
use zevria_session_api::TurnEvent;
use zevria_session_api::command::{TranscriptEditReplacement, TurnCommand};
use zevria_session_api::event::{SessionEvent, SessionEventSender};
use zevria_session_api::provider::ModelProvider;
use zevria_session_api::turn::TurnContext;
use zevria_transcript::SessionReplayError;
use zevria_transcript::transcript::TranscriptItem;
use zevria_workflow::ImplementationStatus;
use zevria_workflow::ensemble::{
    EnsembleRecord, EnsembleRecovery, EnsembleRunId, EnsembleWorkflow,
};

pub(in crate::session) enum TurnWork {
    Command(TurnCommand),
    ResumeEnsemble(Box<EnsembleRecovery>),
}
impl TurnWork {
    pub(in crate::session) fn mode(&self) -> SessionMode {
        match self {
            Self::Command(command) => command.mode(),
            Self::ResumeEnsemble(recovery) => match recovery.start.workflow {
                EnsembleWorkflow::Plan => SessionMode::Plan,
                EnsembleWorkflow::Review => SessionMode::Build,
            },
        }
    }
}

#[derive(Debug)]
pub(in crate::session) enum Rejection {
    Rejected(String),
    Cancelled,
    Fatal(SessionReplayError),
}
impl From<SessionReplayError> for Rejection {
    fn from(error: SessionReplayError) -> Self {
        Self::Fatal(error)
    }
}
impl From<String> for Rejection {
    fn from(error: String) -> Self {
        Self::Rejected(error)
    }
}
impl From<anyhow::Error> for Rejection {
    fn from(error: anyhow::Error) -> Self {
        Self::Rejected(format!("{error:#}"))
    }
}

#[derive(Debug)]
pub(in crate::session) enum Failure {
    Failed {
        error: anyhow::Error,
        retained: Vec<TranscriptItem>,
        usage: Option<TokenUsage>,
    },
    Cancelled,
    Fatal(SessionReplayError),
}
impl From<SessionReplayError> for Failure {
    fn from(error: SessionReplayError) -> Self {
        Self::Fatal(error)
    }
}
impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed {
            error,
            retained: Vec::new(),
            usage: None,
        }
    }
}

impl From<RecordError> for Rejection {
    fn from(error: RecordError) -> Self {
        match error {
            RecordError::Replay(error) => Self::Fatal(error),
            RecordError::Degraded(error) | RecordError::Rejected(error) => error.into(),
        }
    }
}
impl From<RecordError> for Failure {
    fn from(error: RecordError) -> Self {
        match error {
            RecordError::Replay(error) => Self::Fatal(error),
            RecordError::Degraded(error) | RecordError::Rejected(error) => error.into(),
        }
    }
}

impl Failure {
    /// Cancellation is resolved at the in-flight work boundary, not after
    /// finalization: a retained terminal provider response must never be lost.
    pub(in crate::session) fn during_work(self, turn: &TurnContext) -> Self {
        if !matches!(self, Self::Fatal(_)) && turn.is_cancelled() {
            Self::Cancelled
        } else {
            self
        }
    }
}

/// Proof of acceptance, carrying request-local (not engine-global) dispatch state.
pub(in crate::session) struct AcceptedTurn {
    pub(in crate::session) kind: AcceptedKind,
    pub(in crate::session) request: Option<zevria_foundation::RequestMetadata>,
    pub(in crate::session) compaction_attempted_for_first_dispatch: bool,
}
impl AcceptedTurn {
    pub(in crate::session) fn new(kind: AcceptedKind) -> Self {
        Self {
            kind,
            request: None,
            compaction_attempted_for_first_dispatch: false,
        }
    }
    pub(in crate::session) fn mode(&self) -> SessionMode {
        match self.kind {
            AcceptedKind::Prompt { mode }
            | AcceptedKind::ManualCompaction { mode }
            | AcceptedKind::Continuation { mode } => mode,
            AcceptedKind::Ensemble {
                workflow: EnsembleWorkflow::Plan,
                ..
            } => SessionMode::Plan,
            AcceptedKind::PlanDecision | AcceptedKind::ImplementationReview => SessionMode::Plan,
            _ => SessionMode::Build,
        }
    }
}
pub(in crate::session) enum AcceptedKind {
    Continuation {
        mode: SessionMode,
    },
    Prompt {
        mode: SessionMode,
    },
    Handoff,
    Ensemble {
        run_id: EnsembleRunId,
        workflow: EnsembleWorkflow,
        resumed: bool,
    },
    ManualCompaction {
        mode: SessionMode,
    },
    PlanDecision,
    ImplementationReview,
    ImplementationFix,
}

pub(in crate::session) struct TurnCompletion;

pub(in crate::session) fn terminal_records(
    kind: &AcceptedKind,
    failure: &Failure,
) -> Vec<TranscriptItem> {
    let ensemble = match kind {
        AcceptedKind::Ensemble { run_id, .. } => Some(run_id),
        _ => None,
    };
    let error = match failure {
        Failure::Failed { error, .. } => error.to_string(),
        Failure::Cancelled if ensemble.is_some() => {
            "ensemble turn cancelled by the user".to_string()
        }
        Failure::Cancelled => "turn cancelled by the user".to_string(),
        Failure::Fatal(_) => return Vec::new(),
    };
    if matches!(kind, AcceptedKind::ManualCompaction { .. }) {
        return vec![TranscriptItem::CompactionError { error }];
    }
    let mut records = Vec::new();
    if let Some(run_id) = ensemble {
        records.push(TranscriptItem::Ensemble(match failure {
            Failure::Cancelled => Box::new(EnsembleRecord::Cancelled {
                run_id: run_id.clone(),
            }),
            _ => Box::new(EnsembleRecord::Failed {
                run_id: run_id.clone(),
                error: error.clone(),
            }),
        }));
    }
    records.push(TranscriptItem::Error { error });
    records
}

impl<P: ModelProvider> SessionEngine<P> {
    fn side_chat_has_mcp_tools(&self) -> bool {
        let Some(side) = &self.side_chat else {
            return false;
        };
        side.mcp.is_some()
            && (side
                .frozen_tools
                .iter()
                .any(|tool| zevria_foundation::is_mcp_tool_name(tool.name.as_str()))
                || self.conversation.items().iter().any(|item| {
                    matches!(
                        item,
                        TranscriptItem::ToolDeclarations(record)
                            if record
                                .tools
                                .iter()
                                .any(|tool| zevria_foundation::is_mcp_tool_name(tool.name.as_str()))
                    )
                }))
    }

    fn turn_needs_mcp(&self, command: &TurnCommand) -> bool {
        if self.side_chat.is_some() {
            return self.side_chat_has_mcp_tools();
        }
        if self.capabilities.mcp.is_none() {
            return false;
        }
        let mode =
            match command {
                TurnCommand::Submit { mode, .. }
                | TurnCommand::InvokeSkill { mode, .. }
                | TurnCommand::ContinueAfterJobs { mode } => *mode,
                TurnCommand::InvokeMcpPrompt { mode, .. } => {
                    if self.conversation.is_read_only() {
                        return false;
                    }
                    *mode
                }
                TurnCommand::RevisePlanWithMessage { .. }
                | TurnCommand::RevisePlanWithSkill { .. } => SessionMode::Plan,
                TurnCommand::EditTranscript(edit) => match &edit.replacement {
                    TranscriptEditReplacement::Message { mode, .. }
                    | TranscriptEditReplacement::Skill { mode, .. } => *mode,
                    TranscriptEditReplacement::Ensemble { .. } => return false,
                },
                TurnCommand::StartFromPlan { .. }
                | TurnCommand::ExecuteImplementationFix { .. } => SessionMode::Build,
                TurnCommand::ReviewImplementation { .. } => SessionMode::Plan,
                TurnCommand::ResolvePlan { .. }
                | TurnCommand::RequestImplementationReview
                | TurnCommand::FixImplementation
                | TurnCommand::Compact { .. }
                | TurnCommand::RunEnsemble { .. } => return false,
            };
        !self.policies.policy(mode).mcp_access.is_none()
    }

    pub(in crate::session) async fn execute_turn(
        &mut self,
        work: TurnWork,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        self.ensure_replay_valid()?;
        if !matches!(
            &work,
            TurnWork::Command(TurnCommand::ContinueAfterJobs { .. })
        ) {
            self.capabilities.job_follow.consecutive = 0;
        }
        self.refresh_continuation_offer(events).await;
        if turn.is_cancelled() && matches!(work, TurnWork::Command(_)) {
            return self
                .finish_rejected(turn, events, Rejection::Cancelled)
                .await;
        }
        let command = match work {
            TurnWork::Command(command) => command,
            TurnWork::ResumeEnsemble(recovery) => {
                self.sync_mcp(events).await;
                return self.resume_ensemble(*recovery, events, turn).await;
            }
        };
        if self.side_chat.is_some()
            && !matches!(&command, TurnCommand::Submit { behavior: zevria_foundation::RequestBehavior::SideChat, references, .. } if references.is_empty())
        {
            return self
                .finish_rejected(
                    turn,
                    events,
                    Rejection::Rejected(
                        "only Side Chat message submission without thread references is available here".into(),
                    ),
                )
                .await;
        }
        if self.turn_needs_mcp(&command)
            && let Err(rejection) = self.ensure_mcp_connected(events, turn).await
        {
            return self.finish_rejected(turn, events, rejection).await;
        }
        if !matches!(
            command,
            TurnCommand::RequestImplementationReview | TurnCommand::FixImplementation
        ) {
            self.sync_mcp(events).await;
        }
        match command {
            TurnCommand::ContinueAfterJobs { mode } => {
                self.continue_after_jobs(mode, events, turn).await
            }
            TurnCommand::Submit {
                text,
                mode,
                behavior,
                references,
            } => {
                let mode = self.side_chat.as_ref().map_or(mode, |side| side.mode);
                self.run_prompt_turn(
                    TurnAnchor::Append,
                    PromptTurnInput::Message {
                        text,
                        behavior,
                        references,
                    },
                    mode,
                    events,
                    turn,
                )
                .await
            }
            TurnCommand::InvokeMcpPrompt {
                server,
                prompt,
                arguments,
                mode,
            } => {
                let access = self.policies.policy(mode).mcp_access;
                if self.conversation.is_read_only()
                    || access.is_none()
                    || self.capabilities.mcp.is_none()
                {
                    return self
                        .finish_rejected(
                            turn,
                            events,
                            Rejection::Rejected(
                                "MCP prompts are unavailable in this session or mode".into(),
                            ),
                        )
                        .await;
                }
                let service = self.capabilities.mcp.as_ref().expect("checked MCP service");
                let result = service
                    .get_prompt(
                        access,
                        server,
                        prompt,
                        arguments,
                        turn.cancellation().clone(),
                    )
                    .await;
                if turn.is_cancelled() {
                    return self
                        .finish_rejected(turn, events, Rejection::Cancelled)
                        .await;
                }
                let text = match result {
                    Ok(text) => text,
                    Err(error) => return self.finish_rejected(turn, events, error.into()).await,
                };
                self.run_prompt_turn(
                    TurnAnchor::Append,
                    PromptTurnInput::Message {
                        text,
                        behavior: zevria_foundation::RequestBehavior::Standard,
                        references: Vec::new(),
                    },
                    mode,
                    events,
                    turn,
                )
                .await
            }
            TurnCommand::InvokeSkill { name, args, mode } => {
                self.run_prompt_turn(
                    TurnAnchor::Append,
                    PromptTurnInput::Skill { name, args },
                    mode,
                    events,
                    turn,
                )
                .await
            }
            TurnCommand::RevisePlanWithMessage { expected, text } => {
                self.run_prompt_turn(
                    TurnAnchor::Append,
                    PromptTurnInput::RevisionMessage { expected, text },
                    SessionMode::Plan,
                    events,
                    turn,
                )
                .await
            }
            TurnCommand::RevisePlanWithSkill {
                expected,
                name,
                args,
            } => {
                self.run_prompt_turn(
                    TurnAnchor::Append,
                    PromptTurnInput::RevisionSkill {
                        expected,
                        name,
                        args,
                    },
                    SessionMode::Plan,
                    events,
                    turn,
                )
                .await
            }
            TurnCommand::EditTranscript(edit) => self.edit_transcript(edit, events, turn).await,
            TurnCommand::Compact { mode } => self.compact_command(mode, events, turn).await,
            TurnCommand::RunEnsemble { workflow, prompt } => {
                self.run_ensemble(TurnAnchor::Append, workflow, prompt, events, turn)
                    .await
            }
            TurnCommand::ResolvePlan { expected, decision } => {
                self.resolve_plan(expected, decision, events, turn).await
            }
            TurnCommand::RequestImplementationReview => {
                self.request_implementation_review(events, turn).await
            }
            TurnCommand::ReviewImplementation {
                implementation_id,
                build_session_id,
                latest_fix,
            } => {
                self.review_implementation(
                    implementation_id,
                    build_session_id,
                    latest_fix,
                    events,
                    turn,
                )
                .await
            }
            TurnCommand::FixImplementation => self.request_implementation_fix(events, turn).await,
            TurnCommand::ExecuteImplementationFix { request } => {
                self.execute_implementation_fix(*request, events, turn)
                    .await
            }
            TurnCommand::StartFromPlan { handoff } => {
                self.start_from_plan(*handoff, events, turn).await
            }
        }
    }

    pub(in crate::session) async fn finish_rejected(
        &mut self,
        turn: &TurnContext,
        events: &SessionEventSender,
        rejection: Rejection,
    ) -> Result<(), SessionReplayError> {
        // A committed replay failure always wins a simultaneous cancellation.
        self.ensure_replay_valid()?;
        match rejection {
            Rejection::Fatal(error) => return Err(error),
            Rejection::Cancelled => {
                self.capabilities
                    .job_follow
                    .raise_floor(TurnId::new(turn.id.get().saturating_add(1)));
                self.provider.reset();
                let _ = events
                    .send(SessionEvent::Turn(TurnEvent::Cancelled {
                        turn_id: turn.id,
                    }))
                    .await;
            }
            Rejection::Rejected(error) => {
                tracing::warn!(%error, "turn rejected before acceptance");
                let _ = events
                    .send(SessionEvent::Turn(TurnEvent::Rejected {
                        turn_id: turn.id,
                        error,
                    }))
                    .await;
            }
        }
        Ok(())
    }

    pub(in crate::session) async fn finish_accepted(
        &mut self,
        accepted: &AcceptedTurn,
        turn: &TurnContext,
        events: &SessionEventSender,
        outcome: Result<TurnCompletion, Failure>,
    ) -> Result<(), SessionReplayError> {
        self.ensure_replay_valid()?;
        let Err(failure) = outcome else {
            return Ok(());
        };
        self.capabilities
            .job_follow
            .raise_floor(TurnId::new(turn.id.get().saturating_add(1)));
        if let Failure::Fatal(error) = failure {
            return Err(error);
        }
        self.provider.reset();
        events.stream_cleared(turn.id);
        let build_status = (accepted.mode() == SessionMode::Build
            && !matches!(
                accepted.kind,
                AcceptedKind::ManualCompaction { .. } | AcceptedKind::ImplementationFix
            ))
        .then(|| {
            let at = crate::session::workflow::implementation::unix_ms();
            match &failure {
                Failure::Failed { error, .. } => ImplementationStatus::Failed {
                    failed_at_unix_ms: at,
                    error: error.to_string(),
                },
                Failure::Cancelled => ImplementationStatus::Cancelled {
                    cancelled_at_unix_ms: at,
                },
                Failure::Fatal(_) => unreachable!(),
            }
        });
        let terminal = terminal_records(&accepted.kind, &failure);
        let event = match failure {
            Failure::Failed {
                error,
                mut retained,
                usage,
            } => {
                retained.extend(terminal);
                let hosted_search =
                    usage.is_some() && retained.iter().any(super::model_loop::has_hosted_search);
                let persistence = recoverable(self.record_completed(retained))?;
                if let Some(usage) = usage {
                    let policy = match &accepted.kind {
                        AcceptedKind::Ensemble { workflow, .. } => self.ensemble_policy(*workflow),
                        _ => self.policies.policy(accepted.mode()).clone(),
                    };
                    if !hosted_search {
                        self.report_provider_usage(&policy, usage.total_tokens)?;
                    }
                    zevria_session_api::ProgressReporter::for_turn(
                        events.clone(),
                        turn.clone(),
                        policy.model_role,
                        self.context_policy(policy.model_role),
                    )
                    .usage_updated(usage)
                    .await;
                }
                if let Some(error) = persistence {
                    self.persistence_failed(&error, events).await?;
                }
                SessionEvent::Turn(TurnEvent::Failed {
                    turn_id: turn.id,
                    error: error.to_string(),
                })
            }
            Failure::Cancelled => {
                if let Some(error) = recoverable(self.record_completed(terminal))? {
                    self.persistence_failed(&error, events).await?;
                }
                SessionEvent::Turn(TurnEvent::Cancelled { turn_id: turn.id })
            }
            Failure::Fatal(_) => unreachable!(),
        };
        if let Some(status) = build_status
            && let Err(error) = self.record_build_terminal(status, None)
        {
            tracing::error!(%error, "could not persist terminal implementation status");
        }
        let _ = events.send(event).await;
        Ok(())
    }
}
