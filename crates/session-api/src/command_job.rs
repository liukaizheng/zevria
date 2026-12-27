//! Session-owned bounded shell jobs. No live state here enters model instructions.
use crate::JobEvent;
use crate::{
    CommandControl, CommandControlAction, CommandControlResult, SessionEvent, SessionEventSender,
    TurnId,
};
use futures_util::future::{BoxFuture, FutureExt, Shared};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime},
};
use tokio::{sync::watch, task::AbortHandle, time::Instant};
use tokio_util::sync::CancellationToken;
use zevria_foundation::{
    COMMAND_JOB_FRONTEND_TAIL_BYTES, CommandJobId, CommandJobMode, CommandJobSnapshot,
    CommandJobStatus, CommandJobView, RecordedCommandJob, TerminationOrigin,
};

#[derive(Debug, Clone, Copy)]
pub struct CommandJobLimits {
    pub max_running_background: usize,
    pub retained_finished: usize,
    pub capture_bytes: usize,
    pub foreground_timeout: Duration,
    pub background_timeout: Option<Duration>,
}

mod capture;
mod delivery;
mod runtime;
pub use capture::*;
use delivery::Entry;
pub use delivery::{DeliveryReceipt, JobRead, JobReader, PendingCompletion};
pub use runtime::JobHandle;
use runtime::{Job, RegistrationGuard};

impl CommandJobLimits {
    pub fn background_capacity(self) -> Result<usize, RegisterError> {
        let slots = self
            .max_running_background
            .checked_add(self.retained_finished);
        slots
            .filter(|n| self.capture_bytes >= 2 && n.checked_mul(self.capture_bytes).is_some())
            .ok_or_else(|| {
                RegisterError("invalid or overflowing background command capture budget".into())
            })
    }
}

#[derive(Debug, Clone)]
pub struct RegisterError(pub String);
impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for RegisterError {}

#[derive(Clone)]
pub struct CommandJobs(Arc<Inner>);
impl fmt::Debug for CommandJobs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandJobs")
            .field("limits", &self.0.limits)
            .finish_non_exhaustive()
    }
}
struct Inner {
    limits: CommandJobLimits,
    events: Option<SessionEventSender>,
    state: Mutex<State>,
    completions_changed: watch::Sender<u64>,
}
#[derive(Default)]
struct State {
    closed: bool,
    jobs: HashMap<CommandJobId, Entry>,
    // Never reuse an ID in this session, even after eviction.
    used_ids: HashSet<CommandJobId>,
    history: Arc<[RecordedCommandJob]>,
    finished: VecDeque<CommandJobId>,
}
type SharedRecord = Arc<Mutex<Record>>;
struct Record {
    snapshot: CommandJobSnapshot,
    stdout: StreamBuffer,
    stderr: StreamBuffer,
    origin: Option<TurnId>,
    output_detached: bool,
}
impl Drop for Inner {
    fn drop(&mut self) {
        for job in self.state.get_mut().unwrap().jobs.values() {
            if let Entry::Running(job) = job
                && let Some(supervisor) = &*job.supervisor.lock().unwrap()
            {
                supervisor.abort.abort();
            }
        }
    }
}

impl CommandJobs {
    pub fn new(limits: CommandJobLimits, events: Option<SessionEventSender>) -> Self {
        Self(Arc::new(Inner {
            limits,
            events,
            state: Mutex::new(State::default()),
            completions_changed: watch::channel(0).0,
        }))
    }
    pub fn private(mut limits: CommandJobLimits) -> Self {
        limits.max_running_background = 0;
        limits.retained_finished = 0;
        Self::new(limits, None)
    }
    /// Called only at root restoration and after a durable edit. The ID fence
    /// never shrinks, even when a rewrite removes records from the window.
    pub fn restore_history(&self, ids: HashSet<CommandJobId>, history: Vec<RecordedCommandJob>) {
        let mut state = self.0.state.lock().unwrap();
        state.used_ids.extend(ids);
        state.history = history.into();
    }
    pub fn history(&self) -> Arc<[RecordedCommandJob]> {
        self.0.state.lock().unwrap().history.clone()
    }
    pub fn limits(&self) -> CommandJobLimits {
        self.0.limits
    }
    pub fn background_enabled(&self) -> bool {
        self.0.limits.max_running_background > 0
    }
    pub async fn register(
        &self,
        command: String,
        call_id: Option<String>,
        mode: CommandJobMode,
        origin: Option<TurnId>,
    ) -> Result<JobHandle, RegisterError> {
        let job = {
            let mut s = self.0.state.lock().unwrap();
            if s.closed {
                return Err(RegisterError(
                    "command job registry is closed; this session is shutting down".into(),
                ));
            }
            if mode == CommandJobMode::Background {
                self.check_capacity(&mut s)?;
            }
            let id = loop {
                let id = CommandJobId::generate();
                if s.used_ids.insert(id.clone()) {
                    break id;
                }
            };
            let timeout = if mode == CommandJobMode::Foreground {
                Some(self.0.limits.foreground_timeout)
            } else {
                self.0.limits.background_timeout
            };
            let job = Arc::new(Job {
                id: id.clone(),
                record: Arc::new(Mutex::new(Record {
                    snapshot: CommandJobSnapshot {
                        id: id.clone(),
                        call_id,
                        command: command.chars().take(512).collect(),
                        mode,
                        status: CommandJobStatus::Running,
                        started_at: SystemTime::now(),
                        finished_at: None,
                        stdout_bytes: 0,
                        stderr_bytes: 0,
                    },
                    stdout: StreamBuffer::new(self.0.limits.capture_bytes / 2),
                    stderr: StreamBuffer::new(self.0.limits.capture_bytes / 2),
                    origin,
                    output_detached: false,
                })),
                started: Instant::now(),
                supervisor: Mutex::new(None),
                mode_update: std::sync::OnceLock::new(),
                changed: watch::channel(0).0,
                termination: watch::channel(None).0,
                deadline: watch::channel(timeout.map(|d| Instant::now() + d)).0,
            });
            s.jobs.insert(id, Entry::Running(job.clone()));
            job
        };
        let handle = JobHandle {
            registry: Arc::downgrade(&self.0),
            job,
        };
        let mut registration = RegistrationGuard {
            registry: Arc::downgrade(&self.0),
            id: handle.job.id.clone(),
            committed: false,
        };
        handle.publish(handle.snapshot()).await;
        registration.committed = true;
        Ok(handle)
    }
    fn check_capacity(&self, s: &mut State) -> Result<(), RegisterError> {
        let limits = self.limits();
        if !self.background_enabled() {
            return Err(RegisterError("background commands are disabled".into()));
        }
        let capacity = limits.background_capacity()?;
        s.evict(limits.retained_finished);
        let running = s
            .jobs
            .values()
            .filter(|entry| match entry {
                Entry::Running(job) => {
                    job.record.lock().unwrap().snapshot.mode == CommandJobMode::Background
                }
                Entry::Finished { .. } => false,
            })
            .count();
        if running >= limits.max_running_background {
            return Err(RegisterError(format!(
                "running background job cap ({}) reached; use command_status and command_terminate before starting another job",
                limits.max_running_background
            )));
        }
        if running + s.finished.len() >= capacity {
            // With a running slot free there must be a protected completion outside H.
            let oldest = s.finished.front().expect("protected overflow");
            return Err(RegisterError(format!(
                "background output retention capacity ({capacity}) reached; read the oldest protected result with command_status(id: \"{oldest}\") before retrying"
            )));
        }
        Ok(())
    }
    pub fn list_model_jobs(&self) -> Vec<CommandJobSnapshot> {
        let s = self.0.state.lock().unwrap();
        let mut jobs: Vec<_> = s
            .jobs
            .values()
            .filter_map(|j| {
                let r = j.record().lock().unwrap();
                (r.snapshot.mode == CommandJobMode::Background).then(|| r.snapshot.clone())
            })
            .collect();
        jobs.sort_by_key(|j| j.started_at);
        jobs
    }
    pub fn snapshot(&self, id: &CommandJobId) -> Result<CommandJobSnapshot, RegisterError> {
        Ok(self.job(id)?.snapshot())
    }
    pub fn terminate(
        &self,
        id: &CommandJobId,
        origin: TerminationOrigin,
    ) -> Result<CommandJobSnapshot, RegisterError> {
        let job = self.job(id)?;
        job.terminate(origin);
        Ok(job.snapshot())
    }
    pub fn move_to_background(
        &self,
        id: &CommandJobId,
    ) -> Result<CommandJobSnapshot, RegisterError> {
        let mut s = self.0.state.lock().unwrap();
        if s.closed {
            return Err(RegisterError("command job registry is closed".into()));
        }
        self.check_capacity(&mut s)?;
        let Some(Entry::Running(job)) = s.jobs.get(id) else {
            return Err(RegisterError(format!("command job {id} is not running")));
        };
        let mut r = job.record.lock().unwrap();
        if r.snapshot.status.is_terminal()
            || r.snapshot.mode != CommandJobMode::Foreground
            || job.termination.borrow().is_some()
        {
            return Err(RegisterError(
                "only a running foreground command can be moved to the background".into(),
            ));
        }
        r.snapshot.mode = CommandJobMode::Background;
        job.queue_mode_update(self.0.events.clone(), r.snapshot.clone());
        job.deadline
            .send_replace(self.0.limits.background_timeout.map(|d| job.started + d));
        let snapshot = r.snapshot.clone();
        drop(r);
        job.changed();
        Ok(snapshot)
    }
    pub fn handle_control(&self, control: CommandControl) -> CommandControlResult {
        let result = match control.action {
            CommandControlAction::Inspect { id } => {
                let s = self.0.state.lock().unwrap();
                let records: Result<Vec<_>, _> = if let Some(id) = &id {
                    s.lookup(id).map(|j| vec![j])
                } else {
                    Ok(s.jobs.values().collect())
                };
                records.map(|jobs| {
                    let mut views: Vec<_> = jobs
                        .into_iter()
                        .map(|j| {
                            let r = j.record().lock().unwrap();
                            CommandJobView {
                                snapshot: r.snapshot.clone(),
                                stdout_tail: if id.is_some() {
                                    r.stdout.tail_preview(COMMAND_JOB_FRONTEND_TAIL_BYTES)
                                } else {
                                    String::new()
                                },
                                stderr_tail: if id.is_some() {
                                    r.stderr.tail_preview(COMMAND_JOB_FRONTEND_TAIL_BYTES)
                                } else {
                                    String::new()
                                },
                            }
                        })
                        .collect();
                    views.sort_by_key(|v| v.snapshot.started_at);
                    CommandControlResult::Inspected(views)
                })
            }
            CommandControlAction::Terminate { id } => self
                .terminate(&id, TerminationOrigin::User)
                .map(CommandControlResult::Accepted),
            CommandControlAction::MoveToBackground { id } => self
                .move_to_background(&id)
                .map(CommandControlResult::Accepted),
        };
        result.unwrap_or_else(|e| CommandControlResult::Rejected {
            message: e.to_string(),
        })
    }
    pub async fn wait_terminal(
        &self,
        id: &CommandJobId,
        timeout: Duration,
        cancellation: &CancellationToken,
    ) -> Result<bool, RegisterError> {
        Ok(self.job(id)?.wait_terminal(timeout, cancellation).await)
    }
    pub fn completions_changed(&self) -> watch::Receiver<u64> {
        self.0.completions_changed.subscribe()
    }
    pub fn running_model_jobs(&self) -> Vec<CommandJobSnapshot> {
        self.list_model_jobs()
            .into_iter()
            .filter(|job| !job.status.is_terminal())
            .collect()
    }
    pub fn is_closed(&self) -> bool {
        self.0.state.lock().unwrap().closed
    }
    pub fn close(&self) {
        let mut state = self.0.state.lock().unwrap();
        if !state.closed {
            state.closed = true;
            // Wake an idle listener so it can retire the closed registry.
            self.0
                .completions_changed
                .send_modify(|revision| *revision = revision.wrapping_add(1));
        }
    }
    pub async fn shutdown(&self, grace: Duration) {
        self.close();
        let jobs: Vec<_> = self
            .0
            .state
            .lock()
            .unwrap()
            .jobs
            .values()
            .filter_map(|e| match e {
                Entry::Running(job) => Some(job.clone()),
                _ => None,
            })
            .collect();
        for job in &jobs {
            job.terminate(TerminationOrigin::Shutdown, false);
        }
        let tasks: Vec<_> = jobs
            .iter()
            .filter_map(|job| job.supervisor.lock().unwrap().clone())
            .collect();
        let wait = async {
            for job in &jobs {
                job.wait_terminal().await;
            }
            for task in &tasks {
                task.finished.clone().await;
            }
        };
        if tokio::time::timeout(grace, wait).await.is_err() {
            for task in &tasks {
                task.abort.abort();
            }
            // Joining, not merely requesting abort, guarantees that the process
            // tree's drop guards ran before we publish forced termination.
            for task in tasks {
                task.finished.await;
            }
        }
        for job in jobs {
            let handle = JobHandle {
                job,
                registry: Arc::downgrade(&self.0),
            };
            let Some(snapshot) = handle.complete(
                CommandJobStatus::Terminated {
                    origin: TerminationOrigin::Shutdown,
                },
                false,
            ) else {
                continue;
            };
            if let Some(events) = &self.0.events {
                let _ = events.try_send(SessionEvent::Job(JobEvent::Updated {
                    job: Box::new(snapshot),
                }));
            }
        }
    }
}

#[cfg(test)]
#[path = "command_completion_tests.rs"]
mod completion_tests;
#[cfg(test)]
#[path = "command_job_tests.rs"]
mod edge_tests;

#[cfg(test)]
mod tests {
    use super::*;
    fn limits() -> CommandJobLimits {
        CommandJobLimits {
            max_running_background: 1,
            retained_finished: 1,
            capture_bytes: 1024,
            foreground_timeout: Duration::from_secs(30),
            background_timeout: None,
        }
    }
    #[test]
    fn bounded_buffer_parity_cursor_gaps_utf8_and_frontend_independence() {
        let mut b = StreamBuffer::new(8);
        b.append(b"HEAD123456TAIL");
        let expected = StreamText {
            head: "HEAD".into(),
            discarded: 6,
            tail: "TAIL".into(),
        };
        assert_eq!(b.retained(), expected);
        assert_eq!(b.take_unread(false), expected);
        assert!(b.take_unread(false).is_empty());
        b.append(b"END");
        assert_eq!(b.tail_preview(3), "END");
        assert_eq!(
            b.take_unread(true),
            StreamText {
                head: "END".into(),
                ..StreamText::default()
            }
        );
        let mut b = StreamBuffer::new(64);
        b.append(&[0xe2, 0x82]);
        assert!(b.take_unread(true).is_empty());
        b.append(&[0xac]);
        assert_eq!(
            b.take_unread(true),
            StreamText {
                head: "€".into(),
                ..StreamText::default()
            }
        );
        assert_eq!(b.unread_len(), 0);
        b.append(&[0xe2]);
        assert_eq!(
            b.take_unread(false),
            StreamText {
                head: "�".into(),
                ..StreamText::default()
            }
        );
    }
    #[tokio::test]
    async fn controls_limits_eviction_notices_and_close() {
        let jobs = CommandJobs::new(limits(), None);
        let fg = jobs
            .register("fg".into(), None, CommandJobMode::Foreground, None)
            .await
            .unwrap();
        let id = fg.snapshot().id;
        assert!(
            matches!(jobs.handle_control(CommandControl { request_id: "i".into(), action: CommandControlAction::Inspect { id: None } }), CommandControlResult::Inspected(v) if v.len() == 1 && v[0].stdout_tail.is_empty())
        );
        jobs.move_to_background(&id).unwrap();
        assert!(
            jobs.register("over cap".into(), None, CommandJobMode::Background, None)
                .await
                .is_err()
        );
        assert!(jobs.move_to_background(&id).is_err());
        jobs.terminate(&id, TerminationOrigin::User).unwrap();
        assert_eq!(
            *fg.termination_requested().borrow(),
            Some(TerminationOrigin::User)
        );
        fg.finish(CommandJobStatus::Terminated {
            origin: TerminationOrigin::User,
        })
        .await;
        assert_eq!(jobs.pending_completions().len(), 1);
        jobs.pending_completions()[0].reserve().unwrap().commit();
        assert!(jobs.pending_completions().is_empty());
        let next = jobs
            .register("next".into(), None, CommandJobMode::Background, None)
            .await
            .unwrap();
        assert_ne!(id, next.snapshot().id);
        next.finish(CommandJobStatus::Exited {
            code: Some(0),
            success: true,
            signal: None,
        })
        .await;
        assert!(jobs.snapshot(&id).is_err());
        assert_eq!(jobs.list_model_jobs().len(), 1);
        jobs.close();
        assert!(
            jobs.register("closed".into(), None, CommandJobMode::Foreground, None)
                .await
                .is_err()
        );
        assert!(matches!(
            jobs.handle_control(CommandControl {
                request_id: "x".into(),
                action: CommandControlAction::Terminate { id }
            }),
            CommandControlResult::Rejected { .. }
        ));
    }
    #[tokio::test]
    async fn event_order_and_shutdown() {
        let (events, mut receiver) = crate::session_event_channel(8);
        let jobs = CommandJobs::new(limits(), Some(events));
        let handle = jobs
            .register("test".into(), None, CommandJobMode::Foreground, None)
            .await
            .unwrap();
        jobs.move_to_background(&handle.snapshot().id).unwrap();
        handle
            .finish(CommandJobStatus::Exited {
                code: Some(0),
                success: true,
                signal: None,
            })
            .await;
        let mut states = Vec::new();
        for _ in 0..3 {
            if let Some(crate::SessionUpdate::Lifecycle(SessionEvent::Job(JobEvent::Updated {
                job,
            }))) = receiver.recv().await
            {
                states.push((job.mode, job.status.is_terminal()));
            }
        }
        assert_eq!(
            states,
            vec![
                (CommandJobMode::Foreground, false),
                (CommandJobMode::Background, false),
                (CommandJobMode::Background, true)
            ]
        );
        let handle = jobs
            .register("shutdown".into(), None, CommandJobMode::Background, None)
            .await
            .unwrap();
        jobs.shutdown(Duration::ZERO).await;
        assert_eq!(
            *handle.termination_requested().borrow(),
            Some(TerminationOrigin::Shutdown)
        );
    }
}
