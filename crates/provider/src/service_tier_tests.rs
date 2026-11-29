use super::*;
use zevria_model::{OwnedModelRequestItem, models::ModelSelection};

const SESSION_ID: &str = "service-tier-session";
const TIERS: &[ServiceTier] = &[ServiceTier::Priority, ServiceTier::Flex];
const SWITCHES: [Option<ServiceTier>; 4] = [
    None,
    Some(ServiceTier::Priority),
    Some(ServiceTier::Flex),
    None,
];

pub(super) fn tier_profile(
    base_url: String,
    supports_websockets: bool,
    service_tiers: &[ServiceTier],
) -> ResolvedModelProfile {
    let mut profile = resolved_profile(
        "gateway",
        "gpt-test",
        base_url,
        "test-key",
        supports_websockets,
        ReasoningSummaryLevel::Detailed,
        ResponsesCompatibilityConfig::default(),
        BTreeMap::from([("gateway_routing".into(), json!("unchanged"))]),
        RemoteCompactionConfig::default(),
        128_000,
    );
    profile.service_tiers = service_tiers.to_vec();
    profile.responses_endpoint_mut().network.max_attempts = 2;
    profile
}

fn router(profile: &ResolvedModelProfile) -> ProviderRouter {
    ProviderRouter::from_routes(
        [(
            ModelRole::Build,
            profile.clone(),
            ReasoningEffort::Medium,
            None,
        )],
        "Service tier test preamble",
        SESSION_ID,
    )
    .unwrap()
}

fn install(router: &mut ProviderRouter, profile: &ResolvedModelProfile, tier: Option<ServiceTier>) {
    let target = ModelSelection::new(profile.profile.clone(), ReasoningEffort::Medium)
        .with_service_tier(tier);
    router
        .prepare_model_update(ModelRole::Build, &target)
        .unwrap();
    router.install_model_update(ModelRole::Build, &target);
    assert_eq!(router.model_selection(ModelRole::Build), Some(target));
}

fn parts() -> RequestParts {
    RequestParts {
        tools: declarations(&policy_tools(), None),
        forbid_tool_calls: false,
        prompt: Message::user("Service tier test input"),
        history: Vec::new(),
        instructions: "Service tier test instructions".to_string(),
        allowed_tool_names: None,
    }
}

fn assert_tier(body: &Value, expected: Option<ServiceTier>) {
    if let Some(expected) = expected {
        assert_eq!(body["service_tier"], expected.as_str());
    } else {
        assert!(body.get("service_tier").is_none(), "{body:?}");
    }
}

fn assert_prefix_eq(first: &Value, next: &Value, full_input: bool) {
    for key in [
        "instructions",
        "tools",
        "prompt_cache_key",
        "model",
        "store",
    ] {
        assert_eq!(
            serde_json::to_vec(&first[key]).unwrap(),
            serde_json::to_vec(&next[key]).unwrap(),
            "{key}"
        );
    }
    if full_input {
        let first = first["input"].as_array().unwrap();
        let next = next["input"].as_array().unwrap();
        assert_eq!(
            serde_json::to_vec(first).unwrap(),
            serde_json::to_vec(&next[..first.len()]).unwrap()
        );
    }
}

#[tokio::test]
async fn explicit_profile_requests_validate_route_before_input_or_dispatch() {
    use zevria_model::provider_replay::{
        OPENAI_RESPONSES_PROVIDER, PROVIDER_REPLAY_VERSION, ProviderReplay,
    };

    let mut profile = tier_profile("http://127.0.0.1:1/v1/responses".into(), false, TIERS);
    profile.reasoning_levels = vec![ReasoningEffort::Medium];
    let mut router = router(&profile);
    let parts = parts();
    let replay = ProviderReplay {
        provider: OPENAI_RESPONSES_PROVIDER.into(),
        version: PROVIDER_REPLAY_VERSION,
        source_profile: zevria_foundation::ModelProfileRef::new("another-gateway", "gpt-test"),
        items: vec![json!({"type": "compaction", "encrypted_content": "opaque"})],
        prefix_binding: None,
    };
    let request = |with_foreign_replay| {
        let mut request = parts.request();
        if with_foreign_replay {
            request
                .input
                .insert(0, ModelRequestItem::replay_only(&replay));
        }
        request
    };
    let valid = ModelSelection::new(profile.profile.clone(), ReasoningEffort::Medium);
    let invalid_tier = valid
        .clone()
        .with_service_tier(Some(ServiceTier::Ultrafast));
    let invalid_effort = ModelSelection::new(profile.profile.clone(), ReasoningEffort::High);
    for (selection, with_foreign_replay, expected) in [
        (&valid, true, "conversion required"),
        (&invalid_tier, true, "service_tier ultrafast is unsupported"),
        (
            &invalid_effort,
            true,
            "reasoning level high is not configured",
        ),
        (
            &invalid_tier,
            false,
            "service_tier ultrafast is unsupported",
        ),
        (
            &invalid_effort,
            false,
            "reasoning level high is not configured",
        ),
    ] {
        let complete_error = router
            .complete_profile(selection, request(with_foreign_replay), discard_updates())
            .await
            .err()
            .expect("completion must reject the selection or input");
        assert!(
            complete_error.to_string().contains(expected),
            "{complete_error:#}"
        );
        assert!(router.last_dispatched_profile().is_none());
        let count_error = router
            .count_profile(selection, request(with_foreign_replay))
            .await
            .unwrap_err();
        assert!(
            count_error.to_string().contains(expected),
            "{count_error:#}"
        );
        assert!(router.last_dispatched_profile().is_none());
        assert_eq!(router.initialized_profile_count(), 0);
    }
}

#[tokio::test]
async fn http_switches_tier_without_changing_prefix_and_unsupported_provider_omits_it() {
    for supported in [TIERS, &[]] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let profile = tier_profile(
            format!("http://{}/v1/responses", listener.local_addr().unwrap()),
            false,
            supported,
        );
        let mut router = router(&profile);
        let unsupported = ModelSelection::new(profile.profile.clone(), ReasoningEffort::Medium)
            .with_service_tier(Some(ServiceTier::Ultrafast));
        let error = router
            .prepare_model_update(ModelRole::Build, &unsupported)
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("service_tier ultrafast is unsupported")
        );
        assert!(
            router
                .count_profile(&unsupported, parts().request())
                .await
                .is_err()
        );

        let tiers = if supported.is_empty() {
            &SWITCHES[..1]
        } else {
            &SWITCHES[..]
        };
        let server = tokio::spawn(async move {
            let mut baseline = None;
            for &tier in tiers {
                let (mut stream, _) = listener.accept().await.unwrap();
                let request = receive_http_json(&mut stream).await;
                assert!(request.headers.starts_with("POST /v1/responses HTTP/1.1"));
                let mut body = request.body;
                assert_tier(&body, tier);
                assert_eq!(body["stream"], true);
                assert_eq!(body["gateway_routing"], "unchanged");
                assert!(!body["tools"].as_array().unwrap().is_empty());
                assert_eq!(
                    body["input"][0]["content"][0]["text"],
                    "Service tier test input"
                );
                assert!(!body["prompt_cache_key"].as_str().unwrap().is_empty());
                body.as_object_mut().unwrap().shift_remove("service_tier");
                if let Some(first) = &baseline {
                    assert_prefix_eq(first, &body, true);
                    assert_eq!(
                        serde_json::to_vec(first).unwrap(),
                        serde_json::to_vec(&body).unwrap()
                    );
                } else {
                    baseline = Some(body);
                }
                send_http_response(
                    &mut stream,
                    "200 OK",
                    "text/event-stream",
                    sse_data(completed_event("resp_tier", "msg_tier", "done").to_string()),
                )
                .await;
            }
        });
        for &tier in tiers {
            install(&mut router, &profile, tier);
            router
                .complete(parts().request(), discard_updates())
                .await
                .unwrap();
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn websocket_switches_tier_on_the_same_socket_and_restarts_continuation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = tier_profile(
        format!("http://{}/v1/responses", listener.local_addr().unwrap()),
        true,
        TIERS,
    );
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let mut last_full = None;
        for (index, tier) in SWITCHES.into_iter().enumerate() {
            let full = receive_json(&mut socket).await;
            assert_eq!(full["type"], "response.create");
            assert_tier(&full, tier);
            assert!(full.get("previous_response_id").is_none());
            assert_eq!(full["input"].as_array().unwrap().len(), index * 4 + 1);
            if let Some(first) = last_full.as_ref() {
                assert_prefix_eq(first, &full, true);
            }
            let response_id = format!("resp_full_{index}");
            send_json(
                &mut socket,
                completed_event(&response_id, &format!("msg_full_{index}"), "full answer"),
            )
            .await;

            let delta = receive_json(&mut socket).await;
            assert_tier(&delta, tier);
            assert_eq!(delta["previous_response_id"], response_id);
            assert_eq!(delta["input"].as_array().unwrap().len(), 1);
            assert_prefix_eq(&full, &delta, false);
            send_json(
                &mut socket,
                completed_event(
                    &format!("resp_delta_{index}"),
                    &format!("msg_delta_{index}"),
                    "delta answer",
                ),
            )
            .await;
            last_full = Some(full);
        }
    });
    let mut router = router(&profile);
    let parts = parts();
    let mut input = vec![OwnedModelRequestItem::message(parts.prompt.clone())];
    for tier in SWITCHES {
        let previous = router
            .continuation_response_id(&profile.profile)
            .map(str::to_owned);
        install(&mut router, &profile, tier);
        assert_eq!(
            router.continuation_response_id(&profile.profile),
            previous.as_deref(),
            "install must not reset the connection or continuation"
        );
        for _ in 0..2 {
            let mut request = parts.request();
            request.input = input
                .iter()
                .map(OwnedModelRequestItem::as_borrowed)
                .collect();
            let record = router
                .complete(request, discard_updates())
                .await
                .unwrap()
                .into_record();
            input.push(record.model_request_item().to_owned_item().unwrap());
            input.push(OwnedModelRequestItem::message(Message::user("Follow-up")));
        }
    }
    server.await.unwrap();
}

#[tokio::test]
async fn websocket_followup_retry_and_http_fallback_preserve_service_tier() {
    for tier in [Some(ServiceTier::Priority), None] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let profile = tier_profile(
            format!("http://{}/v1/responses", listener.local_addr().unwrap()),
            true,
            TIERS,
        );
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let initial = receive_json(&mut socket).await;
            assert_tier(&initial, tier);
            send_json(
                &mut socket,
                completed_event("resp_initial", "msg_initial", "first answer"),
            )
            .await;

            let chained = receive_json(&mut socket).await;
            assert_tier(&chained, tier);
            assert_eq!(chained["previous_response_id"], "resp_initial");
            assert_eq!(chained["input"].as_array().unwrap().len(), 1);
            send_json(
                &mut socket,
                json!({"type":"error","error":{
                    "code":"previous_response_not_found","message":"Previous response not found"
                }}),
            )
            .await;

            let mut retried = receive_json(&mut socket).await;
            assert_tier(&retried, tier);
            assert!(retried.get("previous_response_id").is_none());
            assert_eq!(retried["input"].as_array().unwrap().len(), 3);
            send_json(
                &mut socket,
                json!({"type":"error","error":{
                    "code":"server_error","message":"unavailable"
                }}),
            )
            .await;

            let (mut stream, _) = listener.accept().await.unwrap();
            let request = receive_http_json(&mut stream).await;
            assert!(request.headers.starts_with("POST /v1/responses HTTP/1.1"));
            assert_tier(&request.body, tier);
            retried.as_object_mut().unwrap().remove("type");
            retried["stream"] = json!(true);
            assert_eq!(request.body, retried);
            send_http_response(
                &mut stream,
                "200 OK",
                "text/event-stream",
                sse_data(completed_event("resp_recovered", "msg_recovered", "done").to_string()),
            )
            .await;
        });
        let mut provider = OpenAiProvider::connect(
            &profile,
            ReasoningEffort::Medium,
            tier,
            "Service tier test preamble",
            SESSION_ID,
            &crate::router::profile_cache_key(SESSION_ID, &profile),
        )
        .await
        .unwrap();
        provider.recovery = fast_recovery_policy(3);
        let parts = parts();
        let initial = provider
            .complete(parts.request(), discard_updates())
            .await
            .unwrap()
            .into_record();
        let next_prompt = Message::user("Follow-up");
        let mut request = parts.request();
        request.input.push(initial.model_request_item());
        request.input.push(ModelRequestItem::message(&next_prompt));
        provider.complete(request, discard_updates()).await.unwrap();
        server.await.unwrap();
    }
}
