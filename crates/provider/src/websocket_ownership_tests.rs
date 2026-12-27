//! Drive real engine completions: retry state, unlike the socket, is new on each call.
use super::*;
use zevria_session_api::TurnCommand;

type Server = WebSocketStream<TcpStream>;

struct Client {
    engine: SessionEngine<OpenAiProvider>,
    executions: Arc<AtomicUsize>,
    results: usize,
    failures: Vec<String>,
    retries: usize,
    path: std::path::PathBuf,
    _directory: tempfile::TempDir,
}

async fn accept(listener: &TcpListener) -> Server {
    accept_async(listener.accept().await.unwrap().0)
        .await
        .unwrap()
}

async fn loopback() -> (Client, Server, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let (socket, server) = tokio::join!(connect_async(&url), accept(&listener));
    let mut provider = test_session_with_url(&url, socket.unwrap().0, None);
    provider.recovery = fast_recovery_policy(3);
    provider.compatibility.send_prompt_cache_key = true;
    provider.responses_parameters = Some(json!({"prompt_cache_key":"test-session"}));
    let executions = Arc::new(AtomicUsize::new(0));
    let tools = RegistryBuilder::new()
        .tool(CountTool {
            executions: executions.clone(),
        })
        .build();
    let directory = tempfile::tempdir().unwrap();
    let writer = TranscriptWriter::create(directory.path()).unwrap();
    let path = writer.path().to_owned();
    let engine = SessionEngine::new(
        provider,
        tools,
        test_policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    (
        Client {
            engine,
            executions,
            results: 0,
            failures: vec![],
            retries: 0,
            path,
            _directory: directory,
        },
        server,
        listener,
    )
}

fn submit(text: &str) -> TurnCommand {
    TurnCommand::Submit {
        behavior: zevria_foundation::RequestBehavior::Standard,
        text: text.into(),
        mode: SessionMode::Build,
        references: vec![],
    }
}

impl Client {
    // Both sides must finish. In particular, don't stop the server before it
    // has read the expected tool result. The timeout only guards against hangs.
    async fn exchange<T>(&mut self, command: TurnCommand, server: impl Future<Output = T>) -> T {
        let (tx, mut rx) = session_event_channel(256);
        let (result, received) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                self.engine
                    .handle_command(SessionCommand::Turn(command), &tx),
                server
            )
        })
        .await
        .expect("scripted exchange stalled");
        result.unwrap();
        while let Ok(update) = rx.try_recv() {
            if let SessionUpdate::Lifecycle(SessionEvent::Turn(event)) = update {
                match event {
                    TurnEvent::ToolResults { .. } => self.results += 1,
                    TurnEvent::Retrying { .. } => self.retries += 1,
                    TurnEvent::Failed { error, .. } => self.failures.push(error),
                    TurnEvent::Rejected { error, .. } => panic!("{error}"),
                    _ => {}
                }
            }
        }
        received
    }

    fn assert_answer(&self, calls: usize, failures: usize) {
        assert_eq!(
            self.executions.load(Ordering::SeqCst),
            calls,
            "tool executions"
        );
        assert_eq!(self.results, calls, "ToolResults events");
        assert_eq!(self.failures.len(), failures, "{:?}", self.failures);
        assert_eq!(
            self.engine.history().last(),
            Some(&Message::assistant("answer B"))
        );
        assert_eq!(
            continuation_response_id(self.engine.provider()),
            Some("resp_b")
        );
        let items = transcript::load(&self.path).unwrap();
        assert_eq!(
            items
                .iter()
                .filter(|item| matches!(item, TranscriptItem::ToolResults { .. }))
                .count(),
            calls
        );
        assert_eq!(
            items
                .iter()
                .rev()
                .find_map(TranscriptItem::provider_replay)
                .unwrap()
                .to_message()
                .unwrap(),
            Message::assistant("answer B")
        );
    }
}

fn tool_a() -> Value {
    completed_output_event(
        "resp_a",
        vec![function_call("fc_a", "call_a", "count_once", json!({}))],
    )
}

fn answer_b() -> Value {
    completed_event("resp_b", "msg_b", "answer B")
}

fn done(mut event: Value) -> Value {
    event["type"] = "response.done".into();
    event
}

fn created(id: &str) -> Value {
    json!({"type":"response.created", "response":{"id":id, "status":"in_progress"}})
}

async fn tool_result(socket: &mut Server) -> Value {
    let request = receive_json(socket).await;
    assert_eq!(request["previous_response_id"], "resp_a");
    assert_eq!(request["input"][0]["type"], "function_call_output");
    assert_eq!(request["input"][0]["call_id"], "call_a");
    assert!(
        request["input"][0]["output"]
            .as_str()
            .unwrap()
            .contains("counted")
    );
    request
}

async fn across_intermediate(tool: bool) {
    #[derive(Clone, Copy, PartialEq)]
    enum Arrival {
        BeforeMiddle,
        BeforeBinding,
        AfterBinding,
    }
    use Arrival::*;
    for position in [BeforeMiddle, BeforeBinding, AfterBinding] {
        let (mut client, mut socket, _listener) = loopback().await;
        let a = if tool {
            tool_a()
        } else {
            completed_event("resp_a", "msg_a", "answer A")
        };
        let intermediate = async |socket: &mut Server| {
            if position == BeforeMiddle {
                send_json(socket, done(a.clone())).await;
            }
            send_json(socket, completed_event("resp_m", "msg_m", "middle")).await;
        };
        // A tool result and a user prompt both start a new complete().
        if tool {
            client
                .exchange(submit("run once"), async {
                    receive_json(&mut socket).await;
                    send_json(&mut socket, a.clone()).await;
                    tool_result(&mut socket).await;
                    intermediate(&mut socket).await;
                })
                .await;
        } else {
            client
                .exchange(submit("first"), async {
                    receive_json(&mut socket).await;
                    send_json(&mut socket, a.clone()).await;
                })
                .await;
            client
                .exchange(submit("middle"), async {
                    assert_eq!(
                        receive_json(&mut socket).await["previous_response_id"],
                        "resp_a"
                    );
                    intermediate(&mut socket).await;
                })
                .await;
        }
        client
            .exchange(submit("next"), async {
                assert_eq!(
                    receive_json(&mut socket).await["previous_response_id"],
                    "resp_m"
                );
                if position == AfterBinding {
                    send_json(&mut socket, created("resp_b")).await;
                }
                if position != BeforeMiddle {
                    send_json(&mut socket, done(a)).await;
                }
                send_json(&mut socket, answer_b()).await;
            })
            .await;
        client.assert_answer(usize::from(tool), 0);
    }
}

#[tokio::test]
async fn late_tool_after_intermediate_answer_never_executes_twice() {
    across_intermediate(true).await;
}

#[tokio::test]
async fn late_text_after_intermediate_answer_never_replaces_next_answer() {
    across_intermediate(false).await;
}

fn assert_full_tool_replay(initial: &Value, incremental: &Value, full: &Value) {
    assert!(full.get("previous_response_id").is_none());
    let mut expected = initial["input"].as_array().unwrap().clone();
    expected.extend_from_slice(tool_a()["response"]["output"].as_array().unwrap());
    expected.extend_from_slice(incremental["input"].as_array().unwrap());
    assert_eq!(full["input"].as_array().unwrap(), &expected);
    assert_eq!(
        wire_request_properties(full),
        wire_request_properties(incremental)
    );
    assert_eq!(full["prompt_cache_key"], "test-session");
}

#[tokio::test]
async fn upstream_websocket_lost_after_reasoning_replays_without_rerunning_the_tool() {
    let (mut client, mut socket, listener) = loopback().await;
    client
        .exchange(submit("run once"), async {
            let initial = receive_json(&mut socket).await;
            send_json(&mut socket, tool_a()).await;
            let incremental = tool_result(&mut socket).await;
            send_json(&mut socket, created("interrupted")).await;
            send_json(
                &mut socket,
                json!({
                    "type": "response.reasoning_summary_text.delta", "sequence_number": 1,
                    "output_index": 0, "summary_index": 0, "item_id": "rs_1",
                    "delta": "unfinished reasoning"
                }),
            )
            .await;
            send_json(
                &mut socket,
                json!({"type": "error", "error": {
                    "type": "server_error", "code": "upstream_websocket_lost",
                    "message": "Upstream websocket disconnected. The turn was not replayed \
                                and its outcome may be unknown. Send a new response.create \
                                with full conversation input without previous_response_id."
                }}),
            )
            .await;
            // The relay leaves the client socket open after losing its own upstream.
            let mut fresh = accept(&listener).await;
            let full = receive_json(&mut fresh).await;
            assert_full_tool_replay(&initial, &incremental, &full);
            send_json(&mut fresh, answer_b()).await;
        })
        .await;
    assert_eq!(client.retries, 1);
    client.assert_answer(1, 0);
}

#[tokio::test]
async fn stale_id_replay_keeps_ownership_and_exact_logical_input() {
    #[derive(Clone, Copy, PartialEq)]
    enum Arrival {
        BeforeRejection,
        BeforeReplay,
        BeforeBinding,
        AfterBinding,
    }
    use Arrival::*;
    for position in [BeforeRejection, BeforeReplay, BeforeBinding, AfterBinding] {
        let (mut client, mut socket, _listener) = loopback().await;
        client
            .exchange(submit("run once"), async {
                let initial = receive_json(&mut socket).await;
                send_json(&mut socket, tool_a()).await;
                let incremental = tool_result(&mut socket).await;
                if position == BeforeRejection {
                    send_json(&mut socket, done(tool_a())).await;
                }
                send_json(
                    &mut socket,
                    json!({"type":"error", "error":{"code":"previous_response_not_found"}}),
                )
                .await;
                if position == BeforeReplay {
                    send_json(&mut socket, done(tool_a())).await;
                }
                let full = receive_json(&mut socket).await;
                assert_full_tool_replay(&initial, &incremental, &full);
                if position == AfterBinding {
                    send_json(&mut socket, created("resp_b")).await;
                }
                if matches!(position, BeforeBinding | AfterBinding) {
                    send_json(&mut socket, done(tool_a())).await;
                }
                send_json(&mut socket, answer_b()).await;
            })
            .await;
        client.assert_answer(1, 0);
    }
}

#[tokio::test]
async fn local_summary_tail_is_context_not_an_answer() {
    for (before_request, short, bind) in [
        (false, false, true),
        (true, false, false),
        (false, false, false),
        (true, true, false),
        (false, true, false),
    ] {
        let (mut client, mut socket, _listener) = loopback().await;
        client
            .exchange(submit("original"), async {
                receive_json(&mut socket).await;
                send_json(
                    &mut socket,
                    completed_event("resp_first", "msg_first", "first answer"),
                )
                .await;
            })
            .await;
        let summary = completed_event("resp_a", "msg_a", "summary A");
        client
            .exchange(
                TurnCommand::Compact {
                    mode: SessionMode::Build,
                },
                async {
                    receive_json(&mut socket).await;
                    send_json(&mut socket, summary.clone()).await;
                },
            )
            .await;
        assert!(
            matches!(client.engine.conversation().items().last(), Some(TranscriptItem::Compaction(checkpoint))
            if checkpoint.backend == zevria_model::compaction::CompactionBackend::LocalSummary)
        );
        assert_eq!(continuation_response_id(client.engine.provider()), None);
        let late = if short {
            done_event("resp_a", "completed")
        } else {
            done(summary)
        };
        if before_request {
            send_json(&mut socket, late.clone()).await;
        }
        client
            .exchange(submit("after summary"), async {
                let request = receive_json(&mut socket).await;
                assert!(request.get("previous_response_id").is_none());
                assert!(request["input"].to_string().contains("summary A"));
                assert!(request["input"].to_string().contains("after summary"));
                if bind {
                    send_json(&mut socket, created("resp_b")).await;
                }
                if !before_request {
                    send_json(&mut socket, late).await;
                }
                send_json(&mut socket, answer_b()).await;
            })
            .await;
        client.assert_answer(0, 0);
    }
}

#[tokio::test]
async fn failed_and_incomplete_terminals_only_fail_the_original_turn() {
    for status in ["failed", "incomplete"] {
        for bind in [true, false] {
            let (mut client, mut socket, _listener) = loopback().await;
            let event = json!({"type":format!("response.{status}"), "response":{"id":"resp_a", "status":status}});
            client
                .exchange(submit("first"), async {
                    receive_json(&mut socket).await;
                    send_json(&mut socket, event.clone()).await;
                })
                .await;
            assert_eq!(client.failures.len(), 1);
            client
                .exchange(submit("next"), async {
                    assert!(
                        receive_json(&mut socket)
                            .await
                            .get("previous_response_id")
                            .is_none()
                    );
                    if bind {
                        send_json(&mut socket, created("resp_b")).await;
                    }
                    send_json(&mut socket, done(event)).await;
                    send_json(&mut socket, answer_b()).await;
                })
                .await;
            client.assert_answer(0, 1);
        }
    }
}

#[tokio::test]
async fn done_alone_owns_its_id_across_property_changes_and_idless_deltas() {
    let (mut client, mut socket, _listener) = loopback().await;
    let a = completed_event("resp_a", "msg_a", "answer A");
    let initial = client
        .exchange(submit("first"), async {
            let request = receive_json(&mut socket).await;
            send_json(&mut socket, done(a.clone())).await;
            request
        })
        .await;
    assert_eq!(
        continuation_response_id(client.engine.provider()),
        Some("resp_a")
    );
    let next = TurnCommand::Submit {
        behavior: zevria_foundation::RequestBehavior::Standard,
        text: "next".into(),
        mode: SessionMode::Plan,
        references: vec![],
    };
    client
        .exchange(next, async {
            let full = receive_json(&mut socket).await;
            assert_ne!(full["instructions"], initial["instructions"]);
            assert!(full.get("previous_response_id").is_none());
            // Even malformed prior items must be filtered before typed decoding.
            send_json(
                &mut socket,
                json!({"type":"response.output_item.done", "response_id":"resp_a"}),
            )
            .await;
            send_json(&mut socket, output_text_delta_at("answer B", 1, 0, "msg_b")).await;
            send_json(&mut socket, a).await;
            send_json(&mut socket, done(answer_b())).await;
        })
        .await;
    client.assert_answer(0, 0);
}

#[tokio::test]
async fn history_limits_retire_without_retry_or_eviction_even_if_replacement_fails() {
    // Two 6-byte IDs: count cap, exact byte cap, and an ID that won't fit.
    for (count, bytes) in [(2, 100), (3, 12), (3, 11)] {
        let (mut client, mut socket, listener) = loopback().await;
        let provider = client.engine.provider_mut();
        provider.recovery = fast_recovery_policy(1);
        provider.responses_transport.ws.finished =
            crate::connection::FinishedResponses::new(count, bytes);
        let mut prefix = Vec::new();
        for (text, id) in [("first", "resp_b"), ("middle", "resp_m")] {
            client
                .exchange(submit(text), async {
                    let request = receive_json(&mut socket).await;
                    if !prefix.is_empty() {
                        assert_eq!(request["previous_response_id"], "resp_b");
                    }
                    prefix.extend_from_slice(request["input"].as_array().unwrap());
                    let answer = completed_event(id, text, text);
                    prefix.extend_from_slice(answer["response"]["output"].as_array().unwrap());
                    send_json(&mut socket, answer).await;
                })
                .await;
            assert_eq!(
                client.engine.history().last(),
                Some(&Message::assistant(text))
            );
        }
        let ws = &mut client.engine.provider_mut().responses_transport.ws;
        assert!(ws.session.terminal_status().is_some());
        let (replacement, _) = tokio::join!(ws.reconnect(), async {
            drop(listener.accept().await.unwrap());
        });
        assert!(replacement.is_err());
        assert_eq!(ws.socket_generation, 0);
        assert!(ws.session.terminal_status().is_some());
        assert!(ws.finished.contains("resp_b"));
        assert_eq!(ws.finished.contains("resp_m"), bytes >= 12);
        client
            .exchange(submit("next"), async {
                let mut fresh = accept(&listener).await;
                let full = receive_json(&mut fresh).await;
                assert!(full.get("previous_response_id").is_none());
                let input = full["input"].as_array().unwrap();
                assert!(input.starts_with(&prefix));
                assert_eq!(input.len(), prefix.len() + 1);
                // A different socket and a different complete() can reuse the ID.
                send_json(&mut fresh, answer_b()).await;
            })
            .await;
        client.assert_answer(0, 0);
        let ws = &client.engine.provider().responses_transport.ws;
        assert_eq!(ws.socket_generation, 1);
        assert!(!ws.finished.contains("resp_m"));
    }
}

#[tokio::test]
async fn stale_rejection_after_activity_reconnects_and_excludes_the_abandoned_attempt() {
    for identified in [false, true] {
        let (mut client, mut socket, listener) = loopback().await;
        client
            .exchange(submit("first"), async {
                receive_json(&mut socket).await;
                send_json(&mut socket, completed_event("resp_m", "msg_m", "middle")).await;
            })
            .await;
        client
            .exchange(submit("next"), async {
                let incremental = receive_json(&mut socket).await;
                assert_eq!(incremental["previous_response_id"], "resp_m");
                if identified {
                    send_json(&mut socket, created("resp_a")).await;
                }
                send_json(&mut socket, output_text_delta("partial", 1)).await;
                send_json(
                    &mut socket,
                    json!({"type":"error","error":{"code":"previous_response_not_found"}}),
                )
                .await;
                assert!(!matches!(
                    socket.next().await,
                    Some(Ok(WebSocketMessage::Text(_)))
                ));
                let mut fresh = accept(&listener).await;
                let full = receive_json(&mut fresh).await;
                assert!(full.get("previous_response_id").is_none());
                assert!(full["input"].to_string().contains("middle"));
                assert!(!full["input"].to_string().contains("partial"));
                assert_eq!(
                    wire_request_properties(&full),
                    wire_request_properties(&incremental)
                );
                if identified {
                    send_json(&mut fresh, tool_a()).await;
                }
                send_json(&mut fresh, answer_b()).await;
            })
            .await;
        client.assert_answer(0, 0);
    }
}

#[tokio::test]
async fn cancellation_and_http_fallback_isolate_a_live_pump() {
    for cancel in [true, false] {
        let (mut client, mut socket, _listener) = loopback().await;
        client
            .exchange(submit("first"), async {
                receive_json(&mut socket).await;
                send_json(&mut socket, answer_b()).await;
            })
            .await;
        let provider = client.engine.provider_mut();
        let expected = if cancel {
            // Follow ModelProvider's contract: drop an active completion, then cancel.
            let (started, ready) = oneshot::channel();
            let server = async {
                receive_json(&mut socket).await;
                send_json(&mut socket, created("resp_a")).await;
                started.send(()).unwrap();
            };
            let caller = async {
                let mut state = AttemptState::default();
                let progress = discard_updates();
                tokio::select! {
                    _ = ready => {},
                    _ = run_turn("cancel me", provider, &mut state, &progress) => panic!("unexpected terminal"),
                }
                provider.cancel();
            };
            tokio::join!(server, caller);
            OpenAiWebSocketTerminalCategory::LocalCancellation
        } else {
            provider.switch_to_http("websocket_retries_exhausted");
            OpenAiWebSocketTerminalCategory::HttpFallback
        };
        assert_eq!(
            provider.responses_transport.ws.session.terminal_status(),
            Some(expected)
        );
        assert!(provider.responses_transport.ws.continuation.is_none());
        let closed = tokio::time::timeout(std::time::Duration::from_secs(2), socket.next())
            .await
            .unwrap();
        assert!(matches!(
            closed,
            None | Some(Err(_)) | Some(Ok(WebSocketMessage::Close(_)))
        ));
    }
}

#[tokio::test]
async fn ambiguous_failures_retire_without_turning_terminal_errors_into_retries() {
    for bad in [
        WebSocketMessage::Binary(vec![0xff].into()),
        WebSocketMessage::text(json!({"type":"response.output_item.done"}).to_string()),
        WebSocketMessage::text(output_text_delta_at("invalid", 1, u64::MAX, "msg_a").to_string()),
        WebSocketMessage::text(done_event("resp_a", "in_progress").to_string()),
        WebSocketMessage::text(
            json!({"type":"error","error":{"code":"permission_error"}}).to_string(),
        ),
    ] {
        let (mut client, mut socket, _listener) = loopback().await;
        client
            .exchange(submit("first"), async {
                receive_json(&mut socket).await;
                send_json(&mut socket, created("resp_a")).await;
                socket.send(bad).await.unwrap();
            })
            .await;
        assert_eq!(client.failures.len(), 1);
        assert_eq!(client.retries, 0);
        let ws = &client.engine.provider().responses_transport.ws;
        assert!(ws.session.terminal_status().is_some());
        assert!(!ws.finished.contains("resp_a"));
        assert!(ws.continuation.is_none());
    }
}

#[tokio::test]
async fn malformed_json_after_created_isolates_the_old_tool_and_its_result() {
    for send_tail in [true, false] {
        let (mut client, mut socket, listener) = loopback().await;
        client
            .exchange(submit("first"), async {
                receive_json(&mut socket).await;
                send_json(&mut socket, created("resp_a")).await;
                socket.send(WebSocketMessage::text("{")).await.unwrap();
            })
            .await;
        assert_eq!(client.failures.len(), 1);
        assert_eq!(client.retries, 0);
        let reused = client
            .exchange(submit("next"), async {
                if let Some(Ok(WebSocketMessage::Text(_))) = socket.next().await {
                    // Reproduce the unsafe path without racing teardown against the result.
                    if send_tail {
                        send_json(&mut socket, tool_a()).await;
                        tool_result(&mut socket).await;
                    }
                    send_json(&mut socket, answer_b()).await;
                    return true;
                }
                let mut fresh = accept(&listener).await;
                let full = receive_json(&mut fresh).await;
                assert!(full.get("previous_response_id").is_none());
                assert!(full["input"].to_string().contains("next"));
                send_json(&mut fresh, answer_b()).await;
                false
            })
            .await;
        client.assert_answer(0, 1);
        assert!(!reused);
        assert_eq!(
            client
                .engine
                .provider()
                .responses_transport
                .ws
                .socket_generation,
            1
        );
    }
}
