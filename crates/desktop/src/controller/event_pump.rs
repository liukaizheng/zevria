//! Per-slot event pumps update projections without reconciling parked views.

use super::{
    Context, Duration, Instant, Phase, SessionAttention, SessionController, SessionRequest,
    SessionSlot, SessionStart, SlotId,
};
use zevria_foundation::{CommandJobStatus, SideChatStatus};
use zevria_presentation::{
    Reduction, Settlement, session::OperationKind, workspace::WorkspaceReduction,
};
use zevria_session_api::{
    JobEvent, ModeSelectionResult, PlanEvent, SessionCommand, SessionEvent, SessionUpdate,
    SideChatEvent, TurnEvent,
};

fn is_prompt_submission(kind: OperationKind) -> bool {
    // Plan feedback uses the same Submit or Skill operation as a fresh turn.
    matches!(
        kind,
        OperationKind::Submit | OperationKind::Skill | OperationKind::Ensemble
    )
}

impl SessionController {
    pub(super) fn attach(&mut self, id: SlotId, cx: &mut Context<Self>) {
        let slot = self.slot_mut(id).expect("installing session slot");
        let running = slot.running.as_mut().expect("live running session");
        slot.command = Some(running.command_sender());
        let mut receiver = running.take_event_receiver().expect("sole receiver");
        let mut exits = running.take_exit_receiver().expect("sole exit receiver");
        slot.pump = Some(cx.spawn(async move |owner, cx| {
            let mut ready = None;
            loop {
                // Consume any ready acceptance before settling a disconnected runtime.
                let next = if let Some(update) = ready.take() {
                    Ok(update)
                } else {
                    tokio::select! {
                        biased;
                        update = receiver.recv() => update.ok_or_else(|| exits.try_recv().ok()),
                        exit = exits.recv() => Err(exit),
                    }
                };
                let first = match next {
                    Ok(update) => update,
                    Err(exit) => {
                        let detail = exit.map_or_else(
                            || "Session runtime disconnected".into(),
                            |exit| {
                                format!(
                                    "{} stopped{}",
                                    exit.component,
                                    exit.error.map_or_else(String::new, |e| format!(": {e}"))
                                )
                            },
                        );
                        let _ =
                            owner.update(cx, |this, cx| this.runtime_disconnected(id, detail, cx));
                        break;
                    }
                };
                let mut batch = Vec::with_capacity(64);
                batch.push(first);
                for _ in 1..64 {
                    match receiver.try_recv() {
                        Ok(update) => batch.push(update),
                        Err(_) => break,
                    }
                }
                let saturated = batch.len() == 64;
                let keep_going = owner.update(cx, |this, cx| this.apply_batch(id, batch, cx));
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
                if saturated {
                    // Pace sustained lifecycle floods.
                    cx.background_executor()
                        .timer(Duration::from_millis(1))
                        .await;
                } else if let Ok(update) = receiver.try_recv() {
                    // A watch stream can be continuously ready with only one
                    // update per batch. Let GPUI paint and handle input before
                    // synchronizing another frame, without delaying with a timer.
                    ready = Some(update);
                    tokio::task::yield_now().await;
                }
            }
        }));
    }

    pub(super) fn apply_batch(
        &mut self,
        id: SlotId,
        batch: impl IntoIterator<Item = SessionUpdate>,
        cx: &mut Context<Self>,
    ) -> bool {
        let background = self.active_slot != Some(id);
        let Some(slot) = self.slot_mut(id).filter(|slot| slot.phase == Phase::Live) else {
            return false;
        };
        let before = background.then(|| slot.sidebar_fingerprint());
        let mut fresh = None;
        let mut review_request = None;
        let mut fix_request = None;
        let mut completed_fixes = Vec::new();
        let mut launch_failed = None;
        for update in batch {
            match &update {
                SessionUpdate::Lifecycle(SessionEvent::Plan(
                    zevria_session_api::PlanEvent::HandoffStarted { .. },
                )) => {
                    slot.handoff_source = None;
                }
                SessionUpdate::Lifecycle(SessionEvent::Turn(
                    TurnEvent::Failed { .. }
                    | TurnEvent::Rejected { .. }
                    | TurnEvent::Cancelled { .. },
                )) => {
                    launch_failed = launch_failed.or_else(|| slot.handoff_source.take());
                }
                SessionUpdate::Lifecycle(SessionEvent::Plan(
                    PlanEvent::ImplementationFixCompleted { turn_id, fix },
                )) if slot.model.root.session.accepts_active(*turn_id) => {
                    completed_fixes.push(fix.as_ref().clone());
                }
                _ => {}
            }
            let reduction = slot.apply(update, background);
            fresh = reduction.fresh.or(fresh);
            review_request = reduction.review_request.or(review_request);
            fix_request = reduction.fix_request.or(fix_request);
        }
        if let Some(source) = launch_failed {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.handoff_launch_failed(source, cx);
                });
            });
        }
        if let Some(handoff) = fresh {
            match slot.model.root.session_models() {
                Ok(models) => {
                    let request = SessionRequest {
                        workspace: slot.workspace.clone(),
                        start: SessionStart::FromPlan {
                            handoff,
                            inherited_models: Some(models),
                        },
                    };
                    let weak = cx.weak_entity();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |this, cx| this.open_plan_handoff(id, request, cx));
                    });
                }
                Err(error) => {
                    slot.model.root.workflow.set_fresh_handoff_pending(true);
                    slot.model
                        .root
                        .conversation
                        .push_error(format!("Cannot create fresh Plan session: {error:#}"));
                    if background {
                        slot.attention = SessionAttention::Failed;
                    }
                }
            }
        }
        let mut notify = before.is_none_or(|before| before != slot.sidebar_fingerprint());
        if !completed_fixes.is_empty() {
            let workspace = slot.workspace.clone();
            for fix in completed_fixes {
                let active = self.active_slot;
                if let Some(plan) = self.slots.iter_mut().find(|slot| {
                    slot.workspace == workspace && slot.model.session_id == fix.plan_session_id
                }) && plan
                    .model
                    .root
                    .conversation
                    .record_external_implementation_fix(fix)
                {
                    if active != Some(plan.id) && plan.attention != SessionAttention::Failed {
                        plan.attention = SessionAttention::Completed;
                    }
                    notify = true;
                }
            }
        }
        if review_request.is_some() || fix_request.is_some() {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(request) = review_request {
                        this.route_implementation_review(id, request, cx);
                    }
                    if let Some(request) = fix_request {
                        this.route_implementation_fix(id, request, cx);
                    }
                });
            });
        }
        if self.pending_quit || notify {
            cx.notify();
        }
        self.ensure_tick(cx);
        true
    }
}

impl SessionSlot {
    fn apply(&mut self, update: SessionUpdate, background: bool) -> WorkspaceReduction {
        let was_working = background && self.has_active_work();
        let mut attention = SessionAttention::None;
        enum OpeningTerminal {
            Error(String),
            Settled,
        }
        let opening_terminal = if self.starts_with_work {
            match &update {
                SessionUpdate::Lifecycle(SessionEvent::Turn(
                    TurnEvent::Rejected { error, .. } | TurnEvent::Failed { error, .. },
                )) => Some(OpeningTerminal::Error(error.clone())),
                SessionUpdate::Lifecycle(
                    SessionEvent::Turn(
                        TurnEvent::Cancelled { .. }
                        | TurnEvent::Completed { .. }
                        | TurnEvent::Recovered { .. },
                    )
                    | SessionEvent::EngineIdle,
                ) => Some(OpeningTerminal::Settled),
                _ => None,
            }
        } else {
            None
        };
        // A terminal runtime update must correspond to work in this slot.
        // Check before reduction, while the previously running item is known.
        let side = match &update {
            SessionUpdate::Lifecycle(SessionEvent::SideChat(
                SideChatEvent::Session { id, .. }
                | SideChatEvent::Status { id, .. }
                | SideChatEvent::Failed { id, .. }
                | SideChatEvent::SubmitRejected { id, .. }
                | SideChatEvent::Unloaded { id },
            )) if background => self
                .model
                .side_chats
                .iter()
                .find(|side| side.descriptor.id == *id && side.is_running())
                .map(|_| *id),
            SessionUpdate::Lifecycle(SessionEvent::SideChat(SideChatEvent::CreateFailed {
                request_id,
                ..
            })) if background => {
                if self.pending_side_creates.contains(request_id)
                    || self
                        .pending_side_chat_draft
                        .as_ref()
                        .is_some_and(|draft| &draft.request_id == request_id)
                {
                    attention = SessionAttention::Failed;
                }
                None
            }
            SessionUpdate::Lifecycle(SessionEvent::Job(JobEvent::Updated { job }))
                if background && job.status.is_terminal() =>
            {
                if self
                    .model
                    .root
                    .jobs_inspector()
                    .runtime_job(&job.id)
                    .is_some_and(|previous| !previous.status.is_terminal())
                {
                    attention = match job.status {
                        CommandJobStatus::Failed { .. }
                        | CommandJobStatus::TimedOut { .. }
                        | CommandJobStatus::Exited { success: false, .. } => {
                            SessionAttention::Failed
                        }
                        _ => SessionAttention::Completed,
                    };
                }
                None
            }
            _ => None,
        };
        self.settle_side_chat_draft(&update);
        if self.intercept_discarded_side_chat(&update) {
            return WorkspaceReduction::default();
        }
        self.model.observe_clock(Instant::now());
        let mut reduction = self.model.apply(update);
        let mut root_settled = false;
        if let Some(root) = reduction.root.take() {
            if matches!(
                root.accepted,
                Some(
                    OperationKind::AuthoritativePlanHandoff
                        | OperationKind::AuthoritativeImplementationReview
                        | OperationKind::AuthoritativeImplementationFix
                )
            ) {
                self.starts_with_work = false;
            }
            root_settled = root.settled.is_some();
            if background {
                if root.settled.as_ref().is_some_and(|(_, settlement)| {
                    matches!(settlement, Settlement::Rejected(_) | Settlement::Failed(_))
                }) {
                    attention = SessionAttention::Failed;
                } else if (root.settled.is_some() || root.plan_ready)
                    && attention == SessionAttention::None
                {
                    attention = SessionAttention::Completed;
                }
            }
            self.apply_reduction(root);
        }
        if let Some(outcome) = opening_terminal {
            self.starts_with_work = false;
            if !root_settled && let OpeningTerminal::Error(error) = outcome {
                self.model.root.conversation.push_error(error);
                if background {
                    attention = SessionAttention::Failed;
                }
            }
        }
        if let Some(id) = side
            && let Some(side) = self
                .model
                .side_chats
                .iter()
                .find(|side| side.descriptor.id == id && !side.is_running())
        {
            attention = if side.descriptor.status == SideChatStatus::Failed {
                SessionAttention::Failed
            } else {
                SessionAttention::Completed
            };
        }
        if self.model.root.workflow.dialog().is_some() {
            self.cancel_pending_empty_side_create();
        }
        self.flush_side_chat_discards();
        self.flush_job_commands();
        self.flush_mcp_commands();
        self.flush_skill_commands();
        if !self.model.root.is_busy() {
            self.cancelling = false;
            // A transition without a settlement drops orphaned submissions
            // and unlocks an edit without touching the live composer.
            self.reject_pending_edit();
            self.draft_slot.accept();
        }
        if reduction.fresh.is_none()
            && reduction.review_request.is_none()
            && reduction.fix_request.is_none()
        {
            self.dispatch_job_continuation();
            if background && self.attention != SessionAttention::Failed {
                if attention == SessionAttention::Failed
                    || self.model.root.session.persistence_error().is_some()
                {
                    self.attention = SessionAttention::Failed;
                } else if attention == SessionAttention::Completed
                    || (was_working && !self.has_active_work())
                {
                    self.attention = SessionAttention::Completed;
                }
            }
        }
        reduction
    }
    fn settle_side_chat_draft(&mut self, update: &SessionUpdate) {
        let SessionUpdate::Lifecycle(SessionEvent::SideChat(event)) = update else {
            return;
        };
        let (request_id, created) = match event {
            SideChatEvent::Created { request_id, .. } => (request_id, true),
            SideChatEvent::CreateFailed { request_id, .. } => (request_id, false),
            _ => return,
        };
        self.pending_side_creates.remove(request_id);
        if self
            .pending_side_chat_draft
            .as_ref()
            .is_some_and(|draft| &draft.request_id == request_id)
        {
            let draft = self.pending_side_chat_draft.take().unwrap();
            if created && draft.generation == self.draft_generation {
                self.clear_draft();
            }
        }
    }

    fn intercept_discarded_side_chat(&mut self, update: &SessionUpdate) -> bool {
        let SessionUpdate::Lifecycle(SessionEvent::SideChat(event)) = update else {
            return false;
        };
        let (request_id, created_id) = match event {
            SideChatEvent::Created {
                request_id,
                descriptor,
                awaiting_initial_turn,
                ..
            } => (
                request_id,
                (!awaiting_initial_turn).then_some(descriptor.id),
            ),
            SideChatEvent::CreateFailed { request_id, .. } => (request_id, None),
            _ => return false,
        };
        if self.pending_empty_side_create.as_deref() == Some(request_id.as_str()) {
            self.pending_empty_side_create = None;
        }
        if self.discard_empty_side_creates.remove(request_id) {
            if let Some(id) = created_id {
                self.send_side_chat_discard(id);
            }
            return true;
        }
        false
    }

    pub(super) fn dispatch_job_continuation(&mut self) -> bool {
        if self.phase == Phase::Live
            && self.edit.is_none()
            && self.draft_is_empty()
            && !self.draft_slot.has_pending()
            && self.model.controls.question.is_none()
            && let Some(command) = self.model.root.continue_after_jobs()
        {
            return self.send_command(SessionCommand::Turn(command));
        }
        false
    }
    fn reject_pending_edit(&mut self) {
        if self.edit.reject() {
            // Return focus from Stop without replacing the text or moving its caret.
            self.rejected_edit_generation += 1;
        }
    }

    pub(super) fn apply_reduction(&mut self, reduction: Reduction) {
        if let Some(kind) = reduction.accepted {
            if matches!(kind, OperationKind::Submit | OperationKind::TranscriptEdit) {
                self.orchestrate = false;
            }
            if kind.is_transcript_edit() {
                self.edit.accept();
                self.recalled_origin = None;
                self.clear_draft();
            } else if is_prompt_submission(kind) {
                self.draft_slot.accept();
            }
        }
        if let Some((kind, settlement)) = reduction.settled
            && !matches!(
                kind,
                OperationKind::JobContinuation | OperationKind::AuthoritativeJobContinuation
            )
        {
            self.cancelling = false;
            if kind.is_transcript_edit() {
                self.reject_pending_edit();
            } else if is_prompt_submission(kind)
                && let Some(submitted) = self.draft_slot.take()
                && settlement.restores_unaccepted_on_error()
                && let Some(draft) = self.draft_slot.restore_or_retain(
                    submitted.draft,
                    submitted.generation,
                    self.draft_generation,
                    self.draft_is_empty(),
                )
            {
                self.replace_draft(draft);
            }
        }
        if let Some(mode) = reduction.mode_selection
            && matches!(
                mode.result,
                ModeSelectionResult::Accepted {
                    mode: zevria_foundation::SessionMode::Plan,
                    ..
                }
            )
        {
            self.orchestrate = false;
        }
    }
}
