//! Event orchestration.

use super::*;
use std::path::PathBuf;

/// Correlated authoritative outcome of an idle-only root mode selection.
/// New-session metadata remains in memory until the first saved conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModeSelectionResult {
    Accepted { mode: SessionMode, changed: bool },
    Rejected { code: String, message: String },
}

impl ModeSelectionResult {
    pub fn rejected(code: &str, message: impl Into<String>) -> Self {
        Self::Rejected {
            code: code.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandControlResult {
    Inspected(Vec<CommandJobView>),
    Accepted(CommandJobSnapshot),
    Rejected { message: String },
}

/// Provider-neutral events consumed by frontends.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    Turn(TurnEvent),
    Subtask(SubtaskEvent),
    SideChat(SideChatEvent),
    Ensemble(EnsembleEvent),
    Plan(PlanEvent),
    Manage(ManagementEvent),
    Job(JobEvent),
    Question(QuestionEvent),
    /// Transcript persistence health changed. A degraded session remains
    /// inspectable but rejects new work until its complete in-memory history
    /// can be atomically repaired.
    PersistenceChanged {
        path: PathBuf,
        error: Option<String>,
    },
    /// Opt-in, non-fencing ordering barrier after dispatched turn work has
    /// published all lifecycle events and no more turn work is queued. This
    /// frontend-only metadata has no presentation content and is never persisted.
    EngineIdle,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TurnEvent {
    /// The user message has been accepted into local history and transcript
    /// persistence has been attempted.
    Started {
        turn_id: TurnId,
        message: Message,
        mode: SessionMode,
        references: Vec<SideChatReferenceAttachment>,
        file_selections: zevria_foundation::FileSelections,
    },
    /// The final assistant response for the user turn.
    Completed {
        turn_id: TurnId,
        message: Message,
        attempt_id: Option<String>,
    },
    /// Work completed with an existing durable presentation (a recovered
    /// response or a typed fix result). Unlock without appending a message.
    Recovered { turn_id: TurnId },
    /// The user turn failed after retaining all completed local work.
    Failed { turn_id: TurnId, error: String },
    /// Refused before durable acceptance. No transcript error row exists.
    Rejected { turn_id: TurnId, error: String },
    /// The user cancelled the turn after retaining all completed work.
    Cancelled { turn_id: TurnId },
    /// A completed assistant tool-call message.
    Intermediate {
        turn_id: TurnId,
        message: Message,
        attempt_id: Option<String>,
    },
    /// A correlated tool-result batch plus display-only metadata.
    ToolResults {
        turn_id: TurnId,
        message: Message,
        metadata: Vec<ToolResultMetadata>,
    },
    /// Display-only activity for one running local web search. Never persisted.
    WebSearchProgress {
        turn_id: TurnId,
        call_id: String,
        activity: Vec<HostedActivity>,
    },
    /// One model/tool-loop dispatch is beginning. `call` is 1-based and
    /// restarts for each turn's loop, counting invocations of the provider's
    /// `complete` method, not individual tools or network requests. Provider
    /// retries/continuations and compaction requests do not advance it.
    ModelCallStarted { turn_id: TurnId, call: usize },
    /// Independent response presentation; never an executable call or text fence.
    ResponseAttemptUpdated {
        turn_id: TurnId,
        attempt: Box<crate::ResponseAttempt>,
    },
    /// A manual or automatic checkpoint request is in flight.
    CompactionStarted {
        turn_id: TurnId,
        trigger: CompactionTrigger,
    },
    /// A checkpoint was durably installed and now controls model history.
    CompactionCompleted {
        turn_id: TurnId,
        trigger: CompactionTrigger,
        backend: CompactionBackend,
    },
    /// An accepted workflow action explicitly selected a mode. Management uses
    /// only ModeResult so stale/cancelled replies cannot act as workflow traffic.
    ModeChanged { mode: SessionMode },
    /// Token accounting for the most recently completed model response —
    /// including intra-turn tool-loop responses, so a frontend can show live
    /// prompt-cache effectiveness.
    UsageUpdated {
        turn_id: TurnId,
        usage: TokenUsage,
        profile: ModelProfileRef,
        model_role: ModelRole,
        input_token_limit: u64,
        context_window_tokens: u64,
    },
    /// Projected input accounting for the next complete provider request.
    ContextUsageUpdated {
        turn_id: TurnId,
        snapshot: Box<ContextTokenSnapshot>,
    },
    /// Transient completion networking metadata, never assistant/model input.
    NetworkStatus {
        turn_id: TurnId,
        call: usize,
        attempt: usize,
        transport: NetworkTransport,
        status: NetworkStatus,
    },
    /// The provider lost its connection mid-turn and is reconnecting; the
    /// turn is still in flight. Frontends should show a transient status,
    /// not a failure.
    Retrying {
        turn_id: TurnId,
        call: usize,
        /// The upcoming attempt, including the initial request as attempt 1.
        attempt: usize,
        /// Delay before the next recovery attempt; zero means immediate reconnect.
        retry_after: std::time::Duration,
        /// Recovery time remaining when the upcoming attempt starts.
        retrying_for: std::time::Duration,
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum SubtaskEvent {
    /// A subtask launch was queued; emitted by the launcher before the
    /// blocking tool call starts waiting, so the frontend row can open the
    /// live child immediately.
    Launched {
        turn_id: TurnId,
        /// The real outer tool call correlation, shared by all entries.
        call_id: String,
        /// Zero-based position in the launch_subtasks input array.
        entry_index: usize,
        descriptor: Box<SubtaskDescriptor>,
    },
    /// A forwarded event from one child subsession. Never touches the root
    /// pane's streaming or busy state.
    Session {
        id: SubtaskId,
        event: Box<SessionEvent>,
    },
    /// A subtask lifecycle transition (Starting → Running → terminal).
    Status {
        turn_id: TurnId,
        id: SubtaskId,
        status: SubtaskStatus,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum EnsembleEvent {
    /// The compact ensemble command and one descriptor per configured worker
    /// have been durably accepted.
    Started {
        turn_id: TurnId,
        start: Box<EnsembleStart>,
        resumed: bool,
    },
    /// One normalized, inspectable ACP update. Worker transcript persistence
    /// happens before this publication.
    AgentRunUpdated {
        turn_id: TurnId,
        ensemble_run_id: EnsembleRunId,
        agent_run_id: AgentRunId,
        event: Box<AgentRunEvent>,
    },
    /// Reliable host review projection; never a lossy model preview.
    WorkerReviewUpdated {
        target: WorkerControlTarget,
        state: Box<WorkerReviewState>,
    },
    WorkerControlResult {
        result: Box<WorkerControlResult>,
    },
    /// Terminal provider-neutral worker outcome.
    AgentRunFinished {
        turn_id: TurnId,
        ensemble_run_id: EnsembleRunId,
        outcome: Box<AgentRunOutcome>,
    },
    /// Every worker is terminal and the bounded synthesis input is durable.
    ReportsReady {
        turn_id: TurnId,
        run_id: EnsembleRunId,
        agents: Vec<AgentRunSummary>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlanEvent {
    /// A semantic Build prompt backed by a typed handoff record rather than a
    /// user-authored message.
    HandoffStarted {
        turn_id: TurnId,
        handoff: Box<PlanHandoff>,
    },
    /// Authoritative Plan workflow snapshot after a live transition, not startup
    /// readiness. Draft saves also emit this immediately after ToolResults.
    /// Hosts seed restored state from `SessionEngine::plan_state`;
    /// frontends never infer it from assistant messages or turn completion.
    StateChanged { state: Box<PlanWorkflowState> },
    /// Whether this root has an outgoing approval in its effective history.
    /// Independent of any incoming Build handoff and the selected mode.
    ImplementationApprovalChanged { has_approval: bool },
    /// The transcript remains canonical, but its convenience Markdown
    /// projection could not be written after a draft save or publication.
    /// Draft warnings are deduplicated per plan until a later write succeeds.
    ProjectionWarning {
        version: PlanVersion,
        draft: Option<u32>,
        path: PathBuf,
        error: String,
    },
    /// The session manager must create a new session and deliver this through
    /// `TurnCommand::StartFromPlan` without converting it to text.
    FreshHandoffRequested { handoff: Box<PlanHandoff> },
    ImplementationReviewRequested {
        request: Box<ImplementationReviewRequest>,
    },
    ImplementationFixRequested {
        request: Box<ImplementationFixRequest>,
    },
    ImplementationReviewStarted {
        turn_id: TurnId,
        review_id: PlanReviewId,
        implementation_id: PlanImplementationId,
        build_session_id: String,
        prompt: String,
    },
    ImplementationReviewCompleted {
        turn_id: TurnId,
        review: Box<ImplementationReviewRecord>,
    },
    ImplementationFixStarted {
        turn_id: TurnId,
        fix_id: PlanFixId,
        review_id: PlanReviewId,
        implementation_id: PlanImplementationId,
        build_session_id: String,
        prompt: String,
    },
    ImplementationFixCompleted {
        turn_id: TurnId,
        fix_id: PlanFixId,
        review_id: PlanReviewId,
        implementation_id: PlanImplementationId,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ManagementEvent {
    ModeResult {
        request_id: String,
        result: ModeSelectionResult,
    },
    /// Correlated model management reply; Registered and ConfirmationRequired
    /// do not install a route or allow the next turn to dispatch.
    ModelsResult {
        request_id: String,
        result: Box<crate::models::ModelManagementResult>,
    },
    SkillsResult {
        request_id: String,
        result: Box<crate::skill::SkillManagementResult>,
    },
    /// Bounded invalidation only. Clients query metadata pages separately.
    SkillsChanged {
        revision: String,
        counts: crate::skill::SkillCatalogCounts,
    },
    /// Transient lazy-startup notice while the first prompt connects MCP servers.
    McpLoading { loading: bool, pending: usize },
    McpResult {
        request_id: String,
        result: Box<McpManagementResult>,
    },
    McpChanged {
        revision: String,
        connected: usize,
        total: usize,
        tool_count: usize,
        diagnostics: Vec<String>,
    },
}

/// Display-only evidence, in notice.jobs() order. Never part of the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobOutputDelivery {
    Included,
    NoNewOutput,
    BudgetOmitted,
    StatusOnly,
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobEvent {
    /// Runtime-only display state, independent of turn acceptance and persistence.
    Updated { job: Box<CommandJobSnapshot> },
    ControlResult {
        request_id: String,
        result: Box<CommandControlResult>,
    },
    /// Level-triggered root-only eligibility; never persisted or a stream fence.
    ContinuationChanged { mode: Option<SessionMode> },
    ContinuationStarted {
        turn_id: TurnId,
        mode: SessionMode,
        notice: Box<CommandJobNotice>,
        delivery: Vec<JobOutputDelivery>,
    },
    Reported {
        turn_id: TurnId,
        notice: Box<CommandJobNotice>,
        delivery: Vec<JobOutputDelivery>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum QuestionEvent {
    /// A blocking model tool is waiting for structured user input.
    Asked {
        turn_id: TurnId,
        request: QuestionRequest,
    },
    /// A previously announced question stopped waiting. Frontends must match
    /// both identities so a delayed close cannot remove a newer modal.
    Closed {
        turn_id: TurnId,
        request_id: QuestionRequestId,
    },
}

/// Latest coalesced streaming value for one root or child turn.
///
/// `revision` is transport-local ordering metadata assigned by the channel
/// that publishes this state. Relaying a child state through its parent
/// assigns a fresh parent-channel revision.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionStreamState {
    pub revision: u64,
    pub turn_id: TurnId,
    pub message: Option<Arc<Message>>,
    pub attempt: Option<Arc<crate::ResponseAttempt>>,
}

impl SessionStreamState {
    pub fn new(turn_id: TurnId, snapshot: crate::AssistantStreamSnapshot) -> Self {
        Self {
            revision: 0,
            turn_id,
            message: snapshot.message.map(Arc::new),
            attempt: snapshot.attempt.map(Arc::new),
        }
    }

    pub fn clear(turn_id: TurnId) -> Self {
        Self::new(turn_id, crate::AssistantStreamSnapshot::default())
    }
}

/// One lossy delivery of changed root and child streaming states.
///
/// A batch contains only targets whose latest state is newer than both their
/// most recently delivered state and their latest lifecycle fence.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionStreamBatch {
    pub root: Option<SessionStreamState>,
    pub subtasks: HashMap<SubtaskId, SessionStreamState>,
    pub side_chats: HashMap<SideChatId, SessionStreamState>,
    /// Changed accumulated ACP segments in transport sequence order. More
    /// than one segment from the same worker can be present when the consumer
    /// falls behind a thought-to-message transition.
    pub agent_runs: Vec<AgentRunStreamState>,
}

impl SessionStreamBatch {
    pub(super) fn is_empty(&self) -> bool {
        self.root.is_none()
            && self.subtasks.is_empty()
            && self.side_chats.is_empty()
            && self.agent_runs.is_empty()
    }
}

/// One lossy, accumulated ACP message/thought preview. `event` is always an
/// `AgentMessage` or `Thought`; the complete normalized deltas remain durable
/// in the worker JSONL transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentRunStreamState {
    pub revision: u64,
    pub turn_id: TurnId,
    pub ensemble_run_id: EnsembleRunId,
    pub agent_run_id: AgentRunId,
    pub event: Arc<AgentRunEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct AgentRunPreviewKey {
    pub(super) agent_run_id: AgentRunId,
    pub(super) segment_revision: u64,
}

/// The single ordered update contract exposed to session consumers.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionUpdate {
    /// Lossless, bounded, backpressured session lifecycle traffic.
    Lifecycle(SessionEvent),
    /// Lossy, coalesced streaming previews for only the changed panes.
    Streams(SessionStreamBatch),
}

impl From<SessionEvent> for SessionUpdate {
    fn from(event: SessionEvent) -> Self {
        Self::Lifecycle(event)
    }
}

impl From<SessionStreamState> for SessionUpdate {
    fn from(state: SessionStreamState) -> Self {
        Self::Streams(SessionStreamBatch {
            root: Some(state),
            ..SessionStreamBatch::default()
        })
    }
}

#[derive(Debug)]
pub(super) struct SequencedSessionEvent {
    pub(super) sequence: u64,
    pub(super) event: SessionEvent,
    is_hosted_activity_update: bool,
}

/// Full latest-value storage behind the watch channel. This stays private so
/// consumers cannot bypass lifecycle fencing by borrowing the watch value.
#[derive(Debug, Clone, Default)]
pub(super) struct SessionStreamSnapshot {
    pub(super) root: Option<SessionStreamState>,
    pub(super) subtasks: HashMap<SubtaskId, SessionStreamState>,
    pub(super) side_chats: HashMap<SideChatId, SessionStreamState>,
    pub(super) agent_runs: HashMap<AgentRunPreviewKey, AgentRunStreamState>,
    pub(super) active_agent_runs: HashMap<AgentRunId, AgentRunPreviewKey>,
}

#[derive(Clone)]
pub struct SessionEventSender {
    pub(super) lifecycle: mpsc::Sender<SequencedSessionEvent>,
    pub(super) streams: watch::Sender<SessionStreamSnapshot>,
    pub(super) sequence: Arc<Mutex<u64>>,
    hosted_actions: Arc<Mutex<std::collections::HashSet<(AgentRunId, String)>>>,
}

pub struct SessionEventReceiver {
    pub(super) lifecycle: mpsc::Receiver<SequencedSessionEvent>,
    pub(super) streams: watch::Receiver<SessionStreamSnapshot>,
    pub(super) stream_cleanup: watch::Sender<SessionStreamSnapshot>,
    pub(super) lifecycle_closed: bool,
    pub(super) streams_closed: bool,
    pub(super) streams_drained: bool,
    pub(super) stream_wake_pending: bool,
    pub(super) pending_lifecycle: Option<SequencedSessionEvent>,
    opening_events: std::collections::VecDeque<SequencedSessionEvent>,
    pub(super) root_fence: u64,
    pub(super) subtask_fences: HashMap<SubtaskId, u64>,
    side_chat_fences: HashMap<SideChatId, u64>,
    pub(super) agent_run_fences: HashMap<AgentRunId, u64>,
    pub(super) root_emitted: u64,
    pub(super) subtask_emitted: HashMap<SubtaskId, u64>,
    side_chat_emitted: HashMap<SideChatId, u64>,
    pub(super) agent_run_emitted: HashMap<AgentRunPreviewKey, u64>,
}

pub fn session_event_channel(capacity: usize) -> (SessionEventSender, SessionEventReceiver) {
    let (lifecycle_tx, lifecycle_rx) = mpsc::channel(capacity.max(1));
    let (stream_tx, stream_rx) = watch::channel(SessionStreamSnapshot::default());
    let sequence = Arc::new(Mutex::new(0));
    (
        SessionEventSender {
            lifecycle: lifecycle_tx,
            streams: stream_tx.clone(),
            sequence,
            hosted_actions: Default::default(),
        },
        SessionEventReceiver {
            lifecycle: lifecycle_rx,
            streams: stream_rx,
            stream_cleanup: stream_tx,
            lifecycle_closed: false,
            streams_closed: false,
            streams_drained: false,
            stream_wake_pending: false,
            pending_lifecycle: None,
            opening_events: Default::default(),
            root_fence: 0,
            subtask_fences: HashMap::new(),
            side_chat_fences: HashMap::new(),
            agent_run_fences: HashMap::new(),
            root_emitted: 0,
            subtask_emitted: HashMap::new(),
            side_chat_emitted: HashMap::new(),
            agent_run_emitted: HashMap::new(),
        },
    )
}

impl SessionEventSender {
    pub fn is_closed(&self) -> bool {
        self.lifecycle.is_closed()
    }

    pub async fn closed(&self) {
        self.lifecycle.closed().await;
    }

    pub async fn send(
        &self,
        event: SessionEvent,
    ) -> Result<(), mpsc::error::SendError<Box<SessionEvent>>> {
        let Some(event) = self.route_preview(event) else {
            return Ok(());
        };
        // Reserve capacity before sequencing; backpressure cannot hold an
        // ordering slot open or consume a sequence on failure.
        let Ok(permit) = self.lifecycle.reserve().await else {
            return Err(mpsc::error::SendError(Box::new(event)));
        };
        self.publish_lifecycle(permit, event);
        Ok(())
    }

    pub fn try_send(
        &self,
        event: SessionEvent,
    ) -> Result<(), mpsc::error::TrySendError<Box<SessionEvent>>> {
        let Some(event) = self.route_preview(event) else {
            return Ok(());
        };
        let permit = match self.lifecycle.try_reserve() {
            Ok(permit) => permit,
            Err(mpsc::error::TrySendError::Full(())) => {
                return Err(mpsc::error::TrySendError::Full(Box::new(event)));
            }
            Err(mpsc::error::TrySendError::Closed(())) => {
                return Err(mpsc::error::TrySendError::Closed(Box::new(event)));
            }
        };
        self.publish_lifecycle(permit, event);
        Ok(())
    }

    fn route_preview(&self, event: SessionEvent) -> Option<SessionEvent> {
        match event {
            SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
                turn_id,
                ensemble_run_id,
                agent_run_id,
                event,
            }) if matches!(
                *event,
                AgentRunEvent::AgentMessage { .. } | AgentRunEvent::Thought { .. }
            ) =>
            {
                self.agent_run_preview(turn_id, ensemble_run_id, agent_run_id, *event);
                None
            }
            event => Some(event),
        }
    }

    fn publish_lifecycle(
        &self,
        permit: mpsc::Permit<'_, SequencedSessionEvent>,
        event: SessionEvent,
    ) {
        self.publish_next(|sequence| {
            let is_hosted_activity_update = hosted_activity_update(
                &event,
                &mut self
                    .hosted_actions
                    .lock()
                    .expect("hosted activity index poisoned"),
            );
            if !is_hosted_activity_update && let Some(id) = agent_run_preview_boundary(&event) {
                // End the active segment without dropping its unread preview.
                self.streams
                    .send_if_modified(|snapshot| snapshot.active_agent_runs.remove(id).is_some());
            }
            permit.send(SequencedSessionEvent {
                sequence,
                event,
                is_hosted_activity_update,
            });
        });
    }

    pub fn stream_updated(&self, turn_id: TurnId, message: Message) {
        self.stream_snapshot(turn_id, message.into());
    }

    pub fn stream_snapshot(&self, turn_id: TurnId, value: crate::AssistantStreamSnapshot) {
        self.publish_root_stream(SessionStreamState::new(turn_id, value));
    }

    pub fn stream_cleared(&self, turn_id: TurnId) {
        self.publish_root_stream(SessionStreamState::clear(turn_id));
    }

    fn publish_root_stream(&self, mut state: SessionStreamState) {
        self.publish_next(|sequence| {
            state.revision = sequence;
            self.streams
                .send_modify(|snapshot| snapshot.root = Some(state));
        });
    }

    pub fn set_subtask_stream(&self, id: SubtaskId, mut state: SessionStreamState) {
        // Child revisions are meaningful only inside the child channel. The
        // relay is a new parent publication and therefore gets a new parent
        // sequence before it enters the parent's coalesced snapshot.
        self.publish_next(|sequence| {
            state.revision = sequence;
            self.streams.send_modify(|snapshot| {
                snapshot.subtasks.insert(id, state);
            });
        });
    }

    pub fn set_side_chat_stream(&self, id: SideChatId, mut state: SessionStreamState) {
        self.publish_next(|sequence| {
            state.revision = sequence;
            self.streams.send_modify(|snapshot| {
                snapshot.side_chats.insert(id, state);
            });
        });
    }

    pub fn agent_run_preview(
        &self,
        turn_id: TurnId,
        ensemble_run_id: EnsembleRunId,
        agent_run_id: AgentRunId,
        event: AgentRunEvent,
    ) {
        self.publish_next(|sequence| {
            self.streams.send_modify(|snapshot| {
                let active = snapshot.active_agent_runs.get(&agent_run_id).cloned();
                let continues_segment = active
                    .as_ref()
                    .and_then(|key| snapshot.agent_runs.get(key))
                    .is_some_and(|previous| agent_preview_segments_match(&previous.event, &event));
                let (key, previous) = if continues_segment {
                    let key = active.expect("a continuing segment has an active key");
                    let previous = snapshot
                        .agent_runs
                        .remove(&key)
                        .map(|state| Arc::unwrap_or_clone(state.event));
                    (key, previous)
                } else {
                    let key = AgentRunPreviewKey {
                        agent_run_id: agent_run_id.clone(),
                        segment_revision: sequence,
                    };
                    snapshot
                        .active_agent_runs
                        .insert(agent_run_id.clone(), key.clone());
                    (key, None)
                };
                let event = accumulate_agent_preview(previous, event);
                snapshot.agent_runs.insert(
                    key,
                    AgentRunStreamState {
                        revision: sequence,
                        turn_id,
                        ensemble_run_id,
                        agent_run_id,
                        event: Arc::new(event),
                    },
                );
            });
        });
    }

    /// Assign the next channel-local sequence and synchronously publish while
    /// still holding the sequencing lock. Callers reserve any asynchronous
    /// capacity first, so this lock is never held across an await.
    pub(super) fn publish_next(&self, publish: impl FnOnce(u64)) {
        let mut sequence = self
            .sequence
            .lock()
            .expect("session sequence lock poisoned");
        *sequence = sequence
            .checked_add(1)
            .expect("session update sequence overflow");
        publish(*sequence);
    }
}

impl SessionEventReceiver {
    /// Startup owns the only receiver until the reserved Build publishes. Drain
    /// even a one-slot transport through the admission event, retaining the
    /// original sequence numbers for normal frontend delivery and stream fencing.
    pub async fn wait_for_plan_handoff(&mut self) -> anyhow::Result<()> {
        while let Some(event) = self.lifecycle.recv().await {
            let admitted = match &event.event {
                SessionEvent::Plan(PlanEvent::HandoffStarted { .. }) => true,
                SessionEvent::Turn(
                    TurnEvent::Rejected { error, .. } | TurnEvent::Failed { error, .. },
                ) => {
                    anyhow::bail!("Plan handoff startup failed: {error}")
                }
                SessionEvent::Turn(TurnEvent::Cancelled { .. }) => {
                    anyhow::bail!("Plan handoff cancelled before publication")
                }
                SessionEvent::EngineIdle => break,
                _ => false,
            };
            self.opening_events.push_back(event);
            if admitted {
                return Ok(());
            }
        }
        anyhow::bail!("Build stopped before publishing its Plan handoff")
    }

    /// Receive the next lifecycle event or eligible coalesced stream batch.
    ///
    /// One lifecycle event is buffered so accumulated stream segments with a
    /// lower transport sequence can be delivered first. This preserves
    /// thought/message transitions across a burst without making individual
    /// ACP token deltas lossless.
    pub async fn recv(&mut self) -> Option<SessionUpdate> {
        loop {
            match self.try_recv() {
                Ok(update) => return Some(update),
                Err(mpsc::error::TryRecvError::Disconnected) => return None,
                Err(mpsc::error::TryRecvError::Empty) => {}
            }

            tokio::select! {
                biased;
                event = self.lifecycle.recv(), if !self.lifecycle_closed && self.pending_lifecycle.is_none() => {
                    match event {
                        Some(event) => self.pending_lifecycle = Some(event),
                        None => {
                            self.lifecycle_closed = true;
                            self.streams_closed = true;
                            self.stream_wake_pending = true;
                        }
                    }
                }
                changed = self.streams.changed(), if !self.streams_closed => {
                    if changed.is_err() {
                        self.streams_closed = true;
                    }
                    // `changed` marks the watch value seen. Preserve the wake
                    // until `try_recv` has rechecked lifecycle and folded the
                    // latest snapshot.
                    self.stream_wake_pending = true;
                }
            }
        }
    }

    pub fn try_recv(&mut self) -> Result<SessionUpdate, mpsc::error::TryRecvError> {
        loop {
            self.buffer_lifecycle();

            if !self.stream_wake_pending && !self.streams_drained {
                match self.streams.has_changed() {
                    Ok(true) => self.stream_wake_pending = true,
                    Ok(false) => {}
                    Err(_) => {
                        self.streams_closed = true;
                        // Fold the final value once even if closure and the
                        // last publication became observable together.
                        self.stream_wake_pending = true;
                    }
                }
            }
            // Close the race where lifecycle was published between the first
            // queue check and observing the watch revision.
            self.buffer_lifecycle();

            if let Some(sequence) = self.pending_lifecycle.as_ref().map(|event| event.sequence) {
                if self.stream_wake_pending
                    && let Some(batch) = self.take_stream_batch(Some(sequence))
                {
                    return Ok(SessionUpdate::Streams(batch));
                }
                let event = self
                    .pending_lifecycle
                    .take()
                    .expect("the pending lifecycle sequence came from this event");
                return Ok(self.lifecycle_update(event));
            }

            if self.stream_wake_pending {
                if let Some(batch) = self.take_stream_batch(None) {
                    return Ok(SessionUpdate::Streams(batch));
                }
                // Fenced or unchanged states make an empty batch. Keep
                // looking so closure is reported only after both sources are
                // drained.
                continue;
            }

            return if self.lifecycle_closed
                && self.pending_lifecycle.is_none()
                && self.streams_drained
            {
                Err(mpsc::error::TryRecvError::Disconnected)
            } else {
                Err(mpsc::error::TryRecvError::Empty)
            };
        }
    }

    pub(super) fn buffer_lifecycle(&mut self) {
        if self.lifecycle_closed || self.pending_lifecycle.is_some() {
            return;
        }
        if let Some(event) = self.opening_events.pop_front() {
            self.pending_lifecycle = Some(event);
            return;
        }
        match self.lifecycle.try_recv() {
            Ok(event) => self.pending_lifecycle = Some(event),
            Err(mpsc::error::TryRecvError::Empty) => {}
            Err(mpsc::error::TryRecvError::Disconnected) => {
                self.lifecycle_closed = true;
                self.streams_closed = true;
                self.stream_wake_pending = true;
            }
        }
    }

    pub(super) fn lifecycle_update(&mut self, event: SequencedSessionEvent) -> SessionUpdate {
        match &event.event {
            SessionEvent::SideChat(SideChatEvent::Session { id, event: inner })
                if fences_turn_preview(inner) =>
            {
                self.side_chat_fences.insert(*id, event.sequence);
            }
            SessionEvent::SideChat(SideChatEvent::Failed { id, .. }) => {
                self.side_chat_fences.insert(*id, event.sequence);
            }
            SessionEvent::SideChat(SideChatEvent::Unloaded { id }) => {
                self.side_chat_fences.remove(id);
                self.side_chat_emitted.remove(id);
                self.stream_cleanup.send_if_modified(|snapshot| {
                    if snapshot
                        .side_chats
                        .get(id)
                        .is_some_and(|state| state.revision <= event.sequence)
                    {
                        snapshot.side_chats.remove(id);
                        true
                    } else {
                        false
                    }
                });
            }
            SessionEvent::Subtask(SubtaskEvent::Status { id, status, .. })
                if status.is_terminal() =>
            {
                self.subtask_fences.remove(id);
                self.subtask_emitted.remove(id);
                self.stream_cleanup
                    .send_if_modified(|snapshot| snapshot.subtasks.remove(id).is_some());
            }
            SessionEvent::Subtask(SubtaskEvent::Session { event, .. })
                if !fences_turn_preview(event) => {}
            SessionEvent::Subtask(SubtaskEvent::Session { id, .. })
            | SessionEvent::Subtask(SubtaskEvent::Status { id, .. }) => {
                let fence = self.subtask_fences.entry(id.clone()).or_default();
                *fence = (*fence).max(event.sequence);
            }
            SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated { event: update, .. })
                if matches!(**update, AgentRunEvent::ResponseDisplay { .. }) => {}
            SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated { .. })
                if event.is_hosted_activity_update => {}
            SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated { agent_run_id, .. }) => {
                let fence = self
                    .agent_run_fences
                    .entry(agent_run_id.clone())
                    .or_default();
                *fence = (*fence).max(event.sequence);
                self.prune_agent_previews(agent_run_id, event.sequence);
            }
            SessionEvent::Ensemble(EnsembleEvent::AgentRunFinished { outcome, .. }) => {
                let id = &outcome.descriptor.id;
                self.agent_run_fences.remove(id);
                self.agent_run_emitted
                    .retain(|key, revision| &key.agent_run_id != id || *revision > event.sequence);
                // Publication already closed the active segment. A newer
                // segment may be queued for a later attempt of the same run.
                self.prune_agent_previews(id, event.sequence);
            }
            boundary if fences_turn_preview(boundary) => {
                self.root_fence = self.root_fence.max(event.sequence);
            }
            _ => {}
        }
        SessionUpdate::Lifecycle(event.event)
    }

    pub(super) fn prune_agent_previews(&self, agent_run_id: &AgentRunId, through_sequence: u64) {
        self.stream_cleanup.send_if_modified(|snapshot| {
            let before = snapshot.agent_runs.len();
            let active = snapshot.active_agent_runs.get(agent_run_id);
            snapshot.agent_runs.retain(|key, state| {
                &key.agent_run_id != agent_run_id
                    || state.revision > through_sequence
                    || active == Some(key)
            });
            before != snapshot.agent_runs.len()
        });
    }

    pub(super) fn take_stream_batch(
        &mut self,
        before_sequence: Option<u64>,
    ) -> Option<SessionStreamBatch> {
        let snapshot = self.streams.borrow_and_update();
        let mut batch = SessionStreamBatch::default();
        let mut deferred = false;
        let before_boundary =
            |revision: u64| before_sequence.is_none_or(|sequence| revision < sequence);

        if let Some(state) = &snapshot.root
            && state.revision > self.root_fence
            && state.revision > self.root_emitted
        {
            if before_sequence.is_none() {
                self.root_emitted = state.revision;
                batch.root = Some(state.clone());
            } else {
                deferred = true;
            }
        }

        for (id, state) in &snapshot.subtasks {
            let fence = self.subtask_fences.get(id).copied().unwrap_or_default();
            let emitted = self.subtask_emitted.get(id).copied().unwrap_or_default();
            if state.revision > fence && state.revision > emitted {
                if before_sequence.is_none() {
                    self.subtask_emitted.insert(id.clone(), state.revision);
                    batch.subtasks.insert(id.clone(), state.clone());
                } else {
                    deferred = true;
                }
            }
        }

        for (id, state) in &snapshot.side_chats {
            let fence = self.side_chat_fences.get(id).copied().unwrap_or_default();
            let emitted = self.side_chat_emitted.get(id).copied().unwrap_or_default();
            if state.revision > fence && state.revision > emitted {
                if before_sequence.is_none() {
                    self.side_chat_emitted.insert(*id, state.revision);
                    batch.side_chats.insert(*id, state.clone());
                } else {
                    deferred = true;
                }
            }
        }

        let mut agent_runs = Vec::new();
        for (key, state) in &snapshot.agent_runs {
            let fence = self
                .agent_run_fences
                .get(&key.agent_run_id)
                .copied()
                .unwrap_or_default();
            let emitted = self.agent_run_emitted.get(key).copied().unwrap_or_default();
            if state.revision > fence && state.revision > emitted {
                if before_boundary(state.revision) {
                    self.agent_run_emitted.insert(key.clone(), state.revision);
                    agent_runs.push(state.clone());
                } else {
                    deferred = true;
                }
            }
        }
        agent_runs.sort_by_key(|state| state.revision);
        batch.agent_runs = agent_runs;

        self.stream_wake_pending = deferred;
        if self.streams_closed && !deferred {
            self.streams_drained = true;
        }

        (!batch.is_empty()).then_some(batch)
    }
}

/// Only events that replace or delimit the turn preview fence its stream.
/// Parallel management and diagnostics must not hide a live preview.
fn fences_turn_preview(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::Turn(TurnEvent::Started { .. })
            | SessionEvent::Turn(TurnEvent::ModelCallStarted { .. })
            | SessionEvent::Turn(TurnEvent::Intermediate { .. })
            | SessionEvent::Turn(TurnEvent::ToolResults { .. })
            | SessionEvent::Turn(TurnEvent::Completed { .. })
            | SessionEvent::Turn(TurnEvent::Failed { .. })
            | SessionEvent::Turn(TurnEvent::Cancelled { .. })
            | SessionEvent::Turn(TurnEvent::Rejected { .. })
            | SessionEvent::Turn(TurnEvent::Recovered { .. })
            | SessionEvent::Turn(TurnEvent::CompactionStarted { .. })
            | SessionEvent::Turn(TurnEvent::CompactionCompleted { .. })
            | SessionEvent::Plan(
                PlanEvent::HandoffStarted { .. }
                    | PlanEvent::ImplementationReviewStarted { .. }
                    | PlanEvent::ImplementationReviewCompleted { .. }
                    | PlanEvent::ImplementationFixStarted { .. }
                    | PlanEvent::ImplementationFixCompleted { .. }
            )
            | SessionEvent::Job(JobEvent::ContinuationStarted { .. })
            | SessionEvent::Job(JobEvent::Reported { .. })
            | SessionEvent::Ensemble(EnsembleEvent::Started { .. })
            | SessionEvent::Ensemble(EnsembleEvent::ReportsReady { .. })
            | SessionEvent::Turn(TurnEvent::Retrying { .. })
    )
}

pub(super) fn agent_run_boundary(event: &SessionEvent) -> Option<&AgentRunId> {
    match event {
        SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated { agent_run_id, .. }) => {
            Some(agent_run_id)
        }
        SessionEvent::Ensemble(EnsembleEvent::AgentRunFinished { outcome, .. }) => {
            Some(&outcome.descriptor.id)
        }
        _ => None,
    }
}

/// Lossless semantic/lifecycle updates fence the coalesced message preview.
/// Raw protocol diagnostics accompany every ACP token and must not clear it,
/// or a token stream degenerates into one independent presentation block per
/// word. The receiver still sequences protocol events through
/// [`agent_run_boundary`]; this helper controls only preview accumulation.
pub(super) fn agent_run_preview_boundary(event: &SessionEvent) -> Option<&AgentRunId> {
    match event {
        SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated { event, .. })
            if matches!(
                **event,
                AgentRunEvent::ResponseDisplay { .. } | AgentRunEvent::Protocol { .. }
            ) =>
        {
            None
        }
        event => agent_run_boundary(event),
    }
}

fn hosted_activity_update(
    event: &SessionEvent,
    known: &mut std::collections::HashSet<(AgentRunId, String)>,
) -> bool {
    let (agent_run_id, event) = match event {
        SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            agent_run_id,
            event,
            ..
        }) => (agent_run_id, event.as_ref()),
        SessionEvent::Ensemble(EnsembleEvent::AgentRunFinished { outcome, .. }) => {
            known.retain(|(agent, _)| agent != &outcome.descriptor.id);
            return false;
        }
        _ => return false,
    };
    if matches!(
        event,
        AgentRunEvent::ReplayBoundary
            | AgentRunEvent::Prompt {
                continuation: false,
                ..
            }
    ) {
        known.retain(|(agent, _)| agent != agent_run_id);
        return false;
    }
    let id = match event {
        AgentRunEvent::ToolCall { id, .. } | AgentRunEvent::ToolCallUpdate { id, .. } => id,
        _ => return false,
    };
    let key = (agent_run_id.clone(), id.clone());
    if known.contains(&key) {
        return true;
    }
    if event.is_hosted_search_activity() {
        known.insert(key);
    }
    false
}

pub(super) fn accumulate_agent_preview(
    previous: Option<AgentRunEvent>,
    next: AgentRunEvent,
) -> AgentRunEvent {
    match (previous, next) {
        (
            Some(AgentRunEvent::AgentMessage {
                text: mut previous,
                message_id: previous_id,
            }),
            AgentRunEvent::AgentMessage { text, message_id },
        ) if previous_id == message_id => {
            previous.push_str(&text);
            AgentRunEvent::AgentMessage {
                text: previous,
                message_id,
            }
        }
        (
            Some(AgentRunEvent::Thought {
                text: mut previous,
                message_id: previous_id,
            }),
            AgentRunEvent::Thought { text, message_id },
        ) if previous_id == message_id => {
            previous.push_str(&text);
            AgentRunEvent::Thought {
                text: previous,
                message_id,
            }
        }
        (_, next) => next,
    }
}

pub(super) fn agent_preview_segments_match(left: &AgentRunEvent, right: &AgentRunEvent) -> bool {
    match (left, right) {
        (
            AgentRunEvent::AgentMessage {
                message_id: left, ..
            },
            AgentRunEvent::AgentMessage {
                message_id: right, ..
            },
        )
        | (
            AgentRunEvent::Thought {
                message_id: left, ..
            },
            AgentRunEvent::Thought {
                message_id: right, ..
            },
        ) => left == right,
        _ => false,
    }
}

/// Completion transport, shared by frontend diagnostics and provider recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkTransport {
    WebSocket,
    Http,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkStatus {
    AttemptStarted,
    Connecting,
    AwaitingResponse,
    Quiet {
        idle_for: std::time::Duration,
        retry_in: std::time::Duration,
        /// Whether recovery can schedule another attempt after this deadline.
        will_retry: bool,
    },
    ProgressResumed,
}

/// Core-owned reliable handoff of a closed failed attempt, not a frontend event.
/// The provider cannot retry until persistence acknowledges its recovery record.
pub struct AttemptCheckpoint {
    pub attempt: crate::ResponseAttempt,
    pub ack: tokio::sync::oneshot::Sender<Result<(), String>>,
}

/// Cancellation-safe evidence collection without retaining event-channel
/// senders. A provider guard can own this until drop without keeping frontend
/// receivers alive after a request returns.
#[derive(Clone)]
pub struct ResponseAttemptCollector {
    attempts: Arc<Mutex<Vec<crate::ResponseAttempt>>>,
    suppressed: bool,
}

impl ResponseAttemptCollector {
    pub fn collect(&self, attempt: crate::ResponseAttempt) {
        collect_response_attempt(&self.attempts, self.suppressed, attempt);
    }
}

fn collect_response_attempt(
    attempts: &Mutex<Vec<crate::ResponseAttempt>>,
    suppressed: bool,
    attempt: crate::ResponseAttempt,
) {
    if suppressed {
        return;
    }
    let mut collected = attempts
        .lock()
        .expect("response attempt collector poisoned");
    if let Some(existing) = collected
        .iter_mut()
        .find(|existing| existing.id == attempt.id)
    {
        if attempt.revision >= existing.revision {
            *existing = attempt;
        }
    } else {
        collected.push(attempt);
    }
}

/// A provider's narrow channel for streaming progress.
#[derive(Clone)]
pub struct ProgressReporter {
    pub(super) events: SessionEventSender,
    pub(super) turn: TurnContext,
    pub(super) profile: ModelProfileRef,
    pub(super) model_role: ModelRole,
    pub(super) input_token_limit: u64,
    pub(super) context_window_tokens: u64,
    pub(super) suppressed: bool,
    defer_response_previews: bool,
    call: usize,
    attempts: Arc<Mutex<Vec<crate::ResponseAttempt>>>,
    checkpoints: Option<mpsc::UnboundedSender<AttemptCheckpoint>>,
}

impl ProgressReporter {
    /// Construct a reporter for adapter-level tests and standalone provider
    /// calls that do not have an engine-assigned turn identity.
    pub fn new(events: SessionEventSender) -> Self {
        let policy = CompactionPolicy::default();
        Self::for_turn(
            events,
            TurnContext::new(TurnId::new(0), SessionMode::Build, CancellationToken::new()),
            ModelRole::Build,
            policy.for_role(ModelRole::Build),
        )
    }

    pub fn for_turn(
        events: SessionEventSender,
        turn: TurnContext,
        model_role: ModelRole,
        context: &ModelContextPolicy,
    ) -> Self {
        Self {
            events,
            turn,
            profile: context.profile.clone(),
            model_role,
            input_token_limit: context.input_token_limit,
            context_window_tokens: context.context_window_tokens,
            suppressed: false,
            defer_response_previews: false,
            attempts: Arc::new(Mutex::new(Vec::new())),
            checkpoints: None,
            call: 1,
        }
    }

    /// Reporter for synthetic compaction inference. Cancellation remains
    /// active, while snapshots, retries, and usage stay out of normal UI.
    pub fn silent_for_turn(
        events: SessionEventSender,
        turn: TurnContext,
        model_role: ModelRole,
        context: &ModelContextPolicy,
    ) -> Self {
        Self {
            events,
            turn,
            profile: context.profile.clone(),
            model_role,
            input_token_limit: context.input_token_limit,
            context_window_tokens: context.context_window_tokens,
            suppressed: true,
            defer_response_previews: false,
            attempts: Arc::new(Mutex::new(Vec::new())),
            checkpoints: None,
            call: 1,
        }
    }

    /// Keep collecting evidence and network progress while a workflow needs
    /// to publish its structured result before a response preview.
    pub fn with_deferred_response_previews(mut self) -> Self {
        self.defer_response_previews = true;
        self
    }

    pub fn response_previews_deferred(&self) -> bool {
        self.defer_response_previews
    }

    pub fn with_model_call(mut self, call: usize) -> Self {
        self.call = call;
        self
    }

    pub async fn network_status(
        &self,
        attempt: usize,
        transport: NetworkTransport,
        status: NetworkStatus,
    ) {
        if !self.suppressed {
            let _ = self
                .events
                .send(SessionEvent::Turn(TurnEvent::NetworkStatus {
                    turn_id: self.turn.id,
                    call: self.call,
                    attempt,
                    transport,
                    status,
                }))
                .await;
        }
    }

    /// Collect before delivery, so cancellation during channel backpressure
    /// cannot erase an already observed update. No lock crosses an await.
    pub fn records_attempts(&self) -> bool {
        !self.suppressed
    }

    pub fn collect_attempt(&self, attempt: crate::ResponseAttempt) {
        collect_response_attempt(&self.attempts, self.suppressed, attempt);
    }

    pub fn attempt_collector(&self) -> ResponseAttemptCollector {
        ResponseAttemptCollector {
            attempts: self.attempts.clone(),
            suppressed: self.suppressed,
        }
    }

    pub fn with_checkpoints(mut self, sender: mpsc::UnboundedSender<AttemptCheckpoint>) -> Self {
        self.checkpoints = Some(sender);
        self
    }

    pub async fn checkpoint_failed_attempt(
        &self,
        attempt: crate::ResponseAttempt,
    ) -> anyhow::Result<()> {
        self.collect_attempt(attempt.clone());
        if self.suppressed || !attempt.has_display() {
            return Ok(());
        }
        if let Some(sender) = &self.checkpoints {
            let (ack, received) = tokio::sync::oneshot::channel();
            sender
                .send(AttemptCheckpoint { attempt, ack })
                .map_err(|_| anyhow::anyhow!("attempt checkpoint receiver closed"))?;
            received
                .await
                .map_err(|_| anyhow::anyhow!("attempt checkpoint acknowledgement lost"))?
                .map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }

    pub fn stream_snapshot(&self, snapshot: crate::AssistantStreamSnapshot) {
        if let Some(attempt) = &snapshot.attempt {
            self.collect_attempt(attempt.clone());
        }
        if !self.suppressed && !self.defer_response_previews {
            self.events.stream_snapshot(self.turn.id, snapshot);
        }
    }

    pub async fn attempt_updated(&self, attempt: crate::ResponseAttempt) {
        self.collect_attempt(attempt.clone());
        if !self.suppressed && !self.defer_response_previews {
            let _ = self
                .events
                .send(SessionEvent::Turn(TurnEvent::ResponseAttemptUpdated {
                    turn_id: self.turn.id,
                    attempt: Box::new(attempt),
                }))
                .await;
        }
    }

    /// Called by core only after releasing the provider future and its request.
    pub fn drain_attempts(&self) -> Vec<crate::ResponseAttempt> {
        std::mem::take(
            &mut *self
                .attempts
                .lock()
                .expect("response attempt collector poisoned"),
        )
    }

    pub fn events(&self) -> &SessionEventSender {
        &self.events
    }

    pub fn turn(&self) -> &TurnContext {
        &self.turn
    }

    /// Publish a complete, displayable streaming snapshot.
    pub fn stream_updated(&self, message: Message) {
        self.stream_snapshot(message.into());
    }

    /// Explicitly discard the frontend's current streaming snapshot.
    pub fn stream_cleared(&self) {
        if self.suppressed {
            return;
        }
        self.events.stream_cleared(self.turn.id);
    }

    /// Publish the completed response's token accounting.
    pub async fn usage_updated(&self, usage: TokenUsage) {
        if self.suppressed {
            return;
        }
        let _ = self
            .events
            .send(SessionEvent::Turn(TurnEvent::UsageUpdated {
                turn_id: self.turn.id,
                usage,
                profile: self.profile.clone(),
                model_role: self.model_role,
                input_token_limit: self.input_token_limit,
                context_window_tokens: self.context_window_tokens,
            }))
            .await;
    }

    /// Announce that the provider is recovering from a lost connection and
    /// the turn is being retried, not failed. `attempt` is the upcoming attempt.
    pub async fn retrying(
        &self,
        attempt: usize,
        retry_after: std::time::Duration,
        retrying_for: std::time::Duration,
        error: String,
    ) {
        if self.suppressed {
            return;
        }
        let _ = self
            .events
            .send(SessionEvent::Turn(TurnEvent::Retrying {
                turn_id: self.turn.id,
                call: self.call,
                attempt,
                retry_after,
                retrying_for,
                error,
            }))
            .await;
    }
}
