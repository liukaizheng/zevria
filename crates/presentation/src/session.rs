//! Session lifecycle state and transition guards.

use std::time::{Duration, Instant};

use zevria_foundation::ModelProfileRef;
use zevria_foundation::ModelRole;
use zevria_foundation::SessionMode;
use zevria_foundation::TurnId;
use zevria_foundation::message::Message;
use zevria_model::CompactionTrigger;
use zevria_model::ContextTokenSnapshot;
use zevria_model::TokenUsage;
use zevria_session_api::event::{NetworkStatus, NetworkTransport};
use zevria_workflow::PlanDecision;
use zevria_workflow::PlanVersion;
use zevria_workflow::PlanWorkflowState;

use crate::presentation::{DisplayTurn, NativeHeader};

pub const fn role_for_mode(mode: SessionMode) -> ModelRole {
    match mode {
        SessionMode::Build => ModelRole::Build,
        SessionMode::Plan => ModelRole::Plan,
    }
}

/// The frontend operation that owns a pending or active engine turn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationKind {
    ModelManagement,
    ModeManagement,
    Submit,
    JobContinuation,
    TranscriptEdit,
    Skill,
    Ensemble,
    ManualCompaction,
    PlanRevise {
        expected: PlanVersion,
    },
    PlanImplement {
        expected: PlanVersion,
    },
    ImplementationReviewRequest,
    ImplementationFixRequest,
    /// Work announced authoritatively by the engine without a local action.
    AuthoritativeTurn,
    AuthoritativeEnsemble,
    AuthoritativePlanHandoff,
    AuthoritativeImplementationReview,
    AuthoritativeImplementationFix,
    AuthoritativeJobContinuation,
}

impl OperationKind {
    pub const fn plan_decision(expected: PlanVersion, decision: PlanDecision) -> Self {
        match decision {
            PlanDecision::Revise => Self::PlanRevise { expected },
            PlanDecision::Implement => Self::PlanImplement { expected },
        }
    }

    const fn accepts(self, start: StartKind) -> bool {
        matches!(
            (self, start),
            (
                Self::Submit | Self::TranscriptEdit | Self::Skill | Self::AuthoritativeTurn,
                StartKind::Turn,
            ) | (
                Self::TranscriptEdit | Self::Ensemble | Self::AuthoritativeEnsemble,
                StartKind::Ensemble,
            ) | (Self::AuthoritativePlanHandoff, StartKind::PlanHandoff,)
                | (Self::JobContinuation, StartKind::JobContinuation)
                | (
                    Self::AuthoritativeImplementationReview,
                    StartKind::ImplementationReview
                )
                | (
                    Self::AuthoritativeImplementationFix,
                    StartKind::ImplementationFix
                )
        )
    }

    pub const fn is_management(self) -> bool {
        matches!(self, Self::ModelManagement | Self::ModeManagement)
    }

    pub const fn is_transcript_edit(self) -> bool {
        matches!(self, Self::TranscriptEdit)
    }

    pub const fn is_plan_decision(self) -> bool {
        matches!(self, Self::PlanRevise { .. } | Self::PlanImplement { .. })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PendingTurn {
    pub started_at: Instant,
    pub kind: OperationKind,
    pub mode: SessionMode,
    pub role: ModelRole,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActiveTurn {
    pub started_at: Instant,
    pub id: TurnId,
    /// Raw dispatch marker, used only to reject duplicate/stale events.
    pub model_call: Option<usize>,
    /// The minimum accepted attempt, or None once the call has settled.
    network_attempt: Option<usize>,
    current_transport: Option<NetworkTransport>,
    network: Option<NetworkNotice>,
    pub display_turn: Option<DisplayTurn>,
    pub call_header: Option<NativeHeader>,
    pub kind: OperationKind,
    pub mode: SessionMode,
    pub role: ModelRole,
    pub phase: ActivePhase,
}

impl ActiveTurn {
    fn finish_attempt(&mut self, telemetry: &mut [RoleTelemetry; ModelRole::COUNT]) {
        if let Some(transport) = self.current_transport.take() {
            telemetry[self.role.index()].last_transport = Some(transport);
        }
    }

    fn settle_response(&mut self, telemetry: &mut [RoleTelemetry; ModelRole::COUNT]) {
        // Only fence a call we actually observed. Accounting alone does not
        // establish the lifetime of a network attempt.
        if self.current_transport.is_some() {
            self.finish_attempt(telemetry);
            self.network_attempt = None;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct NetworkNotice {
    status: NetworkStatus,
    transport: NetworkTransport,
    attempt: usize,
    received_at: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActivePhase {
    AwaitingStart,
    Running(TurnTail),
    Compacting {
        trigger: CompactionTrigger,
        // Manual compaction can publish a fresh context before completion.
        refreshed: Option<ModelRole>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum TurnTail {
    Waiting,
    Streaming(Message),
    Retrying(RetryNotice),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetryNotice {
    pub attempt: usize,
    pub retrying_for: Duration,
    pub error: String,
    pub retry_after: Duration,
    pub received_at: Instant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetryCountdown {
    Immediate,
    Pending(Duration),
    Elapsed,
}

impl RetryNotice {
    pub fn recovery_remaining(&self, now: Instant) -> Duration {
        // retrying_for is sampled at the *next start*, not at receipt.
        self.retrying_for
            .saturating_add(self.retry_after)
            .saturating_sub(now.saturating_duration_since(self.received_at))
    }

    pub fn countdown(&self, now: Instant) -> RetryCountdown {
        if self.retry_after.is_zero() {
            return RetryCountdown::Immediate;
        }
        let remaining = self
            .retry_after
            .saturating_sub(now.saturating_duration_since(self.received_at));
        if remaining.is_zero() {
            RetryCountdown::Elapsed
        } else {
            RetryCountdown::Pending(remaining)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
// One inline active record per pane; retain disjoint lifecycle borrows.
#[allow(clippy::large_enum_variant)]
pub enum SessionActivity {
    Idle,
    Managing(ManagementInFlight),
    PendingTurn(PendingTurn),
    ActiveTurn(ActiveTurn),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ManagementInFlight {
    started_at: Instant,
    mode: SessionMode,
    role: ModelRole,
    request: ManagementRequest,
}

#[derive(Clone, Debug, PartialEq)]
enum ManagementRequest {
    Models,
    Mode {
        request_id: String,
        requested: SessionMode,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StartKind {
    JobContinuation,
    Turn,
    Ensemble,
    PlanHandoff,
    ImplementationReview,
    ImplementationFix,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartTransition {
    Pending(OperationKind),
    Awaiting(OperationKind),
    Authoritative(OperationKind),
}

impl StartTransition {
    pub const fn operation(self) -> OperationKind {
        match self {
            Self::Pending(kind) | Self::Awaiting(kind) | Self::Authoritative(kind) => kind,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompactionTransition {
    pub kind: OperationKind,
    pub trigger: CompactionTrigger,
}

/// Immutable configured profile fallbacks shared by every pane in one UI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfiguredModelProfiles {
    profiles: [Option<ModelProfileRef>; ModelRole::COUNT],
}

impl Default for ConfiguredModelProfiles {
    fn default() -> Self {
        Self {
            profiles: std::array::from_fn(|_| None),
        }
    }
}

impl FromIterator<(ModelRole, ModelProfileRef)> for ConfiguredModelProfiles {
    fn from_iter<T: IntoIterator<Item = (ModelRole, ModelProfileRef)>>(profiles: T) -> Self {
        let mut configured = Self::default();
        for (role, profile) in profiles {
            configured.profiles[role.index()] = Some(profile);
        }
        configured
    }
}

impl ConfiguredModelProfiles {
    pub fn set(&mut self, role: ModelRole, profile: ModelProfileRef) {
        self.profiles[role.index()] = Some(profile);
    }

    pub fn get(&self, role: ModelRole) -> Option<&ModelProfileRef> {
        self.profiles[role.index()].as_ref()
    }
}

/// Latest response accounting and limits supplied by one authoritative event.
#[derive(Clone, Debug, PartialEq)]
pub struct ResponseUsageSnapshot {
    profile: ModelProfileRef,
    usage: TokenUsage,
    input_token_limit: u64,
    context_window_tokens: u64,
}

impl ResponseUsageSnapshot {
    pub const fn usage(&self) -> TokenUsage {
        self.usage
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn profile(&self) -> &ModelProfileRef {
        &self.profile
    }

    #[cfg(any(test, feature = "test-support"))]
    pub const fn limits(&self) -> (u64, u64) {
        (self.input_token_limit, self.context_window_tokens)
    }
}

/// Event-authoritative model identity and accounting for one model role.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoleTelemetry {
    profile: Option<ModelProfileRef>,
    pub(crate) last_transport: Option<NetworkTransport>,
    response: Option<ResponseUsageSnapshot>,
    context: Option<ContextTokenSnapshot>,
}

impl RoleTelemetry {
    pub fn authoritative_profile(&self) -> Option<&ModelProfileRef> {
        self.profile.as_ref()
    }

    pub fn response(&self) -> Option<&ResponseUsageSnapshot> {
        self.response.as_ref()
    }

    pub fn context(&self) -> Option<&ContextTokenSnapshot> {
        self.context.as_ref()
    }
}

/// Identifies only the current message-only preview, not a persisted output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamSnapshotId(u64);

/// Session activity plus durable response/accounting health.
#[derive(Debug)]
pub struct SessionState {
    observed_at: Instant,
    next_mode: SessionMode,
    activity: SessionActivity,
    // Orthogonal to the active turn and its stream, timers and cancellation.
    deferred_model_picker: bool,
    mcp_loading: bool,
    stream_revision: u64,
    quiescent: bool,
    telemetry: [RoleTelemetry; ModelRole::COUNT],
    reasoning: [Option<zevria_foundation::ReasoningLevel>; ModelRole::COUNT],
    service_tier: [Option<zevria_foundation::ServiceTier>; ModelRole::COUNT],
    persistence_error: Option<String>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            observed_at: Instant::now(),
            next_mode: SessionMode::Build,
            activity: SessionActivity::Idle,
            deferred_model_picker: false,
            mcp_loading: false,
            stream_revision: 0,
            quiescent: true,
            telemetry: std::array::from_fn(|_| RoleTelemetry::default()),
            reasoning: [None; ModelRole::COUNT],
            service_tier: [None; ModelRole::COUNT],
            persistence_error: None,
        }
    }
}

impl SessionState {
    /// A child can emit activity before its authoritative launch descriptor.
    /// Reconcile cached activity (including compaction), never role-keyed usage.
    pub fn reconcile_inspect_role(&mut self, role: ModelRole) {
        match &mut self.activity {
            SessionActivity::PendingTurn(pending) => pending.role = role,
            SessionActivity::ActiveTurn(active) => active.role = role,
            SessionActivity::Idle | SessionActivity::Managing(_) => {}
        }
    }

    /// Observe time outside rendering; stale observations cannot rewind presentation.
    pub fn observe_clock(&mut self, now: Instant) {
        self.observed_at = self.observed_at.max(now);
    }

    pub fn observed_at(&self) -> Instant {
        self.observed_at
    }

    pub fn elapsed(&self) -> Option<Duration> {
        let started_at = match &self.activity {
            SessionActivity::Idle => return None,
            SessionActivity::Managing(managing) => managing.started_at,
            SessionActivity::PendingTurn(pending) => pending.started_at,
            SessionActivity::ActiveTurn(active) => active.started_at,
        };
        Some(self.observed_at.saturating_duration_since(started_at))
    }

    pub fn install_reasoning(&mut self, role: ModelRole, level: zevria_foundation::ReasoningLevel) {
        self.reasoning[role.index()] = Some(level);
    }

    pub fn reasoning(&self, role: ModelRole) -> Option<zevria_foundation::ReasoningLevel> {
        self.reasoning[role.index()]
    }

    pub fn install_service_tier(
        &mut self,
        role: ModelRole,
        tier: Option<zevria_foundation::ServiceTier>,
    ) {
        self.service_tier[role.index()] = tier;
    }

    pub fn service_tier(&self, role: ModelRole) -> Option<zevria_foundation::ServiceTier> {
        self.service_tier[role.index()]
    }

    pub fn finish_model_management(&mut self) {
        self.deferred_model_picker = false;
        if matches!(
            &self.activity,
            SessionActivity::Managing(ManagementInFlight {
                request: ManagementRequest::Models,
                ..
            })
        ) {
            self.activity = SessionActivity::Idle;
        }
    }

    pub fn finish_mode_management(&mut self) {
        if self.mode_selection().is_some() {
            self.activity = SessionActivity::Idle;
        }
    }

    pub fn mode_selection(&self) -> Option<(&str, SessionMode)> {
        match &self.activity {
            SessionActivity::Managing(ManagementInFlight {
                request:
                    ManagementRequest::Mode {
                        request_id,
                        requested,
                    },
                ..
            }) => Some((request_id, *requested)),
            _ => None,
        }
    }

    pub(crate) fn begin_mode_selection(
        &mut self,
        request_id: String,
        requested: SessionMode,
    ) -> bool {
        self.begin_management(
            self.next_mode,
            role_for_mode(self.next_mode),
            ManagementRequest::Mode {
                request_id,
                requested,
            },
        )
    }

    fn begin_management(
        &mut self,
        mode: SessionMode,
        role: ModelRole,
        request: ManagementRequest,
    ) -> bool {
        if self.is_busy() {
            return false;
        }
        self.activity = SessionActivity::Managing(ManagementInFlight {
            started_at: self.observed_at,
            mode,
            role,
            request,
        });
        true
    }

    fn observe_profile(
        &mut self,
        role: ModelRole,
        profile: &ModelProfileRef,
    ) -> &mut RoleTelemetry {
        let slot = &mut self.telemetry[role.index()];
        match &slot.profile {
            // The first accounting event can arrive after a network attempt.
            None => slot.profile = Some(profile.clone()),
            Some(previous) if previous != profile => {
                self.install_model(role, profile.clone(), None)
            }
            Some(_) => {}
        }
        &mut self.telemetry[role.index()]
    }

    pub fn install_model(
        &mut self,
        role: ModelRole,
        profile: ModelProfileRef,
        snapshot: Option<ContextTokenSnapshot>,
    ) {
        let slot = &mut self.telemetry[role.index()];
        if slot.profile.as_ref() != Some(&profile) {
            slot.last_transport = None;
            if let SessionActivity::ActiveTurn(active) = &mut self.activity
                && active.role == role
                && active.current_transport.take().is_some()
            {
                active.network_attempt = None;
            }
        }
        slot.profile = Some(profile);
        slot.response = None;
        slot.context = snapshot;
    }

    pub fn begin_operation(
        &mut self,
        kind: OperationKind,
        mode: SessionMode,
        role: ModelRole,
    ) -> bool {
        if self.is_busy() {
            return false;
        }
        match kind {
            OperationKind::ModelManagement => {
                return self.begin_management(mode, role, ManagementRequest::Models);
            }
            OperationKind::ModeManagement => return false, // Requires a correlated request.
            _ => {}
        }
        self.quiescent = false;
        self.activity = SessionActivity::PendingTurn(PendingTurn {
            started_at: self.observed_at,
            kind,
            mode,
            role,
        });
        true
    }

    pub const fn is_busy(&self) -> bool {
        !matches!(self.activity, SessionActivity::Idle) || self.deferred_model_picker
    }

    pub const fn has_deferred_model_picker(&self) -> bool {
        self.deferred_model_picker
    }

    pub(crate) fn begin_deferred_model_picker(&mut self) {
        debug_assert!(self.model_change_turn().is_some() && !self.deferred_model_picker);
        self.deferred_model_picker = true;
    }

    /// A turn id alone does not prove acceptance: pre-turn compaction may
    /// already have promoted a pending operation to ActiveTurn.
    pub fn model_change_turn(&self) -> Option<(TurnId, SessionMode)> {
        let SessionActivity::ActiveTurn(active) = &self.activity else {
            return None;
        };
        (matches!(
            active.kind,
            OperationKind::Submit
                | OperationKind::Skill
                | OperationKind::JobContinuation
                | OperationKind::AuthoritativeTurn
                | OperationKind::AuthoritativeJobContinuation
        ) && matches!(
            active.phase,
            ActivePhase::Running(_)
                | ActivePhase::Compacting {
                    trigger: CompactionTrigger::AutomaticMidTurn,
                    ..
                }
        ))
        .then_some((active.id, active.mode))
    }

    /// Root turn work excludes management, which does not publish idle barriers.
    pub const fn has_turn_work(&self) -> bool {
        matches!(
            self.activity,
            SessionActivity::PendingTurn(_) | SessionActivity::ActiveTurn(_)
        )
    }

    /// Ignore barriers that predate a newly admitted or authoritative turn.
    pub fn observe_engine_idle(&mut self) {
        if !self.has_turn_work() {
            self.quiescent = true;
        }
    }

    pub const fn is_quiescent(&self) -> bool {
        self.quiescent
    }

    pub const fn is_mcp_loading(&self) -> bool {
        self.mcp_loading
    }

    pub fn set_mcp_loading(&mut self, loading: bool) {
        self.mcp_loading = loading;
    }

    pub const fn is_compacting(&self) -> bool {
        matches!(
            self.activity,
            SessionActivity::ActiveTurn(ActiveTurn {
                phase: ActivePhase::Compacting { .. },
                ..
            })
        )
    }

    pub const fn next_mode(&self) -> SessionMode {
        self.next_mode
    }

    pub fn set_next_mode(&mut self, mode: SessionMode) {
        if self.next_mode != mode && role_for_mode(mode) == ModelRole::Build {
            // A projected next-request count from the other policy is not interchangeable.
            self.telemetry[ModelRole::Build.index()].context = None;
        }
        self.next_mode = mode;
    }

    pub const fn active_id(&self) -> Option<TurnId> {
        match &self.activity {
            SessionActivity::ActiveTurn(active) => Some(active.id),
            SessionActivity::Idle
            | SessionActivity::Managing(_)
            | SessionActivity::PendingTurn(_) => None,
        }
    }

    pub const fn display_turn(&self) -> Option<DisplayTurn> {
        match &self.activity {
            SessionActivity::ActiveTurn(active) => active.display_turn,
            SessionActivity::Idle
            | SessionActivity::Managing(_)
            | SessionActivity::PendingTurn(_) => None,
        }
    }

    pub const fn call_header(&self) -> Option<NativeHeader> {
        match &self.activity {
            SessionActivity::ActiveTurn(active) => active.call_header,
            SessionActivity::Idle
            | SessionActivity::Managing(_)
            | SessionActivity::PendingTurn(_) => None,
        }
    }

    pub fn bind_display_turn(&mut self, turn: DisplayTurn) {
        if let SessionActivity::ActiveTurn(active) = &mut self.activity {
            active.display_turn = Some(turn);
        }
    }

    pub fn bind_call_header(&mut self, header: NativeHeader) {
        if let SessionActivity::ActiveTurn(active) = &mut self.activity {
            active.call_header = Some(header);
        }
    }

    pub fn model_call_started(&mut self, id: TurnId, call: usize) -> bool {
        let SessionActivity::ActiveTurn(active) = &mut self.activity else {
            return false;
        };
        if active.id != id
            || !matches!(active.phase, ActivePhase::Running(_))
            || call == 0
            || active.model_call.is_some_and(|previous| call <= previous)
        {
            return false;
        }
        active.finish_attempt(&mut self.telemetry);
        active.model_call = Some(call);
        active.network_attempt = Some(1);
        active.network = None;
        active.phase = ActivePhase::Running(TurnTail::Waiting);
        true
    }

    pub const fn cancel_target(&self) -> Option<Option<TurnId>> {
        match &self.activity {
            SessionActivity::Idle | SessionActivity::Managing(_) => None,
            SessionActivity::PendingTurn(_) => Some(None),
            SessionActivity::ActiveTurn(active) => Some(Some(active.id)),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub const fn in_flight_mode(&self) -> Option<SessionMode> {
        match &self.activity {
            SessionActivity::PendingTurn(pending) => Some(pending.mode),
            SessionActivity::ActiveTurn(active) => Some(active.mode),
            SessionActivity::Managing(managing) => Some(managing.mode),
            SessionActivity::Idle => None,
        }
    }

    pub const fn in_flight_role(&self) -> Option<ModelRole> {
        match &self.activity {
            SessionActivity::PendingTurn(pending) => Some(pending.role),
            SessionActivity::ActiveTurn(active) => Some(active.role),
            SessionActivity::Managing(managing) => Some(managing.role),
            SessionActivity::Idle => None,
        }
    }

    pub const fn display_role(&self, pane_override: Option<ModelRole>) -> ModelRole {
        match pane_override {
            Some(role) => role,
            None => match self.in_flight_role() {
                Some(role) => role,
                None => role_for_mode(self.next_mode),
            },
        }
    }

    pub const fn operation_kind(&self) -> Option<OperationKind> {
        match &self.activity {
            SessionActivity::PendingTurn(pending) => Some(pending.kind),
            SessionActivity::ActiveTurn(active) => Some(active.kind),
            SessionActivity::Managing(managing) => Some(match managing.request {
                ManagementRequest::Models => OperationKind::ModelManagement,
                ManagementRequest::Mode { .. } => OperationKind::ModeManagement,
            }),
            SessionActivity::Idle => None,
        }
    }

    /// Only the time before the engine has accepted this linked task.
    pub fn pending_opening(&self) -> Option<&'static str> {
        let SessionActivity::PendingTurn(pending) = &self.activity else {
            return None;
        };
        match pending.kind {
            OperationKind::AuthoritativeImplementationReview => Some("implementation review"),
            OperationKind::AuthoritativeImplementationFix => Some("implementation fix"),
            OperationKind::AuthoritativePlanHandoff => Some("plan implementation"),
            _ => None,
        }
    }

    pub(crate) fn opening_error(&self, error: String) -> String {
        match self.pending_opening() {
            Some(task) => format!("Could not start {task}: {error}"),
            None => error,
        }
    }

    pub const fn activity(&self) -> &SessionActivity {
        &self.activity
    }

    pub fn telemetry(&self, role: ModelRole) -> &RoleTelemetry {
        &self.telemetry[role.index()]
    }

    pub(crate) fn current_transport(&self, role: ModelRole) -> Option<NetworkTransport> {
        match &self.activity {
            SessionActivity::ActiveTurn(active) if active.role == role => active.current_transport,
            _ => None,
        }
    }

    pub fn persistence_error(&self) -> Option<&str> {
        self.persistence_error.as_deref()
    }

    pub fn set_persistence_error(&mut self, error: Option<String>) {
        self.persistence_error = error;
    }

    pub fn reset_for_restore(&mut self) {
        self.next_mode = SessionMode::Build;
        self.persistence_error = None;
        self.activity = SessionActivity::Idle;
        self.deferred_model_picker = false;
        self.mcp_loading = false;
        self.quiescent = true;
        self.telemetry = std::array::from_fn(|_| RoleTelemetry::default());
    }

    pub fn start_turn(
        &mut self,
        id: TurnId,
        mode: SessionMode,
        role: ModelRole,
    ) -> Option<StartTransition> {
        self.start(
            id,
            mode,
            role,
            StartKind::Turn,
            OperationKind::AuthoritativeTurn,
        )
    }

    pub fn start_ensemble(
        &mut self,
        id: TurnId,
        mode: SessionMode,
        role: ModelRole,
    ) -> Option<StartTransition> {
        self.start(
            id,
            mode,
            role,
            StartKind::Ensemble,
            OperationKind::AuthoritativeEnsemble,
        )
    }

    pub fn start_job_continuation(
        &mut self,
        id: TurnId,
        mode: SessionMode,
    ) -> Option<StartTransition> {
        self.start(
            id,
            mode,
            role_for_mode(mode),
            StartKind::JobContinuation,
            OperationKind::AuthoritativeJobContinuation,
        )
    }

    pub fn start_plan_handoff(&mut self, id: TurnId) -> Option<StartTransition> {
        self.start(
            id,
            SessionMode::Build,
            ModelRole::Build,
            StartKind::PlanHandoff,
            OperationKind::AuthoritativePlanHandoff,
        )
    }

    pub fn start_implementation_work(
        &mut self,
        id: TurnId,
        kind: OperationKind,
    ) -> Option<StartTransition> {
        let (start, mode) = match kind {
            OperationKind::AuthoritativeImplementationReview => {
                (StartKind::ImplementationReview, SessionMode::Plan)
            }
            OperationKind::AuthoritativeImplementationFix => {
                (StartKind::ImplementationFix, SessionMode::Build)
            }
            _ => return None,
        };
        self.start(id, mode, role_for_mode(mode), start, kind)
    }

    fn start(
        &mut self,
        id: TurnId,
        announced_mode: SessionMode,
        announced_role: ModelRole,
        start: StartKind,
        authoritative: OperationKind,
    ) -> Option<StartTransition> {
        let (transition, kind, mode, started_at) = match &self.activity {
            SessionActivity::Idle => (
                StartTransition::Authoritative(authoritative),
                authoritative,
                announced_mode,
                self.observed_at,
            ),
            SessionActivity::PendingTurn(pending) if pending.kind.accepts(start) => (
                StartTransition::Pending(pending.kind),
                pending.kind,
                pending.mode,
                pending.started_at,
            ),
            SessionActivity::ActiveTurn(active)
                if active.id == id
                    && matches!(active.phase, ActivePhase::AwaitingStart)
                    && active.kind.accepts(start) =>
            {
                (
                    StartTransition::Awaiting(active.kind),
                    active.kind,
                    active.mode,
                    active.started_at,
                )
            }
            SessionActivity::Managing(_)
            | SessionActivity::PendingTurn(_)
            | SessionActivity::ActiveTurn(_) => return None,
        };
        self.quiescent = false;
        self.mcp_loading = false;
        self.activity = SessionActivity::ActiveTurn(ActiveTurn {
            started_at,
            id,
            model_call: None,
            network_attempt: Some(1),
            current_transport: None,
            network: None,
            display_turn: None,
            call_header: None,
            kind,
            mode,
            role: announced_role,
            phase: ActivePhase::Running(TurnTail::Waiting),
        });
        Some(transition)
    }

    pub fn compaction_started(
        &mut self,
        id: TurnId,
        trigger: CompactionTrigger,
        idle_role: ModelRole,
    ) -> Option<CompactionTransition> {
        let (kind, mode, role, started_at) = match &self.activity {
            SessionActivity::Idle => (
                if trigger == CompactionTrigger::Manual {
                    OperationKind::ManualCompaction
                } else {
                    OperationKind::AuthoritativeTurn
                },
                self.next_mode,
                idle_role,
                self.observed_at,
            ),
            SessionActivity::PendingTurn(pending) => {
                (pending.kind, pending.mode, pending.role, pending.started_at)
            }
            SessionActivity::Managing(_) => return None,
            SessionActivity::ActiveTurn(active) if active.id == id => {
                (active.kind, active.mode, active.role, active.started_at)
            }
            SessionActivity::ActiveTurn(_) => return None,
        };
        // Manual compaction is a separate operation, not a phase of another turn.
        if trigger == CompactionTrigger::Manual && kind != OperationKind::ManualCompaction {
            return None;
        }
        let (model_call, display_turn, call_header) = match &mut self.activity {
            SessionActivity::ActiveTurn(active) => {
                active.finish_attempt(&mut self.telemetry);
                (active.model_call, active.display_turn, active.call_header)
            }
            _ => (None, None, None),
        };
        self.quiescent = false;
        self.mcp_loading = false;
        self.activity = SessionActivity::ActiveTurn(ActiveTurn {
            started_at,
            id,
            model_call,
            network_attempt: None,
            current_transport: None,
            network: None,
            display_turn,
            call_header,
            kind,
            mode,
            role,
            phase: ActivePhase::Compacting {
                trigger,
                refreshed: None,
            },
        });
        Some(CompactionTransition { kind, trigger })
    }

    pub fn compaction_completed(
        &mut self,
        id: TurnId,
        trigger: CompactionTrigger,
    ) -> Option<CompactionTransition> {
        let SessionActivity::ActiveTurn(active) = &mut self.activity else {
            return None;
        };
        let ActivePhase::Compacting {
            trigger: active_trigger,
            refreshed,
        } = active.phase
        else {
            return None;
        };
        if active.id != id || active_trigger != trigger {
            return None;
        }
        // All roles now project different history. Keep measured responses,
        // but never display a pre-checkpoint projection as the new context.
        for role in ModelRole::ALL {
            if refreshed != Some(role) {
                self.telemetry[role.index()].context = None;
            }
        }
        let transition = CompactionTransition {
            kind: active.kind,
            trigger,
        };
        match trigger {
            CompactionTrigger::Manual => self.activity = SessionActivity::Idle,
            CompactionTrigger::AutomaticPreTurn => active.phase = ActivePhase::AwaitingStart,
            CompactionTrigger::AutomaticMidTurn => {
                active.phase = ActivePhase::Running(TurnTail::Waiting)
            }
        }
        Some(transition)
    }

    pub fn accepts_network(&mut self, id: TurnId, call: usize, attempt: usize) -> bool {
        let SessionActivity::ActiveTurn(active) = &mut self.activity else {
            return false;
        };
        if active.id != id
            || !matches!(active.phase, ActivePhase::Running(_))
            || call != active.model_call.unwrap_or(1)
            || active
                .network_attempt
                .is_none_or(|minimum| attempt < minimum)
        {
            return false;
        }
        active.network_attempt = Some(attempt);
        true
    }

    pub fn network_status(
        &mut self,
        id: TurnId,
        call: usize,
        attempt: usize,
        transport: NetworkTransport,
        status: NetworkStatus,
    ) -> bool {
        if !self.accepts_network(id, call, attempt) {
            return false;
        }
        let SessionActivity::ActiveTurn(active) = &mut self.activity else {
            unreachable!()
        };
        if status == NetworkStatus::AttemptStarted
            && matches!(active.phase, ActivePhase::Running(TurnTail::Retrying(_)))
        {
            active.phase = ActivePhase::Running(TurnTail::Waiting);
        }
        // The transport outlives the transient warning and stream previews.
        active.current_transport = Some(transport);
        active.network = if status == NetworkStatus::ProgressResumed {
            None
        } else {
            Some(NetworkNotice {
                status,
                transport,
                attempt,
                received_at: self.observed_at,
            })
        };
        true
    }

    pub fn network_message(&self) -> Option<(String, bool)> {
        let SessionActivity::ActiveTurn(active) = &self.activity else {
            return None;
        };
        let notice = active.network.as_ref()?;
        let transport = match notice.transport {
            NetworkTransport::Http => "HTTP",
            NetworkTransport::WebSocket => "WebSocket",
        };
        let (message, warning) = match notice.status {
            // Track routine phases for scope/lifecycle guards, but keep a
            // healthy first attempt on the ordinary running/streaming display.
            NetworkStatus::AttemptStarted
            | NetworkStatus::Connecting
            | NetworkStatus::AwaitingResponse
                if notice.attempt == 1 =>
            {
                return None;
            }
            NetworkStatus::Quiet {
                idle_for,
                retry_in,
                will_retry,
            } => {
                let elapsed = self
                    .observed_at
                    .saturating_duration_since(notice.received_at);
                let seconds = retry_in.saturating_sub(elapsed).as_secs();
                (
                    format!(
                        "No response progress for {}s · {} in {}m {}s",
                        idle_for.saturating_add(elapsed).as_secs(),
                        if will_retry {
                            "automatic retry"
                        } else {
                            "request will stop"
                        },
                        seconds / 60,
                        seconds % 60
                    ),
                    true,
                )
            }
            NetworkStatus::AttemptStarted => (format!("Starting {transport} attempt"), false),
            NetworkStatus::Connecting => (format!("Connecting via {transport}"), false),
            NetworkStatus::AwaitingResponse => (format!("Awaiting {transport} response"), false),
            NetworkStatus::ProgressResumed => return None,
        };
        Some((format!("{message} · attempt {}", notice.attempt), warning))
    }

    /// Snapshots may repeat or arrive after a non-fencing network warning.
    /// Only classified progress clears that warning, not arbitrary previews.
    pub fn preview_progress(&mut self, id: TurnId) -> bool {
        self.set_tail(id, TurnTail::Waiting)
    }

    pub fn stream(&mut self, id: TurnId, message: Message) -> bool {
        if !self.set_tail(id, TurnTail::Streaming(message)) {
            return false;
        }
        self.stream_revision += 1;
        true
    }

    pub fn stream_snapshot(&self) -> Option<StreamSnapshotId> {
        matches!(
            self.activity,
            SessionActivity::ActiveTurn(ActiveTurn {
                phase: ActivePhase::Running(TurnTail::Streaming(_)),
                ..
            })
        )
        .then_some(StreamSnapshotId(self.stream_revision))
    }

    pub fn retry(
        &mut self,
        id: TurnId,
        attempt: usize,
        retry_after: Duration,
        retrying_for: Duration,
        error: String,
    ) -> bool {
        if let SessionActivity::ActiveTurn(active) = &mut self.activity
            && active.id == id
        {
            // Retrying names the upcoming attempt, not its transport.
            active.finish_attempt(&mut self.telemetry);
            active.network = None;
        }
        self.set_tail(
            id,
            TurnTail::Retrying(RetryNotice {
                attempt,
                error,
                retry_after,
                retrying_for,
                received_at: self.observed_at,
            }),
        )
    }

    pub fn accepts_active(&self, id: TurnId) -> bool {
        self.active_id() == Some(id)
    }

    pub fn accepts_progress(&self, id: TurnId) -> bool {
        matches!(&self.activity, SessionActivity::ActiveTurn(active)
            if active.id == id && matches!(active.phase, ActivePhase::Running(_)))
    }

    pub fn accepts_terminal(&self, id: TurnId) -> bool {
        match &self.activity {
            SessionActivity::PendingTurn(_) => true,
            SessionActivity::ActiveTurn(active) => active.id == id,
            SessionActivity::Idle | SessionActivity::Managing(_) => false,
        }
    }

    pub(crate) fn intermediate(&mut self, id: TurnId) -> bool {
        if !self.progress(id) {
            return false;
        }
        // A tool-loop response may have no UsageUpdated event.
        if let SessionActivity::ActiveTurn(active) = &mut self.activity {
            active.settle_response(&mut self.telemetry);
        }
        true
    }

    pub fn progress(&mut self, id: TurnId) -> bool {
        if let SessionActivity::ActiveTurn(active) = &mut self.activity
            && active.id == id
        {
            active.network = None;
        }
        self.set_tail(id, TurnTail::Waiting)
    }

    fn set_tail(&mut self, id: TurnId, tail: TurnTail) -> bool {
        if !self.accepts_progress(id) {
            return false;
        }
        let SessionActivity::ActiveTurn(active) = &mut self.activity else {
            unreachable!("accepted a running turn");
        };
        active.phase = ActivePhase::Running(tail);
        true
    }

    pub fn clear_stream(&mut self, id: TurnId) -> bool {
        let SessionActivity::ActiveTurn(active) = &mut self.activity else {
            return false;
        };
        if active.id != id {
            return false;
        }
        match &active.phase {
            ActivePhase::Running(_) => {
                active.network = None;
                active.phase = ActivePhase::Running(TurnTail::Waiting);
                true
            }
            ActivePhase::AwaitingStart | ActivePhase::Compacting { .. } => false,
        }
    }

    pub fn update_usage(
        &mut self,
        id: TurnId,
        usage: TokenUsage,
        profile: ModelProfileRef,
        model_role: ModelRole,
        input_token_limit: u64,
        context_window_tokens: u64,
    ) -> bool {
        if !self.accepts_active(id) {
            return false;
        }
        let slot = self.observe_profile(model_role, &profile);
        slot.response = Some(ResponseUsageSnapshot {
            profile,
            usage,
            input_token_limit,
            context_window_tokens,
        });
        if let SessionActivity::ActiveTurn(active) = &mut self.activity
            && active.role == model_role
        {
            active.settle_response(&mut self.telemetry);
        }
        true
    }

    pub fn update_context_usage(&mut self, id: TurnId, snapshot: ContextTokenSnapshot) -> bool {
        if !self.accepts_active(id) {
            return false;
        }
        if let SessionActivity::ActiveTurn(ActiveTurn {
            phase:
                ActivePhase::Compacting {
                    trigger: CompactionTrigger::Manual,
                    refreshed,
                },
            ..
        }) = &mut self.activity
        {
            *refreshed = Some(snapshot.model_role);
        }
        let slot = self.observe_profile(snapshot.model_role, &snapshot.profile);
        slot.context = Some(snapshot);
        true
    }

    /// Accept a terminal event for the exact active turn or for the sole
    /// pending operation whose engine ID has not yet been announced.
    pub fn finish(&mut self, id: TurnId) -> Option<OperationKind> {
        if !self.accepts_terminal(id) {
            return None;
        }
        let kind = match &mut self.activity {
            SessionActivity::PendingTurn(pending) => pending.kind,
            SessionActivity::ActiveTurn(active) if active.id == id => {
                active.finish_attempt(&mut self.telemetry);
                active.kind
            }
            SessionActivity::Idle
            | SessionActivity::Managing(_)
            | SessionActivity::ActiveTurn(_) => {
                return None;
            }
        };
        self.activity = SessionActivity::Idle;
        self.mcp_loading = false;
        Some(kind)
    }

    /// Revision settles on the new snapshot; approval settles only when
    /// the engine also confirms the durable fresh handoff request.
    pub fn settle_plan_state(&mut self, state: &PlanWorkflowState) -> bool {
        let SessionActivity::PendingTurn(pending) = &self.activity else {
            return false;
        };
        let settled = match (pending.kind, state) {
            (
                OperationKind::PlanRevise { expected },
                PlanWorkflowState::Planning {
                    previous: Some(artifact),
                    ..
                },
            ) => artifact.version == expected,
            _ => false,
        };
        if settled {
            self.activity = SessionActivity::Idle;
        }
        settled
    }

    pub fn settle_fresh_handoff_request(&mut self, version: PlanVersion) -> bool {
        let SessionActivity::PendingTurn(PendingTurn {
            kind: OperationKind::PlanImplement { expected },
            ..
        }) = self.activity
        else {
            return false;
        };
        if expected != version {
            return false;
        }
        self.activity = SessionActivity::Idle;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TURN: TurnId = TurnId::new(7);

    #[test]
    fn inspect_role_reconciliation_updates_all_activity_without_moving_telemetry() {
        for phase in 0..3 {
            let mut state = SessionState::default();
            state.install_model(
                ModelRole::Explore,
                ModelProfileRef::new("p", "explore"),
                None,
            );
            state.install_model(
                ModelRole::Builder,
                ModelProfileRef::new("p", "builder"),
                None,
            );
            let telemetry = state.telemetry.clone();
            state.begin_operation(
                OperationKind::Submit,
                SessionMode::Build,
                ModelRole::Explore,
            );
            if phase > 0 {
                state.start_turn(TURN, SessionMode::Build, ModelRole::Explore);
            }
            if phase > 1 {
                state.compaction_started(
                    TURN,
                    CompactionTrigger::AutomaticMidTurn,
                    ModelRole::Explore,
                );
            }
            state.reconcile_inspect_role(ModelRole::Builder);
            assert_eq!(state.in_flight_role(), Some(ModelRole::Builder));
            assert_eq!(state.telemetry, telemetry);
            assert_eq!(state.is_compacting(), phase == 2);
        }
    }

    #[test]
    fn pending_operation_locks_and_learns_id() {
        let mut state = SessionState::default();
        assert!(state.begin_operation(OperationKind::Submit, SessionMode::Plan, ModelRole::Plan,));
        assert!(!state.begin_operation(OperationKind::Skill, SessionMode::Plan, ModelRole::Plan,));
        assert_eq!(state.cancel_target(), Some(None));
        assert_eq!(
            state.start_turn(TURN, SessionMode::Plan, ModelRole::Plan),
            Some(StartTransition::Pending(OperationKind::Submit))
        );
        assert_eq!(state.cancel_target(), Some(Some(TURN)));
        assert_eq!(state.in_flight_mode(), Some(SessionMode::Plan));
    }

    #[test]
    fn all_compaction_triggers_have_named_transitions() {
        let mut manual = SessionState::default();
        assert!(manual.begin_operation(
            OperationKind::ManualCompaction,
            SessionMode::Build,
            ModelRole::Build,
        ));
        assert!(
            manual
                .compaction_started(TURN, CompactionTrigger::Manual, ModelRole::Build)
                .is_some()
        );
        assert!(manual.is_compacting());
        assert!(
            manual
                .compaction_completed(TURN, CompactionTrigger::Manual)
                .is_some()
        );
        assert!(!manual.is_busy());

        for trigger in [
            CompactionTrigger::AutomaticPreTurn,
            CompactionTrigger::AutomaticMidTurn,
        ] {
            let mut state = SessionState::default();
            assert!(state.begin_operation(
                OperationKind::Submit,
                SessionMode::Build,
                ModelRole::Build,
            ));
            assert!(
                state
                    .compaction_started(TURN, trigger, ModelRole::Build)
                    .is_some()
            );
            assert!(state.compaction_completed(TURN, trigger).is_some());
            match (trigger, state.activity()) {
                (CompactionTrigger::AutomaticPreTurn, SessionActivity::ActiveTurn(active)) => {
                    assert!(matches!(active.phase, ActivePhase::AwaitingStart));
                }
                (CompactionTrigger::AutomaticMidTurn, SessionActivity::ActiveTurn(active)) => {
                    assert!(matches!(
                        active.phase,
                        ActivePhase::Running(TurnTail::Waiting)
                    ));
                }
                _ => panic!("unexpected compaction transition"),
            }
        }
    }

    #[test]
    fn pending_terminal_is_accepted_before_start() {
        let mut state = SessionState::default();
        assert!(state.begin_operation(
            OperationKind::ManualCompaction,
            SessionMode::Build,
            ModelRole::Build,
        ));
        assert_eq!(state.finish(TURN), Some(OperationKind::ManualCompaction));
        assert!(!state.is_busy());
    }

    #[test]
    fn stale_progress_and_terminal_are_inert() {
        let mut state = SessionState::default();
        assert!(
            state.begin_operation(OperationKind::Submit, SessionMode::Build, ModelRole::Build,)
        );
        state
            .start_turn(TURN, SessionMode::Build, ModelRole::Build)
            .unwrap();
        let stale = TurnId::new(8);
        assert!(!state.progress(stale));
        assert_eq!(state.finish(stale), None);
        assert!(state.is_busy());
    }

    #[test]
    fn retry_is_replaced_by_progress() {
        let mut state = SessionState::default();
        assert!(
            state.begin_operation(OperationKind::Submit, SessionMode::Build, ModelRole::Build,)
        );
        state
            .start_turn(TURN, SessionMode::Build, ModelRole::Build)
            .unwrap();
        assert!(state.retry(
            TURN,
            1,
            Duration::from_millis(500),
            Duration::from_secs(280),
            "offline".to_string()
        ));
        assert!(state.progress(TURN));
        assert!(matches!(
            state.activity(),
            SessionActivity::ActiveTurn(ActiveTurn {
                phase: ActivePhase::Running(TurnTail::Waiting),
                ..
            })
        ));
    }

    #[test]
    fn whole_operation_clock_survives_all_automatic_phases_and_restarts_from_idle() {
        let mut state = SessionState::default();
        let start = state.observed_at();
        assert!(state.begin_operation(OperationKind::Submit, SessionMode::Build, ModelRole::Build));
        assert_eq!(state.elapsed(), Some(Duration::ZERO));
        state.observe_clock(start + Duration::from_secs(2));
        state
            .compaction_started(TURN, CompactionTrigger::AutomaticPreTurn, ModelRole::Build)
            .unwrap();
        state.observe_clock(start + Duration::from_secs(4));
        state
            .compaction_completed(TURN, CompactionTrigger::AutomaticPreTurn)
            .unwrap();
        assert!(matches!(
            state.activity(),
            SessionActivity::ActiveTurn(ActiveTurn {
                phase: ActivePhase::AwaitingStart,
                ..
            })
        ));
        state.observe_clock(start + Duration::from_secs(5));
        state
            .start_turn(TURN, SessionMode::Build, ModelRole::Build)
            .unwrap();
        assert_eq!(state.elapsed(), Some(Duration::from_secs(5)));
        state.observe_clock(start + Duration::from_secs(6));
        assert!(state.progress(TURN));
        state.observe_clock(start + Duration::from_secs(7));
        assert!(state.retry(
            TURN,
            1,
            Duration::from_secs(4),
            Duration::from_secs(280),
            "offline".into()
        ));
        state.observe_clock(start + Duration::from_secs(8));
        assert!(state.stream(TURN, Message::assistant("resumed")));
        state.observe_clock(start + Duration::from_secs(9));
        state
            .compaction_started(TURN, CompactionTrigger::AutomaticMidTurn, ModelRole::Build)
            .unwrap();
        state.observe_clock(start + Duration::from_secs(10));
        state
            .compaction_completed(TURN, CompactionTrigger::AutomaticMidTurn)
            .unwrap();
        assert_eq!(state.elapsed(), Some(Duration::from_secs(10)));
        state.observe_clock(start);
        assert_eq!(state.observed_at(), start + Duration::from_secs(10));
        assert_eq!(state.elapsed(), Some(Duration::from_secs(10)));
        assert!(state.finish(TURN).is_some());
        assert_eq!(state.elapsed(), None);

        state.observe_clock(start + Duration::from_secs(20));
        state
            .start_turn(TurnId::new(8), SessionMode::Build, ModelRole::Build)
            .unwrap();
        assert_eq!(state.elapsed(), Some(Duration::ZERO));
        state.observe_clock(start + Duration::from_secs(22));
        assert_eq!(state.elapsed(), Some(Duration::from_secs(2)));
        state.reset_for_restore();
        assert_eq!(state.elapsed(), None);
        state
            .compaction_started(TurnId::new(9), CompactionTrigger::Manual, ModelRole::Build)
            .unwrap();
        assert_eq!(state.elapsed(), Some(Duration::ZERO));
        state
            .compaction_completed(TurnId::new(9), CompactionTrigger::Manual)
            .unwrap();
        assert_eq!(state.elapsed(), None);
    }

    #[test]
    fn countdown_is_typed_saturating_and_only_matching_running_events_replace_it() {
        let mut state = SessionState::default();
        let start = state.observed_at();
        state.begin_operation(OperationKind::Submit, SessionMode::Build, ModelRole::Build);
        assert!(!state.retry(
            TURN,
            1,
            Duration::ZERO,
            Duration::from_secs(280),
            "not started".into()
        ));
        state
            .start_turn(TURN, SessionMode::Build, ModelRole::Build)
            .unwrap();
        state.observe_clock(start + Duration::from_secs(12));
        state.retry(
            TURN,
            1,
            Duration::ZERO,
            Duration::from_secs(280),
            "immediate".into(),
        );
        let notice = |state: &SessionState| {
            let SessionActivity::ActiveTurn(ActiveTurn {
                phase: ActivePhase::Running(TurnTail::Retrying(notice)),
                ..
            }) = state.activity()
            else {
                panic!("retry tail")
            };
            notice.clone()
        };
        assert_eq!(
            notice(&state).countdown(state.observed_at()),
            RetryCountdown::Immediate
        );
        state.retry(
            TURN,
            2,
            Duration::from_millis(1500),
            Duration::from_secs(280),
            "backoff".into(),
        );
        let received = state.observed_at();
        assert_eq!(
            notice(&state).countdown(received),
            RetryCountdown::Pending(Duration::from_millis(1500))
        );
        state.observe_clock(received + Duration::from_secs(1));
        assert_eq!(
            notice(&state).countdown(state.observed_at()),
            RetryCountdown::Pending(Duration::from_millis(500))
        );
        state.observe_clock(received + Duration::from_millis(1500));
        assert_eq!(
            notice(&state).countdown(state.observed_at()),
            RetryCountdown::Elapsed
        );
        state.observe_clock(received + Duration::from_secs(2));
        assert_eq!(
            notice(&state).countdown(state.observed_at()),
            RetryCountdown::Elapsed
        );
        let old = notice(&state);
        let stale = TurnId::new(99);
        assert!(!state.retry(
            stale,
            3,
            Duration::MAX,
            Duration::from_secs(280),
            "stale".into()
        ));
        assert!(!state.stream(stale, Message::assistant("stale")));
        assert!(!state.progress(stale));
        assert!(!state.clear_stream(stale));
        assert_eq!(state.finish(stale), None);
        assert!(
            state
                .start_turn(stale, SessionMode::Build, ModelRole::Build)
                .is_none()
        );
        assert!(
            state
                .compaction_started(stale, CompactionTrigger::AutomaticMidTurn, ModelRole::Build)
                .is_none()
        );
        assert_eq!(notice(&state), old);
        assert_eq!(state.elapsed(), Some(Duration::from_secs(14)));
        state.retry(
            TURN,
            3,
            Duration::from_secs(4),
            Duration::from_secs(280),
            "new attempt".into(),
        );
        assert_eq!(
            notice(&state).countdown(state.observed_at()),
            RetryCountdown::Pending(Duration::from_secs(4))
        );
        assert_eq!(state.elapsed(), Some(Duration::from_secs(14)));
        state.retry(
            TURN,
            4,
            Duration::MAX,
            Duration::from_secs(280),
            "no instant addition overflow".into(),
        );
        assert_eq!(
            notice(&state).countdown(state.observed_at()),
            RetryCountdown::Pending(Duration::MAX)
        );
        assert!(state.progress(TURN));
        assert!(matches!(
            state.activity(),
            SessionActivity::ActiveTurn(ActiveTurn {
                phase: ActivePhase::Running(TurnTail::Waiting),
                ..
            })
        ));
        state
            .compaction_started(TURN, CompactionTrigger::AutomaticMidTurn, ModelRole::Build)
            .unwrap();
        assert!(!state.retry(
            TURN,
            5,
            Duration::ZERO,
            Duration::from_secs(280),
            "suppressed compaction".into()
        ));
        assert_eq!(state.elapsed(), Some(Duration::from_secs(14)));
    }

    #[test]
    fn pending_terminal_and_model_management_settlement_drop_the_timer() {
        for kind in [
            OperationKind::Submit,
            OperationKind::ManualCompaction,
            OperationKind::ModelManagement,
        ] {
            let mut state = SessionState::default();
            state.begin_operation(kind, SessionMode::Build, ModelRole::Build);
            state.observe_clock(state.observed_at() + Duration::from_secs(2));
            assert_eq!(state.elapsed(), Some(Duration::from_secs(2)));
            if kind == OperationKind::ModelManagement {
                assert_eq!(state.finish(TURN), None);
                state.finish_model_management();
            } else {
                assert_eq!(state.finish(TURN), Some(kind));
            }
            assert_eq!(state.elapsed(), None);
        }
    }

    #[test]
    fn checkpoint_invalidates_old_projections_but_preserves_a_manual_refresh() {
        let mut state = SessionState::default();
        let role = ModelRole::Build;
        let snapshot = |tokens| ContextTokenSnapshot {
            profile: ModelProfileRef::new("provider", "model"),
            model_role: role,
            projected_input_tokens: Some(tokens),
            known_input_tokens: tokens,
            unresolved_media: Default::default(),
            source: zevria_model::ContextTokenSource::Exact,
            automatic_trigger: 80_000,
            input_token_limit: 100_000,
            context_window_tokens: 128_000,
        };
        state.start_turn(TURN, SessionMode::Build, role).unwrap();
        assert!(state.update_context_usage(TURN, snapshot(90_000)));
        state.finish(TURN).unwrap();
        let manual = CompactionTrigger::Manual;
        state.compaction_started(TURN, manual, role).unwrap();
        assert_eq!(state.telemetry(role).context(), Some(&snapshot(90_000)));
        assert!(state.update_context_usage(TURN, snapshot(12_000)));
        state.compaction_completed(TURN, manual).unwrap();
        assert_eq!(state.telemetry(role).context(), Some(&snapshot(12_000)));
        let auto = CompactionTrigger::AutomaticPreTurn;
        state.compaction_started(TURN, auto, role).unwrap();
        state.compaction_completed(TURN, auto).unwrap();
        assert!(state.telemetry(role).context().is_none());
        assert!(state.update_context_usage(TURN, snapshot(9_000)));
        assert_eq!(state.telemetry(role).context(), Some(&snapshot(9_000)));
    }

    #[test]
    fn role_telemetry_is_separate_and_profile_changes_clear_companions() {
        let mut state = SessionState::default();
        assert!(
            state.begin_operation(OperationKind::Submit, SessionMode::Build, ModelRole::Build,)
        );
        state
            .start_turn(TURN, SessionMode::Build, ModelRole::Build)
            .unwrap();
        let old = ModelProfileRef::new("provider-a", "build-a");
        let snapshot = ContextTokenSnapshot {
            profile: old.clone(),
            model_role: ModelRole::Build,
            projected_input_tokens: Some(12_000),
            known_input_tokens: 12_000,
            unresolved_media: Default::default(),
            source: zevria_model::ContextTokenSource::Exact,
            automatic_trigger: 80_000,
            input_token_limit: 100_000,
            context_window_tokens: 128_000,
        };
        assert!(state.update_context_usage(TURN, snapshot));
        assert!(state.update_usage(
            TURN,
            TokenUsage {
                input_tokens: 10,
                cached_tokens: 2,
                output_tokens: 3,
                total_tokens: 13,
            },
            old.clone(),
            ModelRole::Build,
            100_000,
            128_000,
        ));
        let build = state.telemetry(ModelRole::Build);
        assert_eq!(build.authoritative_profile(), Some(&old));
        assert!(build.context().is_some());
        assert_eq!(
            build.response().expect("response").limits(),
            (100_000, 128_000)
        );
        assert_eq!(build.response().expect("response").profile(), &old);
        assert!(state.telemetry(ModelRole::Plan).context().is_none());

        assert!(state.model_call_started(TURN, 2));
        assert!(state.network_status(
            TURN,
            2,
            1,
            NetworkTransport::Http,
            NetworkStatus::AttemptStarted
        ));
        let replacement = ModelProfileRef::new("provider-b", "build-b");
        assert!(state.update_usage(
            TURN,
            TokenUsage {
                input_tokens: 20,
                cached_tokens: 4,
                output_tokens: 5,
                total_tokens: 25,
            },
            replacement.clone(),
            ModelRole::Build,
            90_000,
            120_000,
        ));
        let build = state.telemetry(ModelRole::Build);
        assert_eq!(build.authoritative_profile(), Some(&replacement));
        assert!(build.context().is_none());
        assert!(build.last_transport.is_none());
        assert!(state.current_transport(ModelRole::Build).is_none());
        assert_eq!(
            build.response().expect("new response").limits(),
            (90_000, 120_000)
        );

        assert!(!state.update_usage(
            TurnId::new(99),
            TokenUsage::default(),
            ModelProfileRef::new("stale", "stale"),
            ModelRole::Plan,
            1,
            1,
        ));
        assert!(
            state
                .telemetry(ModelRole::Plan)
                .authoritative_profile()
                .is_none()
        );
    }
}
