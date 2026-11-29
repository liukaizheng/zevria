use super::*;
use zevria_foundation::ReasoningLevel as Level;

// Conversion coverage intentionally changes context policy. Same-profile,
// unchanged-context effort maintenance must never inspect the opaque history.
fn with_changed_plan_context(
    engine: SessionEngine<ProviderRouter>,
    a: &ResolvedModelProfile,
    b: &ResolvedModelProfile,
) -> SessionEngine<ProviderRouter> {
    let mut plan = b.context_policy();
    plan.retained_user_tokens += 1;
    engine.with_compaction_policy(
        CompactionPolicy::new(
            Default::default(),
            [
                a.context_policy(),
                plan,
                a.context_policy(),
                a.context_policy(),
                b.context_policy(),
            ],
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn reasoning_switch_keeps_socket_prefix_and_cache_key_then_resumes_continuation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/responses", listener.local_addr().unwrap());
    let mut a = profile("A", &url);
    a.responses_endpoint_mut().supports_websockets = true;
    let count_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let count_config = &mut a.responses_endpoint_mut().input_token_count;
    count_config.enabled = true;
    count_config.url = Some(format!(
        "http://{}/input_tokens",
        count_listener.local_addr().unwrap()
    ));
    let count_server = tokio::spawn(async move {
        let (mut stream, _) = count_listener.accept().await.unwrap();
        let request = receive_http_json(&mut stream).await;
        assert!(request.headers.starts_with("POST /input_tokens "));
        let input = request.body["input"].as_array().unwrap();
        assert_eq!(input.len(), 1);
        assert!(input[0].to_string().contains("short summary probe"));
        send_http_response(
            &mut stream,
            "200 OK",
            "application/json",
            "{\"input_tokens\":42}",
        )
        .await;
    });
    let cache_key = crate::router::profile_cache_key("reasoning-root", &a);
    let server = tokio::spawn(async move {
        // All three requests must arrive on this one socket, with no reconnect.
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let first = receive_json(&mut socket).await;
        assert_eq!(first["reasoning"]["effort"], "medium");
        assert_eq!(first["prompt_cache_key"], cache_key);
        let native = vec![
            json!({"type":"reasoning", "id":"native-reason", "summary":[{"type":"summary_text","text":"visible thinking"}], "encrypted_content":"native-cipher", "signature":"native-signature"}),
            json!({"type":"message", "role":"assistant", "id":"msg-1", "status":"completed", "content":[{"type":"output_text", "text":"first", "annotations":[]}]}),
        ];
        send_json(
            &mut socket,
            completed_output_event("reason-1", native.clone()),
        )
        .await;
        let second = receive_json(&mut socket).await;
        assert_eq!(second["reasoning"]["effort"], "high");
        assert!(second.get("previous_response_id").is_none());
        for field in ["instructions", "tools", "prompt_cache_key", "include"] {
            assert_eq!(
                first[field], second[field],
                "reasoning switch changed {field}"
            );
        }
        let prefix = first["input"].as_array().unwrap();
        let replay = second["input"].as_array().unwrap();
        assert_eq!(&replay[..prefix.len()], prefix);
        assert_eq!(&replay[prefix.len()..prefix.len() + native.len()], native);
        assert_eq!(replay[prefix.len()]["encrypted_content"], "native-cipher");
        assert_eq!(replay[prefix.len()]["signature"], "native-signature");
        send_json(&mut socket, completed_event("reason-2", "msg-2", "second")).await;
        let third = receive_json(&mut socket).await;
        assert_eq!(third["reasoning"]["effort"], "high");
        assert_eq!(third["previous_response_id"], "reason-2");
        assert_eq!(third["input"].as_array().unwrap().len(), 1);
        assert_eq!(first["prompt_cache_key"], third["prompt_cache_key"]);
        assert_eq!(first["instructions"], third["instructions"]);
        assert_eq!(first["tools"], third["tools"]);
        send_json(&mut socket, completed_event("reason-3", "msg-3", "third")).await;
    });
    let mut router = ProviderRouter::from_routes(
        [(
            ModelRole::Build,
            a.clone(),
            zevria_foundation::ReasoningLevel::Medium,
            None,
        )],
        "unchanged application",
        "reasoning-root",
    )
    .unwrap();
    let mut history = vec![OwnedModelRequestItem::message(Message::user(
        "identical prompt",
    ))];
    for index in 0..3 {
        if index == 1 {
            let previous = router
                .continuation_response_id(&a.profile)
                .unwrap()
                .to_string();
            assert_eq!(
                router
                    .prepare_model_update(
                        ModelRole::Build,
                        &ModelSelection::new(a.profile.clone(), Level::High)
                    )
                    .unwrap(),
                a.context_policy()
            );
            router.install_model_update(
                ModelRole::Build,
                &ModelSelection::new(a.profile.clone(), Level::High),
            );
            assert_eq!(
                router.continuation_response_id(&a.profile),
                Some(previous.as_str()),
                "install must not reset continuation"
            );
        } else if index == 2 {
            // A summary count may examine a different, shorter input without
            // committing a replacement. The next send must still use reason-2.
            let probe = Message::user("short summary probe");
            assert_eq!(
                router
                    .count_profile(
                        &ModelSelection::new(a.profile.clone(), Level::High),
                        ModelRequest {
                            input_identity: None,
                            tools: &[],
                            forbid_tool_calls: false,
                            instructions: test_instructions(),
                            input: vec![ModelRequestItem::message(&probe)],
                            model_role: ModelRole::Build,
                            allowed_tool_names: Some(&["command".into()]),
                        },
                    )
                    .await
                    .unwrap(),
                zevria_model::InputTokenCount::Exact(42),
            );
        }
        let response = router
            .complete(
                ModelRequest {
                    input_identity: None,
                    tools: &[],
                    forbid_tool_calls: false,
                    instructions: test_instructions(),
                    input: history
                        .iter()
                        .map(OwnedModelRequestItem::as_borrowed)
                        .collect(),
                    model_role: ModelRole::Build,
                    allowed_tool_names: Some(&["command".into()]),
                },
                discard_updates(),
            )
            .await
            .unwrap();
        if index < 2 {
            history.push(response.into_record().into_model_request_item());
            history.push(OwnedModelRequestItem::message(Message::user("next prompt")));
        }
    }
    assert_eq!(router.initialized_profile_count(), 1);
    server.await.unwrap();
    count_server.await.unwrap();
}

#[tokio::test]
async fn shared_slot_uses_role_levels_and_explicit_maintenance_uses_requested_levels() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/responses", listener.local_addr().unwrap());
    let mut a = profile("A", &url);
    a.responses_endpoint_mut().input_token_count.enabled = true;
    a.responses_endpoint_mut().compaction.url = Some(format!("{url}/compact"));
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for index in 0..7 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = receive_http_json(&mut stream).await;
            bodies.push(request.body);
            if request
                .headers
                .starts_with("POST /v1/responses/input_tokens")
            {
                send_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    "{\"input_tokens\":42}",
                )
                .await;
            } else if request.headers.starts_with("POST /v1/responses/compact") {
                send_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    json!({"output":[{"type":"compaction","encrypted_content":"opaque"}]})
                        .to_string(),
                )
                .await;
            } else {
                send_http_response(
                    &mut stream,
                    "200 OK",
                    "text/event-stream",
                    sse_data(
                        completed_event(
                            &format!("resp-{index}"),
                            &format!("msg-{index}"),
                            "answer",
                        )
                        .to_string(),
                    ),
                )
                .await;
            }
        }
        bodies
    });
    let mut router = ProviderRouter::from_routes(
        [
            (
                ModelRole::Build,
                a.clone(),
                zevria_foundation::ReasoningLevel::Medium,
                None,
            ),
            (ModelRole::Plan, a.clone(), Level::Low, None),
            (
                ModelRole::Review,
                a.clone(),
                zevria_foundation::ReasoningLevel::Medium,
                None,
            ),
        ],
        "preamble",
        "shared",
    )
    .unwrap();
    router.install_model_update(
        ModelRole::Build,
        &ModelSelection::new(a.profile.clone(), Level::High),
    );
    let prompt = Message::user("same input");
    let request = |role| ModelRequest {
        input_identity: None,
        tools: &[],
        forbid_tool_calls: false,
        instructions: test_instructions(),
        input: vec![ModelRequestItem::message(&prompt)],
        model_role: role,
        allowed_tool_names: Some(&[]),
    };
    for role in [ModelRole::Build, ModelRole::Plan, ModelRole::Review] {
        router
            .complete(request(role), discard_updates())
            .await
            .unwrap();
    }
    router
        .count_input_tokens(request(ModelRole::Build))
        .await
        .unwrap();
    router
        .count_profile(
            &ModelSelection::new(a.profile.clone(), Level::Low),
            request(ModelRole::Build),
        )
        .await
        .unwrap();
    router
        .complete_profile(
            &ModelSelection::new(a.profile.clone(), Level::High),
            request(ModelRole::Build),
            discard_updates(),
        )
        .await
        .unwrap();
    router.compact(request(ModelRole::Plan)).await.unwrap();
    assert_eq!(router.initialized_profile_count(), 1);
    assert_eq!(
        router
            .model_selection(ModelRole::Build)
            .unwrap()
            .reasoning_level,
        Level::High
    );
    assert_eq!(
        router
            .model_selection(ModelRole::Plan)
            .unwrap()
            .reasoning_level,
        Level::Low
    );
    let bodies = server.await.unwrap();
    assert_eq!(
        bodies
            .iter()
            .map(|body| body["reasoning"]["effort"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["high", "low", "medium", "high", "low", "high", "low"]
    );
    for body in &bodies[1..] {
        assert_eq!(body["instructions"], bodies[0]["instructions"]);
        assert_eq!(body["input"], bodies[0]["input"]);
    }
    let target = ModelSelection::new(a.profile.clone(), Level::Medium);
    router
        .prepare_model_update(ModelRole::Build, &target)
        .unwrap();
    router.install_model_update(ModelRole::Build, &target);
    assert_eq!(
        router
            .model_selection(ModelRole::Build)
            .unwrap()
            .reasoning_level,
        Level::Medium
    );
    assert_eq!(
        router
            .model_selection(ModelRole::Plan)
            .unwrap()
            .reasoning_level,
        Level::Low
    );
}

#[tokio::test]
async fn changed_context_conversion_for_same_profile_uses_captured_explicit_reasoning() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = profile(
        "A",
        &format!("http://{}/v1/responses", listener.local_addr().unwrap()),
    );
    let b = profile("B", "http://127.0.0.1:1/v1/responses");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let request = receive_http_json(&mut stream).await;
        assert_eq!(request.body["model"], "A");
        assert_eq!(
            request.body["reasoning"]["effort"], "high",
            "source maintenance uses captured pre-switch role level"
        );
        send_http_response(
            &mut stream,
            "200 OK",
            "text/event-stream",
            sse_data(completed_event("summary", "msg-summary", "portable summary").to_string()),
        )
        .await;
    });
    let (_directory, mut engine) = engine(
        a.clone(),
        b.clone(),
        opaque_history(&a),
        Arc::new(Settings::default()),
    );
    let target = ModelSelection::new(b.profile.clone(), Level::High);
    engine
        .provider_mut()
        .install_model_update(ModelRole::Plan, &target);
    let mut items = engine.conversation().items().to_vec();
    let TranscriptItem::SessionModels(models) = &mut items[0] else {
        panic!("header")
    };
    *models = Box::new(
        models
            .with_selection(SessionMode::Plan, target.clone())
            .unwrap(),
    );
    engine = with_changed_plan_context(engine.with_transcript_items(items).unwrap(), &a, &b);
    let Result::ConfirmationRequired(preview) = manage(
        &mut engine,
        Request::Select {
            scope: Scope::SessionOnly,
            mode: SessionMode::Plan,
            target,
            revision: String::new(),
        },
    )
    .await
    else {
        panic!("opaque source requires conversion")
    };
    assert!(matches!(
        manage(&mut engine, Request::Confirm { preview }).await,
        Result::Changed {
            reasoning_level: Level::High,
            unchanged: false,
            ..
        }
    ));
    assert_eq!(
        engine
            .provider()
            .model_selection(ModelRole::Plan)
            .unwrap()
            .reasoning_level,
        Level::High
    );
    assert_eq!(
        engine
            .conversation()
            .session_models()
            .unwrap()
            .reasoning_for_mode(SessionMode::Plan),
        Level::High
    );
    server.await.unwrap();
}

#[tokio::test]
async fn reasoning_validation_is_local_and_respects_capabilities_and_roles() {
    let mut a = profile("A", "http://127.0.0.1:1/v1/responses");
    a.reasoning_levels = vec![Level::Low, Level::Medium];
    let router = ProviderRouter::from_routes(
        [
            (
                ModelRole::Build,
                a.clone(),
                zevria_foundation::ReasoningLevel::Medium,
                None,
            ),
            (
                ModelRole::Review,
                a.clone(),
                zevria_foundation::ReasoningLevel::Medium,
                None,
            ),
        ],
        "preamble",
        "root",
    )
    .unwrap();
    assert!(
        router
            .prepare_model_update(
                ModelRole::Build,
                &ModelSelection::new(a.profile.clone(), Level::High)
            )
            .is_err()
    );
    assert!(
        router
            .prepare_model_update(
                ModelRole::Review,
                &ModelSelection::new(a.profile.clone(), Level::Low)
            )
            .is_err()
    );
    assert!(
        router
            .prepare_model_update(
                ModelRole::Plan,
                &ModelSelection::new(a.profile.clone(), Level::Low)
            )
            .is_err()
    );
    assert!(router.model_selection(ModelRole::Plan).is_none());
    assert_eq!(router.initialized_profile_count(), 0);
}

#[tokio::test]
async fn changed_context_opaque_source_must_support_captured_level_without_fallback() {
    let mut a = profile("A", "http://127.0.0.1:1/v1/responses");
    a.reasoning_levels = vec![Level::Medium];
    let b = profile("B", &a.responses_endpoint().unwrap().base_url);
    let settings = Arc::new(Settings::default());
    let (_directory, mut engine) =
        engine(a.clone(), b.clone(), opaque_history(&a), settings.clone());
    let current = ModelSelection::new(b.profile.clone(), Level::High);
    engine
        .provider_mut()
        .install_model_update(ModelRole::Plan, &current);
    let mut items = engine.conversation().items().to_vec();
    let TranscriptItem::SessionModels(models) = &mut items[0] else {
        panic!("header")
    };
    *models = Box::new(models.with_selection(SessionMode::Plan, current).unwrap());
    engine = with_changed_plan_context(engine.with_transcript_items(items).unwrap(), &a, &b);
    let before = std::fs::read(engine.conversation().path()).unwrap();
    for scope in [Scope::SessionOnly, Scope::SessionAndDefault] {
        let result = manage(
            &mut engine,
            Request::Select {
                mode: SessionMode::Plan,
                scope,
                target: ModelSelection::new(b.profile.clone(), Level::Low),
                revision: String::new(),
            },
        )
        .await;
        assert!(
            matches!(result, Result::Rejected { message, .. } if message.contains("select that source with a supported level first"))
        );
        assert_eq!(engine.provider().initialized_profile_count(), 0);
        assert_eq!(std::fs::read(engine.conversation().path()).unwrap(), before);
    }
    assert_eq!(settings.save_calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn all_five_roles_use_explicit_levels_on_one_profile_and_children_remain_independent() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/responses", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for index in 0..5 {
            let (mut stream, _) = listener.accept().await.unwrap();
            bodies.push(receive_http_json(&mut stream).await.body);
            send_http_response(
                &mut stream,
                "200 OK",
                "text/event-stream",
                sse_data(
                    completed_event(&format!("r-{index}"), &format!("m-{index}"), "done")
                        .to_string(),
                ),
            )
            .await;
        }
        bodies
    });
    let provider: ProviderConfig = serde_json::from_value(json!({
        "base_url": url, "api_key": "test", "supports_websockets": false,
        "models": {"shared": { "context_window_tokens": 100000, "retained_user_tokens": 100,
            "reasoning_levels": ["none", "minimal", "low", "medium", "high", "max"], "reasoning_summary_level": "detailed" }}
    })).unwrap();
    let assignment = |reasoning_level| ModelAssignment {
        provider: "p".into(),
        model: "shared".into(),
        reasoning_level,
        service_tier: None,
    };
    let modes = ModeAssignments {
        build: assignment(Level::Low),
        plan: assignment(Level::High),
        review: assignment(Level::Medium),
        explore: assignment(Level::Minimal),
        builder: assignment(Level::Max),
    };
    let routing =
        ModelRouting::resolve(&BTreeMap::from([("p".into(), provider)]), &modes, 90).unwrap();
    let mut root = ProviderRouter::root(&routing, "stable", "root").unwrap();
    let children = [ModelRole::Explore, ModelRole::Builder].map(|role| {
        ProviderRouterFactory::new(
            role,
            routing.for_role(role).clone(),
            routing.selection_for_role(role).reasoning_level,
            routing.selection_for_role(role).service_tier,
            "stable",
        )
    });
    let prompt = Message::user("identical input");
    let request = |model_role| ModelRequest {
        input_identity: None,
        tools: &[],
        forbid_tool_calls: false,
        instructions: test_instructions(),
        input: vec![ModelRequestItem::message(&prompt)],
        model_role,
        allowed_tool_names: Some(&[]),
    };
    for role in [ModelRole::Build, ModelRole::Plan, ModelRole::Review] {
        root.complete(request(role), discard_updates())
            .await
            .unwrap();
    }
    assert_eq!(root.initialized_profile_count(), 1);
    let updated = ModelSelection::new(
        routing.for_role(ModelRole::Build).profile.clone(),
        Level::None,
    );
    root.prepare_model_update(ModelRole::Build, &updated)
        .unwrap();
    root.install_model_update(ModelRole::Build, &updated);
    for (role, factory) in [ModelRole::Explore, ModelRole::Builder]
        .into_iter()
        .zip(children)
    {
        let mut child = factory.create(role.name()).unwrap();
        assert_eq!(
            child.model_selection(role).unwrap(),
            *routing.selection_for_role(role)
        );
        child
            .complete(request(role), discard_updates())
            .await
            .unwrap();
        assert!(root.model_selection(role).is_none());
    }
    let bodies = server.await.unwrap();
    assert_eq!(
        bodies
            .iter()
            .map(|b| b["reasoning"]["effort"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["low", "high", "medium", "minimal", "max"]
    );
    for body in &bodies[1..3] {
        assert_eq!(body["prompt_cache_key"], bodies[0]["prompt_cache_key"]);
    }
    assert_ne!(bodies[3]["prompt_cache_key"], bodies[0]["prompt_cache_key"]);
    assert_ne!(bodies[4]["prompt_cache_key"], bodies[3]["prompt_cache_key"]);
}
