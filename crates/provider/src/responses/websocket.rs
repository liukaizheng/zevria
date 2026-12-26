//! Responses WebSocket dispatch, framing and socket reuse.
use crate::diagnostics::Diagnostics;
use crate::recovery::{AttemptError, AttemptProgress, ProgressClock, RecoveryPolicy};
use rig_core::error::ProviderError as CompletionError;
use tokio_tungstenite::tungstenite::Message as WebSocketMessage;
use zevria_model::ModelResponse;
use zevria_session_api::ProgressReporter;
use zevria_session_api::event::NetworkStatus;

use crate::{
    accumulator::AttemptState,
    connection::{OpenAiProvider, OpenAiTransport, log_identifier},
    protocol::websocket_message_to_text,
    websocket_session::{OpenAiWebSocketInbound, OpenAiWebSocketTerminalCategory},
};

use super::continuation::{Transmission, full_transmission, select_transmission};
use super::driver::{DriverContext, DriverTransport, ResponseDriver, run_with_attempt_stream};
use super::errors::WebSocketDisconnected;
use super::prepare::PreparedRequest;

pub(super) async fn send_prepared_request(
    prepared: &PreparedRequest,
    transmission: &Transmission<'_>,
    openai: &mut OpenAiProvider,
    send_timeout: std::time::Duration,
) -> Result<(), AttemptError> {
    let payload = serde_json::to_string(&super::serialize::RequestBody::websocket(
        prepared,
        transmission.input,
        transmission.previous_response_id.as_deref(),
    )?)
    .map_err(CompletionError::from)?;

    tracing::info!(
        transport = OpenAiTransport::WebSocket.as_str(),
        mode = transmission.mode.as_str(),
        socket_generation = openai.responses_transport.ws.socket_generation,
        history_message_count = prepared.history_message_count,
        complete_input_item_count = prepared.full_input.len(),
        transmitted_input_item_count = transmission.input.len(),
        replay_source = prepared.replay_source.as_str(),
        websocket_connection_request_id = ?openai.responses_transport.ws.websocket_connection_request_id.as_deref().map(log_identifier),
        prompt_cache_key_fingerprint = ?openai.transmitted_prompt_cache_key_fingerprint(),
        "OpenAI websocket request"
    );
    Diagnostics::transmission(
        prepared,
        openai,
        transmission.mode.as_str(),
        transmission.input.len(),
        transmission.previous_response_id.as_deref(),
        transmission.full_reason,
        Some(payload.as_bytes()),
    );
    let ws = &mut openai.responses_transport.ws;
    match tokio::time::timeout(
        send_timeout,
        ws.session.send(WebSocketMessage::text(payload)),
    )
    .await
    {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            let category = OpenAiWebSocketTerminalCategory::SendError;
            ws.retire(category, "send_error");
            Err(WebSocketDisconnected::new("sending the request", error, category).into())
        }
        Err(_) => {
            let category = OpenAiWebSocketTerminalCategory::SendTimeout;
            ws.retire(category, "send_timeout");
            Err(WebSocketDisconnected::without_source(
                "waiting for the request send to be acknowledged",
                category,
            )
            .into())
        }
    }
}

/// Orthogonal to retryability: a terminal error can leave a clean socket,
/// while a non-retryable decode error must retire it.
pub(super) enum ResponseBoundary {
    Unknown,
    Rejected,
    Terminal,
}

pub(super) async fn run_model_request(
    prepared: &PreparedRequest,
    openai: &mut OpenAiProvider,
    state: &mut AttemptState,
    progress: &ProgressReporter,
    policy: &RecoveryPolicy,
    attempt_progress: AttemptProgress<'_>,
) -> Result<ModelResponse, AttemptError> {
    run_with_attempt_stream(prepared, openai, state, progress, async |openai, state| {
        state.reset_result();
        let mut telemetry = crate::telemetry::RequestTelemetry::new();
        let transmission = if std::mem::take(&mut state.stale_replay) {
            full_transmission(prepared)
        } else {
            select_transmission(prepared, openai)
        };
        let mut driver = ResponseDriver::new(DriverTransport::WebSocket {
            request_mode: transmission.mode,
            socket_generation: openai.responses_transport.ws.socket_generation,
            previous_response: transmission.previous_response_id.is_some(),
        });
        send_prepared_request(prepared, &transmission, openai, policy.send_timeout).await?;
        attempt_progress
            .status(NetworkStatus::AwaitingResponse)
            .await;
        let mut clock = ProgressClock::new(policy, attempt_progress);
        let result = receive_response(
            &mut driver,
            DriverContext {
                openai,
                state,
                prepared,
                progress,
                telemetry: &mut telemetry,
                clock: &mut clock,
            },
        )
        .await;

        // All post-send exits pass here, including framing and accumulator
        // errors. Never rely on draining the pump: queued frames can lack IDs.
        let ws = &mut openai.responses_transport.ws;
        let id = driver.response_progress.into_response_id();
        match (driver.boundary, id.as_deref()) {
            (ResponseBoundary::Terminal, Some(id)) => {
                if result.is_err() {
                    ws.invalidate_continuation("response_failed");
                }
                if !ws.finished.record(id) {
                    ws.retire(
                        OpenAiWebSocketTerminalCategory::PumpStopped,
                        "response_history_full",
                    );
                }
            }
            (ResponseBoundary::Rejected, _) => {}
            _ => ws.retire(
                OpenAiWebSocketTerminalCategory::PumpStopped,
                "unknown_response_boundary",
            ),
        }
        if result.is_err() {
            // This exclusion also crosses a reconnect within one complete().
            state.response_ids.extend(id);
            state.reset_result();
        }
        result
    })
    .await
}

async fn receive_response(
    driver: &mut ResponseDriver<'_>,
    mut ctx: DriverContext<'_, '_>,
) -> Result<ModelResponse, AttemptError> {
    loop {
        let session = &mut ctx.openai.responses_transport.ws.session;
        let inbound = ctx
            .state
            .next_event(ctx.clock.next(session.next()), ctx.progress)
            .await
            .inspect_err(|_| {
                session.terminate(OpenAiWebSocketTerminalCategory::ResponseIdleTimeout)
            })?;
        let message = match inbound {
            None => {
                let category = session
                    .terminal_status()
                    .unwrap_or(OpenAiWebSocketTerminalCategory::PumpStopped);
                return Err(WebSocketDisconnected::from_terminal(
                    "waiting for the turn to finish",
                    category,
                )
                .into());
            }
            Some(OpenAiWebSocketInbound::Error(error)) => {
                let category = session
                    .terminal_status()
                    .unwrap_or(OpenAiWebSocketTerminalCategory::ReadError);
                session.terminate(category);
                return Err(
                    WebSocketDisconnected::new("reading the response", error, category).into(),
                );
            }
            Some(OpenAiWebSocketInbound::Message(message)) => message,
        };
        if let WebSocketMessage::Close(frame) = &message {
            let reason = frame
                .as_ref()
                .map(|frame| frame.reason.to_string())
                .unwrap_or_default();
            let category = OpenAiWebSocketTerminalCategory::CloseFrame;
            session.terminate(category);
            let action = "reading the response (the server closed the connection)";
            let error = if reason.is_empty() {
                WebSocketDisconnected::without_source(action, category)
            } else {
                WebSocketDisconnected::from_server_reason(action, reason, category)
            };
            return Err(error.into());
        }
        let Some(message) = websocket_message_to_text(&message)? else {
            continue;
        };
        if message.trim().is_empty() || message.trim() == "[DONE]" {
            continue;
        }
        let raw = serde_json::from_str(message).map_err(CompletionError::from)?;
        if let Some(response) = driver.process(&mut ctx, raw, message.len()).await? {
            return Ok(response);
        }
    }
}
