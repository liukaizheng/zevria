//! Durable ordinary-root selection. This operation never contacts a provider.
use crate::session::SessionEngine;
use crate::session::kernel::state::EnginePhase;
use zevria_foundation::policy::SessionMode;
use zevria_session_api::event::{ModeSelectionResult, SessionEvent, SessionEventSender};
use zevria_session_api::provider::ModelProvider;
use zevria_session_api::{ManagementEvent, TurnEvent};
use zevria_transcript::SessionReplayError;
use zevria_workflow::plan::PlanWorkflowState;

impl<P: ModelProvider> SessionEngine<P> {
    /// Explicit composition-root grant, never installed on children or workers.
    pub fn with_mode_management(mut self) -> Self {
        self.capabilities.mode_management = true;
        self
    }

    /// Saved selection is authoritative except for the modal Ready lock.
    /// Supported metadata-free histories use the Plan reducer, never prose or
    /// the last workflow directive, for their startup fallback.
    pub fn selected_mode(&self) -> SessionMode {
        if matches!(self.plan_state(), Ok(PlanWorkflowState::Ready { .. })) {
            return SessionMode::Plan;
        }
        if let Some(mode) = self
            .instruction_replay()
            .ok()
            .and_then(|state| state.persisted_mode())
        {
            return mode;
        }
        match self.plan_state() {
            Ok(
                PlanWorkflowState::Planning { .. }
                | PlanWorkflowState::Published { .. }
                | PlanWorkflowState::Resolved { .. },
            ) => SessionMode::Plan,
            _ => SessionMode::Build,
        }
    }

    pub(in crate::session) fn invalidate_mode_accounting(&mut self) {
        self.refresh_request_tools();
        self.invalidate_model_preview();
        self.context.invalidate_prepared_count();
        self.context.last_snapshots.clear();
        self.reestimate_context_usage();
    }

    pub(in crate::session) async fn manage_mode(
        &mut self,
        request_id: String,
        mode: SessionMode,
        events: &SessionEventSender,
    ) -> Result<(), SessionReplayError> {
        self.ensure_replay_valid()?;
        let result = if !matches!(self.phase, EnginePhase::Idle) {
            ModeSelectionResult::rejected(
                "busy",
                "mode changes require an idle session; request was not queued",
            )
        } else if !self.capabilities.mode_management {
            ModeSelectionResult::rejected(
                "unsupported_profile",
                "mode changes are only available in ordinary root sessions",
            )
        } else if self.conversation.is_read_only() {
            ModeSelectionResult::rejected(
                "read_only",
                "mode changes are unavailable in a read-only session",
            )
        } else if self.conversation.persistence_error().is_some() {
            ModeSelectionResult::rejected(
                "persistence_degraded",
                "repair session transcript persistence before selecting a mode",
            )
        } else if matches!(self.plan_state()?, PlanWorkflowState::Ready { .. }) {
            ModeSelectionResult::rejected(
                "plan_ready",
                "the Ready Plan requires an explicit revision or implementation decision; selecting a mode cannot approve it",
            )
        } else if self.selected_mode() == mode {
            ModeSelectionResult::Accepted {
                mode,
                changed: false,
            }
        } else {
            match self.conversation.replace_session_mode(mode) {
                Ok(changed) => {
                    self.replay_changed()?;
                    self.invalidate_mode_accounting();
                    ModeSelectionResult::Accepted { mode, changed }
                }
                Err(error) => ModeSelectionResult::rejected(
                    "save_failed",
                    format!("could not save {mode} selection; mode was not changed: {error:#}"),
                ),
            }
        };
        self.publish_fork();
        let _ = events
            .send(SessionEvent::Manage(ManagementEvent::ModeResult {
                request_id,
                result,
            }))
            .await;
        Ok(())
    }

    pub(in crate::session) async fn emit_selected_mode(&mut self, events: &SessionEventSender) {
        if self.capabilities.mode_management {
            let _ = events
                .send(SessionEvent::Turn(TurnEvent::ModeChanged {
                    mode: self.selected_mode(),
                }))
                .await;
        }
    }
}
