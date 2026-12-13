use super::*;
use std::{sync::mpsc, time::Duration};
use zevria_tui_input::completion::{CompletionKind, CompletionQuery, FileQueryIdentity};

fn request(
    service: ServiceId,
    pane: PaneId,
    activation: u64,
    id: u64,
    prefix: &str,
) -> SearchRequest {
    SearchRequest {
        service,
        pane,
        completion: FileCompletionRequest {
            activation,
            request: id,
            identity: FileQueryIdentity {
                generation: id,
                cursor: prefix.len() + 1,
                query: CompletionQuery {
                    kind: CompletionKind::File,
                    prefix: prefix.into(),
                    replacement: 0..prefix.len() + 1,
                },
            },
        },
    }
}

async fn result(
    service: &mut FileSearchService,
    request: &SearchRequest,
    loading: bool,
) -> SearchResult {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            service.receiver.changed().await.unwrap();
            let result = service.receiver.borrow_and_update().clone().unwrap();
            if result.request == *request && result.status.loading == loading {
                return result;
            }
        }
    })
    .await
    .expect("file worker did not respond")
}

#[tokio::test]
async fn one_lazy_worker_coalesces_queries_and_reuses_cache_while_refreshing() {
    let mut service = FileSearchService::new(PathBuf::from("/injected-only"), ServiceId::default());
    let (started, scans) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    service.scanner = Some(Box::new(move |_, cancelled| {
        started.send(()).unwrap();
        let paths: Vec<String> = gate.recv().ok()?;
        (!cancelled()).then_some(Index {
            paths,
            ..Default::default()
        })
    }));
    assert!(service.worker.is_none());
    let pane = PaneId::default();
    let first = request(service.id, pane, 1, 1, "");
    service.set_request(Some(first));
    scans.recv_timeout(Duration::from_secs(5)).unwrap();
    for id in 2..20 {
        service.set_request(Some(request(service.id, pane, 1, id, "ignored")));
    }
    let latest = request(service.id, pane, 1, 20, "b");
    service.set_request(Some(latest.clone()));
    release.send(vec!["a.rs".into(), "b.rs".into()]).unwrap();
    assert_eq!(result(&mut service, &latest, false).await.paths, ["b.rs"]);
    let edited = request(service.id, pane, 1, 21, "a");
    service.set_request(Some(edited.clone()));
    assert_eq!(result(&mut service, &edited, false).await.paths, ["a.rs"]);
    assert!(scans.try_recv().is_err(), "query edits must not scan");
    service.set_request(None);
    let reopened = request(service.id, pane, 2, 22, "");
    service.set_request(Some(reopened.clone()));
    scans.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        result(&mut service, &reopened, true).await.paths,
        ["a.rs", "b.rs"]
    );
    release.send(vec!["b.rs".into(), "c.rs".into()]).unwrap();
    assert_eq!(
        result(&mut service, &reopened, false).await.paths,
        ["b.rs", "c.rs"]
    );
    let handle = service.worker.take().unwrap();
    drop(service);
    handle.join().unwrap();
}

#[tokio::test]
async fn teardown_retires_blocked_work_and_foreign_service_requests_never_start() {
    let mut service = FileSearchService::new(PathBuf::new(), ServiceId::default());
    let pane = PaneId::default();
    service.set_request(Some(request(ServiceId::default(), pane, 1, 1, "")));
    assert!(service.worker.is_none());
    let (started, scans) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    service.scanner = Some(Box::new(move |_, cancelled| {
        started.send(()).unwrap();
        gate.recv().unwrap();
        assert!(cancelled());
        Some(Index {
            paths: vec!["retired".into()],
            ..Default::default()
        })
    }));
    service.set_request(Some(request(service.id, pane, 1, 1, "")));
    scans.recv_timeout(Duration::from_secs(5)).unwrap();
    let receiver = service.receiver.clone();
    let handle = service.worker.take().unwrap();
    drop(service); // Must not wait for the blocked scanner.
    release.send(()).unwrap();
    handle.join().unwrap();
    assert!(receiver.borrow().is_none());
}
