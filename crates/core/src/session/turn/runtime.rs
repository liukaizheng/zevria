//! One FIFO dispatcher and one supervisor for turns and model maintenance.

use crate::session::SessionEngine;
use crate::session::turn::execution::{Rejection, TurnWork};
use futures_util::FutureExt as _;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zevria_foundation::policy::TurnId;
use zevria_model::models::{ModelManagementRequest, ModelManagementResult};
use zevria_session_api::command::{
    CommandControlAction, ControlCommand, ManagementCommand, SessionCommand, TurnCommand,
};
use zevria_session_api::event::{ModeSelectionResult, SessionEvent, SessionEventSender};
use zevria_session_api::provider::ModelProvider;
use zevria_session_api::question::QuestionResponder;
use zevria_session_api::turn::TurnContext;
use zevria_session_api::worker::WorkerControlRouter;
use zevria_session_api::{
    EnsembleEvent, JobEvent, ManagementEvent, SideChatCommand, SideChatEvent,
};
use zevria_transcript::SessionReplayError;
use zevria_workflow::ensemble::latest_ensemble_recovery;
use zevria_workflow::ensemble_review::WorkerControlResult;

mod model_change;
use model_change::{ActiveModelTurn, ModelQueue, model_busy};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunControl {
    Continue,
    Shutdown,
}

enum ActiveWork {
    Turn(TurnContext),
    Maintenance {
        request_id: String,
        cancellation: CancellationToken,
        models: bool,
    },
    PausedModelChange,
}

/// Only queries that the router can serve without changing session state
/// may accompany a continuation. Unknown commands keep precedence.
fn preempts_job_continuation(command: &SessionCommand) -> bool {
    match command {
        SessionCommand::Control(ControlCommand::Command(control)) => {
            !matches!(control.action, CommandControlAction::Inspect { .. })
        }
        SessionCommand::Manage(ManagementCommand::Skills { request, .. }) => request.is_mutation(),
        SessionCommand::Manage(ManagementCommand::Mcp { request, .. }) => !request.is_query(),
        _ => true,
    }
}

/// Lookahead never routes commands. Every consumer reads the same FIFO,
/// including the supervisor and the model-selection boundary.
struct CommandInbox {
    receiver: mpsc::UnboundedReceiver<SessionCommand>,
    buffered: VecDeque<SessionCommand>,
}

impl CommandInbox {
    fn preempts_continuation(&mut self) -> bool {
        // Snapshot once: a polling frontend must not extend the scan.
        let available = self.receiver.len();
        if self.buffered.iter().any(preempts_job_continuation) {
            return true;
        }
        for _ in 0..available {
            let Ok(command) = self.receiver.try_recv() else {
                break;
            };
            let preempts = preempts_job_continuation(&command);
            self.buffered.push_back(command);
            if preempts {
                return true;
            }
        }
        // A query must not let work start ahead of a known disconnect.
        // With no commands, supervise's biased receive handles EOF as usual.
        !self.buffered.is_empty() && self.is_closed()
    }

    async fn recv(&mut self) -> Option<SessionCommand> {
        match self.buffered.pop_front() {
            Some(command) => Some(command),
            None => self.receiver.recv().await,
        }
    }

    fn try_recv(&mut self) -> Option<SessionCommand> {
        self.buffered
            .pop_front()
            .or_else(|| self.receiver.try_recv().ok())
    }

    fn len(&self) -> usize {
        self.buffered.len() + self.receiver.len()
    }

    fn is_empty(&self) -> bool {
        self.buffered.is_empty() && self.receiver.is_empty()
    }

    fn is_closed(&self) -> bool {
        self.receiver.is_closed()
    }
}

struct RunQueue {
    pending: VecDeque<TurnWork>,
    models: ModelQueue,
}

impl RunQueue {
    fn take_next(&mut self) -> Option<TurnWork> {
        if self.models.is_held() {
            return None;
        }
        self.pending.pop_front()
    }
}

struct ActiveWorkControl {
    work: ActiveWork,
    side_chat_tx: Option<mpsc::UnboundedSender<SideChatCommand>>,
    question_responder: Option<QuestionResponder>,
    worker_controls: WorkerControlRouter,
    command_jobs: Option<zevria_session_api::CommandJobs>,
    skill_queries: Arc<Mutex<zevria_instructions::skill::SkillContext>>,
    mcp_queries: Option<Arc<dyn zevria_session_api::mcp::McpSessionService>>,
    model_turn: Option<ActiveModelTurn>,
}

impl<P: ModelProvider> SessionEngine<P> {
    /// Explicit composition-root grant for frontend ordering barriers, never
    /// installed on children or workers. Notifications are not persisted.
    pub fn with_idle_notifications(mut self) -> Self {
        self.capabilities.idle_notifications = true;
        self
    }

    /// Restored work and queued turns run FIFO. Shutdown cancels and drains the
    /// active work, discards the queue, and repairs persistence only on normal exit.
    pub async fn run(
        mut self,
        commands: mpsc::UnboundedReceiver<SessionCommand>,
        events: SessionEventSender,
    ) -> Result<(), SessionReplayError> {
        self.ensure_replay_valid()?;
        let mut commands = CommandInbox {
            receiver: commands,
            buffered: VecDeque::new(),
        };
        let mut queue = RunQueue {
            pending: self.restored_work(),
            models: ModelQueue::default(),
        };
        let mut mcp_changes = self.capabilities.mcp.as_ref().map(|mcp| mcp.changes());
        self.sync_mcp(&events).await;
        let mut completions = self
            .capabilities
            .command_jobs
            .as_ref()
            .filter(|jobs| !jobs.is_closed())
            .map(|jobs| jobs.completions_changed());
        if queue.pending.is_empty() && commands.is_empty() {
            self.refresh_continuation_offer(&events).await;
        }
        let mut prewarmed = false;
        while !events.is_closed() {
            let control = if let Some(work) = queue.take_next() {
                prewarmed = false;
                self.dispatch_work(work, &mut commands, &mut queue, &events)
                    .await?
            } else {
                let role = self.policies.policy(self.selected_mode()).model_role;
                tokio::select! {
                    biased;
                    () = events.closed() => break,
                    command = commands.recv() => {
                        let Some(command) = command else { break };
                        // The idle future is dropped before command dispatch.
                        // Completing the command begins a fresh idle period.
                        prewarmed = false;
                        self.dispatch_idle(command, &mut commands, &mut queue, &events).await?
                    }
                    changed = async {
                        match &mut completions {
                            Some(receiver) => receiver.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if changed.is_err() || self.capabilities.command_jobs.as_ref().is_some_and(|jobs| jobs.is_closed()) { completions = None; }
                        self.refresh_continuation_offer(&events).await;
                        RunControl::Continue
                    }
                    changed = async {
                        match &mut mcp_changes {
                            Some(receiver) => receiver.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if changed.is_err() { mcp_changes = None; }
                        self.sync_mcp(&events).await;
                        RunControl::Continue
                    }
                    () = self.provider.prewarm(role), if !prewarmed && !queue.models.is_held() => {
                        prewarmed = true;
                        RunControl::Continue
                    }
                }
            };
            if control == RunControl::Shutdown {
                break;
            }
            if queue.pending.is_empty() && commands.is_empty() {
                self.refresh_continuation_offer(&events).await;
            }
        }
        self.repair_transcript_on_exit();
        Ok(())
    }

    fn restored_work(&self) -> VecDeque<TurnWork> {
        let mut pending = VecDeque::new();
        if self.side_chat.is_none()
            && !self.conversation.is_read_only()
            && let Some(recovery) = latest_ensemble_recovery(
                self.conversation
                    .items()
                    .iter()
                    .filter_map(|item| item.ensemble_record()),
            )
        {
            pending.push_back(TurnWork::ResumeEnsemble(Box::new(recovery)));
        }
        pending
    }

    fn repair_transcript_on_exit(&mut self) {
        if !self.conversation.is_read_only()
            && let Err(error) = self.conversation.ensure_durable()
        {
            tracing::error!("failed to repair the transcript during shutdown: {error:#}");
        }
    }

    async fn dispatch_idle(
        &mut self,
        command: SessionCommand,
        commands: &mut CommandInbox,
        queue: &mut RunQueue,
        events: &SessionEventSender,
    ) -> Result<RunControl, SessionReplayError> {
        self.ensure_replay_valid()?;
        if self.side_chat.is_some() && matches!(command, SessionCommand::Manage(_)) {
            return Ok(RunControl::Continue);
        }
        let (action, reply) = self.route_idle_command(command, false);
        if let Some(reply) = reply {
            let _ = events.send(reply).await;
        }
        let command = match action {
            CommandAction::Continue => return Ok(RunControl::Continue),
            CommandAction::Shutdown => return Ok(RunControl::Shutdown),
            CommandAction::Dispatch(command) => command,
            CommandAction::Queue(_) => unreachable!("idle work is dispatched, not queued"),
        };
        if queue.models.is_held()
            && matches!(command, SessionCommand::Turn(_) | SessionCommand::Manage(_))
            && !matches!(
                command,
                SessionCommand::Manage(ManagementCommand::Models { .. })
            )
        {
            if let SessionCommand::Turn(command) = command {
                queue.pending.push_back(TurnWork::Command(command));
                return Ok(RunControl::Continue);
            }
            let control = self.work_control(
                ActiveWork::PausedModelChange,
                Arc::new(Mutex::new(self.management_skill_context()?)),
                None,
            );
            let (action, reply) = control.handle_command::<P>(Some(command), &mut queue.pending);
            if let Some(reply) = reply {
                let _ = events.send(reply).await;
            }
            return Ok(action);
        }
        match command {
            SessionCommand::Turn(command) => {
                self.dispatch_work(TurnWork::Command(command), commands, queue, events)
                    .await
            }
            SessionCommand::Manage(ManagementCommand::SetMode { request_id, mode }) => {
                self.manage_mode(request_id, mode, events).await?;
                if queue.pending.is_empty() && commands.is_empty() {
                    self.refresh_continuation_offer(events).await;
                }
                Ok(RunControl::Continue)
            }
            SessionCommand::Manage(ManagementCommand::Skills {
                request_id,
                request,
            }) => {
                self.manage_skills(request_id, request, events).await?;
                Ok(RunControl::Continue)
            }
            SessionCommand::Manage(ManagementCommand::Models {
                request_id,
                request,
            }) => {
                self.dispatch_models(request_id, request, commands, queue, events)
                    .await
            }
            SessionCommand::Manage(ManagementCommand::Mcp {
                request_id,
                request,
            }) => {
                let cancellation = CancellationToken::new();
                if request.is_query() {
                    self.manage_mcp(request_id, request, events, &cancellation)
                        .await;
                    return Ok(RunControl::Continue);
                }
                let control = self.work_control(
                    ActiveWork::Maintenance {
                        request_id: request_id.clone(),
                        cancellation: cancellation.clone(),
                        models: false,
                    },
                    Arc::new(Mutex::new(self.management_skill_context()?)),
                    None,
                );
                Self::supervise(
                    async {
                        self.manage_mcp(request_id, request, events, &cancellation)
                            .await;
                        Ok(())
                    }
                    .boxed(),
                    &control,
                    commands,
                    &mut queue.pending,
                    events,
                )
                .await
                .map(|(outcome, ())| outcome)
            }
            SessionCommand::Control(_) => unreachable!("control plane consumed the command"),
        }
    }

    fn work_control(
        &self,
        work: ActiveWork,
        skill_queries: Arc<Mutex<zevria_instructions::skill::SkillContext>>,
        model_turn: Option<ActiveModelTurn>,
    ) -> ActiveWorkControl {
        ActiveWorkControl {
            work,
            side_chat_tx: self.capabilities.side_chat_tx.clone(),
            question_responder: self.capabilities.question_responder.clone(),
            worker_controls: self.capabilities.worker_controls.clone(),
            command_jobs: self.capabilities.command_jobs.clone(),
            skill_queries,
            mcp_queries: self.capabilities.mcp.clone(),
            model_turn,
        }
    }

    async fn dispatch_work(
        &mut self,
        work: TurnWork,
        commands: &mut CommandInbox,
        queue: &mut RunQueue,
        events: &SessionEventSender,
    ) -> Result<RunControl, SessionReplayError> {
        queue.models.last_turn = None;
        let turn = self.next_turn(work.mode());
        if matches!(
            &work,
            TurnWork::Command(TurnCommand::ContinueAfterJobs { .. })
        ) && (!queue.pending.is_empty() || commands.preempts_continuation())
        {
            self.capabilities
                .job_follow
                .raise_floor(TurnId::new(turn.id.get().saturating_add(1)));
            self.finish_rejected(
                &turn,
                events,
                Rejection::Rejected(
                    "newer queued work takes precedence over background jobs".into(),
                ),
            )
            .await?;
            self.refresh_continuation_offer(events).await;
            if self.capabilities.idle_notifications && queue.pending.is_empty() {
                let _ = events.send(SessionEvent::EngineIdle).await;
            }
            return Ok(RunControl::Continue);
        }
        let skill_queries = self.enter_turn()?;
        let model_turn = self.active_model_turn(&work);
        let control = self.work_control(ActiveWork::Turn(turn.clone()), skill_queries, model_turn);
        // Preserve the Send-only provider contract by erasing the nested future.
        let active = self.execute_turn(work, events, &turn).boxed();
        let outcome = Self::supervise(active, &control, commands, &mut queue.pending, events).await;
        self.exit_turn();
        if outcome.is_err() {
            events.stream_cleared(turn.id);
        }
        if outcome?.0 == RunControl::Shutdown || commands.is_closed() || events.is_closed() {
            return Ok(RunControl::Shutdown);
        }
        if let Some(model_turn) = control.model_turn.as_ref().filter(|turn| turn.started()) {
            queue.models.last_turn = Some((turn.id, turn.mode));
            // Intake commands already buffered at the boundary. In particular,
            // finishing in the same poll as another command must not let the
            // FIFO overtake a selection (or its withdrawal) behind that command.
            for _ in 0..commands.len() {
                let Some(command) = commands.try_recv() else {
                    break;
                };
                let (action, reply) =
                    control.handle_command::<P>(Some(command), &mut queue.pending);
                if let Some(reply) = reply {
                    let _ = events.send(reply).await;
                }
                if action == RunControl::Shutdown {
                    return Ok(RunControl::Shutdown);
                }
            }
            if commands.is_closed() || events.is_closed() {
                return Ok(RunControl::Shutdown);
            }
            if self
                .finish_model_turn(model_turn, commands, queue, events)
                .await?
                == RunControl::Shutdown
            {
                return Ok(RunControl::Shutdown);
            }
        }
        if queue.pending.is_empty() {
            if commands.is_empty() {
                self.refresh_continuation_offer(events).await;
            }
            if self.capabilities.idle_notifications {
                let _ = events.send(SessionEvent::EngineIdle).await;
            }
        }
        Ok(RunControl::Continue)
    }

    async fn supervise<T>(
        mut active: futures_util::future::BoxFuture<'_, Result<T, SessionReplayError>>,
        control: &ActiveWorkControl,
        commands: &mut CommandInbox,
        pending: &mut VecDeque<TurnWork>,
        events: &SessionEventSender,
    ) -> Result<(RunControl, T), SessionReplayError> {
        let outcome = loop {
            tokio::select! {
                biased;
                () = events.closed() => {
                    control.cancel(None);
                    break active.await.map(|value| (RunControl::Shutdown, value));
                }
                incoming = commands.recv() => {
                    // Apply control effects before polling work that may be
                    // immediately ready; only reply publication may suspend.
                    let (action, reply) = control.handle_command::<P>(incoming, pending);
                    let replying = async {
                        if let Some(reply) = reply {
                            let _ = events.send(reply).await;
                        }
                        action
                    };
                    tokio::pin!(replying);
                    let action = tokio::select! {
                        biased;
                        // Poll work even when commands and their replies are
                        // always ready, so command traffic cannot starve it.
                        result = &mut active => {
                            // Fatal replay bypasses control backpressure. A clean
                            // completion still owes the correlated control reply.
                            break match result {
                                Err(error) => Err(error),
                                Ok(value) => Ok((replying.await, value)),
                            };
                        },
                        action = &mut replying => action,
                    };
                    if action == RunControl::Shutdown {
                        break active.await.map(|value| (RunControl::Shutdown, value));
                    }
                },
                result = &mut active => break result.map(|value| (RunControl::Continue, value)),
            }
        };
        if !matches!(outcome, Ok((RunControl::Continue, _))) {
            pending.clear();
        }
        outcome
    }
}

fn models_reply(request_id: String, result: ModelManagementResult) -> SessionEvent {
    SessionEvent::Manage(ManagementEvent::ModelsResult {
        request_id,
        result: Box::new(result),
    })
}

pub(in crate::session) fn command_control_reply(
    jobs: Option<&zevria_session_api::CommandJobs>,
    control: zevria_session_api::CommandControl,
) -> SessionEvent {
    let request_id = control.request_id.clone();
    let result = jobs.map_or_else(
        || zevria_session_api::CommandControlResult::Rejected {
            message: "command jobs are not enabled for this session".into(),
        },
        |jobs| jobs.handle_control(control),
    );
    SessionEvent::Job(JobEvent::ControlResult {
        request_id,
        result: Box::new(result),
    })
}

impl ActiveWorkControl {
    fn cancel(&self, requested: Option<TurnId>) {
        match &self.work {
            ActiveWork::Turn(turn) if requested.is_none_or(|id| id == turn.id) => {
                turn.cancellation().cancel()
            }
            ActiveWork::Maintenance { cancellation, .. } if requested.is_none() => {
                cancellation.cancel()
            }
            _ => {}
        }
    }

    /// Apply control effects before publication or the next active-work poll.
    fn handle_command<P: ModelProvider>(
        &self,
        incoming: Option<SessionCommand>,
        pending: &mut VecDeque<TurnWork>,
    ) -> (RunControl, Option<SessionEvent>) {
        let (action, reply) = CommandRouter {
            side_chat_tx: self.side_chat_tx.as_ref(),
            active: Some(self),
            question_responder: self.question_responder.as_ref(),
            worker_controls: &self.worker_controls,
            command_jobs: self.command_jobs.as_ref(),
            allow_worker_routes: true,
        }
        .route::<P>(incoming);
        let control = match action {
            CommandAction::Queue(command) => {
                pending.push_back(TurnWork::Command(command));
                RunControl::Continue
            }
            CommandAction::Continue => RunControl::Continue,
            CommandAction::Shutdown => RunControl::Shutdown,
            CommandAction::Dispatch(_) => {
                unreachable!("active work never dispatches management directly")
            }
        };
        (control, reply)
    }
}

/// Scheduling remains with the caller; the control plane owns routing effects.
pub(in crate::session) enum CommandAction {
    Dispatch(SessionCommand),
    Queue(TurnCommand),
    Continue,
    Shutdown,
}

struct CommandRouter<'a> {
    side_chat_tx: Option<&'a mpsc::UnboundedSender<SideChatCommand>>,
    active: Option<&'a ActiveWorkControl>,
    question_responder: Option<&'a QuestionResponder>,
    worker_controls: &'a WorkerControlRouter,
    command_jobs: Option<&'a zevria_session_api::CommandJobs>,
    // The direct test API historically permits explicitly registered routes;
    // production idle dispatch rejects them. Keep that distinction explicit.
    allow_worker_routes: bool,
}
impl CommandRouter<'_> {
    fn route<P: ModelProvider>(
        &self,
        incoming: Option<SessionCommand>,
    ) -> (CommandAction, Option<SessionEvent>) {
        if self.active.is_none()
            && matches!(
                &incoming,
                Some(SessionCommand::Turn(_) | SessionCommand::Manage(_))
            )
        {
            return (
                CommandAction::Dispatch(incoming.expect("dispatch command")),
                None,
            );
        }
        let mut reply = None;
        match incoming {
            Some(SessionCommand::Turn(command)) => return (CommandAction::Queue(command), None),
            Some(SessionCommand::Control(ControlCommand::SideChat(command))) => {
                let failed = match self.side_chat_tx {
                    Some(tx) => tx.send(command).err().map(|error| error.0),
                    None => Some(command),
                };
                let unavailable = "Side Chat is unavailable for this session";
                reply = match failed {
                    Some(SideChatCommand::Create { request_id, .. }) => {
                        Some(SideChatEvent::CreateFailed {
                            request_id,
                            error: unavailable.into(),
                        })
                    }
                    Some(SideChatCommand::Submit { id, .. } | SideChatCommand::Edit { id, .. }) => {
                        Some(SideChatEvent::SubmitRejected {
                            id,
                            error: unavailable.into(),
                        })
                    }
                    _ => None,
                }
                .map(SessionEvent::SideChat);
            }
            Some(SessionCommand::Control(ControlCommand::Command(control))) => {
                reply = Some(command_control_reply(self.command_jobs, control));
            }
            Some(SessionCommand::Control(ControlCommand::Worker(control))) => {
                let result = if self.allow_worker_routes {
                    self.worker_controls.route(control)
                } else {
                    Err(WorkerControlResult::rejected(
                        control,
                        "no active interactive worker review",
                    ))
                };
                if let Err(result) = result {
                    reply = Some(SessionEvent::Ensemble(EnsembleEvent::WorkerControlResult {
                        result: Box::new(result),
                    }));
                }
            }
            Some(SessionCommand::Control(ControlCommand::CancelTurn { turn_id })) => {
                if let Some(active) = self.active {
                    active.cancel(turn_id);
                }
            }
            Some(SessionCommand::Control(ControlCommand::AnswerQuestion {
                request_id,
                response,
            })) => {
                if let Some(responder) = self.question_responder {
                    responder.respond(&request_id, response);
                }
            }
            Some(SessionCommand::Manage(ManagementCommand::SetMode { request_id, .. })) => {
                reply = Some(SessionEvent::Manage(ManagementEvent::ModeResult {
                    request_id,
                    result: ModeSelectionResult::rejected(
                        "busy",
                        "mode changes require an idle session; request was not queued",
                    ),
                }));
            }
            Some(SessionCommand::Manage(ManagementCommand::Skills {
                request_id,
                request,
            })) => {
                let result = if request.is_mutation() {
                    zevria_instructions::skill::SkillManagementResult::error(
                        "busy",
                        "skill mutations require an idle session; request was not queued",
                    )
                } else {
                    let projection = self
                        .active
                        .expect("active skill query")
                        .skill_queries
                        .lock()
                        .expect("skill query projection poisoned");
                    SessionEngine::<P>::query_skills(&projection, &request)
                };
                reply = Some(SessionEvent::Manage(ManagementEvent::SkillsResult {
                    request_id,
                    result: Box::new(result),
                }));
            }
            Some(SessionCommand::Manage(ManagementCommand::Models {
                request_id,
                request,
            })) => {
                let active = self.active.expect("active model routing");
                match &active.work {
                    ActiveWork::Maintenance {
                        request_id: active_id,
                        cancellation,
                        models: true,
                    } if active_id == &request_id
                        && matches!(request, ModelManagementRequest::Cancel) =>
                    {
                        cancellation.cancel();
                    }
                    ActiveWork::Turn(turn) if active.model_turn.is_some() => {
                        let question_pending = active
                            .question_responder
                            .as_ref()
                            .is_some_and(QuestionResponder::has_pending);
                        let result = active.model_turn.as_ref().expect("turn projection").handle(
                            turn,
                            question_pending,
                            &request_id,
                            request,
                        );
                        reply = Some(models_reply(request_id, result));
                    }
                    _ => reply = Some(models_reply(request_id, model_busy())),
                }
            }
            Some(SessionCommand::Manage(ManagementCommand::Mcp {
                request_id,
                request,
            })) => {
                let result = if request.is_query() {
                    crate::session::manage::mcp::query(
                        self.active.and_then(|active| active.mcp_queries.as_deref()),
                        &request,
                    )
                } else {
                    zevria_foundation::McpManagementResult::error(
                        "busy",
                        "MCP changes require an idle session; request was not queued.",
                    )
                };
                reply = Some(SessionEvent::Manage(ManagementEvent::McpResult {
                    request_id,
                    result: Box::new(result),
                }));
            }
            Some(SessionCommand::Control(ControlCommand::Shutdown)) | None => {
                if let Some(active) = self.active {
                    active.cancel(None);
                }
                return (CommandAction::Shutdown, None);
            }
        }
        (CommandAction::Continue, reply)
    }
}

impl<P: ModelProvider> SessionEngine<P> {
    pub(in crate::session) fn route_idle_command(
        &self,
        command: SessionCommand,
        direct: bool,
    ) -> (CommandAction, Option<SessionEvent>) {
        CommandRouter {
            active: None,
            side_chat_tx: self.capabilities.side_chat_tx.as_ref(),
            question_responder: self.capabilities.question_responder.as_ref(),
            worker_controls: &self.capabilities.worker_controls,
            command_jobs: self.capabilities.command_jobs.as_ref(),
            allow_worker_routes: direct,
        }
        .route::<P>(Some(command))
    }
}
