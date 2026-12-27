use super::*;
use zevria_foundation::ModelProfileRef;
use zevria_foundation::message::{CallId, ToolResult, ToolResultContent, UserContent};
use zevria_model::ModelInputTooLarge;
use zevria_model::OwnedModelRequestItem;
use zevria_model::compaction::replay::replay_safe_prefixes;
use zevria_model::compaction::summary_tail_history;
use zevria_session_api::TurnEvent;

fn size_event_cases() -> Vec<(Value, bool)> {
    let mut cases = Vec::new();
    for (code, expected) in [
        ("context_too_large", true),
        ("context_length_exceeded", true),
        ("invalid_request_error", false),
        ("invalid_api_key", false),
        ("insufficient_quota", false),
        ("max_output_tokens", false),
    ] {
        cases.push((json!({"type":"error", "error":{"code":code, "message":"context too large diagnostic"}}), expected));
    }
    // Neither structured rejections nor generic timeouts are transport failures.
    for (error, expected) in [
        (
            json!({"code":"context_length_exceeded","message":STREAM_CLOSED_MESSAGE}),
            true,
        ),
        (
            json!({"code":"invalid_api_key","message":STREAM_CLOSED_MESSAGE}),
            false,
        ),
        (
            json!({"type":"authentication_error","message":STREAM_CLOSED_MESSAGE}),
            false,
        ),
        (
            json!({"type":"insufficient_quota","message":STREAM_CLOSED_MESSAGE}),
            false,
        ),
        (
            json!({"code":"max_output_tokens","message":STREAM_CLOSED_MESSAGE}),
            false,
        ),
        (
            json!({"type":"insufficient_quota","code":"upstream_websocket_lost"}),
            false,
        ),
        (
            json!({"type":"server_error","code":"request_timeout","message":"request timed out"}),
            false,
        ),
        (
            json!({"code":"request_timeout","message":"stream error: incomplete"}),
            false,
        ),
        (
            json!({"code":STREAM_CLOSED_MESSAGE,"message":"invalid code"}),
            false,
        ),
    ] {
        cases.push((json!({"type":"error", "error": error}), expected));
    }
    // Typed input size takes priority over the upstream disconnect prose rule.
    cases.push((json!({"type":"error", "error":{"code":"context_too_large", "message":"websocket: close 1006 (abnormal closure): unexpected EOF"}}), true));
    for (event_type, status) in [
        ("response.failed", "failed"),
        ("response.incomplete", "incomplete"),
        ("response.done", "failed"),
        ("response.done", "incomplete"),
        ("response.done", "cancelled"),
    ] {
        let mut event = completed_event("resp_size", "msg_size", "");
        event["type"] = json!(event_type);
        event["response"]["status"] = json!(status);
        event["response"]["error"] =
            json!({"code":"context_length_exceeded", "message":"structured terminal detail"});
        cases.push((event.clone(), status != "cancelled"));
        event["response"]["error"] = stream_closed_error()["error"].clone();
        cases.push((event, false));
    }
    // Only failed responses with transient codes retry, not incomplete or
    // cancelled semantic outcomes that happen to carry the same code.
    for (kind, status) in [
        ("response.incomplete", "incomplete"),
        ("response.done", "incomplete"),
        ("response.done", "cancelled"),
    ] {
        let mut event = completed_event("resp_semantic", "msg_semantic", "");
        event["type"] = json!(kind);
        event["response"]["status"] = json!(status);
        event["response"]["error"] = json!({"code":"server_error","message":"terminal outcome"});
        cases.push((event, false));
    }
    for reason in ["context_length_exceeded", "max_output_tokens"] {
        let mut event = completed_event("resp_incomplete", "msg_incomplete", "");
        event["type"] = json!("response.incomplete");
        event["response"]["status"] = json!("incomplete");
        event["response"]["incomplete_details"] = json!({"reason":reason});
        cases.push((event, reason == "context_length_exceeded"));
    }
    cases
}

#[tokio::test]
async fn structured_size_events_are_typed_and_never_reconnect_websocket() {
    for (event, expected) in size_event_cases() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let label = event.to_string();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            receive_json(&mut socket).await;
            send_json(&mut socket, event).await;
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(40), listener.accept())
                    .await
                    .is_err()
            );
        });
        let (socket, _) = connect_async(&url).await.unwrap();
        let mut openai = test_session_with_url(&url, socket, None);
        let mut state = AttemptState::default();
        let parts = RequestParts {
            tools: zevria_model::ToolDeclarations::default(),
            forbid_tool_calls: false,
            prompt: Message::user("summary"),
            history: Vec::new(),
            instructions: String::new(),
            allowed_tool_names: Some(Vec::new()),
        };
        let error = run_turn_request_with_recovery(
            parts.request(),
            &mut openai,
            &mut state,
            &discard_updates(),
            &fast_recovery_policy(2),
        )
        .await
        .unwrap_err()
        .context("outer wrapper");
        assert_eq!(
            error.chain().any(|cause| cause.is::<ModelInputTooLarge>()),
            expected,
            "{label}: {error:#}"
        );
        assert!(!is_websocket_disconnect(&error), "{label}: {error:#}");
        assert!(state.result.is_empty());
        assert!(openai.responses_transport.ws.continuation.is_none());
        server.await.unwrap();
    }
}

#[tokio::test]
async fn structured_http_and_sse_size_errors_preserve_status_details_and_request_id_without_retry()
{
    let mut cases = size_event_cases()
        .into_iter()
        .map(|(event, expected)| {
            (
                "200 OK",
                "text/event-stream",
                sse_data(event.to_string()),
                expected,
            )
        })
        .collect::<Vec<_>>();
    for (status, code, expected) in [
        ("400 Bad Request", "context_length_exceeded", true),
        ("500 Internal Server Error", "context_too_large", true),
        ("400 Bad Request", "invalid_request_error", false),
        ("401 Unauthorized", "invalid_api_key", false),
        ("429 Too Many Requests", "insufficient_quota", false),
        ("400 Bad Request", "max_output_tokens", false),
    ] {
        cases.push((
            status,
            "application/json",
            json!({"error":{"code":code,"message":"context too large diagnostic"}}).to_string(),
            expected,
        ));
    }
    cases.push((
        "413 Payload Too Large",
        "text/plain",
        "body exceeds capacity".into(),
        false,
    ));
    cases.push((
        "400 Bad Request",
        "text/plain",
        "context_length_exceeded is just prose".into(),
        false,
    ));
    for (status, content_type, body, expected) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/responses", listener.local_addr().unwrap());
        let label = body.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            receive_http_json(&mut stream).await;
            send_http_response_with_raw_request_id(
                &mut stream,
                status,
                content_type,
                Some(b"req_size_test"),
                body,
            )
            .await;
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(40), listener.accept())
                    .await
                    .is_err()
            );
        });
        let mut openai = connect_http_test_provider(url).await;
        let mut state = AttemptState::default();
        let parts = RequestParts {
            tools: zevria_model::ToolDeclarations::default(),
            forbid_tool_calls: false,
            prompt: Message::user("summary"),
            history: Vec::new(),
            instructions: String::new(),
            allowed_tool_names: Some(Vec::new()),
        };
        let error = run_turn_request_with_recovery(
            parts.request(),
            &mut openai,
            &mut state,
            &discard_updates(),
            &fast_recovery_policy(2),
        )
        .await
        .unwrap_err()
        .context("outer wrapper");
        assert_eq!(
            error.chain().any(|cause| cause.is::<ModelInputTooLarge>()),
            expected,
            "{label}: {error:#}"
        );
        assert_eq!(
            ModelInputTooLarge::safe_to_replay(&error),
            expected && status.starts_with("400") && content_type == "application/json"
        );
        assert_eq!(
            error.is::<zevria_model::ModelRequestBodyTooLarge>(),
            status.starts_with("413")
        );
        let diagnostic = format!("{error:#}");
        assert!(diagnostic.contains("req_size_test"), "{diagnostic}");
        if status != "200 OK" {
            assert!(diagnostic.contains(&status[..3]), "{diagnostic}");
            assert!(
                error
                    .chain()
                    .any(|cause| cause.is::<crate::protocol::ProviderError>()),
                "original completion error remains in the source chain"
            );
        }
        assert!(state.result.is_empty());
        server.await.unwrap();
    }
}

#[tokio::test]
async fn non_success_terminal_size_bodies_never_prove_pre_execution_rejection() {
    let validation = json!({"error":{"code":"context_length_exceeded","type":"invalid_request_error","message":"input validation failed"}});
    let terminal = json!({
        "id":"resp_already_accepted",
        "status":"incomplete",
        "incomplete_details":{"reason":"context_length_exceeded"},
        "output":[{"type":"web_search_call","status":"completed"}]
    });
    let mut cases = vec![
        ("validation rejection".to_string(), validation.clone(), true),
        (
            "typed validation rejection".to_string(),
            json!({"type":"error","error":{"code":"context_length_exceeded","type":"invalid_request_error"}}),
            true,
        ),
        ("accepted terminal response".to_string(), terminal, false),
        (
            "incomplete reason alone".to_string(),
            json!({"incomplete_details":{"reason":"context_length_exceeded"}}),
            false,
        ),
    ];
    // Any response-envelope evidence vetoes replay even with an otherwise valid
    // validation error. Empty output/zero usage do not prove non-execution.
    for (key, value) in [
        ("id", json!("resp_accepted")),
        ("response_id", json!("resp_accepted")),
        ("object", json!("response")),
        ("status", json!("failed")),
        ("type", json!("response.incomplete")),
        ("output", json!([])),
        ("output", Value::Null),
        ("usage", json!({"input_tokens":0,"output_tokens":0})),
        ("usage", Value::Null),
        (
            "incomplete_details",
            json!({"reason":"context_length_exceeded"}),
        ),
        (
            "response",
            json!({"id":"resp_accepted","output":[{"type":"web_search_call","status":"completed"}]}),
        ),
    ] {
        let mut body = validation.clone();
        body[key] = value;
        cases.push((format!("validation error with {key}"), body, false));
    }
    let mut malformed_type = validation;
    malformed_type["error"]["type"] = Value::Null;
    cases.push((
        "malformed validation type".to_string(),
        malformed_type,
        false,
    ));
    for status in [
        "400 Bad Request",
        "413 Payload Too Large",
        "422 Unprocessable Entity",
    ] {
        for (label, body, safe) in &cases {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/v1/responses", listener.local_addr().unwrap());
            let body = body.to_string();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                receive_http_json(&mut stream).await;
                send_http_response_with_raw_request_id(
                    &mut stream,
                    status,
                    "application/json",
                    Some(b"req_terminal_size"),
                    body,
                )
                .await;
            });
            let mut provider = connect_http_test_provider(url).await;
            let parts = RequestParts {
                tools: Default::default(),
                forbid_tool_calls: false,
                prompt: Message::user("pending completion"),
                history: vec![],
                instructions: String::new(),
                allowed_tool_names: Some(vec![]),
            };
            let error = run_turn_request_with_recovery(
                parts.request(),
                &mut provider,
                &mut AttemptState::default(),
                &discard_updates(),
                &fast_recovery_policy(2),
            )
            .await
            .unwrap_err()
            .context("outer wrapper");
            assert!(
                error.is::<ModelInputTooLarge>(),
                "retain the token-window diagnostic: {status}, {label}: {error:#}"
            );
            assert_eq!(
                ModelInputTooLarge::safe_to_replay(&error),
                *safe,
                "{status}, {label}: {error:#}"
            );
            let diagnostic = format!("{error:#}");
            assert!(diagnostic.contains("req_terminal_size"));
            assert!(diagnostic.contains(&status[..3]));
            server.await.unwrap();
        }
    }
}

#[tokio::test]
async fn non_success_terminal_size_body_does_not_start_core_compaction_or_replay() {
    for status in [
        "400 Bad Request",
        "413 Payload Too Large",
        "422 Unprocessable Entity",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/responses", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            receive_http_json(&mut stream).await;
            send_http_response(
                &mut stream,
                status,
                "application/json",
                json!({
                    "id":"resp_already_accepted","status":"incomplete",
                    "incomplete_details":{"reason":"context_length_exceeded"},
                    "output":[{"type":"web_search_call","status":"completed"}],
                    "usage":{"input_tokens":100,"output_tokens":1}
                })
                .to_string(),
            )
            .await;
            // Bound a buggy replay too, so the regression fails rather than
            // hanging while the engine tries synthetic compaction.
            match tokio::time::timeout(std::time::Duration::from_millis(250), listener.accept())
                .await
            {
                Err(_) => 1,
                Ok(Ok((mut stream, _))) => {
                    receive_http_json(&mut stream).await;
                    send_http_response(&mut stream,"400 Bad Request","application/json",json!({"error":{"code":"invalid_request_error","message":"unexpected replay"}}).to_string()).await;
                    2
                }
                Ok(Err(error)) => panic!("listener failed: {error}"),
            }
        });
        let directory = tempfile::tempdir().unwrap();
        let provider = connect_http_test_provider(url).await;
        let mut engine = SessionEngine::new(
            provider,
            RegistryBuilder::new().build(),
            test_policies(),
            TranscriptWriter::create(directory.path()).unwrap(),
            Arc::new(SkillCatalog::default()),
        )
        .unwrap();
        let (events, mut receiver) = session_event_channel(128);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            engine.handle_command(
                SessionCommand::Turn(zevria_session_api::TurnCommand::Submit {
                    behavior: zevria_foundation::RequestBehavior::Standard,
                    text: "ordinary pending round".into(),
                    mode: SessionMode::Build,
                    references: Vec::new(),
                }),
                &events,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        let updates = std::iter::from_fn(|| receiver.try_recv().ok()).collect::<Vec<_>>();
        assert!(
            !updates.iter().any(|update| matches!(
                update,
                SessionUpdate::Lifecycle(SessionEvent::Turn(TurnEvent::CompactionStarted { .. }))
            )),
            "{status}: accepted upstream work must not trigger compaction/replay"
        );
        assert!(updates.iter().any(|update| matches!(update,SessionUpdate::Lifecycle(SessionEvent::Turn(TurnEvent::Failed {error,..})) if error.contains("not confirmed pre-execution"))),"{status}");
        assert!(!engine.conversation().items().iter().any(|item| matches!(item,zevria_transcript::transcript::TranscriptItem::IncompleteResponse(record) if record.input_rejection.is_some())),"terminal evidence must not become a pre-execution rejection record");
        assert_eq!(
            server.await.unwrap(),
            1,
            "{status}: no second provider invocation"
        );
    }
}

#[tokio::test]
async fn compatibility_compaction_falls_back_with_the_ordinary_wire_prefix_intact() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/responses", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (response, message, text) in [
            ("ordinary", "answer", "Ordinary answer"),
            ("compaction", "summary", "Summary of the ordinary request"),
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = receive_http_json(&mut stream).await;
            assert_eq!(
                request.body["stream"], true,
                "expected completion, not /compact"
            );
            send_http_response(
                &mut stream,
                "200 OK",
                "text/event-stream",
                sse_data(completed_event(response, message, text).to_string()),
            )
            .await;
            requests.push(request.body);
        }
        requests
    });
    let mut provider = connect_http_test_provider(url.clone()).await;
    provider.compatibility.developer_messages = false;
    provider.compaction_url = Some(format!("{url}/compact").parse().unwrap());
    provider.input_token_count_url = None;
    let directory = tempfile::tempdir().unwrap();
    let mut policies = test_policies();
    policies.policy_mut(SessionMode::Build).file_mutation_scope =
        zevria_foundation::FileMutationScope::ProcessFilesystem;
    let mut engine = SessionEngine::new(
        provider,
        RegistryBuilder::new().build(),
        policies,
        TranscriptWriter::create(directory.path()).unwrap(),
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    let (events, _receiver) = session_event_channel(128);
    for command in [
        zevria_session_api::TurnCommand::Submit {
            behavior: zevria_foundation::RequestBehavior::Standard,
            text: "An ordinary task".into(),
            mode: SessionMode::Build,
            references: vec![],
        },
        zevria_session_api::TurnCommand::Compact {
            mode: SessionMode::Build,
        },
    ] {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            engine.handle_command(SessionCommand::Turn(command), &events),
        )
        .await
        .unwrap()
        .unwrap();
    }
    assert!(
        matches!(engine.conversation().items().last(), Some(zevria_transcript::TranscriptItem::Compaction(checkpoint))
        if checkpoint.backend == zevria_model::compaction::CompactionBackend::LocalSummary)
    );
    let requests = server.await.unwrap();
    let ordinary = requests[0]["input"].as_array().unwrap();
    let summary = requests[1]["input"].as_array().unwrap();
    assert!(ordinary.iter().any(|item| {
        item["role"] == "user"
            && item["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("Request directive:\nStandard request."))
    }));
    assert_eq!(&summary[..ordinary.len()], ordinary);
    assert_eq!(summary[ordinary.len()]["role"], "assistant");
    assert_eq!(requests[0]["instructions"], requests[1]["instructions"]);
    assert_eq!(requests[0]["tools"], requests[1]["tools"]);
}

#[tokio::test]
async fn count_endpoint_size_failures_are_not_completion_retry_signals() {
    for status in ["413 Payload Too Large", "400 Bad Request"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/input_tokens", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            receive_http_json(&mut stream).await;
            send_http_response(
                &mut stream,
                status,
                "application/json",
                json!({"error":{"code":"context_too_large", "message":"count-only failure"}})
                    .to_string(),
            )
            .await;
        });
        let mut openai = test_session_with_pump(
            "ws://127.0.0.1:9/v1/responses",
            OpenAiWebSocketSession::disconnected(OpenAiWebSocketTerminalCategory::HttpFallback),
            None,
        );
        openai.input_token_count_url = Some(reqwest::Url::parse(&url).unwrap());
        let parts = RequestParts {
            tools: zevria_model::ToolDeclarations::default(),
            forbid_tool_calls: false,
            prompt: Message::user("count"),
            history: Vec::new(),
            instructions: String::new(),
            allowed_tool_names: Some(Vec::new()),
        };
        let error = openai
            .count_input_tokens(parts.request())
            .await
            .unwrap_err();
        assert!(!error.chain().any(|cause| cause.is::<ModelInputTooLarge>()));
        assert!(format!("{error:#}").contains("context_too_large"));
        server.await.unwrap();
    }
}

fn profile() -> ModelProfileRef {
    ModelProfileRef::new("openai", "summary-test")
}
fn canonical_call(id: &str, provider: &str) -> AssistantContent {
    AssistantContent::ToolCall(zevria_content::message::tool_call_from_wire(
        id.to_string(),
        provider.to_string(),
        ToolFunction::new(
            zevria_foundation::message::ToolName::new("command".to_string())
                .expect("nonempty tool name"),
            json!({"command":"rtk pwd"}),
        ),
    ))
}
fn canonical_result(id: &str, provider: &str) -> UserContent {
    let AssistantContent::ToolCall(call) = canonical_call(id, provider) else {
        unreachable!()
    };
    UserContent::ToolResult(
        ToolResult {
            call: call.id,
            is_error: false,
            name: call.function.name,
            content: vec![ToolResultContent::text("result 雪🚀".repeat(1000))],
        }
        .into(),
    )
}
fn native_call(id: &str, handle: &str) -> Value {
    json!({"type":"function_call", "id":id, "call_id":handle, "name":"command", "arguments":"{}", "status":"completed", "opaque_extra":{"signature":"unaltered"}})
}
fn mixed_source() -> Vec<OwnedModelRequestItem> {
    vec![
        OwnedModelRequestItem::message(Message::user("oldest indivisible")),
        OwnedModelRequestItem::message(Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![canonical_call("a", "shared-a"), canonical_call("b", "shared-b")]))),
        OwnedModelRequestItem::message(Message::User { content: vec![canonical_result("a", "shared-a"), canonical_result("b", "shared-b")] }),
        OwnedModelRequestItem::replay_backed(ProviderReplay::openai_responses(profile(), vec![native_call("native-c", "c"), native_call("native-d", "d")])).unwrap(),
        OwnedModelRequestItem::replay_only(ProviderReplay::openai_responses(profile(), vec![json!({"type":"function_call_output", "call_id":"c", "output":"unchanged native result", "extra":[1,2,3]}), json!({"type":"function_call_output", "call_id":"d", "output":{"text":"batched result"}})])).unwrap(),
        OwnedModelRequestItem::replay_only(ProviderReplay::openai_responses(profile(), vec![json!({"type":"web_search_call", "id":"self-contained-search", "status":"completed", "action":{"type":"search", "query":"rust"}}), json!({"type":"reasoning", "id":"opaque-reasoning", "summary":[], "encrypted_content":"private cipher"})])).unwrap(),
        OwnedModelRequestItem::message(Message::user("長い Unicode tail 🚀 e\u{301}".repeat(2000))),
        OwnedModelRequestItem::message(zevria_content::UserPrompt::new(vec![zevria_content::PromptBlock::Text("multimodal tail".into()), zevria_content::PromptBlock::Image(zevria_content::PromptImage::from_rgba(1, 1, &[1, 2, 3, 255]).unwrap())]).unwrap().to_message()),
    ]
}

#[test]
fn replay_safe_boundaries_have_real_projection_parity_and_verbatim_mixed_tails() {
    let source = mixed_source();
    let original = source.clone();
    let borrowed = source
        .iter()
        .map(OwnedModelRequestItem::as_borrowed)
        .collect::<Vec<_>>();
    let safe = replay_safe_prefixes(&borrowed).unwrap();
    assert_eq!(
        safe,
        [true, true, false, true, false, true, true, true, true]
    );
    assert!(zevria_responses::replay::project(&borrowed, &profile()).is_ok());
    for k in 1..=source.len() {
        let replacement = summary_tail_history(&source, k, "summary").unwrap();
        assert_eq!(&replacement[1..], &original[k..]);
        let replacement = replacement
            .iter()
            .map(OwnedModelRequestItem::as_borrowed)
            .collect::<Vec<_>>();
        if safe[k] {
            assert!(zevria_responses::replay::preflight(&borrowed[..k], &profile()).is_ok());
            assert!(zevria_responses::replay::preflight(&replacement, &profile()).is_ok());
        } else {
            assert!(
                zevria_responses::replay::project(&replacement, &profile()).is_err(),
                "unsafe cut {k} must orphan a result"
            );
        }
    }
    assert_eq!(source, original);
}

#[test]
fn reused_handles_and_malformed_correlations_match_real_projection() {
    let mut source = vec![
        OwnedModelRequestItem::message(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![canonical_call(
                "old", "reused",
            )]),
        )),
        OwnedModelRequestItem::message(Message::User {
            content: vec![canonical_result("old", "reused")],
        }),
        OwnedModelRequestItem::message(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![canonical_call(
                "new", "reused",
            )]),
        )),
        OwnedModelRequestItem::message(Message::User {
            content: vec![canonical_result("new", "reused")],
        }),
    ];
    let analyze = |source: &[OwnedModelRequestItem]| {
        let borrowed = source
            .iter()
            .map(OwnedModelRequestItem::as_borrowed)
            .collect::<Vec<_>>();
        (
            replay_safe_prefixes(&borrowed),
            zevria_responses::replay::project(&borrowed, &profile()),
        )
    };
    assert_eq!(
        analyze(&source).0.unwrap(),
        [true, false, true, false, true]
    );
    assert!(analyze(&source).1.is_ok());
    source[3] = OwnedModelRequestItem::replay_only(ProviderReplay::openai_responses(
        profile(), vec![json!({"type":"function_call_output", "id":"old", "call_id":"reused", "output":"ambiguous result"})],
    )).unwrap();
    let (boundary, projection) = analyze(&source);
    assert!(
        boundary.is_err() && projection.is_err(),
        "old item/new call handle is ambiguous"
    );
    source.remove(1);
    let (boundary, projection) = analyze(&source);
    assert!(
        boundary.is_err() && projection.is_err(),
        "outstanding reused handle is ambiguous"
    );
    let orphan = vec![OwnedModelRequestItem::message(Message::User {
        content: vec![UserContent::ToolResult(
            ToolResult {
                call: CallId::from_wire("missing"),
                is_error: false,
                name: zevria_foundation::message::ToolName::new("command")
                    .expect("nonempty tool name"),
                content: vec![ToolResultContent::text("orphan")],
            }
            .into(),
        )],
    })];
    let (boundary, projection) = analyze(&orphan);
    assert!(boundary.is_err() && projection.is_err());
}

#[test]
fn summary_checkpoint_with_opaque_tail_roundtrips_and_stays_profile_bound() {
    let source = mixed_source();
    let replacement = summary_tail_history(&source, 1, "durable summary").unwrap();
    let checkpoint = zevria_model::CompactionCheckpoint::new(
        zevria_model::CompactionTrigger::Manual,
        zevria_model::CompactionBackend::LocalSummary,
        replacement.clone(),
        vec![],
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let mut writer = TranscriptWriter::create(directory.path()).unwrap();
    writer
        .append(&TranscriptItem::Message(Message::user("original user")))
        .unwrap();
    writer
        .append(&TranscriptItem::Compaction(Box::new(checkpoint.clone())))
        .unwrap();
    writer
        .append(&TranscriptItem::Message(Message::user(
            "appended after checkpoint",
        )))
        .unwrap();
    let loaded = transcript::load(writer.path()).unwrap();
    assert_eq!(loaded[1], TranscriptItem::Compaction(Box::new(checkpoint)));
    let projection = transcript::model_input(&loaded);
    let owned = projection
        .iter()
        .map(|item| item.to_owned_item().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(&owned[..replacement.len()], &replacement);
    assert_eq!(
        owned.last().unwrap(),
        &OwnedModelRequestItem::message(Message::user("appended after checkpoint"))
    );
    assert!(matches!(
        zevria_responses::replay::preflight(&projection, &profile()).unwrap(),
        zevria_model::models::ReplayPreflight::Compatible(_)
    ));
    assert!(
        matches!(zevria_responses::replay::preflight(&projection, &ModelProfileRef::new("openai", "foreign")).unwrap(), zevria_model::models::ReplayPreflight::ConversionRequired { sources } if sources == vec![profile()])
    );
}
