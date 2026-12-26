//! Responses errors responsibilities.
use crate::http::diagnostic_detail;
use crate::recovery::AttemptError;
use tokio_tungstenite::tungstenite::Error as WebSocketError;
use zevria_model::openai::ResponseStatus;
use zevria_model::{ModelInputTooLarge, RetryCategory};
use zevria_responses::wire::CompletionResponse as OpenAiCompletionResponse;

use crate::websocket_session::OpenAiWebSocketTerminalCategory;

/// Marks a turn that failed because a websocket connection was lost rather
/// than because the request itself was rejected — either our own transport, or
/// an upstream failure a relay reported in-band. The adapter uses this to
/// decide whether rebuilding the socket and replaying the prompt is worth
/// attempting.
#[derive(Debug)]
pub(crate) struct WebSocketDisconnected {
    pub(super) context: &'static str,
    pub(super) source: Option<WebSocketError>,
    pub(super) server_reason: Option<String>,
    pub(super) terminal_category: OpenAiWebSocketTerminalCategory,
}

impl WebSocketDisconnected {
    pub(super) fn new(
        context: &'static str,
        source: WebSocketError,
        terminal_category: OpenAiWebSocketTerminalCategory,
    ) -> Self {
        Self {
            context,
            source: Some(source),
            server_reason: None,
            terminal_category,
        }
    }

    pub(super) fn without_source(
        context: &'static str,
        terminal_category: OpenAiWebSocketTerminalCategory,
    ) -> Self {
        Self {
            context,
            source: None,
            server_reason: None,
            terminal_category,
        }
    }

    pub(super) fn from_server_reason(
        context: &'static str,
        server_reason: String,
        terminal_category: OpenAiWebSocketTerminalCategory,
    ) -> Self {
        Self {
            context,
            source: None,
            server_reason: Some(diagnostic_detail(&server_reason)),
            terminal_category,
        }
    }

    pub(super) fn from_terminal(
        context: &'static str,
        terminal: OpenAiWebSocketTerminalCategory,
    ) -> Self {
        Self::without_source(context, terminal)
    }
}

impl From<WebSocketDisconnected> for AttemptError {
    fn from(error: WebSocketDisconnected) -> Self {
        Self::retryable(error.terminal_category.retry_category(), error)
    }
}

impl std::fmt::Display for WebSocketDisconnected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The OpenAI websocket connection was lost while {}",
            self.context
        )?;
        if let Some(source) = &self.source {
            write!(f, ": {source}")?;
        }
        if let Some(reason) = &self.server_reason {
            write!(f, ": {reason}")?;
        }
        Ok(())
    }
}

impl std::error::Error for WebSocketDisconnected {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|source| source as &(dyn std::error::Error + 'static))
    }
}

/// Whether a failed turn was caused by a dropped websocket connection.
#[cfg(test)]
pub(crate) fn is_websocket_disconnect(error: &anyhow::Error) -> bool {
    error.downcast_ref::<WebSocketDisconnected>().is_some()
}

/// Return only a fixed diagnostic marker, never relay prefixes or account data.
/// A server-sent failure message can describe a dead transport rather
/// than a rejected request. Relays that proxy the Responses API report their
/// own upstream websocket dying in-band — for example gorilla/websocket's
/// "websocket: close 1006 (abnormal closure): unexpected EOF" — instead of
/// dropping our socket. Those turns are as recoverable as a local disconnect,
/// so they get the same reconnect-and-replay treatment. Anything else (quota,
/// context size, auth, ...) is a genuine rejection and must fail fast.
pub(crate) fn upstream_disconnect_marker(message: &str) -> Option<&'static str> {
    let message = message.to_ascii_lowercase();
    let markers = [
        "stream closed before response.completed",
        "close 1006",
        "abnormal closure",
        "unexpected eof",
        "connection reset",
        "connection closed",
        "peer closed connection",
        "closed upstream",
        "requires http replay",
        "broken pipe",
    ];
    if let Some(marker) = markers.into_iter().find(|marker| message.contains(marker)) {
        return Some(marker);
    }
    (message.contains("timed out")
        && ["upstream", "websocket", "connection"]
            .iter()
            .any(|marker| message.contains(marker)))
    .then_some("upstream transport timed out")
}

/// Whether a server error event says the chained `previous_response_id` no
/// longer exists server-side. OpenAI names the code
/// `previous_response_not_found`, but a relay may surface the same condition
/// under a generic code, so a clearly matching message is accepted too. A
/// false positive costs one full-history replay of a request that had
/// already failed — the same round trip a failed turn would force anyway.
pub(crate) fn error_reports_missing_previous_response(
    code: Option<&str>,
    message: Option<&str>,
) -> bool {
    if code == Some("previous_response_not_found") {
        return true;
    }
    let message = message.unwrap_or_default().to_ascii_lowercase();
    message.contains("previous response") || message.contains("no longer cached")
}

pub(super) fn error_reports_websocket_connection_limit(code: Option<&str>) -> bool {
    code == Some("websocket_connection_limit_reached")
}

/// Only known structured input-size codes are retry signals for core. In
/// particular output exhaustion, quota/auth failures and prose are not codes.
pub(super) fn input_size_code(code: Option<&str>) -> bool {
    matches!(code, Some("context_too_large" | "context_length_exceeded"))
}

pub(super) fn transient_response_code(code: Option<&str>) -> bool {
    matches!(code, Some("server_error" | "rate_limit_exceeded"))
}

fn classify_response_failure(size: bool, transient: bool, error: anyhow::Error) -> AttemptError {
    let error = classify_input_size(size, error);
    if !size && transient {
        AttemptError::retryable(RetryCategory::ResponseFailedTransient, error)
    } else {
        AttemptError::terminal(error)
    }
}

pub(super) fn response_attempt_error(
    error: AttemptError,
    request_id: &Option<String>,
) -> AttemptError {
    match error {
        AttemptError::Retryable {
            category, error, ..
        } => AttemptError::retryable_response(category, error, request_id),
        AttemptError::Terminal { error, .. } => AttemptError::terminal_response(error, request_id),
    }
}

pub(super) fn classify_input_size(size_rejection: bool, error: anyhow::Error) -> anyhow::Error {
    if size_rejection {
        ModelInputTooLarge::new(error).into()
    } else {
        error
    }
}

/// A token-window diagnostic is not proof that a completion never started:
/// terminal responses also carry `/error/code` or `/incomplete_details/reason`.
/// Use `validation_input_size_rejection` separately before authorizing replay.
pub(super) fn structured_input_size(value: &serde_json::Value) -> bool {
    input_size_code(
        value
            .pointer("/error/code")
            .and_then(serde_json::Value::as_str),
    ) || input_size_code(
        value
            .pointer("/incomplete_details/reason")
            .and_then(serde_json::Value::as_str),
    )
}

/// Validation-rejection evidence only. A non-success HTTP status does not
/// establish this: gateways can return already-accepted terminal responses under
/// 400/413/422. Response-envelope fields (including empty output/usage) veto the
/// proof even when a recognized validation error is also present. This is scoped
/// to protocol fields; never recursively guess evidence from diagnostic prose.
pub(super) fn validation_input_size_rejection(value: &serde_json::Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if object
        .get("type")
        .is_some_and(|kind| kind.as_str() != Some("error"))
    {
        return false;
    }
    if [
        "id",
        "response_id",
        "object",
        "status",
        "output",
        "usage",
        "incomplete_details",
        "response",
        "created_at",
        "completed_at",
    ]
    .iter()
    .any(|key| object.contains_key(*key))
    {
        return false;
    }
    let Some(error) = object.get("error").and_then(serde_json::Value::as_object) else {
        return false;
    };
    input_size_code(error.get("code").and_then(serde_json::Value::as_str))
        && error.get("type").is_none_or(|kind| {
            matches!(
                kind.as_str(),
                Some("invalid_request_error" | "context_length_exceeded" | "context_too_large")
            )
        })
}

pub(super) fn done_failure_error(
    response: &serde_json::Value,
    status: &ResponseStatus,
) -> AttemptError {
    let id = response
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("<missing response ID>");
    let detail = response
        .get("error")
        .filter(|value| !value.is_null())
        .or_else(|| response.get("incomplete_details"));
    let detail = detail.map(|value| value.to_string()).unwrap_or_default();
    let detail = diagnostic_detail(&detail);
    classify_response_failure(
        matches!(status, ResponseStatus::Failed | ResponseStatus::Incomplete)
            && structured_input_size(response),
        matches!(status, ResponseStatus::Failed)
            && transient_response_code(
                response
                    .pointer("/error/code")
                    .and_then(serde_json::Value::as_str),
            ),
        anyhow::anyhow!("OpenAI response {id} ended with status {status:?}: {detail}"),
    )
}

pub(super) fn response_failure_error(response: &OpenAiCompletionResponse) -> AttemptError {
    let detail = response
        .error
        .as_ref()
        .map(|error| format!("{}: {}", error.code, error.message))
        .or_else(|| {
            response
                .incomplete_details
                .as_ref()
                .map(|details| details.reason.clone())
        })
        .unwrap_or_else(|| "no failure details were provided".to_string());

    let detail = diagnostic_detail(&detail);
    classify_response_failure(
        matches!(
            response.status,
            ResponseStatus::Failed | ResponseStatus::Incomplete
        ) && (input_size_code(response.error.as_ref().map(|error| error.code.as_str()))
            || input_size_code(
                response
                    .incomplete_details
                    .as_ref()
                    .map(|details| details.reason.as_str()),
            )),
        matches!(response.status, ResponseStatus::Failed)
            && transient_response_code(response.error.as_ref().map(|error| error.code.as_str())),
        anyhow::anyhow!(
            "OpenAI response {} ended with status {:?}: {detail}",
            response.id,
            response.status
        ),
    )
}

#[derive(Debug)]
pub(super) struct StaleResponseId;
impl std::fmt::Display for StaleResponseId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("previous response is unavailable; replaying authoritative local input")
    }
}
impl std::error::Error for StaleResponseId {}
