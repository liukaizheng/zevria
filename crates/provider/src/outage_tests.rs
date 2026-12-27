//! Real transport outages and cache-prefix invariants, using only loopback IO.
use super::*;
use crate::connection::HttpFallback;
use std::time::Duration;
use zevria_model::ModelInputTooLarge;
use zevria_session_api::TurnEvent;
use zevria_session_api::event::NetworkStatus;

fn parts() -> RequestParts {
    RequestParts {
        tools: zevria_model::ToolDeclarations::default(),
        forbid_tool_calls: false,
        prompt: Message::user("recover this request"),
        history: vec![],
        instructions: "Immutable cache prefix".into(),
        allowed_tool_names: None,
    }
}

fn retries(events: &mut SessionEventReceiver) -> Vec<(usize, Duration, Duration, String)> {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|update| match update {
            SessionUpdate::Lifecycle(SessionEvent::Turn(TurnEvent::Retrying {
                attempt,
                retry_after,
                retrying_for,
                error,
                ..
            })) => Some((attempt, retry_after, retrying_for, error)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn six_unavailable_attempts_then_success_replay_byte_identical_requests() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut original = None;
        for index in 0..7 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let wire = receive_http_request(&mut socket).await;
            if let Some(original) = &original {
                assert_eq!(&wire, original, "headers and body bytes are immutable");
            } else {
                original = Some(wire);
            }
            if index < 6 {
                send_http_response(
                    &mut socket,
                    "503 Service Unavailable",
                    "application/json",
                    "{}",
                )
                .await;
            } else {
                send_http_response(
                    &mut socket,
                    "200 OK",
                    "text/event-stream",
                    sse_data(completed_event("recovered", "answer", "done").to_string()),
                )
                .await;
            }
        }
    });
    let mut provider = connect_http_test_provider(url).await;
    let (sender, mut events) = session_event_channel(128);
    let policy = RecoveryPolicy {
        backoff_cap: Duration::from_secs(1),
        ..fast_recovery_policy(30)
    };
    run_turn_request_with_recovery(
        parts().request(),
        &mut provider,
        &mut AttemptState::default(),
        &ProgressReporter::new(sender),
        &policy,
    )
    .await
    .unwrap();
    let retries = retries(&mut events);
    assert_eq!(
        retries.iter().map(|event| event.0).collect::<Vec<_>>(),
        vec![2, 3, 4, 5, 6, 7]
    );
    assert!(retries.windows(2).all(|pair| pair[0].1 <= pair[1].1));
    assert!(
        retries
            .iter()
            .all(|event| event.3.starts_with("server_error:"))
    );
    server.await.unwrap();
}

#[tokio::test]
async fn slow_headers_succeed_after_deadline_escalation_and_warn_while_waiting() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut workers = vec![];
        let mut original = None;
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let wire = receive_http_request(&mut socket).await;
            if let Some(original) = &original {
                assert_eq!(original, &wire);
            } else {
                original = Some(wire);
            }
            workers.push(tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(150)).await;
                let body = sse_data(completed_event("slow", "answer", "done").to_string());
                // Earlier clients legitimately timed out and closed their sockets.
                let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            }));
        }
        for worker in workers {
            worker.await.unwrap();
        }
    });
    let mut provider = connect_http_test_provider(url).await;
    let policy = RecoveryPolicy {
        send_timeout: Duration::from_millis(60),
        stall_warning: Duration::from_millis(35),
        response_idle_timeout: Duration::from_secs(1),
        ..fast_recovery_policy(5)
    };
    let (sender, mut events) = session_event_channel(128);
    run_turn_request_with_recovery(
        parts().request(),
        &mut provider,
        &mut AttemptState::default(),
        &ProgressReporter::new(sender),
        &policy,
    )
    .await
    .unwrap();
    let updates = std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>();
    let attempts = updates
        .iter()
        .filter_map(|u| match u {
            SessionUpdate::Lifecycle(SessionEvent::Turn(TurnEvent::Retrying {
                attempt,
                error,
                ..
            })) => {
                assert!(error.starts_with("request_timeout:"));
                Some(*attempt)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(attempts, vec![2, 3]);
    assert!(updates.iter().any(|u| matches!(
        u,
        SessionUpdate::Lifecycle(SessionEvent::Turn(TurnEvent::NetworkStatus {
            attempt: 3,
            status: NetworkStatus::Quiet {
                will_retry: true,
                ..
            },
            ..
        }))
    )));
    server.await.unwrap();
}

#[tokio::test]
async fn http_status_hints_quota_and_overrides_share_the_recovery_policy() {
    for (status, headers, body, should_retry) in [
        (
            "429 Too Many Requests",
            "Retry-After-Ms: 20\r\n",
            json!({"error":{"type":"rate_limit_exceeded"}}),
            true,
        ),
        ("408 Request Timeout", "", json!({}), true),
        (
            "503 Service Unavailable",
            "X-Should-Retry: false\r\n",
            json!({}),
            false,
        ),
        (
            "400 Bad Request",
            "X-Should-Retry: true\r\n",
            json!({}),
            true,
        ),
        (
            "429 Too Many Requests",
            "X-Should-Retry: true\r\n",
            json!({"error":{"code":"insufficient_quota"}}),
            false,
        ),
        (
            "429 Too Many Requests",
            "",
            json!({"error":{"type":"insufficient_quota"}}),
            false,
        ),
        (
            "503 Service Unavailable",
            "X-Should-Retry: true\r\n",
            json!({"error":{"code":"context_too_large"}}),
            false,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let original = receive_http_request(&mut socket).await;
            let body = body.to_string();
            socket.write_all(format!("HTTP/1.1 {status}\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            if should_retry {
                let (mut socket, _) = listener.accept().await.unwrap();
                assert_eq!(original, receive_http_request(&mut socket).await);
                send_http_response(
                    &mut socket,
                    "200 OK",
                    "text/event-stream",
                    sse_data(completed_event("r", "m", "done").to_string()),
                )
                .await;
            } else {
                assert!(
                    tokio::time::timeout(Duration::from_millis(60), listener.accept())
                        .await
                        .is_err()
                );
            }
        });
        let mut provider = connect_http_test_provider(url).await;
        let (sender, mut events) = session_event_channel(64);
        let result = run_turn_request_with_recovery(
            parts().request(),
            &mut provider,
            &mut AttemptState::default(),
            &ProgressReporter::new(sender),
            &fast_recovery_policy(3),
        )
        .await;
        assert_eq!(result.is_ok(), should_retry, "{status}: {result:?}");
        let retries = retries(&mut events);
        assert_eq!(retries.len(), usize::from(should_retry));
        if headers.contains("Retry-After-Ms") {
            assert_eq!(retries[0].1, Duration::from_millis(20));
        }
        if !should_retry && headers.contains("X-Should-Retry: true") && status.starts_with("503") {
            assert!(result.unwrap_err().is::<ModelInputTooLarge>());
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn transient_sse_errors_and_failed_responses_replay_full_input() {
    let mut failed = completed_event("failed", "discard", "");
    failed["type"] = json!("response.failed");
    failed["response"]["status"] = json!("failed");
    failed["response"]["error"] = json!({"code":"server_error","message":"provider unavailable"});
    for (event, category) in [
        (
            json!({"type":"error","error":{"code":"server_error","message":"unavailable"}}),
            "server_error",
        ),
        (
            json!({"type":"error","error":{"code":"rate_limit_exceeded","message":STREAM_CLOSED_MESSAGE}}),
            "rate_limit_exceeded",
        ),
        (
            json!({"type":"error","error":{"code":"relay_error","message":"websocket: close 1006 (abnormal closure): unexpected EOF"}}),
            "upstream_disconnect",
        ),
        (stream_closed_error(), "upstream_disconnect"),
        (
            json!({"type":"error","error":{"code":"upstream_websocket_lost"}}),
            "upstream_disconnect",
        ),
        // The marker follows a prefix longer than the diagnostic limit.
        (
            json!({"type":"error", "error":{"message":format!("{}: {STREAM_CLOSED_MESSAGE}", "x".repeat(4200))}}),
            "upstream_disconnect",
        ),
        (failed, "response_failed_transient"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let original = receive_http_request(&mut socket).await;
            send_http_response(
                &mut socket,
                "200 OK",
                "text/event-stream",
                sse_data(event.to_string()),
            )
            .await;
            let (mut socket, _) = listener.accept().await.unwrap();
            assert_eq!(original, receive_http_request(&mut socket).await);
            send_http_response(
                &mut socket,
                "200 OK",
                "text/event-stream",
                sse_data(completed_event("recovered", "m", "done").to_string()),
            )
            .await;
        });
        let mut provider = connect_http_test_provider(url).await;
        let (sender, mut events) = session_event_channel(64);
        run_turn_request_with_recovery(
            parts().request(),
            &mut provider,
            &mut AttemptState::default(),
            &ProgressReporter::new(sender),
            &fast_recovery_policy(3),
        )
        .await
        .unwrap();
        let retries = retries(&mut events);
        assert_eq!(retries.len(), 1);
        assert!(
            retries[0].3.starts_with(&format!("{category}:")),
            "{retries:?}"
        );
        server.await.unwrap();
    }
}

#[tokio::test]
async fn stream_closed_error_replaces_a_live_websocket_and_replays_full_input() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/responses", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut old = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let original = receive_json(&mut old).await;
        send_json(&mut old, completed_event("prior", "m", "old answer")).await;
        let incremental = receive_json(&mut old).await;
        assert_eq!(incremental["previous_response_id"], "prior");
        send_json(&mut old, output_text_delta("discard this draft", 1)).await;
        send_json(&mut old, stream_closed_error()).await;
        // Do not close the socket on the server: the in-band event must fence it.
        let mut next = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let full = receive_json(&mut next).await;
        assert!(full.get("previous_response_id").is_none());
        assert_eq!(
            wire_request_properties(&full),
            wire_request_properties(&incremental)
        );
        let input = full["input"].as_array().unwrap();
        assert!(input.starts_with(original["input"].as_array().unwrap()));
        assert!(input.ends_with(incremental["input"].as_array().unwrap()));
        assert!(full.to_string().contains("old answer"));
        assert!(!full.to_string().contains("discard this draft"));
        send_json(
            &mut next,
            completed_event("final", "m2", STREAM_CLOSED_MESSAGE),
        )
        .await;
    });
    let (socket, _) = connect_async(&url).await.unwrap();
    let mut provider = test_session_with_url(&url, socket, None);
    let mut state = AttemptState::default();
    let (sender, mut events) = session_event_channel(64);
    for prompt in ["before", "after"] {
        recovery_followup(
            prompt,
            &mut provider,
            &mut state,
            &ProgressReporter::new(sender.clone()),
        )
        .await
        .unwrap();
    }
    let retries = retries(&mut events);
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0].0, 2);
    assert!(retries[0].3.starts_with("upstream_disconnect:"));
    assert_eq!(provider.responses_transport.ws.socket_generation, 1);
    assert_eq!(continuation_response_id(&provider), Some("final"));
    assert_eq!(
        zevria_content::assistant_plain_text(&attempt_message(&state)),
        STREAM_CLOSED_MESSAGE
    );
    server.await.unwrap();
}

#[tokio::test]
async fn transient_websocket_errors_and_failed_responses_invalidate_continuation() {
    let mut failed = completed_event("failed", "discard", "");
    failed["type"] = json!("response.failed");
    failed["response"]["status"] = json!("failed");
    failed["response"]["error"] = json!({"code":"server_error","message":"provider unavailable"});
    for event in [
        failed,
        json!({"type":"error","error":{"code":"server_error","message":"unavailable"}}),
        json!({"type":"error","error":{"code":"rate_limit_exceeded","message":"slow down"}}),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/responses", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();
            let original = receive_json(&mut socket).await;
            send_json(&mut socket, event).await;
            let retried = receive_json(&mut socket).await;
            assert_eq!(original, retried);
            assert!(retried.get("previous_response_id").is_none());
            send_json(&mut socket, completed_event("recovered", "m", "done")).await;
        });
        let (socket, _) = connect_async(&url).await.unwrap();
        let mut provider = test_session_with_url(&url, socket, None);
        run_turn_request_with_recovery(
            parts().request(),
            &mut provider,
            &mut AttemptState::default(),
            &discard_updates(),
            &fast_recovery_policy(3),
        )
        .await
        .unwrap();
        server.await.unwrap();
    }
}

#[tokio::test]
async fn socket_reset_exhaustion_display_keeps_socket_cause_and_actionable_settings() {
    let (address, server) = spawn_resetting_http_server(1).await;
    let url = format!("http://{address}/responses?secret=not-for-errors");
    let mut provider = connect_http_test_provider(url).await;
    provider.recovery.recovery_window = Duration::ZERO;
    let error = provider
        .complete(parts().request(), discard_updates())
        .await
        .unwrap_err();
    let display = error.to_string();
    for expected in [
        "attempts in",
        "recovery stopped:",
        "recovery window",
        "[request_error]",
        "network or proxy",
        "recovery_window_seconds",
    ] {
        assert!(display.contains(expected), "{display}");
    }
    let socket_cause = expect_connection_reset(&error);
    assert!(display.contains(&socket_cause.to_string()), "{display}");
    assert!(!display.contains("not-for-errors"));
    assert!(error.chain().any(|cause| cause.is::<reqwest::Error>()));
    server.await.unwrap();
}

#[tokio::test]
async fn fourth_partial_generation_stops_even_with_a_large_attempt_cap() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut original = None;
        for _ in 0..4 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let wire = receive_http_request(&mut socket).await;
            if let Some(original) = &original {
                assert_eq!(original, &wire);
            } else {
                original = Some(wire);
            }
            let partial = sse_data(output_text_delta("billed partial response", 1).to_string());
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{partial}", partial.len()+1000).as_bytes()).await.unwrap();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(60), listener.accept())
                .await
                .is_err()
        );
    });
    let mut provider = connect_http_test_provider(url).await;
    let error = run_turn_request_with_recovery(
        parts().request(),
        &mut provider,
        &mut AttemptState::default(),
        &discard_updates(),
        &fast_recovery_policy(30),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("after 4 attempts"));
    assert!(error.to_string().contains("4 interrupted responses"));
    server.await.unwrap();
}

fn draft(attempt: usize) -> [Value; 3] {
    [
        json!({"type":"response.created", "sequence_number":1,
            "response":{"id":format!("draft-{attempt}"),"status":"in_progress"}}),
        output_text_delta("private unfinished answer", 2),
        json!({"type":"response.output_item.added", "output_index":1, "sequence_number":3,
            "item":function_call("partial_fc", "partial_call", "count_once", json!({}))}),
    ]
}

fn assert_drafts(path: &std::path::Path, count: usize) {
    let items = transcript::load(path).unwrap();
    let drafts = items
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::IncompleteResponse(record) => {
                Some(record.response_id.as_deref().unwrap())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        drafts,
        (1..=count)
            .map(|i| format!("draft-{i}"))
            .collect::<Vec<_>>()
    );
}

// Start with a committed local tool. The follow-up loses two sockets without
// Close frames, then receives an error *inside* a successful HTTP/SSE response.
async fn serve_interrupted_followup(
    listener: TcpListener,
    path: std::path::PathBuf,
    attempts: usize,
    succeed: bool,
) {
    let mut socket = accept_async(listener.accept().await.unwrap().0)
        .await
        .unwrap();
    let initial = receive_json(&mut socket).await;
    let call = function_call("fc_once", "call_once", "count_once", json!({}));
    send_json(
        &mut socket,
        completed_output_event("tool", vec![call.clone()]),
    )
    .await;
    let incremental = receive_json(&mut socket).await;
    assert_eq!(incremental["previous_response_id"], "tool");
    let mut input = initial["input"].as_array().unwrap().clone();
    input.push(call);
    input.extend_from_slice(incremental["input"].as_array().unwrap());
    assert!(incremental.to_string().contains("counted"));
    for event in draft(1) {
        send_json(&mut socket, event).await;
    }
    drop(socket);

    let mut socket = accept_async(listener.accept().await.unwrap().0)
        .await
        .unwrap();
    let full = receive_json(&mut socket).await;
    assert_drafts(&path, 1);
    assert!(full.get("previous_response_id").is_none());
    assert_eq!(full["input"], Value::Array(input));
    assert_eq!(full["prompt_cache_key"], "test-session");
    assert_eq!(
        wire_request_properties(&full),
        wire_request_properties(&initial)
    );
    for event in draft(2) {
        send_json(&mut socket, event).await;
    }
    drop(socket);

    for attempt in 3..=attempts {
        let (mut stream, _) = listener.accept().await.unwrap();
        let request = receive_http_json(&mut stream).await.body;
        // Persistence is acknowledged before each retry, not just at turn end.
        assert_drafts(&path, attempt - 1);
        assert!(request.get("previous_response_id").is_none());
        assert_eq!(request["input"], full["input"]);
        assert_eq!(
            wire_request_properties(&request),
            wire_request_properties(&full)
        );
        let body = if succeed && attempt == attempts {
            sse_data(completed_event("final", "answer", "finished once").to_string())
        } else {
            let mut error = stream_closed_error();
            error["error"]["message"] =
                json!(format!("private-relay-account: {STREAM_CLOSED_MESSAGE}"));
            draft(attempt)
                .into_iter()
                .chain([error])
                .map(|event| sse_data(event.to_string()))
                .collect()
        };
        send_http_response_with_raw_request_id(
            &mut stream,
            "200 OK",
            "text/event-stream",
            Some(format!("req_{attempt}").as_bytes()),
            body,
        )
        .await;
    }
}

#[tokio::test]
async fn websocket_read_errors_and_in_band_disconnect_share_one_interruption_budget() {
    // Keep the case subscribers alive together: with just one scoped subscriber,
    // tracing can cache a callsite as disabled on a parallel test's thread.
    let cases = [(10, true), (10, false), (3, false)].map(|(cap, succeed)| {
        let logs = CapturedLogs::default();
        let dispatch = tracing::Dispatch::new(captured_log_subscriber(logs.clone()));
        (cap, succeed, logs, dispatch)
    });
    for (cap, succeed, logs, dispatch) in cases {
        let attempts = cap.min(4);
        let dir = tempfile::tempdir().unwrap();
        let writer = TranscriptWriter::create(dir.path()).unwrap();
        let path = writer.path().to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/responses", listener.local_addr().unwrap());
        let server = tokio::spawn(serve_interrupted_followup(
            listener,
            path.clone(),
            attempts,
            succeed,
        ));
        let (socket, _) = connect_async(&url).await.unwrap();
        let mut provider = test_session_with_url(&url, socket, None);
        provider.compatibility.send_prompt_cache_key = true;
        provider.responses_parameters = Some(json!({"prompt_cache_key":"test-session"}));
        provider.recovery = RecoveryPolicy {
            response_idle_timeout: Duration::from_secs(5),
            ..fast_recovery_policy(cap)
        };
        let executions = Arc::new(AtomicUsize::new(0));
        let tools = RegistryBuilder::new()
            .tool(CountTool {
                executions: executions.clone(),
            })
            .build();
        let mut engine = SessionEngine::new(
            provider,
            tools,
            test_policies(),
            writer,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap();
        let (sender, mut events) = session_event_channel(256);
        let submit = SessionCommand::Turn(zevria_session_api::TurnCommand::Submit {
            behavior: zevria_foundation::RequestBehavior::Standard,
            text: "run it once".into(),
            mode: SessionMode::Build,
            references: vec![],
        });
        tokio::time::timeout(
            Duration::from_secs(10),
            engine
                .handle_command(submit, &sender)
                .with_subscriber(dispatch),
        )
        .await
        .unwrap()
        .unwrap();
        server.await.unwrap();
        assert_eq!(executions.load(Ordering::SeqCst), 1);
        assert_drafts(&path, attempts - usize::from(succeed));
        let items = transcript::load(&path).unwrap();
        assert_eq!(
            items
                .iter()
                .filter(|item| matches!(item, TranscriptItem::ProviderMessage(_)))
                .count(),
            1 + usize::from(succeed)
        );
        let mut retry_count = 0;
        let mut terminal = None;
        while let Ok(update) = events.try_recv() {
            if let SessionUpdate::Lifecycle(SessionEvent::Turn(event)) = update {
                match event {
                    TurnEvent::Retrying { attempt, error, .. } => {
                        retry_count += 1;
                        assert_eq!(attempt, retry_count + 1);
                        assert!(
                            error.starts_with(if attempt <= 3 {
                                "read_error:"
                            } else {
                                "upstream_disconnect:"
                            }),
                            "{error}"
                        );
                    }
                    TurnEvent::Completed { .. } | TurnEvent::Failed { .. } => {
                        assert!(terminal.replace(event).is_none())
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(retry_count, attempts - 1);
        if succeed {
            assert!(matches!(terminal, Some(TurnEvent::Completed { .. })));
            assert_eq!(
                zevria_content::assistant_plain_text(engine.history().last().unwrap()),
                "finished once"
            );
        } else {
            let Some(TurnEvent::Failed { error, .. }) = terminal else {
                panic!("expected budget exhaustion")
            };
            assert!(
                error.contains(if cap == 3 {
                    "absolute attempt cap (3)"
                } else {
                    "4 interrupted responses"
                }),
                "{error}"
            );
            assert!(error.contains("[upstream_disconnect]"));
            assert!(error.contains(&format!("req_{attempts}")));
            assert!(!error.contains("response_idle_timeout_seconds"));
            assert!(!error.contains("request_start_timeout_seconds"));
        }
        let logs = logs.contents();
        let failures = logs
            .lines()
            .filter(|line| line.contains("completion attempt failed"))
            .collect::<Vec<_>>();
        assert_eq!(failures.len(), attempts - usize::from(succeed), "{logs}");
        for (index, line) in failures.iter().enumerate() {
            assert!(line.contains(&format!("attempt={}", index + 1)));
            assert!(
                line.contains("made_progress=true") && line.contains("since_last_progress_ms=")
            );
            assert!(line.contains("request_start_deadline_ms=1000"));
            if index < 2 {
                assert!(line.contains("transport=\"websocket\"") && line.contains("read_error"));
                assert!(line.contains(&format!("socket_generation={index}")));
            } else {
                assert!(
                    line.contains("transport=\"http\"") && line.contains("upstream_disconnect")
                );
                assert!(line.contains(&format!("req_{}", index + 1)));
            }
        }
        for private in [
            "private unfinished answer",
            "partial_call",
            "private-relay-account",
            "test-key",
        ] {
            assert!(!logs.contains(private));
        }
    }
}

#[tokio::test]
async fn provisional_fallback_reprobes_once_then_can_commit_sticky_http() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/responses", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut original = None;
        for _ in 0..2 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();
            let body = receive_json(&mut socket).await;
            if let Some(original) = &original {
                assert_eq!(original, &body);
            } else {
                original = Some(body);
            }
            socket.close(None).await.unwrap();
        }
        for status in ["503 Service Unavailable", "200 OK"] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let body = receive_http_json(&mut socket).await.body;
            assert_eq!(body["input"], original.as_ref().unwrap()["input"]);
            let data = if status.starts_with("503") {
                "{}".into()
            } else {
                sse_data(completed_event("http", "m", "outage recovered").to_string())
            };
            send_http_response(&mut socket, status, "text/event-stream", data).await;
        }
        // The next request must upgrade WS, send *full* input, then fall back
        // after just this one failure. A second upgrade here fails the fixture.
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(socket).await.unwrap();
        let reprobe = receive_json(&mut socket).await;
        assert!(reprobe.get("previous_response_id").is_none());
        assert!(reprobe["input"].to_string().contains("outage recovered"));
        assert_eq!(
            reprobe["instructions"],
            original.as_ref().unwrap()["instructions"]
        );
        socket.close(None).await.unwrap();
        for id in ["committed", "sticky"] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let body = receive_http_json(&mut socket).await.body;
            assert!(body.get("previous_response_id").is_none());
            send_http_response(
                &mut socket,
                "200 OK",
                "text/event-stream",
                sse_data(completed_event(id, "m", "done").to_string()),
            )
            .await;
        }
    });
    let (socket, _) = connect_async(&url).await.unwrap();
    let mut provider = test_session_with_url(&url, socket, None);
    provider.recovery = fast_recovery_policy(10);
    let mut state = AttemptState::default();
    recovery_followup("first", &mut provider, &mut state, &discard_updates())
        .await
        .unwrap();
    assert_eq!(
        provider.responses_transport.fallback(),
        Some(HttpFallback::Provisional)
    );
    let generation = provider.responses_transport.ws.socket_generation;
    recovery_followup("second", &mut provider, &mut state, &discard_updates())
        .await
        .unwrap();
    assert_eq!(
        provider.responses_transport.ws.socket_generation,
        generation + 1
    );
    assert!(matches!(
        provider.responses_transport.fallback(),
        Some(HttpFallback::Sticky(_))
    ));
    recovery_followup("third", &mut provider, &mut state, &discard_updates())
        .await
        .unwrap();
    assert_eq!(provider.transport(), OpenAiTransport::Http);
    server.await.unwrap();
}
