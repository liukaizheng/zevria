//! Paid, opt-in cache refreshes scoped to one streaming Messages attempt.
use super::{AnthropicProvider, PreparedRequest};
use std::time::Duration;
use tokio::{sync::oneshot, time::Instant};
use zevria_anthropic::usage::Usage;

const LEAD: Duration = Duration::from_secs(40);
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

impl AnthropicProvider {
    pub(super) async fn keep_cache_warm(
        &self,
        prepared: &PreparedRequest,
        mut sent_at: Instant,
        ready: oneshot::Receiver<Usage>,
        attempt: usize,
        count: &mut usize,
    ) {
        let Ok(initial) = ready.await else { return };
        let ttl = self.endpoint.prompt_cache_ttl.duration();
        // Some gateways report all zeros at message_start. In that case judge
        // the first refresh by its own usage, not by the missing initial count.
        let mut expected = initial
            .cache_read_input_tokens
            .saturating_add(initial.cache_creation_input_tokens);
        loop {
            let expires = sent_at + ttl;
            tokio::time::sleep_until(expires - LEAD).await;
            let start = Instant::now();
            if start >= expires {
                // Late first event or suspended machine: don't pay to refill a cold cache.
                return;
            }
            let deadline = expires.min(start + TIMEOUT);
            let result =
                tokio::time::timeout_at(deadline, self.refresh_once(prepared, deadline, count))
                    .await
                    .unwrap_or_else(|_| Err("timeout".into()));
            let (dispatch, usage) = match result {
                Ok(result) => result,
                Err(reason) => {
                    tracing::warn!(provider=%self.profile.provider, model=%self.profile.model,
                        attempt, keepalive_count=*count, %reason, "Anthropic cache keepalive stopped");
                    return;
                }
            };
            let read = usage.cache_read_input_tokens;
            let hit = read > 0
                && read >= expected
                && read >= usage.input_tokens
                && usage.cache_creation_input_tokens == 0
                && usage.output_tokens == 0;
            tracing::info!(provider=%self.profile.provider, model=%self.profile.model,
                attempt, keepalive_index=*count, cache_ttl_seconds=ttl.as_secs(),
                elapsed_ms=start.elapsed().as_millis() as u64, input_tokens=usage.input_tokens,
                cache_read=read, cache_creation=usage.cache_creation_input_tokens,
                output_tokens=usage.output_tokens, hit, "Anthropic cache keepalive completed");
            if !hit {
                return;
            }
            expected = read;
            sent_at = dispatch;
        }
    }

    // Independent of completion recovery and its progress/idle watchdog. Get a
    // current credential, but never replay this POST, even on a 401.
    async fn refresh_once(
        &self,
        prepared: &PreparedRequest,
        deadline: Instant,
        count: &mut usize,
    ) -> Result<(Instant, Usage), String> {
        let lease = self
            .endpoint
            .api_key
            .current(&self.profile.provider)
            .await
            .map_err(|_| "credential")?;
        let request = self
            .authenticated_request(self.url.clone(), &lease)
            .header("accept", "application/json")
            .json(&prepared.keepalive_body());
        let dispatch = Instant::now();
        if dispatch >= deadline {
            return Err("timeout".into());
        }
        *count += 1;
        let mut response = request.send().await.map_err(|_| "transport")?;
        if !response.status().is_success() {
            return Err(format!("http_{}", response.status().as_u16()));
        }
        // Never publish or log the body, including unexpected model output.
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "transport")? {
            if chunk.len() > MAX_RESPONSE_BYTES - bytes.len() {
                return Err("oversized_response".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut message: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| "invalid_json")?;
        if message["stop_reason"] != "max_tokens"
            || !message["content"].as_array().is_some_and(Vec::is_empty)
            || !message["usage"]["output_tokens"].is_u64()
        {
            return Err("unexpected_response".into());
        }
        let usage = serde_json::from_value(message["usage"].take()).map_err(|_| "invalid_usage")?;
        Ok((dispatch, usage))
    }
}
