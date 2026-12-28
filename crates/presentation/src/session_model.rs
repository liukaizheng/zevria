//! One authoritative frontend-neutral reducer for native session panes.
use crate::{
    PromptPaint, PromptPreview,
    blocks::{NativeHeader, PresentationBlockId, ProjectionEpoch},
    compaction::{CompactionEntry, CompactionIssue},
    conversation::{self, ConversationChange, ConversationState, HistoryEntry, ToolCallStatus},
    session::*,
    workflow::WorkflowState,
};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};
use zevria_content::UserPrompt;
use zevria_foundation::message::Message;
use zevria_foundation::{
    ModelProfileRef, ModelRole, ReasoningLevel, RequestBehavior, SessionMode, TurnId,
};
use zevria_model::CompactionTrigger;
use zevria_session_api::{
    ControlCommand, ManagementCommand, ModeSelectionResult, OpeningWork, SessionEvent,
    SideChatCommand, TranscriptEdit, TranscriptEditReplacement, TranscriptEditTarget, TurnCommand,
};
use zevria_session_api::{
    EnsembleEvent, JobEvent, ManagementEvent, PlanEvent, QuestionEvent, SubtaskEvent, TurnEvent,
};
use zevria_transcript::transcript::TranscriptItem;
use zevria_workflow::{
    AgentRunEvent, AgentRunStatus, EnsembleWorkflow, PlanDecision, PlanVersion, PlanWorkflowState,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PaneScope {
    #[default]
    Root,
    SideChat {
        id: zevria_foundation::SideChatId,
        role: ModelRole,
    },
    Inspect {
        role: Option<ModelRole>,
    },
}
impl PaneScope {
    pub const fn is_root(self) -> bool {
        matches!(self, Self::Root)
    }
    pub const fn model_role_override(self) -> Option<ModelRole> {
        match self {
            Self::Root => None,
            Self::SideChat { role, .. } => Some(role),
            Self::Inspect { role } => role,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Settlement {
    Completed,
    Recovered,
    Rejected(String),
    Failed(String),
    Cancelled,
}
impl Settlement {
    pub fn restores_draft(&self) -> bool {
        matches!(self, Self::Rejected(_) | Self::Failed(_) | Self::Cancelled)
    }

    /// Whether an unaccepted prompt should be recovered after an engine error.
    /// Cancellation deliberately discards the submission instead.
    pub fn restores_unaccepted_on_error(&self) -> bool {
        matches!(self, Self::Rejected(_) | Self::Failed(_))
    }
}
#[derive(Debug)]
pub struct ModeSelectionSettled {
    pub request_id: String,
    pub result: ModeSelectionResult,
}
#[derive(Debug, Default)]
pub struct Reduction {
    pub accepted: Option<OperationKind>,
    pub settled: Option<(OperationKind, Settlement)>,
    pub change: ConversationChange,
    pub plan_ready: bool,
    pub mode_selection: Option<ModeSelectionSettled>,
}
#[derive(Debug)]
pub struct PendingEdit {
    pub target_index: usize,
    pub checkpoint: Option<CompactionEntry>,
}
#[derive(Debug)]
struct DisplayAttempt {
    header: NativeHeader,
    id: String,
    revision: u64,
    open: bool,
}

#[derive(Debug, Default)]
pub struct SessionModel {
    pub session: SessionState,
    pub workflow: WorkflowState,
    pub conversation: ConversationState,
    pub model_profiles: Arc<ConfiguredModelProfiles>,
    scope: PaneScope,
    is_linked_build: bool,
    has_implementation_approval: bool,
    jobs: crate::jobs::JobsInspector,
    stopped_with_jobs: bool,
    pending_edit: Option<PendingEdit>,
    pending_prompt: Option<PromptPreview>,
    /// The latest local acceptance can beat the first render. Its probe belongs
    /// to the canonical block identity, never to the prompt text.
    accepted_prompt_paint: Option<(usize, PresentationBlockId, PromptPaint)>,
    continuation_offer: Option<SessionMode>,
    display_attempt: Option<DisplayAttempt>,
    unsaved_blocks: HashSet<(ProjectionEpoch, PresentationBlockId)>,
}
pub struct RestorationInput {
    pub opening_work: Option<OpeningWork>,
    pub items: Vec<TranscriptItem>,
    pub workflow: zevria_workflow::PlanWorkflowState,
    pub fresh_handoff_pending: bool,
    pub selected_mode: SessionMode,
    pub model_profiles: Vec<(ModelRole, ModelProfileRef)>,
    pub contexts: Vec<zevria_model::ContextTokenSnapshot>,
    pub reasoning: [zevria_foundation::ReasoningLevel; ModelRole::COUNT],
    pub service_tiers: [Option<zevria_foundation::ServiceTier>; ModelRole::COUNT],
    pub persistence_error: Option<String>,
}

impl SessionModel {
    pub fn jobs(&self) -> &[zevria_foundation::CommandJobSnapshot] {
        self.jobs.jobs()
    }
    pub fn jobs_inspector(&self) -> &crate::jobs::JobsInspector {
        &self.jobs
    }
    pub fn jobs_inspector_mut(&mut self) -> &mut crate::jobs::JobsInspector {
        &mut self.jobs
    }
    pub fn running_job_count(&self) -> usize {
        self.jobs.running_count()
    }
    /// Transient root feedback; deliberately not a transcript entry.
    pub fn stopped_jobs_feedback(&self) -> Option<String> {
        let count = self.running_job_count();
        (self.stopped_with_jobs && count > 0).then(|| {
            format!(
                "Agent stopped · {count} background command{} still running",
                if count == 1 { "" } else { "s" }
            )
        })
    }
    pub fn job_for_call(&self, call: &str) -> Option<&zevria_foundation::CommandJobSnapshot> {
        self.jobs.job_for_call(call)
    }
    pub fn reduce(&mut self, event: SessionEvent) -> Reduction {
        match &event {
            SessionEvent::Turn(TurnEvent::ResponseAttemptUpdated { turn_id, attempt }) => {
                self.observe_display_attempt(*turn_id, Some(attempt))
            }
            SessionEvent::Turn(
                TurnEvent::Intermediate { turn_id, .. }
                | TurnEvent::Completed { turn_id, .. }
                | TurnEvent::Failed { turn_id, .. }
                | TurnEvent::Cancelled { turn_id },
            ) => self.observe_display_attempt(*turn_id, None),
            _ => {}
        }
        let mut effects = Reduction::default();
        match event {
            event @ SessionEvent::Job(JobEvent::Updated { .. } | JobEvent::ControlResult { .. }) => {
                let conversation = &mut self.conversation;
                if let Some(notice) = self.jobs.reduce(&event, |job| conversation.update_command_job(job)) {
                    conversation.push_error(notice);
                }
            }
            SessionEvent::Job(JobEvent::ContinuationChanged { mode }) => {
                if self.scope.is_root() { self.continuation_offer = mode; }
            }
            SessionEvent::Job(JobEvent::ContinuationStarted { turn_id, mode, notice, delivery }) => {
                if self.session.start_job_continuation(turn_id, mode).is_none() { return effects; }
                self.continuation_offer = None;
                effects.accepted = self.session.operation_kind();
                let turn = self.conversation.allocate_live_turn();
                self.session.bind_display_turn(turn);
                self.conversation.push_job_notice(crate::jobs::NoticeProjection::live(*notice,delivery), Some(crate::presentation::NativeHeader::Prompt(turn)));
            }
            SessionEvent::Job(JobEvent::Reported { turn_id, notice, delivery }) => {
                if self.session.progress(turn_id) { self.conversation.push_job_notice(crate::jobs::NoticeProjection::live(*notice,delivery), None); }
            }
            SessionEvent::EngineIdle => self.session.observe_engine_idle(),
            SessionEvent::Turn(TurnEvent::ResponseAttemptUpdated { turn_id, attempt }) => {
                if !self.session.accepts_active(turn_id) { return effects; }
                self.conversation.update_native_attempt(*attempt, self.session.call_header());
            }
            SessionEvent::Manage(ManagementEvent::ModeResult { request_id, result }) => {
                effects.mode_selection = self.accept_mode_selection(&request_id, result);
            }
            SessionEvent::Turn(TurnEvent::ModeChanged { mode }) => self.apply_selected_mode(mode),
            SessionEvent::Manage(ManagementEvent::McpLoading { loading, .. }) => {
                if self.scope.is_root() {
                    self.session.set_mcp_loading(loading);
                }
            }
            // Management transport belongs to SessionViews. Inspect panes never
            // install root completion metadata or accept management actions.
            SessionEvent::Manage(ManagementEvent::ModelsResult { .. }) | SessionEvent::Manage(ManagementEvent::SkillsResult { .. }) | SessionEvent::Manage(ManagementEvent::SkillsChanged { .. }) | SessionEvent::Manage(ManagementEvent::McpResult { .. }) | SessionEvent::Manage(ManagementEvent::McpChanged { .. }) | SessionEvent::Ensemble(EnsembleEvent::WorkerControlResult { .. }) => {}
            SessionEvent::Ensemble(EnsembleEvent::WorkerReviewUpdated { target, state }) => {
                self.conversation.project_worker_review(&target.run_id, &target.worker_id, &state, crate::projection::ProjectionMode::Live);
            }
            SessionEvent::Turn(TurnEvent::CompactionStarted { turn_id, trigger }) => {
                // Only pre-turn compaction can announce the ID of an unaccepted submit.
                if self.pending_prompt.is_some() && trigger != CompactionTrigger::AutomaticPreTurn {
                    return effects;
                }
                let idle_role = self
                    .scope
                    .model_role_override()
                    .unwrap_or_else(|| role_for_mode(self.session.next_mode()));
                if let Some(transition) = self.session.compaction_started(turn_id, trigger, idle_role)
                    && trigger == CompactionTrigger::Manual
                {
                    effects.accepted = Some(transition.kind);
                }
            }
            SessionEvent::Turn(TurnEvent::CompactionCompleted {
                turn_id, trigger, backend
            }) => {
                let Some(transition) = self.session.compaction_completed(turn_id, trigger) else {
                    return effects;
                };
                let checkpoint = CompactionEntry { trigger, backend };
                if transition.kind.is_transcript_edit()
                    && trigger == CompactionTrigger::AutomaticPreTurn
                    && let Some(edit) = &mut self.pending_edit
                {
                    // The replacement owns this boundary, not the old tail.
                    edit.checkpoint = Some(checkpoint);
                } else {
                    self.conversation.push_entry(HistoryEntry::Compaction(checkpoint));
                }
            }
            SessionEvent::Turn(TurnEvent::Started {
                turn_id,
                message,
                mode,
                references, file_selections,
            }) => {
                let role = self
                    .scope
                    .model_role_override()
                    .unwrap_or_else(|| role_for_mode(mode));
                if matches!(self.scope, PaneScope::SideChat { .. }) && self.next_mode() != mode {
                    return effects;
                }
                let Some(start) = self.session.start_turn(turn_id, mode, role) else {
                    return effects;
                };
                effects.accepted = Some(self.session.operation_kind().expect("accepted operation"));
                if start.operation().is_transcript_edit() && let Some(edit) = self.pending_edit.take() {
                    effects.change.merge(self.commit_edit(edit));
                }
                let turn = self.conversation.allocate_live_turn();
                self.session.bind_display_turn(turn);
                let index = self.conversation.history().len();
                self.conversation.push_referenced_user_turn(message, turn, references, file_selections);
                if start.operation() == OperationKind::Submit
                    && let Some(preview) = self.pending_prompt.take()
                {
                    self.accepted_prompt_paint = preview.accept(turn_id).and_then(|paint| {
                        let HistoryEntry::Conversation(entry) = self.conversation.history().get(index)? else {
                            return None;
                        };
                        Some((index, entry.blocks.first()?.id, paint))
                    });
                }
            }
            SessionEvent::Turn(TurnEvent::ModelCallStarted { turn_id, call }) => {
                let previous = self.session.call_header();
                if self.session.model_call_started(turn_id, call) {
                    let now = self.session.observed_at();
                    self.conversation.finish_header(previous, now);
                    if let Some(turn) = self.session.display_turn() {
                        let header = self.conversation.allocate_call(turn);
                        self.conversation.start_header(header, now);
                        self.session.bind_call_header(header);
                    }
                }
            }
            SessionEvent::Ensemble(EnsembleEvent::Started {
                turn_id,
                start,
                resumed,
            }) => {
                if matches!(self.scope, PaneScope::SideChat { .. }) { return effects; }
                let mode = ensemble_mode(start.workflow);
                let role = ensemble_role(start.workflow);
                let Some(transition) = self.session.start_ensemble(turn_id, mode, role) else {
                    return effects;
                };
                effects.accepted = Some(self.session.operation_kind().expect("accepted operation"));
                if transition.operation().is_transcript_edit() && let Some(edit) = self.pending_edit.take() {
                    effects.change.merge(self.commit_edit(edit));
                }
                let turn = self.conversation.ensemble_turn(&start.run_id)
                    .unwrap_or_else(|| self.conversation.allocate_live_turn());
                self.session.bind_display_turn(turn);
                if !self.conversation.has_ensemble(&start.run_id) {
                    self.conversation.add_ensemble(
                        *start,
                        if resumed {
                            AgentRunStatus::Resuming
                        } else {
                            AgentRunStatus::Queued
                        },
                        Some(crate::presentation::NativeHeader::Prompt(turn)),
                    );
                } else if resumed {
                    self.conversation.update_unfinished_ensemble_workers(
                        &start.run_id,
                        AgentRunStatus::Resuming,
                    );
                }
            }
            SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
                ensemble_run_id,
                agent_run_id,
                event,
                ..
            }) => {
                // Stable run/worker identity permits late child evidence without
                // changing a newer root stream or retry tail.
                if let AgentRunEvent::Status { status, detail } = *event {
                    self.conversation.update_ensemble_worker(
                        &ensemble_run_id,
                        &agent_run_id,
                        status,
                        detail.filter(|_| status.is_terminal()),
                    );
                }
            }
            SessionEvent::Ensemble(EnsembleEvent::AgentRunFinished { ensemble_run_id, outcome, .. }) => {
                self.conversation.project_worker_completion(&ensemble_run_id, crate::projection::WorkerCompletion::outcome(&ensemble_run_id, *outcome));
            }
            SessionEvent::Ensemble(EnsembleEvent::ReportsReady { run_id, agents, .. }) => {
                for summary in agents {
                    self.conversation.project_worker_completion(&run_id, crate::projection::WorkerCompletion::summary(&run_id, summary));
                }
            }
            SessionEvent::Plan(PlanEvent::HandoffStarted { turn_id, handoff }) => {
                let Some(transition) = self.session.start_plan_handoff(turn_id) else {
                    return effects;
                };
                effects.accepted = Some(transition.operation());
                let turn = self.conversation.allocate_live_turn();
                self.session.bind_display_turn(turn);
                self.is_linked_build = true;
                self.conversation.push_plan_handoff(*handoff, turn);
                self.session.set_next_mode(SessionMode::Build);
            }
            SessionEvent::Plan(PlanEvent::ImplementationReviewStarted { turn_id, review_id, build_session_id, prompt, .. }) => {
                let Some(transition) = self.session.start_implementation_work(turn_id, OperationKind::AuthoritativeImplementationReview) else { return effects; };
                effects.accepted = Some(transition.operation());
                let turn = self.conversation.allocate_live_turn();
                self.session.bind_display_turn(turn);
                self.conversation.push_entry(crate::conversation::HistoryEntry::ImplementationReviewStart(crate::conversation::ImplementationReviewStart {
                    review_id, build_session_id, prompt, status: crate::conversation::ImplementationActivity::Running, header: NativeHeader::Prompt(turn),
                }));
            }
            SessionEvent::Plan(PlanEvent::ImplementationReviewCompleted { turn_id, review }) => {
                if self.session.accepts_active(turn_id) { self.conversation.finish_implementation_review(review.review_id); }
            }
            SessionEvent::Plan(PlanEvent::ImplementationFixStarted { turn_id, fix_id, review_id, build_session_id, prompt, .. }) => {
                let Some(transition) = self.session.start_implementation_work(turn_id, OperationKind::AuthoritativeImplementationFix) else { return effects; };
                effects.accepted = Some(transition.operation());
                let turn = self.conversation.allocate_live_turn();
                self.session.bind_display_turn(turn);
                self.conversation.push_entry(crate::conversation::HistoryEntry::ImplementationFix(crate::conversation::ImplementationFixHistory {
                    fix_id, review_id, build_session_id, prompt, status: crate::conversation::ImplementationActivity::Running, header: NativeHeader::Prompt(turn),
                }));
            }
            SessionEvent::Plan(PlanEvent::ImplementationFixCompleted { turn_id, fix_id, .. }) => {
                if self.session.accepts_active(turn_id) { self.conversation.finish_implementation_fix(fix_id); }
            }
            SessionEvent::Plan(PlanEvent::StateChanged { state }) => effects.plan_ready = self.apply_plan_snapshot(*state),
            SessionEvent::Plan(PlanEvent::ImplementationApprovalChanged { has_approval }) => self.has_implementation_approval = has_approval,
            SessionEvent::Plan(PlanEvent::ProjectionWarning {
                version,
                draft,
                path,
                error,
            }) => self.conversation.push_error(format!(
                "Plan {version}{} remains available, but its projection at {} could not be written: {error}",
                draft.map_or_else(String::new, |draft| format!(" draft {draft}")), path.display()
            )),
            SessionEvent::Turn(TurnEvent::Intermediate { turn_id, message, attempt_id }) => {
                if !self.session.intermediate(turn_id) {
                    return effects;
                }
                let now = self.session.observed_at();
                let header = self.session.call_header();
                for finished in self.conversation.finish_tool_results(&message, &[]) {
                    self.conversation.finish_header(Some(finished), now);
                }
                self.conversation.commit_response(message, attempt_id.as_deref(), ToolCallStatus::Executing, header);
                // Keep the message's clock live while its commands/tools execute.
                if !header.is_some_and(|header| self.conversation.header_has_executing_tool_calls(header)) {
                    self.conversation.finish_header(header, now);
                }
            }
            SessionEvent::Turn(TurnEvent::WebSearchProgress { turn_id, call_id, activity }) => {
                if self.session.accepts_active(turn_id) {
                    self.conversation.update_web_search_activity(&call_id, activity);
                }
            }
            SessionEvent::Turn(TurnEvent::ToolResults {
                turn_id,
                message,
                metadata,
            }) => {
                if !self.session.progress(turn_id) {
                    return effects;
                }
                for header in self.conversation.finish_tool_results(&message, &metadata) {
                    self.conversation.finish_header(Some(header), self.session.observed_at());
                }
                for job in self.jobs.all_jobs().filter(|job| metadata.iter().any(|result| {
                    job.call_id.as_deref() == Some(result.id.as_str())
                        || result.command_job().is_some_and(|detail| detail.id == job.id)
                })) {
                    self.conversation.update_command_job(job);
                }
            }
            SessionEvent::Subtask(SubtaskEvent::Launched {
                call_id,
                entry_index,
                descriptor,
                ..
            }) => {
                self.conversation
                    .attach_subtask_launch(&call_id, entry_index, *descriptor);
            }
            SessionEvent::Subtask(SubtaskEvent::Status { id, status, .. }) => {
                self.conversation.update_subtask_status(&id, status);
            }
            SessionEvent::PersistenceChanged { path, error } => {
                let warning = error.map(|error| {
                    format!(
                        "Transcript persistence degraded at {}: {error}",
                        path.display()
                    )
                });
                self.session.set_persistence_error(warning.clone());
                if let Some(warning) = warning {
                    self.conversation.push_error(warning);
                }
            }
            SessionEvent::Turn(TurnEvent::UsageUpdated {
                turn_id,
                usage,
                profile,
                model_role,
                input_token_limit,
                context_window_tokens,
            }) => {
                self.session.update_usage(
                    turn_id,
                    usage,
                    profile,
                    model_role,
                    input_token_limit,
                    context_window_tokens,
                );
            }
            SessionEvent::Turn(TurnEvent::ContextUsageUpdated { turn_id, snapshot }) => {
                self.session.update_context_usage(turn_id, *snapshot);
            }
            SessionEvent::Plan(PlanEvent::FreshHandoffRequested { handoff }) => {
                self.workflow.set_fresh_handoff_pending(false);
                self.session
                    .settle_fresh_handoff_request(handoff.artifact.version);
            }
            SessionEvent::Plan(PlanEvent::ImplementationReviewRequested { .. } | PlanEvent::ImplementationFixRequested { .. })
            | SessionEvent::SideChat(_)
            | SessionEvent::Subtask(SubtaskEvent::Session { .. })
            | SessionEvent::Question(QuestionEvent::Asked { .. })
            | SessionEvent::Question(QuestionEvent::Closed { .. }) => {}
            SessionEvent::Turn(TurnEvent::Completed { turn_id, message, attempt_id }) => {
                let Some((_kind, header)) = self.finish_turn(turn_id) else {
                    return effects;
                };
                effects.settled = Some((_kind, Settlement::Completed));
                self.conversation.interrupt_executing_tool_calls();
                self.conversation
                    .complete_response(message, attempt_id.as_deref(), header);
            }
            SessionEvent::Turn(TurnEvent::Recovered { turn_id, .. }) => {
                let Some((_kind, _)) = self.finish_turn(turn_id) else {
                    return effects;
                };
                effects.settled = Some((_kind, Settlement::Recovered));
                self.conversation.interrupt_executing_tool_calls();
            }
            SessionEvent::Turn(TurnEvent::Rejected { turn_id, error }) => {
                let error = self.session.opening_error(error);
                let compacting = self.session.is_compacting();
                let after_checkpoint = matches!(self.session.activity(), SessionActivity::ActiveTurn(ActiveTurn { phase: ActivePhase::AwaitingStart, .. }));
                let Some((kind, _)) = self.finish_turn(turn_id) else {
                    return effects;
                };
                effects.settled = Some((kind, Settlement::Rejected(error.clone())));
                if matches!(kind, OperationKind::PlanImplement { .. }) {
                    self.workflow.set_fresh_handoff_pending(false);
                }
                if kind.is_plan_decision() {
                    self.workflow.restore_dialog_after_failure();
                }
                // The old transcript tail is authoritative; no accepted tool
                // execution belongs to this rejected operation.
                if compacting {
                    self.conversation.push_entry(HistoryEntry::CompactionIssue(CompactionIssue::Failed(error)));
                } else if after_checkpoint {
                    self.conversation.push_entry(HistoryEntry::CompactionIssue(CompactionIssue::MessageNotSent(error)));
                } else if kind != OperationKind::JobContinuation {
                    self.conversation.push_error(error);
                }
            }
            SessionEvent::Turn(TurnEvent::Failed { turn_id, error }) => {
                let error = self.session.opening_error(error);
                let compacting = self.session.is_compacting();
                let Some((kind, _)) = self.finish_turn(turn_id) else {
                    return effects;
                };
                effects.settled = Some((kind, Settlement::Failed(error.clone())));
                if kind.is_plan_decision() {
                    self.workflow.restore_dialog_after_failure();
                }
                self.conversation.interrupt_executing_tool_calls();
                if compacting {
                    self.conversation.push_entry(HistoryEntry::CompactionIssue(CompactionIssue::Failed(error)));
                } else {
                    self.conversation.push_error(error);
                }
            }
            SessionEvent::Turn(TurnEvent::Cancelled { turn_id }) => {
                let compacting = self.session.is_compacting();
                let Some((kind, _)) = self.finish_turn(turn_id) else {
                    return effects;
                };
                effects.settled = Some((kind, Settlement::Cancelled));
                self.stopped_with_jobs = self.scope.is_root() && self.running_job_count()>0;
                if kind.is_plan_decision() {
                    self.workflow.restore_dialog_after_failure();
                }
                self.conversation.interrupt_executing_tool_calls();
                if compacting {
                    self.conversation.push_entry(HistoryEntry::CompactionIssue(CompactionIssue::Cancelled));
                } else {
                    self.conversation.push_error(crate::blocks::TURN_CANCELLED.to_string());
                }
            }
            SessionEvent::Turn(TurnEvent::NetworkStatus { turn_id, call, attempt, transport, status }) => {
                self.session.network_status(turn_id, call, attempt, transport, status);
            }
            SessionEvent::Turn(TurnEvent::Retrying {
                turn_id,
                call,
                attempt,
                retry_after,
                retrying_for,
                error,
            }) => {
                if self.session.accepts_network(turn_id, call, attempt) {
                    self.session.retry(turn_id, attempt, retry_after, retrying_for, error);
                }
            }
        }
        if effects.accepted.is_some() || self.running_job_count() == 0 {
            self.stopped_with_jobs = false;
        }
        effects
    }

    /// Capture the header before accepted terminal handling clears the active call.
    /// Already settled messages keep their frozen duration; finishing is idempotent.
    fn finish_turn(
        &mut self,
        turn_id: TurnId,
    ) -> Option<(OperationKind, Option<crate::presentation::NativeHeader>)> {
        let header = self.session.call_header();
        let kind = self.session.finish(turn_id)?;
        self.pending_edit = None;
        if matches!(
            kind,
            OperationKind::AuthoritativeImplementationReview
                | OperationKind::AuthoritativeImplementationFix
        ) {
            self.conversation.interrupt_implementation_work();
        }
        if kind == OperationKind::Submit {
            self.pending_prompt = None;
        }
        self.conversation
            .finish_header(header, self.session.observed_at());
        Some((kind, header))
    }

    pub fn apply_plan_snapshot(&mut self, state: zevria_workflow::PlanWorkflowState) -> bool {
        if let zevria_workflow::PlanWorkflowState::Ready { artifact }
        | zevria_workflow::PlanWorkflowState::Published { artifact } = &state
        {
            self.conversation.push_plan_artifact(artifact.clone());
        }
        let ready = matches!(state, zevria_workflow::PlanWorkflowState::Ready { .. });
        let draft_only = self.workflow.is_draft_update(&state);
        let changed = self.workflow.apply_snapshot(state);
        if !draft_only {
            self.session.settle_plan_state(self.workflow.snapshot());
        }
        if ready && changed {
            self.session.set_next_mode(SessionMode::Plan);
        }
        ready && changed
    }
}
pub fn ensemble_mode(workflow: EnsembleWorkflow) -> SessionMode {
    match workflow {
        EnsembleWorkflow::Plan => SessionMode::Plan,
        EnsembleWorkflow::Review => SessionMode::Build,
    }
}

pub const fn ensemble_role(workflow: EnsembleWorkflow) -> ModelRole {
    match workflow {
        EnsembleWorkflow::Plan => ModelRole::Plan,
        EnsembleWorkflow::Review => ModelRole::Review,
    }
}

pub const fn replacement_role(replacement: &TranscriptEditReplacement) -> ModelRole {
    match replacement {
        TranscriptEditReplacement::Message { mode, .. }
        | TranscriptEditReplacement::Skill { mode, .. } => role_for_mode(*mode),
        TranscriptEditReplacement::Ensemble { workflow, .. } => ensemble_role(*workflow),
    }
}

/// Renderers derive their own decoration from this shared live-tail projection.
pub enum ConversationTail<'a> {
    None,
    Compacting {
        trigger: CompactionTrigger,
        elapsed: Duration,
    },
    Waiting {
        elapsed: Duration,
    },
    Streaming {
        message: &'a Message,
        elapsed: Duration,
    },
    Retrying {
        notice: &'a RetryNotice,
        countdown: RetryCountdown,
        retrying_for: Duration,
        elapsed: Duration,
    },
}
impl SessionModel {
    pub fn scope(&self) -> PaneScope {
        self.scope
    }
    pub fn set_scope(&mut self, scope: PaneScope) {
        self.scope = scope;
        if let Some(role) = scope.model_role_override() {
            self.session.reconcile_inspect_role(role);
        }
    }
    pub fn observe_clock(&mut self, now: Instant) {
        self.session.observe_clock(now);
    }
    pub fn apply_stream(&mut self, stream: zevria_session_api::SessionStreamState) -> Reduction {
        let turn_id = stream.turn_id;
        self.observe_display_attempt(turn_id, stream.attempt.as_deref());
        if stream.message.is_none() && stream.attempt.is_none() {
            let _ = self.session.clear_stream(turn_id);
        } else if self.session.preview_progress(turn_id) {
            if let Some(attempt) = stream.attempt {
                self.conversation.update_native_attempt(
                    Arc::unwrap_or_clone(attempt),
                    self.session.call_header(),
                );
            } else if let Some(message) = stream
                .message
                .map(Arc::unwrap_or_clone)
                .and_then(conversation::without_tool_calls)
            {
                self.session.stream(turn_id, message);
            }
        }
        Reduction::default()
    }
    fn observe_display_attempt(
        &mut self,
        turn: TurnId,
        attempt: Option<&zevria_content::ResponseAttempt>,
    ) {
        let Some(header) = self
            .session
            .call_header()
            .filter(|_| self.session.accepts_active(turn))
        else {
            return;
        };
        match attempt {
            Some(attempt) => {
                if let Some(prior) = self
                    .display_attempt
                    .as_mut()
                    .filter(|prior| prior.id == attempt.id)
                {
                    if prior.header == header && attempt.revision > prior.revision {
                        prior.revision = attempt.revision;
                        prior.open = !attempt.outcome.is_terminal();
                    }
                } else if !attempt.outcome.is_terminal()
                    && attempt.has_display()
                    && attempt.validate().is_ok()
                {
                    self.display_attempt = Some(DisplayAttempt {
                        header,
                        id: attempt.id.clone(),
                        revision: attempt.revision,
                        open: true,
                    });
                }
            }
            None => {
                if let Some(prior) = &mut self.display_attempt {
                    prior.open = false;
                }
            }
        }
    }

    pub fn live_attempt_header(&self) -> Option<NativeHeader> {
        let attempt = self.display_attempt.as_ref()?;
        (attempt.open
            && self.session.has_turn_work()
            && self.session.call_header() == Some(attempt.header))
        .then_some(attempt.header)
    }

    pub fn unsaved_blocks(&self) -> &HashSet<(ProjectionEpoch, PresentationBlockId)> {
        &self.unsaved_blocks
    }

    /// Retain a readable message-only partial on a correlated terminal update.
    /// Attempt-backed output is already durable and must not be copied here.
    pub fn retain_unsaved_partial(&mut self, event: &SessionEvent) {
        let turn = match event {
            SessionEvent::Turn(
                TurnEvent::Failed { turn_id, .. } | TurnEvent::Cancelled { turn_id },
            ) => *turn_id,
            _ => return,
        };
        if !self.accepts_terminal(turn) {
            return;
        }
        let ConversationTail::Streaming { message, .. } = self.tail(self.session.observed_at())
        else {
            return;
        };
        let Some(HistoryEntry::Conversation(preview)) =
            HistoryEntry::from_message(message.clone(), ToolCallStatus::Finished)
        else {
            return;
        };
        if !preview
            .blocks
            .iter()
            .any(|block| block.visible(false) && !block.primary_copy().trim().is_empty())
        {
            return;
        }
        let message = message.clone();
        let before = self.conversation.history().len();
        self.conversation.commit_response(
            message,
            None,
            ToolCallStatus::Finished,
            self.session.call_header(),
        );
        let epoch = self.conversation.epoch();
        for entry in &self.conversation.history()[before..] {
            if let HistoryEntry::Conversation(entry) = entry {
                self.unsaved_blocks
                    .extend(entry.blocks.iter().map(|block| (epoch, block.id)));
            }
        }
    }

    fn commit_edit(&mut self, edit: PendingEdit) -> ConversationChange {
        let change = self
            .conversation
            .commit_edit(edit.target_index, edit.checkpoint);
        if self.scope.is_root() {
            // Native blocks already own the original correlated call values. Do
            // not retain a second transcript or an unbounded history index.
            use zevria_transcript::command_history::{JobEvidence, project_evidence};
            let mut evidence = Vec::new();
            for entry in self.conversation.history() {
                match entry {
                    HistoryEntry::JobNotice(notice, _) => {
                        evidence.push(JobEvidence::Notice(notice))
                    }
                    HistoryEntry::Conversation(entry) => {
                        for block in &entry.blocks {
                            if let Some((call, state)) = block.native_tool()
                                && let (Some(result), Some(metadata)) =
                                    (&state.result, &state.metadata)
                            {
                                evidence.push(JobEvidence::Result(call, result, metadata));
                            }
                        }
                    }
                    _ => {}
                }
            }
            self.jobs
                .replace_history(project_evidence(&evidence).records);
        }
        change
    }

    pub fn restore_transcript(&mut self, items: Vec<TranscriptItem>) {
        self.session.reset_for_restore();
        self.jobs.disconnect();
        self.stopped_with_jobs = false;
        if self.scope.is_root() {
            let history = zevria_transcript::command_history::command_history(&items);
            self.jobs.replace_history(history.records);
        }
        self.is_linked_build = items.iter().any(|item| {
            matches!(
                item.plan_record(),
                Some(zevria_workflow::PlanRecord::Handoff { .. })
            )
        });
        self.has_implementation_approval = items
            .iter()
            .filter_map(TranscriptItem::plan_record)
            .any(zevria_workflow::PlanRecord::is_implementation_approval);
        self.display_attempt = None;
        self.unsaved_blocks.clear();
        self.workflow.reset();
        self.pending_edit = None;
        self.pending_prompt = None;
        self.accepted_prompt_paint = None;
        self.continuation_offer = None;
        self.conversation.restore(items);
    }
    pub fn restore(&mut self, input: RestorationInput) {
        self.restore_transcript(input.items);
        self.model_profiles = Arc::new(ConfiguredModelProfiles::from_iter(input.model_profiles));
        for role in ModelRole::ALL {
            self.session
                .install_reasoning(role, input.reasoning[role.index()]);
            self.session
                .install_service_tier(role, input.service_tiers[role.index()]);
        }
        for snapshot in input.contexts {
            self.session.install_model(
                snapshot.model_role,
                snapshot.profile.clone(),
                Some(snapshot),
            );
        }
        self.apply_plan_snapshot(input.workflow);
        self.workflow
            .set_fresh_handoff_pending(input.fresh_handoff_pending);
        self.apply_selected_mode(input.selected_mode);
        self.session.set_persistence_error(input.persistence_error);
        if let Some(work) = input.opening_work {
            // The host already queued this command. Register its owner before
            // consuming any buffered events, including pre-acceptance failures.
            let registered = self.begin_opening_work(work);
            debug_assert!(registered, "restoration starts with an idle root");
        }
    }
    pub fn apply_selected_mode(&mut self, mode: SessionMode) {
        if self.scope.is_root() {
            self.session.set_next_mode(
                if matches!(self.workflow.snapshot(), PlanWorkflowState::Ready { .. }) {
                    SessionMode::Plan
                } else {
                    mode
                },
            );
        }
    }
    pub fn begin_operation(
        &mut self,
        kind: OperationKind,
        mode: SessionMode,
        role: ModelRole,
    ) -> bool {
        if (self.scope.is_root()
            || matches!(self.scope, PaneScope::SideChat { .. })
                && matches!(kind, OperationKind::Submit | OperationKind::TranscriptEdit))
            && self.session.begin_operation(kind, mode, role)
        {
            // Management can leave eligibility unchanged (and hence produce no
            // new advertisement). Only turn dispatch consumes the local offer.
            if !kind.is_management() {
                self.continuation_offer = None;
            }
            true
        } else {
            false
        }
    }
    pub(crate) fn admits_work(&self) -> bool {
        (self.scope.is_root() || matches!(self.scope, PaneScope::SideChat { .. }))
            && !self.is_busy()
            && !matches!(self.workflow.snapshot(), PlanWorkflowState::Ready { .. })
    }
    pub fn continue_after_jobs(&mut self) -> Option<TurnCommand> {
        let mode = self.next_mode();
        if !self.admits_work()
            || !self.session.is_quiescent()
            || self.pending_edit.is_some()
            || self.workflow.dialog().is_some()
            || self.continuation_offer != Some(mode)
        {
            return None;
        }
        self.begin_operation(OperationKind::JobContinuation, mode, role_for_mode(mode))
            .then_some(TurnCommand::ContinueAfterJobs { mode })
    }

    pub fn ready_revision_target(&self) -> Option<PlanVersion> {
        if !self.scope.is_root() || self.is_busy() || self.workflow.dialog().is_some() {
            return None;
        }
        match self.workflow.snapshot() {
            PlanWorkflowState::Ready { artifact } => Some(artifact.version),
            _ => None,
        }
    }
    pub fn submit(&mut self, text: UserPrompt, behavior: RequestBehavior) -> Option<TurnCommand> {
        if let Some(expected) = self.ready_revision_target() {
            if behavior != RequestBehavior::Standard {
                return None;
            }
            self.stage_prompt(&text, SessionMode::Plan)?;
            return Some(TurnCommand::RevisePlanWithMessage { expected, text });
        }
        self.submit_in_mode(text, behavior, self.next_mode())
    }
    pub fn submit_in_mode(
        &mut self,
        text: UserPrompt,
        behavior: RequestBehavior,
        mode: SessionMode,
    ) -> Option<TurnCommand> {
        if !self.admits_work() {
            return None;
        }
        self.stage_prompt(&text, mode)?;
        Some(TurnCommand::Submit {
            text,
            mode,
            behavior,
            references: Vec::new(),
        })
    }
    fn stage_prompt(&mut self, prompt: &UserPrompt, mode: SessionMode) -> Option<()> {
        if prompt.is_blank()
            || !self.begin_operation(OperationKind::Submit, mode, role_for_mode(mode))
        {
            return None;
        }
        self.pending_prompt = Some(PromptPreview::new(prompt));
        Some(())
    }
    pub fn pending_prompt(&self) -> Option<&PromptPreview> {
        self.pending_prompt.as_ref()
    }
    pub(crate) fn set_pending_prompt_references(
        &mut self,
        references: &[zevria_foundation::SideChatReferenceAttachment],
    ) {
        if let Some(preview) = &mut self.pending_prompt {
            preview.references = references.to_vec();
        }
    }
    pub fn accepted_prompt_paint(&self) -> Option<(usize, &PromptPaint)> {
        let (index, id, paint) = self.accepted_prompt_paint.as_ref()?;
        if paint.is_painted() {
            return None;
        }
        let HistoryEntry::Conversation(entry) = self.conversation.history().get(*index)? else {
            return None;
        };
        (entry.blocks.first()?.id == *id).then_some((*index, paint))
    }
    pub fn begin_mcp_prompt(&mut self, mode: SessionMode) -> bool {
        self.admits_work() && self.begin_operation(OperationKind::Submit, mode, role_for_mode(mode))
    }

    pub fn invoke_skill(
        &mut self,
        name: zevria_instructions::SkillName,
        args: UserPrompt,
    ) -> Option<TurnCommand> {
        if let Some(expected) = self.ready_revision_target() {
            return self
                .begin_operation(OperationKind::Skill, SessionMode::Plan, ModelRole::Plan)
                .then_some(TurnCommand::RevisePlanWithSkill {
                    expected,
                    name,
                    args,
                });
        }
        self.invoke_skill_in_mode(name, args, self.next_mode())
    }
    pub fn invoke_skill_in_mode(
        &mut self,
        name: zevria_instructions::SkillName,
        args: UserPrompt,
        mode: SessionMode,
    ) -> Option<TurnCommand> {
        if !self.admits_work() {
            return None;
        }
        self.begin_operation(OperationKind::Skill, mode, role_for_mode(mode))
            .then_some(TurnCommand::InvokeSkill { name, args, mode })
    }
    pub fn compact(&mut self) -> Option<TurnCommand> {
        if !self.admits_work() {
            return None;
        }
        let mode = self.next_mode();
        self.begin_operation(OperationKind::ManualCompaction, mode, role_for_mode(mode))
            .then_some(TurnCommand::Compact { mode })
    }
    pub fn run_ensemble(
        &mut self,
        workflow: EnsembleWorkflow,
        prompt: UserPrompt,
    ) -> Option<TurnCommand> {
        if !self.admits_work() || prompt.is_blank() {
            return None;
        }
        self.begin_operation(
            OperationKind::Ensemble,
            ensemble_mode(workflow),
            ensemble_role(workflow),
        )
        .then_some(TurnCommand::RunEnsemble { workflow, prompt })
    }
    pub fn resolve_plan(
        &mut self,
        expected: PlanVersion,
        decision: PlanDecision,
    ) -> Option<TurnCommand> {
        self.begin_operation(
            OperationKind::plan_decision(expected, decision),
            SessionMode::Plan,
            ModelRole::Plan,
        )
        .then_some(TurnCommand::ResolvePlan { expected, decision })
    }
    pub fn request_implementation_review(&mut self) -> Option<TurnCommand> {
        (self.admits_work()
            && self.next_mode() == SessionMode::Build
            && self.is_linked_build()
            && self.begin_operation(
                OperationKind::ImplementationReviewRequest,
                SessionMode::Build,
                ModelRole::Build,
            ))
        .then_some(TurnCommand::RequestImplementationReview)
    }

    pub fn request_implementation_fix(&mut self) -> Option<TurnCommand> {
        (self.admits_work()
            && self.next_mode() == SessionMode::Plan
            && self.begin_operation(
                OperationKind::ImplementationFixRequest,
                SessionMode::Plan,
                ModelRole::Plan,
            ))
        .then_some(TurnCommand::FixImplementation)
    }

    pub fn begin_routed_implementation_turn(&mut self, command: &TurnCommand) -> bool {
        if !self.admits_work() || self.next_mode() != command.mode() {
            return false;
        }
        match command.opening_work() {
            Some(OpeningWork::PlanHandoff) | None => false,
            Some(work) => self.begin_opening_work(work),
        }
    }

    fn begin_opening_work(&mut self, work: OpeningWork) -> bool {
        let kind = match work {
            OpeningWork::PlanHandoff => OperationKind::AuthoritativePlanHandoff,
            OpeningWork::ImplementationReview => OperationKind::AuthoritativeImplementationReview,
            OpeningWork::ImplementationFix => OperationKind::AuthoritativeImplementationFix,
        };
        self.begin_operation(kind, work.mode(), role_for_mode(work.mode()))
    }
    pub fn stage_edit(&mut self, target_index: usize) {
        self.pending_edit = Some(PendingEdit {
            target_index,
            checkpoint: None,
        });
    }
    pub fn edit_transcript(
        &mut self,
        edit: TranscriptEdit,
        target_index: usize,
    ) -> Option<TurnCommand> {
        if matches!(self.scope, PaneScope::SideChat { .. })
            && !matches!(&edit,
                TranscriptEdit { target: TranscriptEditTarget::PromptOrdinal(_), replacement:
                    TranscriptEditReplacement::Message { mode, behavior: RequestBehavior::SideChat, references, .. }
                } if *mode == self.next_mode() && references.is_empty()
            )
        {
            return None;
        }
        if !self.admits_work()
            || !self.begin_operation(
                OperationKind::TranscriptEdit,
                edit.replacement.mode(),
                replacement_role(&edit.replacement),
            )
        {
            return None;
        }
        self.stage_edit(target_index);
        Some(TurnCommand::EditTranscript(edit))
    }
    /// Stage the same display cut as a root edit, but only expose a local
    /// ordinal to the supervisor. The host owns the fork's request policy.
    pub fn edit_side_question(
        &mut self,
        target: TranscriptEditTarget,
        target_index: usize,
        block: PresentationBlockId,
        text: UserPrompt,
    ) -> Option<SideChatCommand> {
        let PaneScope::SideChat { id, .. } = self.scope else {
            return None;
        };
        let TranscriptEditTarget::PromptOrdinal(prompt_ordinal) = target else {
            return None;
        };
        let selection = self
            .conversation
            .selection_for_identity(target_index, block)?;
        if selection.history_index != target_index
            || text.is_blank()
            || self.conversation.recallable_selection(selection)?.1 != target
        {
            return None;
        }
        let TurnCommand::EditTranscript(TranscriptEdit {
            replacement: TranscriptEditReplacement::Message { text, .. },
            ..
        }) = self.edit_transcript(
            TranscriptEdit {
                target,
                replacement: TranscriptEditReplacement::Message {
                    text,
                    mode: self.next_mode(),
                    behavior: RequestBehavior::SideChat,
                    references: Vec::new(),
                },
            },
            target_index,
        )?
        else {
            unreachable!()
        };
        Some(SideChatCommand::Edit {
            id,
            prompt_ordinal,
            text,
        })
    }

    pub fn select_mode(&mut self, mode: SessionMode) -> Option<ManagementCommand> {
        if !self.admits_work() || self.workflow.dialog().is_some() {
            return None;
        }
        let request_id = crate::outbox::RequestIdAllocator::allocate("mode-");
        if !self.session.begin_mode_selection(request_id.clone(), mode) {
            return None;
        }
        Some(ManagementCommand::SetMode { request_id, mode })
    }
    fn accept_mode_selection(
        &mut self,
        request_id: &str,
        result: ModeSelectionResult,
    ) -> Option<ModeSelectionSettled> {
        let (pending_id, requested) = self.session.mode_selection()?;
        if !self.scope.is_root()
            || pending_id != request_id
            || matches!(&result, ModeSelectionResult::Accepted { mode, .. } if *mode != requested)
        {
            return None;
        }
        self.session.finish_mode_management();
        match &result {
            ModeSelectionResult::Accepted { mode, .. } => self.apply_selected_mode(*mode),
            ModeSelectionResult::Rejected { code, message } => self
                .conversation
                .push_error(format!("Mode selection rejected ({code}): {message}")),
        }
        Some(ModeSelectionSettled {
            request_id: request_id.to_string(),
            result,
        })
    }
    /// Settle a stopped side actor without adding an unpersisted transcript row.
    pub fn stop_side_turn(&mut self) {
        if matches!(self.scope, PaneScope::SideChat { .. }) {
            self.interrupt_turn();
            self.session.observe_engine_idle();
        }
    }

    /// End the local turn projection without sending a command or adding a
    /// synthetic transcript entry when the owning workspace stops the pane.
    pub fn interrupt_turn(&mut self) {
        if self
            .finish_turn(self.active_turn_id().unwrap_or(TurnId::new(0)))
            .is_some()
        {
            self.conversation.interrupt_executing_tool_calls();
        }
    }

    pub fn disconnected(&mut self) -> Reduction {
        self.session.set_mcp_loading(false);
        self.jobs.disconnect();
        self.stopped_with_jobs = false;
        if let Some((id, _)) = self.session.mode_selection() {
            let id = id.to_owned();
            return Reduction {
                mode_selection: self.accept_mode_selection(
                    &id,
                    ModeSelectionResult::Rejected {
                        code: "engine_stopped".into(),
                        message: "The session engine stopped before acknowledging mode selection."
                            .into(),
                    },
                ),
                ..Default::default()
            };
        }
        self.session.finish_model_management();
        // Finish even an unpromoted pending turn; management has no cancel target.
        if self.session.cancel_target().is_some() {
            return self.reduce(SessionEvent::Turn(TurnEvent::Failed {
                turn_id: self.active_turn_id().unwrap_or(TurnId::new(0)),
                error: "The session engine stopped.".into(),
            }));
        }
        Reduction::default()
    }
    pub fn cancel(&self) -> Option<ControlCommand> {
        if !self.scope.is_root() {
            return None;
        }
        self.session
            .cancel_target()
            .map(|turn_id| ControlCommand::CancelTurn { turn_id })
    }
    pub fn is_busy(&self) -> bool {
        self.session.is_busy()
    }
    pub fn is_linked_build(&self) -> bool {
        self.is_linked_build
    }

    pub fn has_implementation_approval(&self) -> bool {
        self.has_implementation_approval
    }

    pub fn command_context(&self) -> crate::command::CommandContext {
        crate::command::CommandContext {
            mode: self.next_mode(),
            is_linked_build: self.is_linked_build(),
            has_implementation_approval: self.has_implementation_approval(),
        }
    }

    pub fn next_mode(&self) -> SessionMode {
        self.session.next_mode()
    }
    pub fn display_role(&self) -> ModelRole {
        self.session.display_role(self.scope.model_role_override())
    }
    pub fn active_turn_id(&self) -> Option<TurnId> {
        self.session.active_id()
    }
    pub fn accepts_progress(&self, id: TurnId) -> bool {
        self.session.accepts_progress(id)
    }
    pub fn accepts_terminal(&self, id: TurnId) -> bool {
        self.session.accepts_terminal(id)
    }
    pub fn header_timings(
        &self,
        now: Instant,
    ) -> impl Iterator<Item = (NativeHeader, conversation::HeaderTime)> + '_ {
        self.conversation.header_timings(now)
    }
    pub fn install_model(
        &mut self,
        role: ModelRole,
        context: &zevria_foundation::ModelContextPolicy,
        snapshot: Option<zevria_model::ContextTokenSnapshot>,
    ) {
        Arc::make_mut(&mut self.model_profiles).set(role, context.profile.clone());
        self.session
            .install_model(role, context.profile.clone(), snapshot);
    }
    pub fn install_reasoning(&mut self, role: ModelRole, level: ReasoningLevel) {
        self.session.install_reasoning(role, level);
    }
    /// Called only after the picker has validated request/mode/scope/target
    /// correlation. Raw ModelsResult events deliberately do nothing in reduce.
    /// Same-profile settings changes retain conversation identity and telemetry.
    pub fn install_validated_model_result(
        &mut self,
        result: &zevria_model::models::ModelManagementResult,
    ) {
        use zevria_model::models::ModelManagementResult;
        if !self.scope.is_root() {
            return;
        }
        if let ModelManagementResult::Changed {
            role,
            context,
            reasoning_level,
            service_tier,
            snapshot,
            ..
        } = result
        {
            self.install_reasoning(*role, *reasoning_level);
            self.session.install_service_tier(*role, *service_tier);
            if self.model_profiles.get(*role) != Some(&context.profile) || snapshot.is_some() {
                self.install_model(*role, context, snapshot.clone());
            }
        }
    }
    pub fn model_selection_available(&self) -> Result<(), &'static str> {
        if !self.scope.is_root() {
            return Err("Return to the root conversation to change models.");
        }
        if self.pending_edit.is_some()
            || self.session.has_deferred_model_picker()
            || (self.is_busy() && self.session.model_change_turn().is_none())
        {
            return Err("Wait for the current operation to finish before changing models.");
        }
        if self.session.persistence_error().is_some() {
            return Err("Resolve the session saving error before changing models.");
        }
        if matches!(self.workflow.snapshot(), PlanWorkflowState::Ready { .. })
            || self.workflow.dialog().is_some()
        {
            return Err("Resolve the pending Plan before changing models.");
        }
        Ok(())
    }

    pub fn begin_model_management(&mut self) -> Option<SessionMode> {
        self.model_selection_available().ok()?;
        if let Some((_, mode)) = self.session.model_change_turn() {
            self.session.begin_deferred_model_picker();
            return Some(mode);
        }
        let mode = self.next_mode();
        self.session
            .begin_operation(OperationKind::ModelManagement, mode, role_for_mode(mode))
            .then_some(mode)
    }
    pub fn session_models(&self) -> anyhow::Result<zevria_model::models::SessionModels> {
        use zevria_model::models::{ModelSelection, SessionModels, mode_role};
        anyhow::ensure!(
            self.scope.is_root(),
            "only the root owns session model selections"
        );
        let selection = |mode| -> anyhow::Result<ModelSelection> {
            let role = mode_role(mode);
            let profile = self.model_profiles.get(role).ok_or_else(|| {
                anyhow::anyhow!("cannot replace session: missing committed {mode} model profile")
            })?;
            let reasoning = self.session.reasoning(role).ok_or_else(|| {
                anyhow::anyhow!("cannot replace session: missing committed {mode} reasoning level")
            })?;
            Ok(ModelSelection::new(profile.clone(), reasoning)
                .with_service_tier(self.session.service_tier(role)))
        };
        SessionModels::new(
            selection(SessionMode::Build)?,
            selection(SessionMode::Plan)?,
        )
    }
    pub fn tail(&self, now: Instant) -> ConversationTail<'_> {
        ConversationTail::observe(&self.session, now)
    }
}
impl<'a> ConversationTail<'a> {
    pub fn observe(session: &'a SessionState, now: Instant) -> Self {
        let elapsed = session.elapsed().unwrap_or_default();
        match session.activity() {
            SessionActivity::Idle | SessionActivity::Managing(_) => ConversationTail::None,
            SessionActivity::PendingTurn(pending)
                if pending.kind == OperationKind::ManualCompaction =>
            {
                ConversationTail::Compacting {
                    trigger: CompactionTrigger::Manual,
                    elapsed,
                }
            }
            SessionActivity::PendingTurn(pending) if pending.kind.is_plan_decision() => {
                ConversationTail::None
            }
            SessionActivity::PendingTurn(_) => ConversationTail::Waiting { elapsed },
            SessionActivity::ActiveTurn(active) => match &active.phase {
                ActivePhase::Compacting { trigger, .. } => ConversationTail::Compacting {
                    trigger: *trigger,
                    elapsed,
                },
                ActivePhase::AwaitingStart | ActivePhase::Running(TurnTail::Waiting) => {
                    ConversationTail::Waiting { elapsed }
                }
                ActivePhase::Running(TurnTail::Streaming(message)) => {
                    ConversationTail::Streaming { message, elapsed }
                }
                ActivePhase::Running(TurnTail::Retrying(notice)) => ConversationTail::Retrying {
                    notice,
                    countdown: notice.countdown(now),
                    retrying_for: notice.recovery_remaining(now),
                    elapsed,
                },
            },
        }
    }
}
