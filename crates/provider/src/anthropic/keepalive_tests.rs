use super::*;
use std::time::Duration;
use tokio::time::timeout;
use zevria_anthropic::PromptCacheTtl::{self, FiveMinutes, OneHour};
use zevria_model::ModelResponse;

// Advance only the long waits. Let real loopback I/O run on a resumed clock
// so Tokio doesn't auto-advance through a network deadline while awaiting TCP.
async fn advance(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

struct Fixture {
    listener: TcpListener,
    stream: TcpStream,
    original: CapturedHttpRequest,
    task: tokio::task::JoinHandle<anyhow::Result<ModelResponse>>,
}

impl Fixture {
    async fn open(ttl: Option<PromptCacheTtl>, idle: u64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut profile = profile(format!(
            "http://{}/v1/messages",
            listener.local_addr().unwrap()
        ));
        let ProfileProtocol::Anthropic { endpoint, .. } = &mut profile.protocol else {
            unreachable!()
        };
        if let Some(ttl) = ttl {
            let endpoint = std::sync::Arc::make_mut(endpoint);
            endpoint.prompt_cache_keepalive = true;
            endpoint.prompt_cache_ttl = ttl;
        }
        let mut provider = runtime(&profile);
        provider.recovery.response_idle_timeout = Duration::from_secs(idle);
        let task = tokio::spawn(async move {
            provider
                .complete(request(&Message::user("hello")), discard_updates())
                .await
        });
        let (stream, original) = Self::accept_main(&listener).await;
        Self {
            listener,
            stream,
            original,
            task,
        }
    }

    async fn accept_main(listener: &TcpListener) -> (TcpStream, CapturedHttpRequest) {
        let (mut stream, _) = timeout(Duration::from_secs(3), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let original = receive_http_json(&mut stream).await;
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"type\":\"ping\"}\n\n").await.unwrap();
        (stream, original)
    }

    async fn begin(&mut self) {
        // A real gateway sends placeholders until message_delta.
        let start = json!({"type":"message_start","message":{"model":"served-model", "content":[], "usage":{"input_tokens":0, "cache_read_input_tokens":0, "cache_creation_input_tokens":0}}});
        self.stream
            .write_all(sse_data(start.to_string()).as_bytes())
            .await
            .unwrap();
        self.quiet().await;
    }

    async fn quiet(&self) {
        assert!(
            timeout(Duration::from_millis(25), self.listener.accept())
                .await
                .is_err(),
            "unexpected extra request"
        );
    }

    async fn probe(&self) -> TcpStream {
        let (mut stream, _) = timeout(Duration::from_secs(3), self.listener.accept())
            .await
            .expect("missing keepalive")
            .unwrap();
        let ping = receive_http_json(&mut stream).await;
        let mut expected = self.original.body.clone();
        expected["stream"] = false.into();
        expected["max_tokens"] = 0.into();
        assert_eq!(ping.body, expected);
        let headers = ping.headers.to_ascii_lowercase();
        for header in [
            "post /v1/messages ",
            "accept: application/json",
            "x-api-key: test-secret",
            "x-session-id: session-1",
            "gateway-beta",
            "anthropic-version: 2026-10-21",
        ] {
            assert!(headers.contains(header), "{header}");
        }
        stream
    }

    async fn finish(mut self) {
        let body = answer();
        let (_, remaining) = body.split_once("\n\n").unwrap();
        self.stream.write_all(remaining.as_bytes()).await.unwrap();
        let response = timeout(Duration::from_secs(3), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let usage = response.usage.unwrap();
        assert_eq!(
            (usage.cached_tokens, usage.input_tokens, usage.output_tokens),
            (0, 0, 4)
        );
        assert_eq!(
            response.record().provider_replay().unwrap().items[0]["text"],
            "hello"
        );
    }
}

async fn assert_closed(stream: &mut TcpStream) {
    let mut buf = [0u8; 1];
    assert!(matches!(
        timeout(Duration::from_secs(2), stream.read(&mut buf))
            .await
            .unwrap(),
        Ok(0) | Err(_)
    ));
}

fn hit() -> Value {
    json!({"content":[], "stop_reason":"max_tokens", "usage":{"input_tokens":2, "cache_read_input_tokens":1817, "output_tokens":0}})
}

#[tokio::test]
async fn timer_uses_request_start_and_renewal_start_not_response_times() {
    for (ttl, delay) in [(FiveMinutes, 260), (OneHour, 3560)] {
        let mut test = Fixture::open(Some(ttl), 8000).await;
        let marker = &test.original.body["system"][0]["cache_control"];
        assert_eq!(marker["type"], "ephemeral");
        assert_eq!(
            marker.get("ttl").and_then(Value::as_str),
            (ttl == OneHour).then_some("1h")
        );
        // Headers and SSE pings alone cannot authorize a keepalive.
        test.quiet().await;
        advance(10).await;
        test.begin().await;
        advance(delay - 11).await;
        test.quiet().await;
        advance(1).await;
        let mut first = test.probe().await;
        advance(6).await;
        send_http_response(&mut first, "200 OK", "application/json", hit().to_string()).await;
        test.quiet().await;
        advance(delay - 7).await;
        test.quiet().await;
        advance(1).await;
        let mut pending = test.probe().await;
        // The primary SSE must finish without waiting for the stalled refresh.
        test.finish().await;
        assert_closed(&mut pending).await;
    }
}

#[tokio::test]
async fn disabled_short_late_or_unstarted_streams_never_refresh() {
    for (ttl, begin, seconds) in [
        (None, true, 260),
        (Some(FiveMinutes), true, 40),
        (Some(FiveMinutes), false, 260),
        (Some(FiveMinutes), true, 305),
    ] {
        let mut test = Fixture::open(ttl, 900).await;
        if begin {
            test.begin().await;
        } else {
            test.quiet().await;
        }
        advance(seconds).await;
        test.quiet().await;
        test.task.abort();
        assert!(test.task.await.unwrap_err().is_cancelled());
        advance(260).await;
        assert!(
            timeout(Duration::from_millis(25), test.listener.accept())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn unsuccessful_keepalive_stops_without_retry_or_main_stream_failure() {
    let mut miss = hit();
    miss["usage"]["cache_read_input_tokens"] = 0.into();
    miss["usage"]["cache_creation_input_tokens"] = 1817.into();
    let mut partial = hit();
    partial["usage"]["cache_creation_input_tokens"] = 12000.into();
    let mut generated = hit();
    generated["usage"]["output_tokens"] = 1.into();
    for (status, body) in [
        ("400 Bad Request", String::new()),
        ("401 Unauthorized", String::new()),
        ("429 Too Many Requests", String::new()),
        ("500 Server Error", String::new()),
        ("200 OK", "malformed".into()),
        ("200 OK", miss.to_string()),
        ("200 OK", partial.to_string()),
        ("200 OK", generated.to_string()),
        ("stall", String::new()),
    ] {
        let mut test = Fixture::open(Some(FiveMinutes), 900).await;
        test.begin().await;
        advance(260).await;
        let mut ping = test.probe().await;
        if status == "stall" {
            advance(21).await;
            // Timing out the keepalive must release the connection.
            assert_closed(&mut ping).await;
            advance(239).await;
        } else {
            send_http_response(&mut ping, status, "application/json", body).await;
            test.quiet().await;
            advance(260).await;
        }
        test.quiet().await;
        test.finish().await;
    }
}

#[tokio::test]
async fn keepalive_does_not_extend_the_primary_idle_deadline() {
    let mut test = Fixture::open(Some(FiveMinutes), 270).await;
    test.begin().await;
    advance(260).await;
    let mut ping = test.probe().await;
    send_http_response(&mut ping, "200 OK", "application/json", hit().to_string()).await;
    test.quiet().await;
    advance(11).await;
    // Recovery may retry or exhaust its budget, but the original stream is dropped.
    assert_closed(&mut test.stream).await;
    test.task.abort();
}

#[tokio::test]
async fn retry_replaces_the_timer_and_cancellation_drops_the_inflight_request() {
    let mut test = Fixture::open(Some(FiveMinutes), 900).await;
    test.begin().await;
    advance(60).await;
    let overload = json!({"type":"error","error":{"type":"overloaded_error","message":"overload"}});
    test.stream
        .write_all(sse_data(overload.to_string()).as_bytes())
        .await
        .unwrap();
    let (stream, retry) = Fixture::accept_main(&test.listener).await;
    assert_eq!(retry.body, test.original.body);
    test.stream = stream;
    test.begin().await;
    advance(200).await; // First attempt would now be due.
    test.quiet().await;
    advance(60).await;
    let mut pending = test.probe().await;
    test.task.abort();
    assert!(test.task.await.unwrap_err().is_cancelled());
    assert_closed(&mut pending).await;
    assert_closed(&mut test.stream).await;
}
