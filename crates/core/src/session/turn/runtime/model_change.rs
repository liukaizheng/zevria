//! Control-only registration during a turn, followed by the normal model
//! maintenance path at the dispatch boundary.

use super::{ActiveWork, RunControl, RunQueue, models_reply};
use crate::session::SessionEngine;
use crate::session::kernel::state::EnginePhase;
use crate::session::manage::models::ModelCatalogProjection;
use crate::session::turn::execution::TurnWork;
use futures_util::FutureExt as _;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zevria_foundation::{
    RequestBehavior,
    policy::{SessionMode, TurnId},
};
use zevria_model::models::{
    DeferredModelSelection, ModelManagementRequest as Request, ModelManagementResult as Reply,
};
use zevria_session_api::provider::ModelProvider;
use zevria_session_api::turn::TurnContext;
use zevria_session_api::{SessionCommand, SessionEventSender, TurnCommand};
use zevria_transcript::SessionReplayError;

#[derive(Default)]
pub(super) struct ModelQueue {
    /// Never matches an earlier turn once any newer work has started.
    pub(super) last_turn: Option<(TurnId, SessionMode)>,
    held: Option<DeferredChange>,
}

impl ModelQueue {
    pub(super) fn is_held(&self) -> bool {
        self.held.is_some()
    }

    fn hold(&mut self, change: DeferredChange) {
        self.last_turn = None;
        self.held = Some(change);
    }
}

struct DeferredChange {
    request_id: String,
    selection: DeferredModelSelection,
}

impl DeferredChange {
    fn matches_retry(&self, request_id: &str, selection: &DeferredModelSelection) -> bool {
        self.request_id == request_id
            && self.selection.turn_id == selection.turn_id
            && self.selection.mode == selection.mode
            && self.selection.scope == selection.scope
            && self.selection.session_generation == selection.session_generation
    }
}

enum ActiveChange {
    Registered(DeferredChange),
    // This attempt owns the barrier, but must not apply automatically at exit.
    Refused(DeferredChange, Reply),
}

pub(super) struct ActiveModelTurn {
    catalog: ModelCatalogProjection,
    started: Arc<AtomicBool>,
    selection: Mutex<Option<ActiveChange>>,
}

pub(super) fn model_busy() -> Reply {
    Reply::rejected(
        "busy",
        "model changes require an idle root session; request was not queued",
    )
}

fn foreign_runtime() -> Reply {
    Reply::rejected(
        "stale_selection",
        "selection belongs to a different session runtime",
    )
}

const QUESTION_PENDING: &str = "answer the current question before changing models";

impl ActiveModelTurn {
    pub(super) fn started(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }

    fn take_selection(&self) -> Option<ActiveChange> {
        self.selection
            .lock()
            .expect("model registration poisoned")
            .take()
    }

    pub(super) fn handle(
        &self,
        turn: &TurnContext,
        question_pending: bool,
        request_id: &str,
        request: Request,
    ) -> Reply {
        if !self.started() {
            return model_busy();
        }
        let mut slot = self.selection.lock().expect("model registration poisoned");
        match request {
            Request::Cancel => match slot.as_ref() {
                Some(ActiveChange::Registered(change)) if change.request_id == request_id => {
                    *slot = None;
                    Reply::Cancelled
                }
                Some(ActiveChange::Refused(change, reply)) if change.request_id == request_id => {
                    reply.clone()
                }
                _ => model_busy(),
            },
            Request::ContinueWithCurrent if matches!(slot.as_ref(), Some(ActiveChange::Refused(change, _)) if change.request_id == request_id) =>
            {
                *slot = None;
                Reply::ContinuedWithCurrent
            }
            Request::List { mode, scope } if mode == turn.mode => {
                if question_pending {
                    Reply::rejected("question_pending", QUESTION_PENDING)
                } else {
                    self.catalog.catalog(mode, scope)
                }
            }
            Request::SelectAfterTurn(selection) => {
                if selection.turn_id != turn.id || selection.mode != turn.mode {
                    return Reply::rejected(
                        "stale_selection",
                        "the selected turn is no longer active",
                    );
                }
                if !self.catalog.matches_runtime(&selection) {
                    return foreign_runtime();
                }
                if slot.as_ref().is_some_and(|pending| !matches!(pending,
                    ActiveChange::Refused(change, _) if change.matches_retry(request_id, &selection))) {
                    return Reply::rejected(
                        "already_registered",
                        "resolve the pending model selection before choosing another",
                    );
                }
                let change = DeferredChange {
                    request_id: request_id.to_owned(),
                    selection: selection.clone(),
                };
                let refusal = if question_pending {
                    Some(Reply::paused("question_pending", QUESTION_PENDING))
                } else {
                    self.catalog
                        .check_target(&selection)
                        .err()
                        .map(|error| Reply::paused("stale_selection", error.to_string()))
                };
                if let Some(reply) = refusal {
                    *slot = Some(ActiveChange::Refused(change, reply.clone()));
                    reply
                } else {
                    *slot = Some(ActiveChange::Registered(change));
                    Reply::Registered(selection)
                }
            }
            _ => model_busy(),
        }
    }
}

impl<P: ModelProvider> SessionEngine<P> {
    pub(super) fn active_model_turn(&mut self, work: &TurnWork) -> Option<ActiveModelTurn> {
        if self.side_chat.is_some()
            || self.conversation.is_read_only()
            || !matches!(
                work,
                TurnWork::Command(
                    TurnCommand::Submit {
                        behavior: RequestBehavior::Standard | RequestBehavior::Orchestrate,
                        ..
                    } | TurnCommand::InvokeSkill { .. }
                        | TurnCommand::InvokeMcpPrompt { .. }
                        | TurnCommand::RevisePlanWithMessage { .. }
                        | TurnCommand::RevisePlanWithSkill { .. }
                        | TurnCommand::ContinueAfterJobs { .. }
                )
            )
        {
            return None;
        }
        // Only the catalog is captured here. Admission is granted after the
        // turn is durably accepted, when a Plan revision may have left Ready.
        let catalog = self.model_catalog_projection().ok()?;
        let started = Arc::new(AtomicBool::new(false));
        if let EnginePhase::Turn {
            model_turn_started, ..
        } = &mut self.phase
        {
            *model_turn_started = Some(started.clone());
        }
        Some(ActiveModelTurn {
            catalog,
            started,
            selection: Mutex::new(None),
        })
    }

    pub(super) async fn finish_model_turn(
        &mut self,
        turn: &ActiveModelTurn,
        commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
        queue: &mut RunQueue,
        events: &SessionEventSender,
    ) -> Result<RunControl, SessionReplayError> {
        match turn.take_selection() {
            Some(ActiveChange::Registered(change)) => {
                self.apply_registered(change, commands, queue, events).await
            }
            Some(ActiveChange::Refused(change, _)) => {
                queue.models.hold(change);
                Ok(RunControl::Continue)
            }
            None => Ok(RunControl::Continue),
        }
    }

    pub(super) async fn dispatch_models(
        &mut self,
        request_id: String,
        request: Request,
        commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
        queue: &mut RunQueue,
        events: &SessionEventSender,
    ) -> Result<RunControl, SessionReplayError> {
        let reply = if let Some(held) = &queue.models.held {
            if request_id != held.request_id {
                model_busy()
            } else {
                match request {
                    Request::ContinueWithCurrent => {
                        self.cancel_model_preview(&request_id);
                        queue.models.held = None;
                        Reply::ContinuedWithCurrent
                    }
                    Request::Cancel if self.model_preview().is_some() => {
                        self.cancel_model_preview(&request_id);
                        Reply::paused(
                            "conversion_declined",
                            "Model conversion declined. Retry, choose another model, or continue with the current model to release queued messages.",
                        )
                    }
                    Request::Confirm { ref preview } if self.model_preview() == Some(preview) => {
                        return self
                            .supervise_model_change(request_id, request, commands, queue, events)
                            .await;
                    }
                    Request::SelectAfterTurn(selection)
                        if self.model_preview().is_none()
                            && held.matches_retry(&request_id, &selection) =>
                    {
                        return self
                            .apply_registered(
                                DeferredChange {
                                    request_id,
                                    selection,
                                },
                                commands,
                                queue,
                                events,
                            )
                            .await;
                    }
                    _ => Reply::paused(
                        "stale_selection",
                        "resolve the pending model change before selecting again",
                    ),
                }
            }
        } else if let Request::SelectAfterTurn(selection) = request {
            // A selection can arrive after its terminal event but before the next
            // turn starts. Use exactly the same maintenance path in this gap.
            if queue.models.last_turn == Some((selection.turn_id, selection.mode)) {
                match self.model_catalog_projection() {
                    Ok(catalog) if !catalog.matches_runtime(&selection) => foreign_runtime(),
                    Ok(catalog) => {
                        let change = DeferredChange {
                            request_id: request_id.clone(),
                            selection,
                        };
                        if let Err(error) = catalog.check_target(&change.selection) {
                            queue.models.hold(change);
                            Reply::paused("stale_selection", error.to_string())
                        } else {
                            return self.apply_registered(change, commands, queue, events).await;
                        }
                    }
                    Err(error) => Reply::rejected("stale_selection", error.to_string()),
                }
            } else {
                Reply::rejected(
                    "stale_selection",
                    "the selected turn is no longer active or has already been superseded",
                )
            }
        } else {
            return self
                .supervise_model_change(request_id, request, commands, queue, events)
                .await;
        };
        let _ = events.send(models_reply(request_id, reply)).await;
        Ok(RunControl::Continue)
    }

    async fn apply_registered(
        &mut self,
        change: DeferredChange,
        commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
        queue: &mut RunQueue,
        events: &SessionEventSender,
    ) -> Result<RunControl, SessionReplayError> {
        let request_id = change.request_id.clone();
        let request = Request::Select {
            mode: change.selection.mode,
            scope: change.selection.scope,
            target: change.selection.target.clone(),
            revision: change.selection.revision.clone(),
        };
        queue.models.hold(change);
        self.supervise_model_change(request_id, request, commands, queue, events)
            .await
    }

    async fn supervise_model_change(
        &mut self,
        request_id: String,
        request: Request,
        commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
        queue: &mut RunQueue,
        events: &SessionEventSender,
    ) -> Result<RunControl, SessionReplayError> {
        let deferred = queue.models.is_held();
        if deferred && (commands.is_closed() || events.is_closed()) {
            return Ok(RunControl::Shutdown);
        }
        let cancellation = CancellationToken::new();
        let control = self.work_control(
            ActiveWork::Maintenance {
                request_id: request_id.clone(),
                cancellation: cancellation.clone(),
                models: true,
            },
            Arc::new(Mutex::new(self.management_skill_context()?)),
            None,
        );
        let active = self
            .manage_models(request_id, request, events, &cancellation, deferred)
            .boxed();
        let (outcome, held) =
            Self::supervise(active, &control, commands, &mut queue.pending, events).await?;
        if !held {
            queue.models.held = None;
        }
        Ok(outcome)
    }
}
