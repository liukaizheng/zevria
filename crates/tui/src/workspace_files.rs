//! UI-local workspace path search. No file contents or engine messages cross this boundary.
//!
//! One lazy OS thread owns traversal, the cached index, and matching. Both the
//! request slot and result channel retain only the latest value. Teardown is
//! cooperative: an OS filesystem call may block, so Drop never joins on the UI
//! thread; the retired worker drops its resources when that call returns.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
};

use tokio::sync::watch;
use zevria_tui_input::completion::{FileCompletionRequest, FileSearchStatus};

use crate::input::PaneId;
use zevria_presentation::workspace_files::Index;

static NEXT_SERVICE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ServiceId(u64);

impl Default for ServiceId {
    fn default() -> Self {
        Self(NEXT_SERVICE.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SearchRequest {
    pub service: ServiceId,
    pub pane: PaneId,
    pub completion: FileCompletionRequest,
}

impl SearchRequest {
    fn opening(&self) -> (PaneId, u64) {
        (self.pane, self.completion.activation)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SearchResult {
    pub request: SearchRequest,
    pub paths: Vec<String>,
    pub status: FileSearchStatus,
}

#[derive(Default)]
struct Pending {
    request: Option<SearchRequest>,
    revision: u64,
    stopped: bool,
}

#[derive(Default)]
struct Shared {
    pending: Mutex<Pending>,
    wake: Condvar,
}

impl Shared {
    fn current(&self) -> Option<SearchRequest> {
        let state = self.pending.lock().unwrap();
        (!state.stopped).then(|| state.request.clone()).flatten()
    }

    fn current_opening(&self, request: &SearchRequest) -> bool {
        let state = self.pending.lock().unwrap();
        !state.stopped
            && state
                .request
                .as_ref()
                .is_some_and(|current| current.opening() == request.opening())
    }

    fn is_current(&self, request: &SearchRequest) -> bool {
        let state = self.pending.lock().unwrap();
        !state.stopped && state.request.as_ref() == Some(request)
    }
}

type Scanner = Box<dyn FnMut(&Path, &dyn Fn() -> bool) -> Option<Index> + Send>;

pub(crate) struct FileSearchService {
    root: PathBuf,
    id: ServiceId,
    shared: Arc<Shared>,
    pub receiver: watch::Receiver<Option<SearchResult>>,
    sender: watch::Sender<Option<SearchResult>>,
    worker: Option<JoinHandle<()>>,
    scanner: Option<Scanner>,
}

impl FileSearchService {
    pub fn new(root: PathBuf, id: ServiceId) -> Self {
        let (sender, receiver) = watch::channel(None);
        Self {
            root,
            id,
            shared: Arc::new(Shared::default()),
            receiver,
            sender,
            worker: None,
            scanner: Some(Box::new(|root, cancelled| Index::scan(root, cancelled))),
        }
    }

    pub fn set_request(&mut self, request: Option<SearchRequest>) {
        let request = request.filter(|request| request.service == self.id);
        {
            let mut pending = self.shared.pending.lock().unwrap();
            if pending.request == request {
                return;
            }
            pending.request = request.clone();
            pending.revision = pending.revision.wrapping_add(1);
        }
        if self.worker.is_none() && request.is_some() {
            let shared = Arc::clone(&self.shared);
            let root = self.root.clone();
            let sender = self.sender.clone();
            let scanner = self.scanner.take().expect("one file worker per service");
            self.worker = Some(std::thread::spawn(move || {
                worker(root, shared, sender, scanner)
            }));
        }
        self.shared.wake.notify_one();
    }
}

impl Drop for FileSearchService {
    fn drop(&mut self) {
        let mut pending = self.shared.pending.lock().unwrap();
        pending.stopped = true;
        pending.request = None;
        self.shared.wake.notify_one();
        // Dropping JoinHandle detaches; no filesystem wait on the event loop.
    }
}

fn worker(
    root: PathBuf,
    shared: Arc<Shared>,
    sender: watch::Sender<Option<SearchResult>>,
    mut scanner: Scanner,
) {
    let mut cache: Option<Index> = None;
    let mut refreshed = None;
    let mut processed = 0;
    loop {
        let (request, revision) = {
            let mut pending = shared.pending.lock().unwrap();
            while !pending.stopped && pending.revision == processed {
                pending = shared.wake.wait(pending).unwrap();
            }
            if pending.stopped {
                return;
            }
            (pending.request.clone(), pending.revision)
        };
        processed = revision;
        let Some(request) = request else { continue };
        let refresh = cache.is_none() || refreshed != Some(request.opening());
        if let Some(index) = &cache {
            publish(index, &request, refresh, &shared, &sender);
        }
        if refresh {
            // The UI retains the bounded cached suggestions while refreshing;
            // release the old full index before building another 32 MiB one.
            cache = None;
            let Some(index) = scanner(&root, &|| !shared.current_opening(&request)) else {
                continue;
            };
            if !shared.current_opening(&request) {
                continue;
            }
            cache = Some(index);
            refreshed = Some(request.opening());
            // Keystrokes during traversal coalesce; match only the latest query.
            let Some(latest) = shared.current() else {
                continue;
            };
            if latest.opening() == request.opening() {
                publish(cache.as_ref().unwrap(), &latest, false, &shared, &sender);
            }
        }
    }
}

fn publish(
    index: &Index,
    request: &SearchRequest,
    refreshing: bool,
    shared: &Shared,
    sender: &watch::Sender<Option<SearchResult>>,
) {
    let Some(paths) = index.search(&request.completion.identity.query.prefix, &|| {
        !shared.is_current(request)
    }) else {
        return;
    };
    if !shared.is_current(request) {
        return;
    }
    let mut status = index.status.clone();
    status.loading = refreshing;
    sender.send_replace(Some(SearchResult {
        request: request.clone(),
        paths,
        status,
    }));
}

#[cfg(test)]
mod tests;
