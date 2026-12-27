//! One delivery state per finished job. The finish-order index owns no captures.
use super::*;
use std::ops::Range;

pub(super) enum Entry {
    Running(Arc<Job>),
    Finished {
        record: SharedRecord,
        delivery: Delivery,
        lease: Weak<()>,
    },
}
impl Entry {
    pub(super) fn record(&self) -> &SharedRecord {
        match self {
            Self::Running(job) => &job.record,
            Self::Finished { record, .. } => record,
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Delivery {
    Pending,
    OutputDue,
    Settled,
}

impl State {
    pub(super) fn lookup(&self, id: &CommandJobId) -> Result<&Entry, RegisterError> {
        self.jobs.get(id).ok_or_else(|| RegisterError(format!("unknown command job {id}; use command_status without an id to list jobs. Jobs do not survive restarts or session replacement.")))
    }
    pub(super) fn finish(&mut self, registry: &Inner, id: CommandJobId, record: SharedRecord) {
        let delivery = if self.closed {
            Delivery::Settled
        } else {
            Delivery::Pending
        };
        self.jobs.insert(
            id.clone(),
            Entry::Finished {
                record,
                delivery,
                lease: Weak::new(),
            },
        );
        self.finished.push_back(id);
        self.evict(registry.limits.retained_finished);
        if !self.closed {
            registry
                .completions_changed
                .send_modify(|revision| *revision = revision.wrapping_add(1));
        }
    }
    pub(super) fn evict(&mut self, keep: usize) {
        let mut overflow = self.finished.len().saturating_sub(keep);
        if overflow == 0 {
            return;
        }
        self.finished.retain(|id| {
            if overflow == 0 {
                return true;
            }
            overflow -= 1;
            if matches!(
                self.jobs.get(id),
                Some(Entry::Finished {
                    delivery: Delivery::Settled,
                    ..
                })
            ) {
                self.jobs.remove(id);
                false
            } else {
                true
            }
        });
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CursorRange {
    stdout: Range<usize>,
    stderr: Range<usize>,
}
impl CursorRange {
    fn new(r: &Record) -> Self {
        Self {
            stdout: r.stdout.cursor..r.stdout.total_bytes(),
            stderr: r.stderr.cursor..r.stderr.total_bytes(),
        }
    }
    fn empty(&self) -> bool {
        self.stdout.is_empty() && self.stderr.is_empty()
    }
}

#[derive(Debug)]
enum Content {
    Status,
    Streams,
}

/// Non-cloneable memory-only capability. Dropping the sole strong token releases
/// the reservation (including on cancelled tool batches) without moving a cursor.
#[derive(Debug)]
pub struct DeliveryReceipt {
    registry: Weak<Inner>,
    id: CommandJobId,
    token: Arc<()>,
    range: CursorRange,
    content: Content,
}
impl DeliveryReceipt {
    pub fn status_only(mut self) -> Self {
        self.content = Content::Status;
        self
    }
    pub fn commit(self) {
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        let mut s = registry.state.lock().unwrap();
        let Some(Entry::Finished {
            record,
            delivery,
            lease,
        }) = s.jobs.get_mut(&self.id)
        else {
            return;
        };
        if !lease.ptr_eq(&Arc::downgrade(&self.token)) {
            return;
        }
        let mut r = record.lock().unwrap();
        if self.range != CursorRange::new(&r) {
            return;
        }
        *lease = Weak::new();
        *delivery = match self.content {
            Content::Status if !self.range.empty() => Delivery::OutputDue,
            Content::Status => Delivery::Settled,
            Content::Streams => {
                r.stdout.consume_all();
                r.stderr.consume_all();
                Delivery::Settled
            }
        };
        drop(r);
        s.evict(registry.limits.retained_finished);
    }
}

fn reserve(
    registry: &Weak<Inner>,
    state: &mut State,
    r: &Record,
    pending_only: bool,
) -> Option<DeliveryReceipt> {
    let id = &r.snapshot.id;
    let Entry::Finished {
        delivery, lease, ..
    } = state.jobs.get_mut(id)?
    else {
        return None;
    };
    if *delivery == Delivery::Settled
        || (pending_only && *delivery != Delivery::Pending)
        || lease.strong_count() != 0
    {
        return None;
    }
    let token = Arc::new(());
    *lease = Arc::downgrade(&token);
    Some(DeliveryReceipt {
        registry: registry.clone(),
        id: id.clone(),
        token,
        range: CursorRange::new(r),
        content: Content::Streams,
    })
}

/// Finish-order, non-consuming candidate. Never retains the supervisor.
pub struct PendingCompletion {
    pub snapshot: CommandJobSnapshot,
    pub origin: Option<TurnId>,
    registry: Weak<Inner>,
    record: SharedRecord,
}
impl PendingCompletion {
    pub fn reserve(&self) -> Option<DeliveryReceipt> {
        let registry = self.registry.upgrade()?;
        let mut s = registry.state.lock().unwrap();
        reserve(&self.registry, &mut s, &self.record.lock().unwrap(), true)
    }
    pub fn output_detached(&self) -> bool {
        self.record.lock().unwrap().output_detached
    }
    pub fn peek_unread(&self) -> (StreamText, StreamText) {
        let r = self.record.lock().unwrap();
        (r.stdout.peek_unread(false), r.stderr.peek_unread(false))
    }
    pub fn unread_bytes(&self) -> (usize, usize) {
        let r = self.record.lock().unwrap();
        (r.stdout.unread_len(), r.stderr.unread_len())
    }
}

pub struct JobRead {
    pub snapshot: CommandJobSnapshot,
    pub output_detached: bool,
    pub streams: (StreamText, StreamText),
    pub receipt: Option<DeliveryReceipt>,
}

/// Snapshot and increment/reserve under the same locks. A second query in
/// the same uncommitted batch sees status but not the already staged bytes.
pub(super) fn read(registry: &Weak<Inner>, record: &SharedRecord) -> JobRead {
    let inner = registry.upgrade();
    let mut state = inner.as_ref().map(|i| i.state.lock().unwrap());
    let mut r = record.lock().unwrap();
    let mut receipt = None;
    let streams = if !r.snapshot.status.is_terminal() {
        (r.stdout.take_unread(true), r.stderr.take_unread(true))
    } else if r.snapshot.mode == CommandJobMode::Foreground {
        (r.stdout.retained(), r.stderr.retained())
    } else {
        receipt = state.as_mut().and_then(|s| reserve(registry, s, &r, false));
        if receipt.is_some() {
            (r.stdout.peek_unread(false), r.stderr.peek_unread(false))
        } else {
            Default::default()
        }
    };
    JobRead {
        snapshot: r.snapshot.clone(),
        output_detached: r.output_detached,
        streams,
        receipt,
    }
}

/// In-flight waits keep observing the original record across completion/eviction.
pub struct JobReader {
    registry: Weak<Inner>,
    record: SharedRecord,
    active: Option<Arc<Job>>,
}
impl JobReader {
    pub fn snapshot(&self) -> CommandJobSnapshot {
        self.record.lock().unwrap().snapshot.clone()
    }
    pub fn terminate(&self, origin: TerminationOrigin) {
        if let Some(job) = &self.active {
            job.terminate(origin, false);
        }
    }
    pub async fn wait_terminal(&self, timeout: Duration, cancellation: &CancellationToken) -> bool {
        let Some(job) = &self.active else {
            return !cancellation.is_cancelled();
        };
        tokio::select! {
            biased;
            () = cancellation.cancelled() => false,
            () = job.wait_terminal() => true,
            () = tokio::time::sleep(timeout) => false,
        }
    }
    pub fn read(&self) -> JobRead {
        read(&self.registry, &self.record)
    }
}

impl CommandJobs {
    pub fn job(&self, id: &CommandJobId) -> Result<JobReader, RegisterError> {
        let s = self.0.state.lock().unwrap();
        let entry = s.lookup(id)?;
        Ok(JobReader {
            registry: Arc::downgrade(&self.0),
            record: entry.record().clone(),
            active: match entry {
                Entry::Running(job) => Some(job.clone()),
                _ => None,
            },
        })
    }
    pub fn pending_completions(&self) -> Vec<PendingCompletion> {
        let s = self.0.state.lock().unwrap();
        s.finished
            .iter()
            .filter_map(|id| {
                let Entry::Finished {
                    record,
                    delivery: Delivery::Pending,
                    ..
                } = s.jobs.get(id)?
                else {
                    return None;
                };
                let r = record.lock().unwrap();
                Some(PendingCompletion {
                    snapshot: r.snapshot.clone(),
                    origin: r.origin,
                    record: record.clone(),
                    registry: Arc::downgrade(&self.0),
                })
            })
            .collect()
    }
    /// Only an empty terminal result is fully represented by its list line.
    pub fn prepare_listing(&self, id: &CommandJobId) -> Option<DeliveryReceipt> {
        let mut s = self.0.state.lock().unwrap();
        let Entry::Finished { record, .. } = s.jobs.get(id)? else {
            return None;
        };
        let record = record.clone();
        let r = record.lock().unwrap();
        if !CursorRange::new(&r).empty() {
            return None;
        }
        reserve(&Arc::downgrade(&self.0), &mut s, &r, true)
    }
    /// Synchronous consumer. Tool calls instead retain the receipt through admission.
    pub fn take_unread(
        &self,
        id: &CommandJobId,
    ) -> Result<(StreamText, StreamText), RegisterError> {
        let read = self.job(id)?.read();
        if let Some(receipt) = read.receipt {
            receipt.commit();
        }
        Ok(read.streams)
    }
}
