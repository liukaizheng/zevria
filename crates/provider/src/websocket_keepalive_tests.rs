//! Short-interval loopback coverage; never waits for the production default.
use super::*;
use std::time::Duration;

#[tokio::test]
async fn continuous_text_and_binary_progress_keeps_the_response_alive_but_not_the_ping_timer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut socket = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let _ = receive_json(&mut socket).await;
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        let mut pings = 0;
        let mut sequence = 0;
        while sequence < 40 {
            tokio::select! {
                _ = tick.tick() => {
                    sequence += 1;
                    let delta = output_text_delta("x", sequence).to_string();
                    let frame = if sequence % 2 == 0 {
                        WebSocketMessage::binary(delta.into_bytes())
                    } else {
                        WebSocketMessage::text(delta)
                    };
                    socket.send(frame).await.unwrap();
                }
                message = socket.next() => {
                    assert!(matches!(message, Some(Ok(WebSocketMessage::Ping(_)))));
                    pings += 1;
                }
            }
        }
        let mut completed = completed_event("active", "msg_test", &"x".repeat(40));
        completed["sequence_number"] = json!(sequence + 1);
        send_json(&mut socket, completed).await;
        pings
    });
    let (socket, _) = connect_async(&url).await.unwrap();
    let mut provider = test_session_with_pump(
        &url,
        OpenAiWebSocketSession::new(socket, Duration::from_millis(50)),
        None,
    );
    let policy = RecoveryPolicy {
        response_idle_timeout: Duration::from_millis(200),
        recovery_window: Duration::from_millis(250),
        stall_warning: Duration::from_millis(100),
        ..fast_recovery_policy(1)
    };
    run_turn_request_with_recovery(
        keepalive_request().request(),
        &mut provider,
        &mut AttemptState::default(),
        &discard_updates(),
        &policy,
    )
    .await
    .unwrap();
    assert_eq!(continuation_response_id(&provider), Some("active"));
    assert!(
        server.await.unwrap() >= 2,
        "expected pings before completion"
    );
}

#[tokio::test]
async fn successful_writes_and_matching_pongs_postpone_pings_until_cancelled() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let (client, mut server) = tokio::join!(connect_async(&url), async {
        accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap()
    });
    let mut session = OpenAiWebSocketSession::new(client.unwrap().0, Duration::from_millis(300));
    // Each gap is shorter than the interval, but two gaps cross the old deadline.
    let gap = Duration::from_millis(200);
    tokio::time::timeout(Duration::from_secs(3), async {
        assert!(tokio::time::timeout(gap, server.next()).await.is_err());
        let request = WebSocketMessage::text("request");
        session.send(request.clone()).await.unwrap();
        assert_eq!(server.next().await.unwrap().unwrap(), request);

        assert!(tokio::time::timeout(gap, server.next()).await.is_err());
        server
            .send(WebSocketMessage::Ping(vec![7].into()))
            .await
            .unwrap();
        assert_eq!(
            server.next().await.unwrap().unwrap(),
            WebSocketMessage::Pong(vec![7].into())
        );

        assert!(tokio::time::timeout(gap, server.next()).await.is_err());
        assert!(matches!(
            server.next().await,
            Some(Ok(WebSocketMessage::Ping(_)))
        ));
        session.terminate(OpenAiWebSocketTerminalCategory::LocalCancellation);
        assert!(matches!(
            server.next().await,
            None | Some(Err(_) | Ok(WebSocketMessage::Close(_)))
        ));
        assert_eq!(
            session.terminal_status(),
            Some(OpenAiWebSocketTerminalCategory::LocalCancellation)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn parked_socket_sends_keepalives_without_publishing_pongs_or_requiring_them() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let (observed, ready) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut socket = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        for _ in 0..3 {
            let message = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let WebSocketMessage::Ping(payload) = message else {
                panic!("expected client keepalive")
            };
            socket.send(WebSocketMessage::Pong(payload)).await.unwrap();
        }
        observed.send(()).unwrap();
        // Stop polling (and answering) here: missing pongs are not fatal in 1.2.
        let _ = released.await;
    });
    let (socket, _) = connect_async(&url).await.unwrap();
    let mut session = OpenAiWebSocketSession::new(socket, Duration::from_millis(15));
    ready.await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(75), session.next())
            .await
            .is_err()
    );
    assert_eq!(session.terminal_status(), None);
    release.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn zero_interval_disables_client_pings() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut socket = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(75), socket.next())
                .await
                .is_err()
        );
        socket
            .send(WebSocketMessage::text("ordinary event"))
            .await
            .unwrap();
    });
    let (socket, _) = connect_async(&url).await.unwrap();
    let mut session = OpenAiWebSocketSession::new(socket, Duration::ZERO);
    let event = tokio::time::timeout(Duration::from_secs(1), session.next())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(event, OpenAiWebSocketInbound::Message(WebSocketMessage::Text(text)) if text == "ordinary event")
    );
    server.await.unwrap();
}

fn keepalive_request() -> RequestParts {
    RequestParts {
        tools: zevria_model::ToolDeclarations::default(),
        forbid_tool_calls: false,
        prompt: Message::user("stream a response"),
        history: vec![],
        instructions: "stable".into(),
        allowed_tool_names: None,
    }
}

#[tokio::test]
async fn inbound_pongs_postpone_neither_keepalives_nor_the_response_watchdog() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut socket = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let _ = receive_json(&mut socket).await;
        let mut pings = 0;
        tokio::time::timeout(Duration::from_secs(1), async {
            let mut tick = tokio::time::interval(Duration::from_millis(5));
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        if socket.send(WebSocketMessage::Pong(Default::default())).await.is_err() {
                            break;
                        }
                    }
                    message = socket.next() => match message {
                        Some(Ok(WebSocketMessage::Ping(_))) => pings += 1,
                        _ => break,
                    }
                }
            }
        })
        .await
        .unwrap();
        pings
    });
    let (socket, _) = connect_async(&url).await.unwrap();
    let mut provider = test_session_with_pump(
        &url,
        OpenAiWebSocketSession::new(socket, Duration::from_millis(45)),
        None,
    );
    let policy = RecoveryPolicy {
        response_idle_timeout: Duration::from_millis(220),
        stall_warning: Duration::from_millis(25),
        ..fast_recovery_policy(1)
    };
    let result = run_turn_request_with_recovery(
        keepalive_request().request(),
        &mut provider,
        &mut AttemptState::default(),
        &discard_updates(),
        &policy,
    )
    .await;
    assert!(result.is_err(), "pongs are not model progress");
    assert_eq!(
        provider.responses_transport.ws.session.terminal_status(),
        Some(OpenAiWebSocketTerminalCategory::ResponseIdleTimeout)
    );
    assert!(
        server.await.unwrap() >= 2,
        "keepalives must have occurred during the response"
    );
}
