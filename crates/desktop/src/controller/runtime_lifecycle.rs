//! Session startup, lease-aware retirement, and ordered application shutdown.

use super::{
    Arc, Config, Context, EngineRuntime, LogGuard, Path, PathBuf, Phase, RetiringSession,
    SessionAttention, SessionController, SessionRequest, SessionSlot, SessionStart, SlotId,
    WorkspaceModel, sessions,
};
use std::sync::Mutex;
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};
use zevria_host::RunningSession;

struct OpenedSession {
    running: RunningSession,
    model: WorkspaceModel,
    workspace: PathBuf,
}

impl SessionSlot {
    pub(super) fn transcript_path(&self) -> Option<&Path> {
        if self.model.transcript_path.as_os_str().is_empty() {
            self.resume_target.as_deref()
        } else {
            Some(&self.model.transcript_path)
        }
    }

    pub(super) fn matches_transcript(&self, path: &Path) -> bool {
        self.transcript_path() == Some(path) || self.resume_target.as_deref() == Some(path)
    }
}

impl SessionController {
    pub(super) fn allocate_slot(&mut self, workspace: PathBuf) -> SessionSlot {
        let id = SlotId(self.next_slot_id);
        self.next_slot_id += 1;
        SessionSlot::new(id, workspace)
    }

    pub fn start_initial(&mut self, continue_session: bool, cx: &mut Context<Self>) {
        let (Some(workspace), Some(config)) = (self.default_workspace.clone(), self.config.clone())
        else {
            return;
        };
        if self.is_quitting() || self.active_slot.is_some() {
            return;
        }
        let mut slot = self.allocate_slot(workspace);
        slot.looking_up_latest = continue_session;
        self.launch_slot(
            slot,
            config,
            SessionStart::New {
                inherited_models: None,
            },
            true,
            cx,
        );
    }

    fn can_switch(&self) -> bool {
        !self.is_quitting() && !self.capturing_dialog() && !self.model().controls.models.is_open()
    }

    pub fn open_session(
        &mut self,
        request: SessionRequest,
        initial_title: Option<String>,
        activate: bool,
        cx: &mut Context<Self>,
    ) -> Option<SlotId> {
        if !self.can_switch() {
            return None;
        }
        self.open_slot(request, initial_title, activate, None, cx)
    }

    /// Unlike a user switch, a Plan handoff already accepted by the engine
    /// must start even if a capturing dialog temporarily prevents activation.
    pub(super) fn open_plan_handoff(
        &mut self,
        source: SlotId,
        request: SessionRequest,
        cx: &mut Context<Self>,
    ) {
        if self.is_quitting() {
            return;
        }
        let activate = self.active_slot == Some(source) && self.can_switch();
        if self
            .open_slot(request, None, activate, Some(source), cx)
            .is_none()
        {
            self.handoff_launch_failed(source, cx);
        } else if self.active_slot != Some(source)
            && let Some(slot) = self.slot_mut(source)
            && slot.attention == SessionAttention::None
        {
            slot.attention = SessionAttention::Completed;
            cx.notify();
        }
    }

    pub(super) fn handoff_launch_failed(&mut self, source: SlotId, cx: &mut Context<Self>) {
        let background = self.active_slot != Some(source);
        if let Some(source) = self.slot_mut(source) {
            source.model.root.workflow.set_fresh_handoff_pending(true);
            if background {
                source.attention = SessionAttention::Failed;
            }
            cx.notify();
        }
    }

    fn open_slot(
        &mut self,
        request: SessionRequest,
        initial_title: Option<String>,
        activate: bool,
        handoff_source: Option<SlotId>,
        cx: &mut Context<Self>,
    ) -> Option<SlotId> {
        let config = self.config.clone()?;
        if let SessionStart::Resume(path) = &request.start
            && let Some(existing) = self.slots.iter().find(|slot| slot.matches_transcript(path))
        {
            let id = existing.id;
            if matches!(existing.phase, Phase::Live | Phase::Starting) {
                if activate {
                    self.activate_slot(id, cx);
                }
                return Some(id);
            }
            self.retire_slot(id, cx);
        }
        let mut slot = self.allocate_slot(request.workspace);
        slot.handoff_source = handoff_source;
        slot.starts_with_work = matches!(request.start, SessionStart::FromPlan { .. });
        slot.resume_target = match &request.start {
            SessionStart::Resume(path) => Some(path.clone()),
            _ => None,
        };
        slot.initial_title = initial_title;
        Some(self.launch_slot(slot, config, request.start, activate, cx))
    }

    fn launch_slot(
        &mut self,
        mut slot: SessionSlot,
        config: Arc<Config>,
        start: SessionStart,
        activate: bool,
        cx: &mut Context<Self>,
    ) -> SlotId {
        let id = slot.id;
        let workspace = slot.workspace.clone();
        let latest = slot.looking_up_latest;
        let old_workspace = self.workspace().map(Path::to_owned);
        if activate {
            self.leave_active_slot(cx);
        }
        let barriers: Vec<_> = self
            .retiring
            .iter()
            .filter(|retired| {
                let same_target = slot.resume_target.as_ref().is_some_and(|path| {
                    // A cancelled --continue startup may already own its
                    // lease, but hasn't published the resolved target yet.
                    retired.transcript_path.as_ref() == Some(path) || retired.looking_up_latest
                });
                same_target || (latest && retired.workspace == workspace)
            })
            .map(|retired| retired.done.clone())
            .collect();

        // Two-way startup handoff: the Tokio task owns an opened runtime until
        // GPUI takes it. Dropping the GPUI receiver/ack cancels installation and
        // leaves the Tokio task responsible for the full ordered shutdown.
        let (ready, opened) = oneshot::channel();
        let (installed, acknowledged) = oneshot::channel::<()>();
        let delivery = Arc::new(Mutex::new(None::<OpenedSession>));
        let worker_delivery = delivery.clone();
        slot.startup_handle = Some(cx.global::<EngineRuntime>().spawn(async move {
            for mut barrier in barriers {
                let _ = barrier.wait_for(|done| *done).await;
            }
            if ready.is_closed() {
                return;
            }
            match Self::open(config, workspace, start, latest).await {
                Ok(opened) => {
                    *worker_delivery.lock().expect("startup delivery") = Some(opened);
                    if ready.send(Ok(())).is_ok() {
                        let _ = acknowledged.await;
                    }
                    let leftover = worker_delivery.lock().expect("startup delivery").take();
                    if let Some(opened) = leftover {
                        Self::shutdown(opened.running).await;
                    }
                }
                Err(error) => {
                    let _ = ready.send(Err(format!("{error:#}")));
                }
            }
        }));
        slot.startup = Some(cx.spawn(async move |owner, cx| {
            let result = opened
                .await
                .unwrap_or_else(|_| Err("Session startup task stopped unexpectedly.".into()));
            let _ = owner.update(cx, |this, cx| {
                let background = this.active_slot != Some(id);
                let Some(slot) = this.slot_mut(id) else {
                    return;
                };
                let old_workspace = slot.workspace.clone();
                slot.looking_up_latest = false;
                match result {
                    Ok(()) => {
                        let opened = delivery
                            .lock()
                            .expect("startup delivery")
                            .take()
                            .expect("ready session");
                        slot.running = Some(opened.running);
                        slot.workspace = opened.workspace;
                        slot.model = opened.model;
                        slot.phase = Phase::Live;
                        this.attach(id, cx);
                    }
                    Err(error) => {
                        slot.phase = Phase::Failed(error);
                        if background {
                            slot.attention = SessionAttention::Failed;
                        }
                        if let Some(source) = slot.handoff_source.take() {
                            this.handoff_launch_failed(source, cx);
                        }
                    }
                }
                if !background {
                    this.update_workspace_catalog(Some(&old_workspace), cx);
                } else {
                    this.prune_catalog_for_live_slots();
                }
                this.ensure_tick(cx);
                cx.notify();
            });
            let _ = installed.send(());
        }));
        self.slots.push(slot);
        if activate {
            self.set_active_slot(id, old_workspace.as_deref(), cx);
        } else {
            self.prune_catalog_for_live_slots();
            cx.notify();
        }
        id
    }

    async fn open(
        config: Arc<Config>,
        workspace: PathBuf,
        start: SessionStart,
        latest: bool,
    ) -> anyhow::Result<OpenedSession> {
        let (start, missing_latest) = if latest {
            let path = workspace.clone();
            match tokio::task::spawn_blocking(move || {
                sessions::latest(&super::catalog_workspace(&path))
            })
            .await??
            {
                Some(path) => (SessionStart::Resume(path), false),
                None => (start, true),
            }
        } else {
            (start, false)
        };
        let zevria_host::StartedSession { running, restored } =
            zevria_host::start_session(&config, &workspace, start).await?;
        let workspace = restored
            .sessions_dir
            .parent()
            .and_then(Path::parent)
            .map_or(workspace, Path::to_owned);
        // Projection and restoration I/O never run on the GPUI main thread.
        match tokio::task::spawn_blocking(move || crate::session::restore(restored)).await {
            Ok(mut model) => {
                if missing_latest {
                    model
                        .root
                        .conversation
                        .push_error("No previous session was found; started a new session.".into());
                }
                Ok(OpenedSession {
                    running,
                    model,
                    workspace,
                })
            }
            Err(error) => {
                Self::shutdown(running).await;
                Err(error.into())
            }
        }
    }

    pub fn activate_slot(&mut self, id: SlotId, cx: &mut Context<Self>) -> bool {
        if !self.can_switch() || self.slot(id).is_none() {
            return false;
        }
        if self.active_slot != Some(id) {
            let old_workspace = self.workspace().map(Path::to_owned);
            self.leave_active_slot(cx);
            self.set_active_slot(id, old_workspace.as_deref(), cx);
        }
        true
    }

    fn leave_active_slot(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active_slot.take()
            && self
                .slot(id)
                .is_some_and(|slot| !slot.should_retain_in_background())
        {
            self.retire_slot(id, cx);
        }
    }

    fn set_active_slot(
        &mut self,
        id: SlotId,
        old_workspace: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        self.active_slot = Some(id);
        self.slot_mut(id).expect("active slot").attention = SessionAttention::None;
        self.active_switch_generation = self.active_switch_generation.wrapping_add(1);
        self.show_sessions = false;
        self.update_workspace_catalog(old_workspace, cx);
        self.ensure_tick(cx);
        cx.notify();
    }

    fn update_workspace_catalog(&mut self, old_workspace: Option<&Path>, cx: &mut Context<Self>) {
        if self.workspace() != old_workspace {
            self.sessions.clear();
        }
        self.prune_catalog_for_live_slots();
        // While --continue discovers the target, avoid listing the same
        // transcript as an earlier session before the slot can identify it.
        if !self.active().is_some_and(|slot| slot.looking_up_latest) {
            self.refresh_sessions(cx);
        }
    }

    pub fn close_background_slot(&mut self, id: SlotId, cx: &mut Context<Self>) -> bool {
        if !self.can_switch()
            || self.active_slot == Some(id)
            || self.slot(id).is_none_or(SessionSlot::has_active_work)
        {
            return false;
        }
        self.retire_slot(id, cx);
        self.ensure_tick(cx);
        cx.notify();
        true
    }

    fn retire_slot(&mut self, id: SlotId, cx: &mut Context<Self>) {
        let Some(index) = self.slots.iter().position(|slot| slot.id == id) else {
            return;
        };
        if self.active_slot == Some(id) {
            self.active_slot = None;
        }
        let mut slot = self.slots.remove(index);
        if let Some(source) = slot.handoff_source.take() {
            self.handoff_launch_failed(source, cx);
        }
        let path = slot.transcript_path().map(Path::to_owned);
        let jobs = Self::shutdown_slot(&mut slot, cx);
        if jobs.is_empty() {
            if self.workspace() == Some(slot.workspace.as_path()) {
                self.refresh_sessions(cx);
            }
        } else {
            self.track_retirement(
                id,
                slot.workspace,
                path,
                slot.looking_up_latest,
                jobs,
                None,
                cx,
            );
        }
    }

    pub(super) fn runtime_disconnected(
        &mut self,
        id: SlotId,
        detail: String,
        cx: &mut Context<Self>,
    ) {
        let background = self.active_slot != Some(id);
        let Some(slot) = self.slot_mut(id).filter(|slot| slot.phase == Phase::Live) else {
            return;
        };
        let reduction = slot.model.disconnected();
        slot.apply_reduction(reduction);
        if background {
            slot.attention = SessionAttention::Failed;
        }
        slot.phase = Phase::Stopping;
        let handoff_source = slot.handoff_source.take();
        let path = slot.transcript_path().map(Path::to_owned);
        let workspace = slot.workspace.clone();
        let jobs = Self::shutdown_slot(slot, cx);
        if jobs.is_empty() {
            slot.phase = Phase::Failed(detail);
        } else {
            self.track_retirement(id, workspace, path, false, jobs, Some(detail), cx);
        }
        if let Some(source) = handoff_source {
            self.handoff_launch_failed(source, cx);
        }
        self.ensure_tick(cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn track_retirement(
        &mut self,
        id: SlotId,
        workspace: PathBuf,
        transcript_path: Option<PathBuf>,
        looking_up_latest: bool,
        jobs: Vec<JoinHandle<()>>,
        failure: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let (complete, done) = watch::channel(false);
        let handle = cx.global::<EngineRuntime>().spawn(async move {
            Self::await_shutdowns(jobs).await;
            complete.send_replace(true);
        });
        let mut finished = done.clone();
        let _watcher = cx.spawn(async move |owner, cx| {
            let _ = finished.wait_for(|done| *done).await;
            let _ = owner.update(cx, |this, cx| {
                let Some(index) = this.retiring.iter().position(|retired| retired.id == id) else {
                    return;
                };
                let retired = this.retiring.swap_remove(index);
                if let Some(detail) = failure
                    && let Some(slot) = this.slot_mut(id)
                {
                    slot.phase = Phase::Failed(detail);
                    cx.notify();
                }
                if this.workspace() == Some(retired.workspace.as_path()) {
                    this.refresh_sessions(cx);
                }
            });
        });
        self.retiring.push(RetiringSession {
            id,
            workspace,
            transcript_path,
            looking_up_latest,
            done,
            handle,
            _watcher,
        });
    }

    fn shutdown_slot(slot: &mut SessionSlot, cx: &mut Context<Self>) -> Vec<JoinHandle<()>> {
        slot.settle_for_shutdown();
        slot.startup.take();
        let mut jobs: Vec<_> = slot.startup_handle.take().into_iter().collect();
        if let Some(running) = slot.running.take() {
            jobs.push(cx.global::<EngineRuntime>().spawn(Self::shutdown(running)));
        }
        jobs
    }

    pub(super) fn drain_shutdown(&mut self, cx: &mut Context<Self>) -> Vec<JoinHandle<()>> {
        self.tick.take();
        self.catalog.take();
        self.config_reload.take();
        self.active_slot = None;
        self.slots
            .drain(..)
            .flat_map(|mut slot| Self::shutdown_slot(&mut slot, cx))
            .chain(self.retiring.drain(..).map(|retired| retired.handle))
            .collect()
    }

    async fn shutdown(running: RunningSession) {
        if let Err(error) = running.shutdown().await {
            tracing::error!("session shutdown: {error:#}");
        }
    }

    pub(super) async fn await_shutdowns(jobs: Vec<JoinHandle<()>>) {
        // All handles were spawned before this wait; each session shuts down
        // concurrently while RunningSession preserves its own teardown order.
        for job in jobs {
            if let Err(error) = job.await {
                tracing::error!("shutdown task: {error}");
            }
        }
    }

    pub fn new_session(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.can_switch() || self.config.is_none() {
            return false;
        }
        let Some(workspace) = self.workspace().map(Path::to_owned) else {
            return false;
        };
        let inherited_models = if let Some(slot) = self
            .active_mut()
            .filter(|slot| slot.phase == Phase::Live && !slot.model.session_id.is_empty())
        {
            match slot.model.root.session_models() {
                Ok(models) => Some(models),
                Err(error) => {
                    slot.model
                        .root
                        .conversation
                        .push_error(format!("Cannot open a new session: {error:#}"));
                    cx.notify();
                    return false;
                }
            }
        } else {
            None
        };
        self.open_session(
            SessionRequest {
                workspace,
                start: SessionStart::New { inherited_models },
            },
            None,
            true,
            cx,
        )
        .is_some()
    }

    pub fn open_workspace(&mut self, workspace: PathBuf, cx: &mut Context<Self>) -> bool {
        self.open_session(
            SessionRequest {
                workspace,
                start: SessionStart::New {
                    inherited_models: None,
                },
            },
            None,
            true,
            cx,
        )
        .is_some()
    }

    pub fn request_quit(&mut self, cx: &mut Context<Self>) {
        if self.is_quitting() || self.pending_quit {
            return;
        }
        if self.has_any_active_work() {
            self.pending_quit = true;
            cx.notify();
        } else {
            self.quit(cx);
        }
    }

    pub fn cancel_quit(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.pending_quit) {
            cx.notify();
        }
    }

    pub fn confirm_quit(&mut self, cx: &mut Context<Self>) {
        if self.pending_quit {
            self.quit(cx);
        }
    }

    pub fn quit(&mut self, cx: &mut Context<Self>) {
        if self.is_quitting() {
            return;
        }
        self.pending_quit = false;
        self.quit_requested = true;
        let jobs = self.drain_shutdown(cx);
        if jobs.is_empty() {
            self.finish_quit(cx);
        } else {
            let (complete, done) = watch::channel(false);
            self.quit_done = Some(done);
            let shutdown = cx.global::<EngineRuntime>().spawn(async move {
                Self::await_shutdowns(jobs).await;
                complete.send_replace(true);
            });
            self.quit_task = Some(cx.spawn(async move |owner, cx| {
                let _ = shutdown.await;
                let _ = owner.update(cx, |this, cx| this.finish_quit(cx));
            }));
        }
        cx.notify();
    }

    fn finish_quit(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<LogGuard>() {
            cx.global_mut::<LogGuard>().0.take();
        }
        cx.quit();
    }
}
