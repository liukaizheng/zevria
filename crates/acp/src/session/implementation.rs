//! Route typed implementation work without transferring or duplicating a session.
use super::{
    AcpError, Arc, CancellationToken, LiveSession, PlanWorkflowState, PromptPhase, SessionCommand,
    SessionEvent, SessionMode, SessionUpdate, StopReason, TurnEvent, Weak, diagnostic_update,
    invalid_params,
};
use crate::{StartedSession, agent::RoutedSessionTarget, project};
use zevria_session_api::{
    ControlCommand, ImplementationFixRequest, ImplementationReviewRequest, PlanEvent, TurnCommand,
};

#[derive(Debug, Clone)]
pub(super) enum ImplementationRoute {
    Review(Box<ImplementationReviewRequest>),
    Fix(Box<ImplementationFixRequest>),
}

#[derive(Debug, Clone)]
pub(super) struct ImplementationRelay {
    origin: Weak<LiveSession>,
    target_id: String,
    mode: SessionMode,
}

impl ImplementationRelay {
    fn label(&self) -> &'static str {
        match self.mode {
            SessionMode::Plan => "implementation review",
            SessionMode::Build => "implementation fix",
        }
    }

    fn target(&self) -> String {
        format!("{:?} session {}", self.mode, self.target_id)
    }

    fn diagnostic(&self, category: &str, text: impl AsRef<str>) {
        if let Some(origin) = self.origin.upgrade() {
            let _ = origin.send_update(diagnostic_update(None, category, text));
        }
    }

    pub(super) fn started(&self) {
        self.diagnostic(
            "implementation-route",
            format!("Running {} in {}.", self.label(), self.target()),
        );
    }

    pub(super) fn observe(&self, event: &SessionEvent) {
        let Some(origin) = self.origin.upgrade() else {
            return;
        };
        let progress = |detail: String| {
            diagnostic_update(
                None,
                "implementation-route-progress",
                format!("{}: {detail}", self.target()),
            )
        };
        let update = match event {
            SessionEvent::Turn(TurnEvent::ModelCallStarted { call, .. }) => {
                progress(format!("model round {call}"))
            }
            SessionEvent::Turn(TurnEvent::ToolResults { metadata, .. }) => progress(
                metadata
                    .iter()
                    .map(|result| format!("{}: {:?}", result.tool_name, result.outcome))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            SessionEvent::Plan(PlanEvent::ImplementationReviewCompleted { review, .. }) => {
                project::implementation_review_result(review)
            }
            SessionEvent::Plan(PlanEvent::ImplementationFixCompleted { fix, .. }) => {
                project::implementation_fix_result(fix)
            }
            SessionEvent::Turn(TurnEvent::Completed {
                turn_id,
                message: rig_core::message::Message::Assistant(assistant),
                ..
            }) => {
                let text = assistant
                    .content
                    .iter()
                    .filter_map(|part| match part {
                        rig_core::message::AssistantContent::Text(text) => Some(text.text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if text.is_empty() {
                    return;
                }
                agent_client_protocol::schema::v1::SessionUpdate::AgentMessageChunk(
                    project::content_chunk(
                        text,
                        format!("implementation-{}-{}", self.target_id, turn_id.get()),
                    ),
                )
            }
            _ => return,
        };
        let _ = origin.send_update(update);
    }
}

impl LiveSession {
    pub(super) fn queue_implementation_route(&self, route: ImplementationRoute) {
        let mut state = self.state.lock().expect("ACP session state poisoned");
        if let Some(pending) = &mut state.admission.pending
            && matches!(
                (&pending.phase, &route),
                (
                    PromptPhase::AwaitingImplementationReview,
                    ImplementationRoute::Review(_)
                ) | (
                    PromptPhase::AwaitingImplementationFix,
                    ImplementationRoute::Fix(_)
                )
            )
        {
            // Wait for the origin's Recovered settlement before dispatch. A fast
            // target must not let another prompt overtake the origin turn.
            pending.phase = PromptPhase::QueuedImplementationRoute(Box::new(route));
        }
    }

    pub(super) fn start_implementation_route(self: &Arc<Self>, route: ImplementationRoute) {
        let cancellation = self.handoff_shutdown.child_token();
        {
            let mut state = self.state.lock().expect("ACP session state poisoned");
            let Some(pending) = state.admission.pending.as_mut() else {
                return;
            };
            if self.is_closed()
                || !matches!(pending.phase, PromptPhase::QueuedImplementationRoute(_))
                || pending.handoff_cancel.is_some()
            {
                return;
            }
            if pending.cancel_requested {
                cancellation.cancel();
            }
            pending.handoff_cancel = Some(cancellation.clone());
        }
        let origin = Arc::clone(self);
        self.handoff_tasks.spawn(async move {
            let (target_id, command) = match route {
                ImplementationRoute::Review(request) => (
                    request.plan_session_id,
                    TurnCommand::ReviewImplementation {
                        target: Some(request.implementation_id.to_string()),
                    },
                ),
                ImplementationRoute::Fix(request) => (
                    request.build_session_id.clone(),
                    TurnCommand::ExecuteImplementationFix { request },
                ),
            };
            let relay = ImplementationRelay {
                origin: Arc::downgrade(&origin),
                target_id,
                mode: command.mode(),
            };
            let result = origin
                .run_implementation_route(command, &relay, &cancellation)
                .await;
            let outcome = if cancellation.is_cancelled() {
                Ok(StopReason::Cancelled)
            } else {
                match result {
                    Ok(StopReason::EndTurn) => {
                        relay.diagnostic(
                            "implementation-route-complete",
                            format!(
                                "{} completed in {}.",
                                if relay.mode == SessionMode::Plan {
                                    "Implementation review"
                                } else {
                                    "Implementation fix"
                                },
                                relay.target()
                            ),
                        );
                        Ok(StopReason::EndTurn)
                    }
                    Ok(reason) => Ok(reason),
                    Err(error) => {
                        let reason = error
                            .data
                            .as_ref()
                            .and_then(serde_json::Value::as_str)
                            .map_or_else(|| error.to_string(), str::to_owned);
                        let detail = format!(
                            "Could not complete {} in {}: {reason}",
                            relay.label(),
                            relay.target()
                        );
                        relay.diagnostic("implementation-route-failed", &detail);
                        Err(invalid_params(detail))
                    }
                }
            };
            origin.finish_prompt(outcome);
        });
    }

    async fn run_implementation_route(
        &self,
        command: TurnCommand,
        relay: &ImplementationRelay,
        cancellation: &CancellationToken,
    ) -> Result<StopReason, AcpError> {
        if cancellation.is_cancelled() {
            return Ok(StopReason::Cancelled);
        }
        let router = self
            .server
            .upgrade()
            .ok_or_else(|| invalid_params("Session routing is unavailable"))?;
        if relay.target_id == self.id().to_string() {
            return Err(invalid_params(
                "Implementation target must be the linked sibling session",
            ));
        }
        match router.routed_target(&relay.target_id)? {
            RoutedSessionTarget::Live(target) => {
                if target.workspace() != self.workspace() {
                    return Err(invalid_params(
                        "The linked target is open in a different workspace",
                    ));
                }
                let (wait, id) = target.begin_routed_implementation_turn(command, relay.clone())?;
                let mut response = wait.response;
                let outcome = tokio::select! {
                    biased;
                    result = &mut response => result,
                    _ = cancellation.cancelled() => {
                        target.cancel_routed_implementation_turn(id);
                        response.await
                    }
                };
                outcome.map_err(|_| {
                    invalid_params("Target session stopped before settling the turn")
                })?
            }
            RoutedSessionTarget::Closed(_activation) => {
                self.run_transient_implementation(command, relay, cancellation)
                    .await
            }
        }
    }

    async fn run_transient_implementation(
        &self,
        command: TurnCommand,
        relay: &ImplementationRelay,
        cancellation: &CancellationToken,
    ) -> Result<StopReason, AcpError> {
        let request = crate::StartSessionRequest {
            workspace: self.workspace.clone(),
            start: crate::SessionStart::Existing {
                session_id: relay.target_id.clone(),
            },
            mcp_servers: self.mcp_servers.clone(),
        };
        let StartedSession {
            session_id,
            workspace,
            selected_mode,
            plan_state,
            commands,
            mut events,
            mut background_exit,
            lifecycle,
            ..
        } = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Ok(StopReason::Cancelled),
            started = self.factory.start(request) => started.map_err(|error| invalid_params(format!("{error:#}")))?,
        };
        let outcome = async {
            if session_id != relay.target_id || workspace != self.workspace {
                return Err(invalid_params("Runtime returned a different session or workspace"));
            }
            if matches!(plan_state, PlanWorkflowState::Ready { .. }) {
                return Err(invalid_params("Target session has a Ready Plan awaiting a decision"));
            }
            if selected_mode != relay.mode {
                return Err(invalid_params(format!("Target is in {selected_mode:?} mode; switch it to {:?} mode before routing", relay.mode)));
            }
            if cancellation.is_cancelled() {
                return Ok(StopReason::Cancelled);
            }
            commands.send(SessionCommand::Turn(command)).map_err(|_| invalid_params("Target session stopped before accepting work"))?;
            relay.started();
            loop {
                tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => {
                        let _ = commands.send(SessionCommand::Control(ControlCommand::CancelTurn { turn_id: None }));
                        break Ok(StopReason::Cancelled);
                    }
                    next = events.recv() => match next {
                        Some(SessionUpdate::Lifecycle(event)) => {
                            relay.observe(&event);
                            match event {
                                SessionEvent::Turn(TurnEvent::Completed { .. } | TurnEvent::Recovered { .. }) => break Ok(StopReason::EndTurn),
                                SessionEvent::Turn(TurnEvent::Cancelled { .. }) => break Ok(StopReason::Cancelled),
                                SessionEvent::Turn(TurnEvent::Failed { error, .. } | TurnEvent::Rejected { error, .. }) => break Err(invalid_params(error)),
                                _ => {}
                            }
                        }
                        Some(SessionUpdate::Streams(_)) => {},
                        None => break Err(invalid_params("Target session exited without a terminal outcome")),
                    },
                    exit = &mut background_exit => break Err(invalid_params(format!("{} exited ({})", exit.component, exit.error.as_deref().unwrap_or("no outcome")))),
                }
            }
        }.await;
        drop(commands);
        drop(events);
        drop(background_exit);
        let shutdown = lifecycle.shutdown().await;
        let outcome = outcome?;
        shutdown.map_err(|error| {
            invalid_params(format!("Could not release target session: {error:#}"))
        })?;
        Ok(outcome)
    }
}
