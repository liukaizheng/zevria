//! Renderer-neutral model identity and accounting for one status surface.

use crate::session::{ConfiguredModelProfiles, SessionState};
use zevria_foundation::{ModelProfileRef, ModelRole, ReasoningLevel, ServiceTier};
use zevria_model::{ContextTokenSnapshot, TokenUsage};
use zevria_session_api::event::NetworkTransport;

/// An observed request attempt, not the state of a connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestTransport {
    Current(NetworkTransport),
    Last(NetworkTransport),
}

impl RequestTransport {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Current(NetworkTransport::WebSocket) => "WS",
            Self::Current(NetworkTransport::Http) => "HTTP",
            Self::Last(NetworkTransport::WebSocket) => "Last: WS",
            Self::Last(NetworkTransport::Http) => "Last: HTTP",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StatusSnapshot<'a> {
    pub role: ModelRole,
    pub profile: Option<&'a ModelProfileRef>,
    pub reasoning: Option<ReasoningLevel>,
    pub service_tier: Option<ServiceTier>,
    pub transport: Option<RequestTransport>,
    pub context: Option<&'a ContextTokenSnapshot>,
    pub response: Option<TokenUsage>,
}

impl<'a> StatusSnapshot<'a> {
    pub fn observe(
        session: &'a SessionState,
        configured: &'a ConfiguredModelProfiles,
        role: ModelRole,
    ) -> Self {
        let telemetry = session.telemetry(role);
        Self {
            role,
            profile: telemetry
                .authoritative_profile()
                .or_else(|| configured.get(role)),
            reasoning: session.reasoning(role),
            service_tier: session.service_tier(role),
            transport: session
                .current_transport(role)
                .map(RequestTransport::Current)
                .or_else(|| telemetry.last_transport.map(RequestTransport::Last)),
            context: telemetry.context(),
            response: telemetry.response().map(|response| response.usage()),
        }
    }

    pub fn transport_label(&self) -> Option<&'static str> {
        self.transport.map(RequestTransport::label)
    }

    /// Displayed context upper bound: the model's context window, falling back
    /// to `input_token_limit` only when `context_window_tokens` is zero.
    pub const fn context_limit(context: &ContextTokenSnapshot) -> u64 {
        if context.context_window_tokens > 0 {
            context.context_window_tokens
        } else {
            context.input_token_limit
        }
    }

    /// Context fill percentage relative to `limit`, or `None` when `limit == 0`.
    pub fn context_percent(tokens: u64, limit: u64) -> Option<f64> {
        (limit > 0).then(|| tokens as f64 * 100.0 / limit as f64)
    }

    /// Whether raw context usage strictly exceeds 80% of `limit`.
    pub const fn context_warning(tokens: u64, limit: u64) -> bool {
        limit > 0 && (tokens as u128) * 5 > (limit as u128) * 4
    }
}

/// Compact SI token count: raw below 1,000, then trimmed 1-decimal `k` / `M`.
///
/// Examples: `0`, `999`, `1k`, `12.3k`, `400.2k`, `403k`, `1M`, `2.5M`.
pub fn compact_token_count(count: u64) -> String {
    if count < 1_000 {
        return count.to_string();
    }
    let (divisor, suffix) = if count >= 999_950 {
        (1_000_000.0, "M")
    } else {
        (1_000.0, "k")
    };
    let rounded = format!("{:.1}", count as f64 / divisor);
    format!("{}{suffix}", rounded.strip_suffix(".0").unwrap_or(&rounded))
}

/// Format context telemetry values (without the `"Ctx "` prefix) in full and
/// compact forms: e.g. `("400.2k/1M (40.0%)", Some("40.0%"))`, or `("85k/0", None)`.
pub fn format_context_value(used: u64, limit: u64) -> (String, Option<String>) {
    let ratio = format!(
        "{}/{}",
        compact_token_count(used),
        compact_token_count(limit)
    );
    match StatusSnapshot::context_percent(used, limit) {
        Some(percent) => {
            let pct = format!("{percent:.1}%");
            (format!("{ratio} ({pct})"), Some(pct))
        }
        None => (ratio, None),
    }
}

/// Format cache telemetry values (without the `"Cache "` prefix) in full and
/// compact forms: e.g. `("99.1% (399.3k/403k)", "99.1%")`.
pub fn format_cache_value(usage: TokenUsage) -> (String, String) {
    let compact = format!("{:.1}%", usage.cached_percent());
    let full = format!(
        "{compact} ({}/{})",
        compact_token_count(usage.cached_tokens),
        compact_token_count(usage.input_tokens),
    );
    (full, compact)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zevria_model::ContextTokenSource;

    #[test]
    fn compact_token_count_formats_boundaries_with_trimmed_decimals_and_uppercase_m() {
        for (count, expected) in [
            (0, "0"),
            (83, "83"),
            (999, "999"),
            (1_000, "1k"),
            (1_200, "1.2k"),
            (12_345, "12.3k"),
            (41_000, "41k"),
            (200_000, "200k"),
            (399_300, "399.3k"),
            (400_200, "400.2k"),
            (403_000, "403k"),
            (999_949, "999.9k"),
            (999_950, "1M"),
            (1_000_000, "1M"),
            (1_250_000, "1.2M"),
            (2_460_000, "2.5M"),
        ] {
            assert_eq!(compact_token_count(count), expected, "count={count}");
        }
    }

    #[test]
    fn context_limit_prefers_context_window_and_falls_back_to_input_limit() {
        let mut snapshot = ContextTokenSnapshot {
            profile: ModelProfileRef::new("test", "model"),
            model_role: ModelRole::Build,
            projected_input_tokens: Some(10_000),
            known_input_tokens: 10_000,
            unresolved_media: Default::default(),
            source: ContextTokenSource::Exact,
            automatic_trigger: 80_000,
            input_token_limit: 936_000,
            context_window_tokens: 1_000_000,
        };
        assert_eq!(StatusSnapshot::context_limit(&snapshot), 1_000_000);
        snapshot.context_window_tokens = 0;
        assert_eq!(StatusSnapshot::context_limit(&snapshot), 936_000);
        snapshot.input_token_limit = 0;
        assert_eq!(StatusSnapshot::context_limit(&snapshot), 0);
    }

    #[test]
    fn context_warning_is_strictly_above_eighty_percent() {
        assert!(!StatusSnapshot::context_warning(80, 100));
        assert!(StatusSnapshot::context_warning(81, 100));
        assert!(!StatusSnapshot::context_warning(80_000, 100_000));
        assert!(StatusSnapshot::context_warning(80_001, 100_000));
        assert!(!StatusSnapshot::context_warning(80_000_000, 100_000_000));
        assert!(StatusSnapshot::context_warning(80_000_001, 100_000_000));
        assert!(!StatusSnapshot::context_warning(85_000, 0));
        assert!(!StatusSnapshot::context_warning(0, 0));
    }

    #[test]
    fn format_context_and_cache_values_match_full_and_compact_forms() {
        assert_eq!(
            format_context_value(400_200, 1_000_000),
            ("400.2k/1M (40.0%)".into(), Some("40.0%".into()))
        );
        assert_eq!(
            format_context_value(150, 100),
            ("150/100 (150.0%)".into(), Some("150.0%".into()))
        );
        assert_eq!(format_context_value(85_000, 0), ("85k/0".into(), None));

        let usage = TokenUsage {
            input_tokens: 403_000,
            cached_tokens: 399_300,
            output_tokens: 2_000,
            total_tokens: 405_000,
        };
        assert_eq!(
            format_cache_value(usage),
            ("99.1% (399.3k/403k)".into(), "99.1%".into())
        );

        let zero_input = TokenUsage {
            input_tokens: 0,
            cached_tokens: 100,
            output_tokens: 10,
            total_tokens: 10,
        };
        assert_eq!(
            format_cache_value(zero_input),
            ("0.0% (100/0)".into(), "0.0%".into())
        );
    }
}
