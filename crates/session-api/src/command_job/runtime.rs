use super::*;
pub(super) struct Job {
    pub(super) id: CommandJobId,
    pub(super) record: SharedRecord,
    pub(super) changed: watch::Sender<u64>,
    pub(super) termination: watch::Sender<Option<TerminationOrigin>>,
    pub(super) deadline: watch::Sender<Option<Instant>>,
    pub(super) started: Instant,
    pub(super) mode_update: std::sync::OnceLock<Shared<BoxFuture<'static, ()>>>,
    pub(super) supervisor: Mutex<Option<Supervisor>>,
}
#[derive(Clone)]
pub(super) struct Supervisor {
    pub(super) abort: AbortHandle,
    pub(super) finished: Shared<BoxFuture<'static, ()>>,
}
impl Job {
    pub(super) fn changed(&self) {
        self.changed
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
    pub(super) fn snapshot(&self) -> CommandJobSnapshot {
        self.record.lock().unwrap().snapshot.clone()
    }
    pub(super) async fn wait_terminal(&self) {
        let mut changed = self.changed.subscribe();
        while !self.record.lock().unwrap().snapshot.status.is_terminal() {
            if changed.changed().await.is_err() {
                break;
            }
        }
    }
    pub(super) fn terminate(&self, origin: TerminationOrigin, foreground_only: bool) -> bool {
        let r = self.record.lock().unwrap();
        if !r.snapshot.status.is_terminal()
            && (!foreground_only || r.snapshot.mode == CommandJobMode::Foreground)
        {
            self.termination.send_if_modified(|requested| {
                if requested.is_some() {
                    false
                } else {
                    *requested = Some(origin);
                    true
                }
            });
            return true;
        }
        false
    }
}
pub(super) struct RegistrationGuard {
    pub(super) registry: Weak<Inner>,
    pub(super) id: CommandJobId,
    pub(super) committed: bool,
}
impl Drop for RegistrationGuard {
    fn drop(&mut self) {
        if !self.committed
            && let Some(registry) = self.registry.upgrade()
        {
            let mut state = registry.state.lock().unwrap();
            state.jobs.remove(&self.id);
            state.finished.retain(|id| id != &self.id);
        }
    }
}

/// Supervisor/foreground-waiter capability; only a weak reference to the registry.
#[derive(Clone)]
pub struct JobHandle {
    pub(super) registry: Weak<Inner>,
    pub(super) job: Arc<Job>,
}
impl JobHandle {
    pub async fn wait_terminal(&self, timeout: Duration, cancellation: &CancellationToken) -> bool {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => false,
            () = self.job.wait_terminal() => true,
            () = tokio::time::sleep(timeout) => false,
        }
    }
    pub fn snapshot(&self) -> CommandJobSnapshot {
        self.job.snapshot()
    }
    pub fn read(&self) -> JobRead {
        delivery::read(&self.registry, &self.job.record)
    }
    pub fn mark_output_detached(&self) {
        let mut r = self.job.record.lock().unwrap();
        if !r.snapshot.status.is_terminal() {
            r.output_detached = true;
        }
    }
    pub fn output_detached(&self) -> bool {
        self.job.record.lock().unwrap().output_detached
    }
    pub fn retained(&self) -> (StreamText, StreamText) {
        let r = self.job.record.lock().unwrap();
        (r.stdout.retained(), r.stderr.retained())
    }
    pub fn append(&self, stream: CommandStream, bytes: &[u8]) {
        let mut r = self.job.record.lock().unwrap();
        if r.snapshot.status.is_terminal() {
            return;
        }
        match stream {
            CommandStream::Stdout => {
                r.stdout.append(bytes);
                r.snapshot.stdout_bytes = r.stdout.total_bytes();
            }
            CommandStream::Stderr => {
                r.stderr.append(bytes);
                r.snapshot.stderr_bytes = r.stderr.total_bytes();
            }
        }
    }
    /// Install the join capability before shutdown can take its job snapshot.
    pub fn spawn_supervisor(
        &self,
        work: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        let closed = || std::io::Error::other("command job registry is closed");
        let registry = self.registry.upgrade().ok_or_else(closed)?;
        let state = registry.state.lock().unwrap();
        if state.closed {
            return Err(closed());
        }
        let mut supervisor = self.job.supervisor.lock().unwrap();
        if supervisor.is_some() || self.snapshot().status.is_terminal() {
            return Err(std::io::Error::other(
                "command job already has a supervisor or is terminal",
            ));
        }
        let task = tokio::spawn(work);
        *supervisor = Some(Supervisor {
            abort: task.abort_handle(),
            finished: async move {
                let _ = task.await;
            }
            .boxed()
            .shared(),
        });
        Ok(())
    }
    pub fn termination_requested(&self) -> watch::Receiver<Option<TerminationOrigin>> {
        self.job.termination.subscribe()
    }
    pub fn deadline(&self) -> watch::Receiver<Option<Instant>> {
        self.job.deadline.subscribe()
    }
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.job.changed.subscribe()
    }
    pub fn deadline_seconds(&self, deadline: Instant) -> u64 {
        deadline
            .saturating_duration_since(self.job.started)
            .as_secs()
    }
    pub fn terminate(&self, origin: TerminationOrigin) {
        self.job.terminate(origin, false);
    }
    /// Serialize turn cancellation/abandonment with user backgrounding.
    pub fn terminate_foreground(&self, origin: TerminationOrigin) -> bool {
        self.job.terminate(origin, true)
    }
    pub async fn publish_mode_change(&self) {
        if let Some(event) = self.job.mode_update.get() {
            event.clone().await;
        }
    }
    pub(super) async fn publish(&self, job: CommandJobSnapshot) {
        let events = self.registry.upgrade().and_then(|r| r.events.clone());
        if let Some(events) = events {
            let _ = events
                .send(SessionEvent::Job(JobEvent::Updated { job: Box::new(job) }))
                .await;
        }
    }
    pub async fn launch_failed(&self, error: String) {
        self.finish_and_publish(CommandJobStatus::Failed { error }, true)
            .await;
    }
    pub async fn finish(&self, status: CommandJobStatus) {
        self.finish_and_publish(status, false).await;
    }
    async fn finish_and_publish(&self, status: CommandJobStatus, rollback: bool) {
        if let Some(snapshot) = self.complete(status, rollback) {
            self.publish_mode_change().await;
            self.publish(snapshot).await;
        }
    }
    // The registry always precedes the record. Replace supervision before waking
    // waiters, even when publishing the terminal event will be backpressured.
    pub(super) fn complete(
        &self,
        status: CommandJobStatus,
        rollback: bool,
    ) -> Option<CommandJobSnapshot> {
        assert!(status.is_terminal());
        let registry = self.registry.upgrade();
        let mut state = registry.as_ref().map(|r| r.state.lock().unwrap());
        let mut r = self.job.record.lock().unwrap();
        if r.snapshot.status.is_terminal() {
            return None;
        }
        r.snapshot.status = status;
        r.snapshot.finished_at = Some(SystemTime::now());
        let snapshot = r.snapshot.clone();
        drop(r);
        if let (Some(s), Some(registry)) = (state.as_mut(), registry.as_ref()) {
            if !rollback
                && snapshot.mode == CommandJobMode::Background
                && s.jobs.contains_key(&snapshot.id)
            {
                s.finish(registry, snapshot.id.clone(), self.job.record.clone());
            } else {
                s.jobs.remove(&snapshot.id);
            }
        }
        drop(state);
        self.job.changed();
        Some(snapshot)
    }
}

impl Job {
    // Both waiters can drive the same send, without holding a publication lock
    // across await. The terminal event must follow the mode-change event.
    pub(super) fn queue_mode_update(
        &self,
        events: Option<SessionEventSender>,
        job: CommandJobSnapshot,
    ) {
        self.mode_update.get_or_init(|| {
            async move {
                if let Some(events) = events {
                    let _ = events
                        .send(SessionEvent::Job(JobEvent::Updated { job: Box::new(job) }))
                        .await;
                }
            }
            .boxed()
            .shared()
        });
    }
}
