use super::*;
use zevria_model::models::ModelSelection;
use zevria_session_api::{ManagementEvent, TurnEvent};

#[tokio::test]
async fn invalid_eager_tool_json_retries_and_exhaustion_keeps_the_actionable_flag() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            requests.push(receive_http_json(&mut stream).await.body);
            let events = [
                json!({"type":"message_start", "message":{}}),
                json!({"type":"content_block_start", "index":0, "content_block":{"type":"tool_use", "id":"toolu_invalid", "name":"count_once", "input":{}}}),
                json!({"type":"content_block_delta", "index":0, "delta":{"type":"input_json_delta", "partial_json":"{"}}),
                json!({"type":"content_block_stop", "index":0}),
            ];
            let body = events
                .into_iter()
                .map(|value| sse_data(value.to_string()))
                .collect::<String>();
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nRequest-Id: req_invalid\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        }
        assert_eq!(requests[0], requests[1]);
    });
    let mut provider = runtime(&profile(url));
    provider.recovery.max_attempts = 2;
    let error = provider
        .complete(request(&Message::user("invalid input")), discard_updates())
        .await
        .unwrap_err();
    let display = error.to_string();
    assert!(
        display.contains("compatibility.eager_tool_input_streaming"),
        "{display}"
    );
    assert!(display.contains("req_invalid"));
    assert!(display.contains("2 attempts"));
    server.await.unwrap();
}

#[tokio::test]
async fn streaming_preview_is_published_before_message_stop() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
    let (preview_seen, preview_ack) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        receive_http_json(&mut stream).await;
        let body = answer();
        let boundary = body.find("data: {\"type\":\"message_delta\"").unwrap();
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
        stream
            .write_all(&body.as_bytes()[..boundary])
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), preview_ack)
            .await
            .unwrap()
            .unwrap();
        stream
            .write_all(&body.as_bytes()[boundary..])
            .await
            .unwrap();
    });
    let mut provider = runtime(&profile(url));
    let user = Message::user("stream");
    let (events, mut receiver) = session_event_channel(64);
    let observed = async move {
        let mut preview_seen = Some(preview_seen);
        while let Some(update) = receiver.recv().await {
            match update {
                SessionUpdate::Streams(batch)
                    if batch.root.as_ref().is_some_and(|root| {
                        root.message
                            .as_ref()
                            .is_some_and(|message| format!("{message:?}").contains("hello"))
                    }) =>
                {
                    if let Some(ack) = preview_seen.take() {
                        ack.send(()).unwrap();
                    }
                }
                _ => {}
            }
        }
        preview_seen.is_none()
    };
    let (result, observed) = tokio::join!(
        provider.complete(request(&user), ProgressReporter::new(events)),
        observed
    );
    result.unwrap();
    assert!(observed);
    server.await.unwrap();
}

#[tokio::test]
async fn mixed_router_switches_both_ways_and_correlates_foreign_tool_calls() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let a = profile(format!("http://{address}/v1/messages"));
    let b = resolved_profile(
        "responses",
        "gpt-test",
        format!("http://{address}/v1/responses"),
        "test-key",
        false,
        ReasoningSummaryLevel::Detailed,
        ResponsesCompatibilityConfig::default(),
        BTreeMap::new(),
        RemoteCompactionConfig::default(),
        100000,
    );
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for index in 0..3 {
            let (mut stream, _) = listener.accept().await.unwrap();
            requests.push(receive_http_json(&mut stream).await);
            let body = match index {
                0 => response(
                    vec![
                        json!({"type":"thinking","thinking":"native", "signature":"signed"}),
                        json!({"type":"tool_use","id":"toolu_native","name":"count_once","input":{}}),
                    ],
                    "tool_use",
                ),
                1 => sse_data(
                    completed_output_event(
                        "resp_2",
                        vec![function_call(
                            "fc_native",
                            "call_native",
                            "count_once",
                            json!({}),
                        )],
                    )
                    .to_string(),
                ),
                _ => answer(),
            };
            send_http_response(&mut stream, "200 OK", "text/event-stream", body).await;
        }
        requests
    });
    let tools = RegistryBuilder::new()
        .tool(CountTool {
            executions: Arc::new(AtomicUsize::new(0)),
        })
        .build();
    let declared = declarations(&tools, None);
    let mut router = ProviderRouter::from_routes(
        [
            (
                ModelRole::Build,
                a.clone(),
                zevria_foundation::ReasoningLevel::High,
                None,
            ),
            (
                ModelRole::Plan,
                b.clone(),
                zevria_foundation::ReasoningLevel::High,
                None,
            ),
        ],
        "stable",
        "root",
    )
    .unwrap();
    assert_eq!(
        router.model_selection(ModelRole::Plan).unwrap().profile,
        b.profile
    );
    assert!(router.requires_portable_compaction());
    let user = Message::user("go");
    let mut first_request = request(&user);
    first_request.tools = &declared;
    let first = router
        .complete(first_request, discard_updates())
        .await
        .unwrap();
    let first_record = first.into_record();
    let Message::Assistant(assistant) = first_record.message() else {
        panic!()
    };
    let AssistantContent::ToolCall(call) = &assistant.content[1] else {
        panic!()
    };
    let result1 =
        Message::from(
            call.result(vec![zevria_foundation::message::ToolResultContent::text(
                "one",
            )]),
        );
    let b_selection =
        ModelSelection::new(b.profile.clone(), zevria_foundation::ReasoningLevel::High);
    router
        .prepare_model_update(ModelRole::Build, &b_selection)
        .unwrap();
    router.install_model_update(ModelRole::Build, &b_selection);
    let mut input = vec![
        ModelRequestItem::message(&user),
        first_record.model_request_item(),
        ModelRequestItem::message(&result1),
    ];
    let second = router
        .complete(
            ModelRequest {
                input_identity: None,
                tools: &declared,
                forbid_tool_calls: false,
                instructions: "stable",
                input: input.clone(),
                model_role: ModelRole::Build,
                allowed_tool_names: None,
            },
            discard_updates(),
        )
        .await
        .unwrap();
    let second_record = second.into_record();
    let Message::Assistant(assistant) = second_record.message() else {
        panic!()
    };
    let AssistantContent::ToolCall(call) = &assistant.content[0] else {
        panic!()
    };
    let result2 =
        Message::from(
            call.result(vec![zevria_foundation::message::ToolResultContent::text(
                "two",
            )]),
        );
    let a_selection =
        ModelSelection::new(a.profile.clone(), zevria_foundation::ReasoningLevel::High);
    router
        .prepare_model_update(ModelRole::Build, &a_selection)
        .unwrap();
    router.install_model_update(ModelRole::Build, &a_selection);
    input.extend([
        second_record.model_request_item(),
        ModelRequestItem::message(&result2),
    ]);
    router
        .complete(
            ModelRequest {
                input_identity: None,
                tools: &declared,
                forbid_tool_calls: false,
                instructions: "stable",
                input,
                model_role: ModelRole::Build,
                allowed_tool_names: None,
            },
            discard_updates(),
        )
        .await
        .unwrap();
    let captured = server.await.unwrap();
    let responses = &captured[1].body["input"];
    assert_ne!(responses[1]["call_id"], "toolu_native");
    assert_eq!(responses[1]["call_id"], responses[2]["call_id"]);
    assert!(!responses.to_string().contains("signed"));
    let messages = &captured[2].body["messages"];
    assert_eq!(messages[1]["content"][0]["signature"], "signed");
    assert_ne!(messages[3]["content"][0]["id"], "call_native");
    assert_eq!(
        messages[3]["content"][0]["id"],
        messages[4]["content"][0]["tool_use_id"]
    );
    assert_eq!(router.initialized_profile_count(), 2);
}

#[tokio::test]
async fn anthropic_root_dispatches_the_same_local_search_to_responses_sse() {
    use crate::tests::web_search_tests::{executor, send_search_response, target};
    let anthropic = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let search = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut profile = profile(format!(
        "http://{}/v1/messages",
        anthropic.local_addr().unwrap()
    ));
    if let ProfileProtocol::Anthropic { endpoint, .. } = &mut profile.protocol {
        Arc::make_mut(endpoint).input_token_count.enabled = false;
    }
    let executor = Arc::new(executor(target(format!(
        "http://{}/responses",
        search.local_addr().unwrap()
    ))));
    let backend = tokio::spawn(async move {
        let (mut socket, _) = search.accept().await.unwrap();
        let request = receive_http_json(&mut socket).await;
        assert_eq!(request.body["tools"][0]["type"], "web_search");
        assert_eq!(request.body["max_tool_calls"], 3);
        send_search_response(&mut socket).await;
    });
    let root = tokio::spawn(async move {
        let (mut socket, _) = anthropic.accept().await.unwrap();
        let first = receive_http_json(&mut socket).await.body;
        assert_eq!(first["tools"][0]["name"], "web_search");
        assert!(first["tools"][0]["input_schema"].is_object());
        send_http_response(&mut socket, "200 OK", "text/event-stream", response(
            vec![json!({"type":"tool_use","id":"toolu_search","name":"web_search","input":{"query":"Version?"}})], "tool_use")).await;
        let (mut socket, _) = anthropic.accept().await.unwrap();
        let second = receive_http_json(&mut socket).await.body;
        assert_eq!(first["tools"], second["tools"]);
        assert_eq!(first["system"], second["system"]);
        let result = &second["messages"].as_array().unwrap().last().unwrap()["content"][0];
        assert_eq!(result["type"], "tool_result");
        assert_eq!(result["tool_use_id"], "toolu_search");
        assert!(
            result["content"]
                .to_string()
                .contains("docs.example.com/version")
        );
        assert!(!result.to_string().contains("6200"));
        send_http_response(&mut socket, "200 OK", "text/event-stream", answer()).await;
    });
    let tools = RegistryBuilder::new()
        .tool(zevria_tools::WebSearchTool::new(executor))
        .build();
    let directory = tempfile::tempdir().unwrap();
    let writer = TranscriptWriter::create(directory.path()).unwrap();
    let mut engine = SessionEngine::new(
        runtime(&profile),
        tools,
        test_policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_compaction_policy(
        zevria_model::CompactionPolicy::new(
            Default::default(),
            std::array::from_fn(|_| profile.context_policy()),
        )
        .unwrap(),
    );
    let (events, _receiver) = session_event_channel(256);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        engine
            .handle_command(
                SessionCommand::Turn(zevria_session_api::TurnCommand::Submit {
                    behavior: zevria_foundation::RequestBehavior::Standard,
                    text: "Research the current version".into(),
                    mode: SessionMode::Build,
                    references: Vec::new(),
                }),
                &events,
            )
            .await
            .unwrap();
        backend.await.unwrap();
        root.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn engine_tool_loop_effort_selection_preserves_signed_thinking_and_reopened_request() {
    struct SessionOnlySettings;
    impl zevria_model::models::ModelSettingsService for SessionOnlySettings {
        fn validate(&self, revision: &str) -> anyhow::Result<()> {
            anyhow::ensure!(revision.is_empty(), "stale revision");
            Ok(())
        }
        fn save(&self, _: &str, _: ModelRole, _: &ModelSelection) -> anyhow::Result<String> {
            panic!("session-only effort must not save config")
        }
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut profile = profile(format!("http://{address}/v1/messages"));
    if let ProfileProtocol::Anthropic { endpoint, .. } = &mut profile.protocol {
        std::sync::Arc::make_mut(endpoint).input_token_count.enabled = false;
    }
    let (sent, received) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut captured = Vec::new();
        for index in 0..3 {
            let (mut stream, _) = listener.accept().await.unwrap();
            captured.push(receive_http_json(&mut stream).await);
            let body = if index == 0 {
                response(
                    vec![
                        json!({"type":"thinking","thinking":"", "signature":"  exact signature\n"}),
                        json!({"type":"tool_use","id":"toolu_once","name":"count_once","input":{}}),
                    ],
                    "tool_use",
                )
            } else {
                answer()
            };
            send_http_response(&mut stream, "200 OK", "text/event-stream", body).await;
            if index == 1 {
                sent.send(
                    captured[1].body["system"][0]["text"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                )
                .ok();
                break;
            }
        }
        // Return the listener so the resumed request can be observed without a
        // detached task or any timing assumptions about transcript persistence.
        (listener, captured)
    });
    let executions = Arc::new(AtomicUsize::new(0));
    let tools = RegistryBuilder::new()
        .tool(CountTool {
            executions: executions.clone(),
        })
        .build();
    let router = ProviderRouter::from_routes(
        [(
            ModelRole::Build,
            profile.clone(),
            zevria_foundation::ReasoningLevel::High,
            None,
        )],
        "stable",
        "root",
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    // Initial selections are staged until the first conversational commit.
    let writer = TranscriptWriter::allocate(directory.path()).unwrap();
    let path = writer.path().to_path_buf();
    let mut engine = SessionEngine::new(
        router,
        tools.clone(),
        test_policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_transcript_items(vec![TranscriptItem::SessionModels(Box::new(
        zevria_model::models::SessionModels::new(
            ModelSelection::new(
                profile.profile.clone(),
                zevria_foundation::ReasoningLevel::High,
            ),
            ModelSelection::new(
                profile.profile.clone(),
                zevria_foundation::ReasoningLevel::High,
            ),
        )
        .unwrap(),
    ))])
    .unwrap()
    .with_compaction_policy(
        zevria_model::CompactionPolicy::new(
            Default::default(),
            std::array::from_fn(|_| profile.context_policy()),
        )
        .unwrap(),
    );
    engine = engine.with_model_management(Arc::new(SessionOnlySettings), String::new());
    let (events, mut receiver) = session_event_channel(256);
    engine
        .handle_command(
            SessionCommand::Turn(zevria_session_api::TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                text: "count once".into(),
                mode: SessionMode::Build,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    let mut saw_tool = false;
    let mut updates = Vec::new();
    while let Ok(update) = receiver.try_recv() {
        if matches!(
            update,
            SessionUpdate::Lifecycle(SessionEvent::Turn(TurnEvent::ToolResults { .. }))
        ) {
            saw_tool = true;
        }
        updates.push(format!("{update:?}"));
    }
    assert!(saw_tool, "{updates:#?}");
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    let records = engine.conversation().items().range(1..).to_vec();
    let identity = engine.conversation().input_identity().cloned();
    engine
        .handle_command(
            SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
                request_id: "anthropic-effort".into(),
                request: zevria_model::models::ModelManagementRequest::Select {
                    mode: SessionMode::Build,
                    scope: zevria_model::models::ModelSelectionScope::SessionOnly,
                    target: ModelSelection::new(
                        profile.profile.clone(),
                        zevria_foundation::ReasoningLevel::Medium,
                    ),
                    revision: String::new(),
                },
            }),
            &events,
        )
        .await
        .unwrap();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionUpdate::Lifecycle(SessionEvent::Manage(ManagementEvent::ModelsResult {
            result,
            ..
        }))
     if matches!(result.as_ref(), zevria_model::models::ModelManagementResult::Changed { snapshot: None, .. })));
    assert!(receiver.try_recv().is_err());
    assert_eq!(
        engine.conversation().items().range(1..1 + records.len()),
        records
    );
    assert_eq!(engine.conversation().input_identity(), identity.as_ref());
    assert_eq!(engine.provider().initialized_profile_count(), 1);
    drop(engine);
    let instructions = received.await.unwrap();
    let (listener, mut captured) = server.await.unwrap();
    assert_eq!(
        captured[1].body["messages"][1]["content"][0],
        json!({"type":"thinking","thinking":"","signature":"  exact signature\n"})
    );
    let loaded = transcript::load(&path).unwrap();
    let final_index = loaded
        .iter()
        .rposition(|item| item.provider_replay().is_some())
        .unwrap();
    let input = transcript::model_input(&loaded[..final_index]);
    assert_eq!(
        loaded
            .iter()
            .filter_map(TranscriptItem::provider_replay)
            .count(),
        2
    );
    assert_eq!(&loaded[1..1 + records.len()], records);
    assert_eq!(
        zevria_transcript::transcript::load_report(&path)
            .unwrap()
            .session_models()
            .unwrap()
            .unwrap()
            .reasoning_for_mode(SessionMode::Build),
        zevria_foundation::ReasoningLevel::Medium
    );
    let mut expected = captured[1].body.clone();
    expected["output_config"]["effort"] = json!("medium");
    let resume_server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            requests.push(receive_http_json(&mut stream).await);
            send_http_response(&mut stream, "200 OK", "text/event-stream", answer()).await;
        }
        requests
    });
    let mut resumed = ProviderRouter::from_routes(
        [(
            ModelRole::Build,
            profile,
            zevria_foundation::ReasoningLevel::Medium,
            None,
        )],
        "stable",
        "root",
    )
    .unwrap();
    for instructions in [&*instructions, "changed prefix"] {
        resumed
            .complete(
                ModelRequest {
                    input_identity: None,
                    tools: zevria_transcript::tool_window(&loaded[..final_index])
                        .initial
                        .unwrap(),
                    forbid_tool_calls: false,
                    instructions,
                    input: input.clone(),
                    model_role: ModelRole::Build,
                    allowed_tool_names: None,
                },
                discard_updates(),
            )
            .await
            .unwrap();
    }
    captured.extend(resume_server.await.unwrap());
    assert!(!captured[3].raw.contains("exact signature"));
    assert_eq!(captured[2].body, expected);
    crate::tests::assert_wire_bytes(
        captured.iter().map(|r| &r.raw),
        include_str!("resume.http.jsonl"),
    );
}

#[tokio::test]
async fn idle_timeout_retries_without_partial_output_and_retry_after_is_bounded() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await.unwrap();
        let original = receive_http_json(&mut first).await;
        first
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let partial=[json!({"type":"message_start","message":{}}),json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"failed partial"}})].into_iter().map(|v|sse_data(v.to_string())).collect::<String>();
        first.write_all(partial.as_bytes()).await.unwrap();
        let (mut second, _) = listener.accept().await.unwrap();
        let retried = receive_http_json(&mut second).await;
        assert_eq!(original.body, retried.body);
        send_http_response(&mut second, "200 OK", "text/event-stream", answer()).await;
    });
    let mut provider = runtime(&profile(url));
    provider.recovery.stall_warning = std::time::Duration::from_millis(5);
    provider.recovery.response_idle_timeout = std::time::Duration::from_millis(20);
    let response = provider
        .complete(request(&Message::user("retry idle")), discard_updates())
        .await
        .unwrap();
    assert!(!format!("{:?}", response.message()).contains("failed partial"));
    server.await.unwrap();
    for delay in [0, 2] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            receive_http_json(&mut stream).await;
            let body = r#"{"error":{"type":"rate_limit_error","message":"slow down"}}"#;
            let headers = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nRetry-After: {delay}\r\nRequest-Id: req_rate\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(headers.as_bytes()).await.unwrap();
            if delay == 0 {
                let (mut stream, _) = listener.accept().await.unwrap();
                receive_http_json(&mut stream).await;
                send_http_response(&mut stream, "200 OK", "text/event-stream", answer()).await;
            }
        });
        let mut provider = runtime(&profile(url));
        provider.recovery.recovery_window = std::time::Duration::from_millis(100);
        let result = provider
            .complete(request(&Message::user("rate")), discard_updates())
            .await;
        assert_eq!(result.is_ok(), delay == 0);
        if delay > 0 {
            let error = format!("{:#}", result.unwrap_err());
            assert!(
                error.contains("server requested a retry delay of 2s"),
                "{error}"
            );
            assert!(error.contains("recovery_window_seconds"), "{error}");
            assert!(error.contains("req_rate"));
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn side_chat_wire_preserves_signed_anthropic_prefix() {
    use zevria_foundation::{RequestBehavior, SessionMode, SideChatId, SideChatOrigin};
    use zevria_session_api::TurnCommand;
    use zevria_transcript::SideChatFork;
    let root_dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut profile = profile(format!(
        "http://{}/v1/messages",
        listener.local_addr().unwrap()
    ));
    if let ProfileProtocol::Anthropic { endpoint, .. } = &mut profile.protocol {
        Arc::make_mut(endpoint).input_token_count.enabled = false;
    }
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for index in 0..5 {
            let (mut stream, _) = listener.accept().await.unwrap();
            bodies.push(receive_http_json(&mut stream).await.body);
            let reply = if index == 0 {
                response(
                    vec![
                        json!({"type":"thinking","thinking":"private reasoning", "signature":"original signature"}),
                        json!({"type":"text","text":"Parent answer"}),
                    ],
                    "end_turn",
                )
            } else {
                answer()
            };
            send_http_response(&mut stream, "200 OK", "text/event-stream", reply).await;
        }
        bodies
    });
    let effort = zevria_foundation::ReasoningLevel::High;
    let root = TranscriptWriter::allocate(&transcript::sessions_dir(root_dir.path())).unwrap();
    let root_id = root.session_id().to_owned();
    let router = |id: &str| {
        ProviderRouter::from_routes(
            [(ModelRole::Build, profile.clone(), effort, None)],
            "stable application",
            id,
        )
        .unwrap()
    };
    let skills = Arc::new(SkillCatalog::default());
    let tools = RegistryBuilder::new()
        .tool(CountTool {
            executions: Arc::new(AtomicUsize::new(0)),
        })
        .build();
    let policy = zevria_model::CompactionPolicy::new(
        Default::default(),
        std::array::from_fn(|_| profile.context_policy()),
    )
    .unwrap();
    let mut root = SessionEngine::builder(
        router(&root_id),
        tools,
        test_policies(),
        root,
        skills.clone(),
    )
    .unwrap()
    .with_compaction_policy(policy.clone())
    .with_incremental_tools(true)
    .build()
    .unwrap();
    let (command, _) = tokio::sync::mpsc::unbounded_channel();
    let handle = root.enable_side_chats(command);

    async fn submit(
        engine: &mut SessionEngine<ProviderRouter>,
        text: impl Into<zevria_content::UserPrompt>,
        behavior: RequestBehavior,
    ) {
        run(
            engine,
            TurnCommand::Submit {
                text: text.into(),
                mode: SessionMode::Build,
                behavior,
                references: Vec::new(),
            },
        )
        .await;
    }
    async fn run(engine: &mut SessionEngine<ProviderRouter>, command: TurnCommand) {
        let (events, mut updates) = zevria_session_api::session_event_channel(128);
        engine
            .handle_command(SessionCommand::Turn(command), &events)
            .await
            .unwrap();
        let mut completed = false;
        while let Ok(update) = updates.try_recv() {
            if let zevria_session_api::SessionUpdate::Lifecycle(
                zevria_session_api::SessionEvent::Turn(event),
            ) = update
            {
                assert!(
                    !matches!(event, TurnEvent::Failed { .. } | TurnEvent::Rejected { .. }),
                    "{event:?}"
                );
                completed |= matches!(event, TurnEvent::Completed { .. });
            }
        }
        assert!(completed, "expected a completed provider turn");
    }
    submit(
        &mut root,
        "Remember the signed history",
        RequestBehavior::Standard,
    )
    .await;
    let meta = handle.borrow().clone().unwrap();
    submit(
        &mut root,
        "The main conversation continues",
        RequestBehavior::Standard,
    )
    .await;

    let id = SideChatId::random();
    let fork = SideChatFork {
        origin: SideChatOrigin {
            version: 1,
            id,
            parent_session_id: root_id.clone(),
            title: "Independent question".into(),
            forked_mode: SessionMode::Build,
            forked_model_role: ModelRole::Build,
            forked_profile: profile.profile.clone(),
            forked_reasoning: effort,
            forked_service_tier: None,
            inherited_turn_count: meta.inherited_turn_count,
            quoted_excerpt: None,
        },
        instructions: meta.instructions.to_string(),
        initial_tools: (*meta.initial_tools).clone(),
        skills_enabled: meta.skills_enabled,
    };

    for files in [Default::default(), crate::tests::wire_file_quote()] {
        let mut fork = fork.clone();
        let id = SideChatId::random();
        fork.origin.id = id;
        let validated = meta.prefix.as_ref().unwrap().bind(&fork, None).unwrap();
        let mut side = SessionEngine::builder(
            router(&id.to_string()).with_prompt_cache_session_id(&root_id),
            RegistryBuilder::new().build(),
            test_policies(),
            TranscriptWriter::allocate_with_id(
                &transcript::side_chats_dir(root_dir.path(), &root_id),
                &id.to_string(),
            )
            .unwrap(),
            skills.clone(),
        )
        .unwrap()
        .with_fork(&validated)
        .unwrap()
        .with_read_only_side_chat(zevria_core::SideChatReadOnlyConfig {
            quoted_excerpt: None,
            skills_enabled: meta.skills_enabled,
            mode: SessionMode::Build,
            instructions: meta.instructions.clone(),
            frozen_tools: meta.initial_tools.clone(),
            mcp: None,
            mcp_tools: None,
        })
        .with_compaction_policy(policy.clone())
        .build()
        .unwrap();
        let quoted = !files.is_empty();
        submit(
            &mut side,
            zevria_content::UserPrompt::from("Independent Side Chat question")
                .with_file_selections(files),
            RequestBehavior::SideChat,
        )
        .await;
        if quoted {
            use zevria_session_api::{
                TranscriptEdit, TranscriptEditReplacement, TranscriptEditTarget,
            };
            run(
                &mut side,
                TurnCommand::EditTranscript(TranscriptEdit {
                    target: TranscriptEditTarget::PromptOrdinal(0),
                    replacement: TranscriptEditReplacement::Message {
                        text: "Revised Side Chat question".into(),
                        mode: SessionMode::Build,
                        behavior: RequestBehavior::SideChat,
                        references: vec![],
                    },
                }),
            )
            .await;
        }
    }
    let bodies = server.await.unwrap();
    let (root, side, quoted) = (&bodies[1], &bodies[2], &bodies[3]);
    crate::tests::assert_quote_only_in_last_message(
        side["messages"].as_array().unwrap(),
        quoted["messages"].as_array().unwrap(),
    );
    for key in ["system", "tools", "thinking", "output_config", "model"] {
        assert_eq!(root[key], side[key], "fork changed {key}");
        assert_eq!(side[key], quoted[key], "file quote changed {key}");
    }
    let prefix_len = root["messages"].as_array().unwrap().len() - 1;
    assert_eq!(
        root["messages"].as_array().unwrap()[..prefix_len],
        side["messages"].as_array().unwrap()[..prefix_len]
    );
    let revised = &bodies[4];
    assert_eq!(
        side["messages"].as_array().unwrap()[..prefix_len],
        revised["messages"].as_array().unwrap()[..prefix_len]
    );
    assert_eq!(revised["system"], side["system"]);
    assert_eq!(revised["tools"], side["tools"]);
    assert!(
        revised["messages"]
            .to_string()
            .contains("Revised Side Chat question")
    );
    assert!(
        !revised["messages"]
            .to_string()
            .contains("Independent Side Chat question")
    );
    assert!(side["messages"].to_string().contains("original signature"));
    assert!(
        side["messages"]
            .to_string()
            .contains("Side Chat request forked")
    );
}

// Replay the independent disk corpora up to each portable checkpoint. The
// expected bytes are captured from HTTP, not by reserializing a JSON value.
#[tokio::test]
async fn persisted_prompt_bytes() {
    use zevria_model::{ToolDeclaration, ToolDeclarations};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let a = profile(format!("http://{address}/v1/messages"));
    let b = resolved_profile(
        "responses",
        "gpt-test",
        format!("http://{address}/v1/responses"),
        "test-key",
        false,
        ReasoningSummaryLevel::Detailed,
        ResponsesCompatibilityConfig::default(),
        BTreeMap::new(),
        RemoteCompactionConfig::default(),
        100000,
    );
    let mut router = ProviderRouter::from_routes(
        [
            (
                ModelRole::Build,
                a,
                zevria_foundation::ReasoningLevel::High,
                None,
            ),
            (
                ModelRole::Plan,
                b,
                zevria_foundation::ReasoningLevel::High,
                None,
            ),
        ],
        "stable",
        "root",
    )
    .unwrap();
    let server = tokio::spawn(async move {
        let mut captured = Vec::new();
        for i in 0..10 {
            let (mut stream, _) = listener.accept().await.unwrap();
            captured.push(receive_http_json(&mut stream).await.raw);
            let body = if i % 2 == 0 {
                answer()
            } else {
                sse_data(completed_event("resp_test", "msg_test", "ok").to_string())
            };
            send_http_response(&mut stream, "200 OK", "text/event-stream", body).await;
        }
        captured
    });
    let tools=ToolDeclarations::new(vec![
        ToolDeclaration {
            name:"skill".into(),
            description:"skill fixture".into(),
            parameters:json!({"type":"object","properties":{"skill":{"type":"string"}}}),
            strict:None,
        },
        ToolDeclaration {
            name:"mcp__test__list".into(),
            description:"external".into(),
            parameters:json!({"type":"object","properties":{"map":{"type":"object","additionalProperties":true}}}),
            strict:Some(false),
        },
    ]).unwrap();
    for workload in ["plain", "replay", "images", "mixed"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../core/tests/fixtures/{workload}.jsonl"));
        let records = transcript::load(&path).unwrap();
        let cut = records
            .iter()
            .position(|r| matches!(r, TranscriptItem::Compaction(_)));
        let end = cut.unwrap_or(records.len());
        for n in std::iter::once(end).chain(cut.map(|i| i + 1)) {
            let mut items = records[..n].to_vec();
            items.push(TranscriptItem::Message(Message::user("continue")));
            for model_role in [ModelRole::Build, ModelRole::Plan] {
                router
                    .complete(
                        ModelRequest {
                            input_identity: None,
                            tools: &tools,
                            forbid_tool_calls: false,
                            instructions: "stable",
                            input: transcript::model_input(&items),
                            model_role,
                            allowed_tool_names: None,
                        },
                        discard_updates(),
                    )
                    .await
                    .unwrap();
            }
        }
    }
    // The original synthetic mixed history paired outcome=error with a
    // successful model block. Keep that capture intact and require exactly
    // the single corrected boolean; compare all other bytes verbatim.
    let original = include_str!("histories.http.jsonl");
    let rejected = r#""tool_use_id":"zevria_call_000001","content":[{"type":"text","text":"rejected"}],"is_error":"#;
    let (before, after) = original.split_once(rejected).unwrap();
    let after = after.strip_prefix("false}").unwrap();
    let expected = format!("{before}{rejected}true}}{after}");
    crate::tests::assert_wire_bytes(server.await.unwrap(), &expected);
}
