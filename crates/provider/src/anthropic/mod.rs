//! Stateless Messages HTTP/SSE runtime. The codec owns all wire semantics;
//! this module owns credentials, deadlines, recovery and publication.
use crate::{
    AnthropicAuth, AnthropicEndpoint, AnthropicModelConfig, ProfileProtocol, ResolvedModelProfile,
    connection::{resolve_input_token_count_url_with_suffix, session_routing_headers},
    credential::{
        ApiKeyLease, CredentialRefresh, authenticated, rejected_after_refresh,
        response_unauthorized,
    },
    http::{bounded_http_error_body, retry_hint},
    recovery::{
        AttemptError, AttemptFailure, AttemptPlan, AttemptProgress, ProgressClock, Recovery,
        RecoveryDriver, RecoveryPolicy, run_recovery_loop,
    },
};
use bytes::Bytes;
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use zevria_model::RetryCategory;

mod history;
mod keepalive;
pub(crate) use history::HistoryCache;
use zevria_anthropic::{
    body::{self, PreparedRequest, RequestOptions},
    error::{ApiError, ErrorKind},
    project::ValidatedHistory,
    stream::{FinishedMessage, MessageAccumulator},
};
use zevria_foundation::{ModelProfileRef, ReasoningLevel, ServiceTier};
use zevria_model::{
    CompactResult, InputTokenCount, MessageRecord, ModelInputTooLarge, ModelRequest, ModelResponse,
};
use zevria_session_api::{
    CompactFuture, InputTokenCountFuture, ModelProvider, ProgressReporter, ProviderFuture,
    event::{NetworkStatus, NetworkTransport},
};

pub struct AnthropicProvider {
    profile: ModelProfileRef,
    endpoint: Arc<AnthropicEndpoint>,
    model: AnthropicModelConfig,
    reasoning_level: ReasoningLevel,
    preamble: String,
    http: reqwest::Client,
    url: reqwest::Url,
    count_url: Option<reqwest::Url>,
    count_unsupported: bool,
    pub(crate) recovery: RecoveryPolicy,
}
impl AnthropicProvider {
    pub(crate) fn validate_profile_settings(
        profile: &ResolvedModelProfile,
        level: ReasoningLevel,
        service_tier: Option<ServiceTier>,
        session_id: &str,
    ) -> anyhow::Result<HeaderMap> {
        let ProfileProtocol::Anthropic { endpoint, model } = &profile.protocol else {
            anyhow::bail!(
                "profile {} is not an anthropic.messages profile",
                profile.profile
            );
        };
        anyhow::ensure!(
            profile.reasoning_levels.contains(&level)
                && !matches!(level, ReasoningLevel::None | ReasoningLevel::Minimal),
            "reasoning level {level} is not configured for {}",
            profile.profile
        );
        crate::validate_service_tier(&profile.profile, &[], service_tier, "model")?;
        endpoint.validate(&profile.profile.provider)?;
        // The routing catalog already applied its configured compaction
        // percentage. Runtime setup revalidates absolute model constraints.
        model.validate(&profile.profile.provider, &profile.profile.model, 100)?;
        let url = reqwest::Url::parse(&endpoint.base_url)?;
        resolve_input_token_count_url_with_suffix(
            &url,
            &endpoint.input_token_count,
            "/count_tokens",
        )?;
        let mut headers = session_routing_headers(profile, session_id)?;
        headers.insert("anthropic-version", HeaderValue::from_static("2026-10-21"));
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        headers.insert("accept", HeaderValue::from_static("text/event-stream"));
        let betas = body::beta_headers(
            &endpoint.beta_headers,
            model.thinking_display,
            model.refusal_fallback,
            endpoint.compatibility.strict_thinking_binding,
            endpoint.compatibility.inline_tools && endpoint.compatibility.system_messages,
        );
        if !betas.is_empty() {
            headers.insert("anthropic-beta", HeaderValue::from_str(&betas)?);
        }
        Ok(headers)
    }
    pub(crate) fn unconnected(
        profile: &ResolvedModelProfile,
        level: ReasoningLevel,
        service_tier: Option<ServiceTier>,
        preamble: &str,
        session_id: &str,
    ) -> anyhow::Result<Self> {
        let headers = Self::validate_profile_settings(profile, level, service_tier, session_id)?;
        let ProfileProtocol::Anthropic { endpoint, model } = &profile.protocol else {
            unreachable!("validated Anthropic profile")
        };
        let recovery = RecoveryPolicy::from(&endpoint.network);
        let url = reqwest::Url::parse(&endpoint.base_url)?;
        let count_url = resolve_input_token_count_url_with_suffix(
            &url,
            &endpoint.input_token_count,
            "/count_tokens",
        )?;
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(recovery.connect_timeout)
            .build()?;
        Ok(Self {
            profile: profile.profile.clone(),
            endpoint: endpoint.clone(),
            model: model.clone(),
            reasoning_level: level,
            preamble: preamble.to_owned(),
            http,
            url,
            count_url,
            count_unsupported: false,
            recovery,
        })
    }
    pub(crate) fn set_reasoning_level(&mut self, level: ReasoningLevel) {
        self.reasoning_level = level;
    }
    fn prepare(
        &self,
        request: &ModelRequest<'_>,
        history: Option<&ValidatedHistory>,
    ) -> anyhow::Result<PreparedRequest> {
        body::build_with_history(
            request,
            &RequestOptions {
                target: &self.profile,
                max_tokens: self.model.max_output_tokens,
                prompt_cache_ttl: self.endpoint.prompt_cache_ttl,
                effort: self.reasoning_level,
                display: self.model.thinking_display,
                fallback: self.model.refusal_fallback,
                compatibility: &self.endpoint.compatibility,
                additional_params: &self.endpoint.additional_params,
            },
            history,
        )
    }
    fn authenticated_request(
        &self,
        url: reqwest::Url,
        lease: &ApiKeyLease,
    ) -> reqwest::RequestBuilder {
        let (name, value) = match self.endpoint.auth {
            AnthropicAuth::ApiKey => ("x-api-key", lease.expose().to_owned()),
            AnthropicAuth::Bearer => ("authorization", format!("Bearer {}", lease.expose())),
        };
        let mut value = HeaderValue::from_str(&value).expect("validated API key lease");
        value.set_sensitive(true);
        self.http.post(url).header(name, value)
    }

    async fn attempt(
        &self,
        prepared: &PreparedRequest,
        encoded_body: &Bytes,
        refresh: &mut CredentialRefresh,
        progress: AttemptProgress<'_>,
        request_start_deadline: Duration,
    ) -> Result<(FinishedMessage, Option<String>), (ApiError, Option<String>)> {
        let mut telemetry = crate::telemetry::RequestTelemetry::new();
        progress.status(NetworkStatus::Connecting).await;
        let (response, sent_at) = refresh
            .exchange(
                &self.endpoint.api_key,
                &self.profile.provider,
                |lease| async move {
                    let sent_at = tokio::time::Instant::now();
                    progress
                    .request_start(
                        &self.recovery,
                        request_start_deadline,
                        self.authenticated_request(self.url.clone(), &lease)
                            .header("content-type", "application/json")
                            .body(encoded_body.clone())
                            .send(),
                    )
                    .await
                    .map_err(|error| {
                        (
                            ApiError::with_source(
                                ErrorKind::Retryable(RetryCategory::RequestStartTimeout),
                                "Anthropic request-start deadline expired before response headers",
                                error,
                            ),
                            None,
                        )
                    })?
                    .map_err(|error| {
                        (
                            ApiError::with_source(
                                ErrorKind::Retryable(RetryCategory::Transport),
                                "Anthropic HTTP request failed",
                                error.without_url(),
                            ),
                            None,
                        )
                    })
                    .map(|response| (response, sent_at))
                },
                |result| {
                    result
                        .as_ref()
                        .ok()
                        .and_then(|(response, _)| response_unauthorized(response))
                },
            )
            .await
            .map_err(|error| {
                let kind = if error.is_transient() {
                    ErrorKind::Retryable(RetryCategory::CredentialHelper)
                } else {
                    ErrorKind::Terminal
                };
                (
                    ApiError::new(kind, format!("Anthropic credential helper failed: {error}")),
                    None,
                )
            })??;
        let request_id = response
            .headers()
            .get("request-id")
            .and_then(|id| id.to_str().ok())
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let hint = retry_hint(response.headers());
            let detail = tokio::time::timeout(
                self.recovery.send_timeout,
                bounded_http_error_body(response),
            )
            .await
            .unwrap_or_else(|_| "<error body timed out>".into());
            let mut error = zevria_anthropic::error::classify(
                status,
                &detail,
                None,
                hint.delay,
                hint.should_retry,
            );
            if status == 401 {
                error.kind = ErrorKind::Terminal;
                error.retry_after = None;
                if self.endpoint.api_key.is_refreshable() {
                    error.message = format!(
                        "{}: {}",
                        rejected_after_refresh(&self.profile.provider),
                        error.message
                    );
                }
            }
            return Err((error, request_id));
        }
        progress.status(NetworkStatus::AwaitingResponse).await;
        let mut events = response.bytes_stream().eventsource();
        let mut accumulator = MessageAccumulator::default();
        let mut clock = ProgressClock::new(&self.recovery, progress);
        let mut cadence = crate::streaming::StreamCadence::default();
        let (mut signal, ready) = self
            .endpoint
            .prompt_cache_keepalive
            .then(tokio::sync::oneshot::channel)
            .unzip();
        let stream = async {
            loop {
                let event = cadence
                    .next(clock.next(events.next()), || {
                        if let Some(message) = accumulator.preview() {
                            progress.reporter.stream_updated(message);
                        }
                    })
                    .await
                    .map_err(|e| {
                        (
                            ApiError::new(
                                ErrorKind::Retryable(RetryCategory::ResponseIdleTimeout),
                                e.to_string(),
                            ),
                            request_id.clone(),
                        )
                    })?;
                let Some(event) = event else {
                    break;
                };
                let event = event.map_err(|e| {
                    (
                        match e {
                            eventsource_stream::EventStreamError::Transport(error) => {
                                ApiError::with_source(
                                    ErrorKind::Retryable(RetryCategory::Stream),
                                    "Anthropic HTTP event stream failed",
                                    error.without_url(),
                                )
                            }
                            error => ApiError::with_source(
                                ErrorKind::Retryable(RetryCategory::Stream),
                                "Anthropic HTTP event stream failed",
                                error,
                            ),
                        },
                        request_id.clone(),
                    )
                })?;
                if event.data.trim().is_empty() {
                    continue;
                }
                telemetry.observe_event();
                let advanced = accumulator
                    .push(&event.data)
                    .map_err(|e| (e, request_id.clone()))?;
                if advanced {
                    // The first accepted message_start, not HTTP headers, pings or a
                    // nonzero usage count, makes the prefix available for reuse.
                    if let Some(signal) = signal.take() {
                        let _ = signal.send(accumulator.usage);
                    }
                    clock.advanced(tokio::time::Instant::now()).await;
                    cadence.mark_dirty();
                    if cadence.take_due(accumulator.is_stopped())
                        && let Some(message) = accumulator.preview()
                    {
                        progress.reporter.stream_updated(message);
                    }
                }
                if accumulator.is_stopped() {
                    break;
                }
            }
            Ok::<(), (ApiError, Option<String>)>(())
        };
        let mut keepalive_count = 0;
        let stream_result = if let Some(ready) = ready {
            // Poll the same SSE future across all refreshes. No spawned task can
            // outlive this attempt, even on a dropped or retried completion.
            tokio::pin!(stream);
            tokio::select! {
                biased;
                result = &mut stream => result,
                () = self.keep_cache_warm(prepared, sent_at, ready, progress.attempt, &mut keepalive_count) => stream.await,
            }
        } else {
            stream.await
        };
        if cadence.take_due(true)
            && let Some(message) = accumulator.preview()
        {
            progress.reporter.stream_updated(message);
        }
        stream_result?;
        if accumulator.is_stopped() {
            let transformations = accumulator.input_transformations();
            if !transformations.is_null()
                && transformations != &json!([])
                && transformations != &json!({})
            {
                tracing::warn!(provider=%self.profile.provider, input_transformations=%transformations, "Anthropic transformed the input");
            }
            tracing::info!(provider=%self.profile.provider, model=%self.profile.model,
                transport="http", served_model=%accumulator.served_model, stop_reason=?accumulator.stop_reason(),
                request_ms=telemetry.request_ms(), first_event_ms=?telemetry.first_event_ms(),
                tool_uses=accumulator.tool_uses(),
                upstream_request_id=?request_id, input_tokens=accumulator.usage.input_tokens,
                cache_creation=accumulator.usage.cache_creation_input_tokens, cache_read=accumulator.usage.cache_read_input_tokens,
                output_tokens=accumulator.usage.output_tokens, stripped_thinking_turns=prepared.stripped_thinking_turns,
                replay_source=prepared.replay_source, cache_ttl_seconds=self.endpoint.prompt_cache_ttl.duration().as_secs(),
                keepalive_count, "Anthropic terminal response");
        }
        accumulator
            .finish(self.profile.clone(), Some(prepared.prefix_binding.clone()))
            .map(|finished| (finished, request_id.clone()))
            .map_err(|e| (e, request_id))
    }
    #[tracing::instrument(skip_all, fields(profile = %self.profile))]
    pub(crate) async fn run(
        &mut self,
        request: ModelRequest<'_>,
        progress: ProgressReporter,
        history: Option<Arc<ValidatedHistory>>,
    ) -> anyhow::Result<ModelResponse> {
        let prepared = self.prepare(&request, history.as_deref())?;
        drop(history);
        let encoded_body = Bytes::from(serde_json::to_vec(&prepared.body)?);
        let mut driver = MessagesRecovery {
            provider: self,
            progress: &progress,
            prepared,
            encoded_body,
            refresh: CredentialRefresh::default(),
            stripped_retry: false,
        };
        run_recovery_loop(
            &self.recovery,
            Some(&progress),
            &self.profile.provider,
            &mut driver,
        )
        .await
    }
    pub(crate) fn count_with_history<'a>(
        &'a mut self,
        request: ModelRequest<'a>,
        history: Option<Arc<ValidatedHistory>>,
    ) -> InputTokenCountFuture<'a> {
        Box::pin(async move {
            let Some(url) = self.count_url.clone().filter(|_| !self.count_unsupported) else {
                return Ok(InputTokenCount::Unsupported);
            };
            let prepared = self.prepare(&request, history.as_deref())?;
            let body = Bytes::from(serde_json::to_vec(&body::count_tokens_body(
                &prepared.body,
            ))?);
            let timeout =
                Duration::from_secs(self.endpoint.input_token_count.request_timeout_seconds);
            let (response, deadline) = authenticated(
                &self.endpoint.api_key,
                &self.profile.provider,
                |lease| {
                    let request = self
                        .authenticated_request(url.clone(), &lease)
                        .header("accept", "application/json")
                        .header("content-type", "application/json")
                        .body(body.clone())
                        .send();
                    async move {
                        let deadline = tokio::time::Instant::now() + timeout;
                        let response = tokio::time::timeout_at(deadline, request)
                            .await
                            .map_err(|_| {
                                anyhow::anyhow!("Anthropic count_tokens request timed out")
                            })?
                            .map_err(reqwest::Error::without_url)?;
                        Ok::<_, anyhow::Error>((response, deadline))
                    }
                },
                |result| {
                    result
                        .as_ref()
                        .ok()
                        .and_then(|(response, _)| response_unauthorized(response))
                },
            )
            .await??;
            tokio::time::timeout_at(deadline, async {
                if matches!(response.status().as_u16(), 404 | 405 | 501) {
                    self.count_unsupported = true;
                    return Ok(InputTokenCount::Unsupported);
                }
                if !response.status().is_success() {
                    let status = response.status().as_u16();
                    let request_id = response
                        .headers()
                        .get("request-id")
                        .and_then(|id| id.to_str().ok())
                        .map(str::to_owned);
                    let detail = bounded_http_error_body(response).await;
                    let mut error = zevria_anthropic::error::classify(
                        status,
                        &detail,
                        request_id.as_deref(),
                        None,
                        None,
                    );
                    if status == 401 && self.endpoint.api_key.is_refreshable() {
                        error.kind = ErrorKind::Terminal;
                        error.message = format!(
                            "{}: {}",
                            rejected_after_refresh(&self.profile.provider),
                            error.message
                        );
                    }
                    // Counting-stage rejection is not a rejected completion and
                    // must never authorize completion replay.
                    return Err(error.into());
                }
                let value: Value = response.json().await?;
                Ok(InputTokenCount::Approximate(
                    value["input_tokens"].as_u64().ok_or_else(|| {
                        anyhow::anyhow!("Anthropic count_tokens response omitted input_tokens")
                    })?,
                ))
            })
            .await
            .map_err(|_| anyhow::anyhow!("Anthropic count_tokens request timed out"))?
        })
    }
}
impl ModelProvider for AnthropicProvider {
    fn tool_append_preserves_prefix(&self, _target: &zevria_foundation::ModelProfileRef) -> bool {
        self.endpoint.compatibility.inline_tools && self.endpoint.compatibility.system_messages
    }
    fn application_prompt(&self) -> &str {
        &self.preamble
    }
    fn complete<'a>(
        &'a mut self,
        request: ModelRequest<'a>,
        progress: ProgressReporter,
    ) -> ProviderFuture<'a> {
        Box::pin(self.run(request, progress, None))
    }
    fn compact<'a>(&'a mut self, _request: ModelRequest<'a>) -> CompactFuture<'a> {
        Box::pin(async { Ok(CompactResult::Unsupported) })
    }
    fn count_input_tokens<'a>(
        &'a mut self,
        request: ModelRequest<'a>,
    ) -> InputTokenCountFuture<'a> {
        self.count_with_history(request, None)
    }
    fn reset(&mut self) {}
}

struct MessagesRecovery<'a> {
    provider: &'a AnthropicProvider,
    progress: &'a ProgressReporter,
    prepared: PreparedRequest,
    encoded_body: Bytes,
    refresh: CredentialRefresh,
    stripped_retry: bool,
}

impl RecoveryDriver for MessagesRecovery<'_> {
    type Output = ModelResponse;

    async fn attempt<'a>(
        &'a mut self,
        plan: AttemptPlan,
        recovery: &'a Recovery<'a>,
    ) -> Result<ModelResponse, AttemptError> {
        let attempt_progress = AttemptProgress {
            reporter: self.progress,
            recovery,
            attempt: plan.attempt,
            transport: NetworkTransport::Http,
        };
        attempt_progress.status(NetworkStatus::AttemptStarted).await;
        match self
            .provider
            .attempt(
                &self.prepared,
                &self.encoded_body,
                &mut self.refresh,
                attempt_progress,
                plan.request_start_deadline,
            )
            .await
        {
            Ok((finished, _)) => {
                let usage = finished.usage.canonical();
                Ok(
                    ModelResponse::from_record(MessageRecord::from_trusted_replay(finished.replay))
                        .with_usage(Some(usage)),
                )
            }
            Err((mut error, request_id)) => {
                self.progress.stream_cleared();
                let kind = error.kind;
                let pre_execution = error.pre_execution;
                let delay = error.retry_after;
                if let Some(id) = &request_id {
                    error.message.push_str(&format!(" (request-id: {id})"));
                }
                let error: anyhow::Error = error.into();
                let (category, server_delay) = match kind {
                    ErrorKind::InputTooLarge if plan.attempt == 1 && pre_execution => {
                        return Err(AttemptError::terminal(ModelInputTooLarge::pre_execution(
                            error,
                        )));
                    }
                    ErrorKind::InputTooLarge => {
                        return Err(AttemptError::terminal(ModelInputTooLarge::new(error)));
                    }
                    ErrorKind::RequestBodyTooLarge => {
                        return Err(AttemptError::terminal(
                            zevria_model::ModelRequestBodyTooLarge(error),
                        ));
                    }
                    ErrorKind::ThinkingBindingMismatch if !self.stripped_retry => {
                        (RetryCategory::ThinkingBindingMismatch, Some(Duration::ZERO))
                    }
                    ErrorKind::Retryable(category) => (category, delay),
                    _ => return Err(AttemptError::terminal(error)),
                };
                Err(AttemptError::Retryable {
                    category,
                    error,
                    server_delay,
                    upstream_request_id: request_id,
                })
            }
        }
    }

    fn before_retry(&mut self, failure: &AttemptFailure) -> anyhow::Result<()> {
        let prepared = &mut self.prepared;
        if failure.category == RetryCategory::ThinkingBindingMismatch {
            self.stripped_retry = true;
            tracing::warn!(provider=%self.provider.profile.provider, "Anthropic thinking binding mismatch; retrying once without historical thinking");
            // Existing one-time semantic repair, not transient recovery.
            prepared.stripped_thinking_turns += prepared.body["messages"]
                .as_array()
                .expect("prepared messages")
                .iter()
                .filter(|message| {
                    message["content"]
                        .as_array()
                        .expect("content")
                        .iter()
                        .any(zevria_anthropic::project::is_thinking)
                })
                .count();
            prepared.prefix_binding = zevria_anthropic::project::strip_thinking(&mut prepared.body);
            body::place_cache_breakpoints(
                &mut prepared.body,
                self.provider.endpoint.prompt_cache_ttl,
            );
            zevria_anthropic::project::validate_messages(
                prepared.body["messages"]
                    .as_array()
                    .expect("prepared messages"),
            )?;
            self.encoded_body = Bytes::from(serde_json::to_vec(&prepared.body)?);
        }
        Ok(())
    }
}
