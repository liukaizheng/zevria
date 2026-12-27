//! Provider-native response data retained for faithful request replay.

use std::collections::BTreeMap;

use crate::openai::{AssistantContent as OpenAiAssistantContent, Output, ReasoningSummary};
use anyhow::Context as _;
use zevria_content::{
    message::tool_call_from_wire_text,
    reasoning::{self, ReasoningContent},
};
use zevria_foundation::message::{AssistantContent, CallId, Message, Text, ToolCall, ToolFunction};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{
    ModelProfileRef,
    compaction::{
        ContextTokenEstimate, approximate_tokens_from_bytes, estimate_message_tokens,
        semantic_json_bytes,
    },
};

/// Provider tag used by OpenAI Responses transcript records.
pub const OPENAI_RESPONSES_PROVIDER: &str = "openai.responses";
pub const ANTHROPIC_MESSAGES_PROVIDER: &str = "anthropic.messages";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayProtocol {
    Responses,
    Anthropic,
}

impl ReplayProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Responses => OPENAI_RESPONSES_PROVIDER,
            Self::Anthropic => ANTHROPIC_MESSAGES_PROVIDER,
        }
    }
}
/// Current schema version for [`ProviderReplay`].
pub const PROVIDER_REPLAY_VERSION: u32 = 1;

/// An ordered provider-native output ledger attached to one assistant message.
///
/// The envelope is deliberately small and versioned. Items remain raw JSON in
/// storage; the canonical-message projection interprets known output shapes
/// while provider-specific and newly introduced fields survive persistence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderReplay {
    pub provider: String,
    pub version: u32,
    pub source_profile: ModelProfileRef,
    pub items: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_binding: Option<String>,
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static CANONICAL_DERIVATIONS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Scoped to this test thread, so unrelated/concurrent tests never participate.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn count_canonical_derivations<T>(run: impl FnOnce() -> T) -> (T, usize) {
    struct Reset(Option<usize>);
    impl Drop for Reset {
        fn drop(&mut self) {
            CANONICAL_DERIVATIONS.set(self.0);
        }
    }
    let _reset = Reset(CANONICAL_DERIVATIONS.replace(Some(0)));
    let result = run();
    (result, CANONICAL_DERIVATIONS.get().expect("active scope"))
}

/// An inseparable, validated provider response and its canonical message.
///
/// The only constructor derives the message from the consumed native ledger.
/// Cloning this value copies that established invariant without decoding again;
/// callers cannot supply independent halves or mutate either half.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayMessage {
    message: Message,
    replay: ProviderReplay,
}

impl ReplayMessage {
    pub fn new(replay: ProviderReplay) -> anyhow::Result<Self> {
        let message = replay.to_message()?;
        Ok(Self { message, replay })
    }

    pub fn message(&self) -> &Message {
        &self.message
    }

    pub fn replay(&self) -> &ProviderReplay {
        &self.replay
    }

    /// Move the canonical message into an owned consumer and drop the unused
    /// native ledger, without cloning either representation.
    pub fn into_message(self) -> Message {
        self.message
    }
}

/// Provider-neutral representation of a replay for a foreign profile.
/// Correlations map every original native tool handle to the deterministic
/// handle used by the portable assistant message.
#[derive(Debug, Clone, PartialEq)]
pub struct PortableReplayProjection {
    pub message: Option<Message>,
    pub tool_correlations: BTreeMap<String, String>,
}

impl ProviderReplay {
    /// Build the current OpenAI Responses replay envelope.
    pub fn openai_responses(
        source_profile: ModelProfileRef,
        items: Vec<serde_json::Value>,
    ) -> Self {
        Self {
            provider: OPENAI_RESPONSES_PROVIDER.to_string(),
            version: PROVIDER_REPLAY_VERSION,
            source_profile,
            items,
            prefix_binding: None,
        }
    }

    pub fn anthropic_messages(
        source_profile: ModelProfileRef,
        blocks: Vec<serde_json::Value>,
        prefix_binding: Option<String>,
    ) -> Self {
        Self {
            provider: ANTHROPIC_MESSAGES_PROVIDER.into(),
            version: PROVIDER_REPLAY_VERSION,
            source_profile,
            items: blocks,
            prefix_binding,
        }
    }

    pub fn protocol(&self) -> Option<ReplayProtocol> {
        match self.provider.as_str() {
            OPENAI_RESPONSES_PROVIDER => Some(ReplayProtocol::Responses),
            ANTHROPIC_MESSAGES_PROVIDER => Some(ReplayProtocol::Anthropic),
            _ => None,
        }
    }

    /// Ordered native calls and their aliases, including self-contained server
    /// calls (external=false). Compaction and adapters share these correlations.
    pub fn tool_call_handles(&self) -> impl Iterator<Item = ([Option<&str>; 2], bool)> {
        let protocol = self.protocol();
        self.items.iter().filter_map(move |item| {
            let kind = item["type"].as_str()?;
            let (handles, external) = match protocol? {
                ReplayProtocol::Responses if kind.ends_with("_call") => (
                    responses_tool_handles(item),
                    matches!(kind, "function_call" | "custom_tool_call"),
                ),
                ReplayProtocol::Anthropic if kind == "tool_use" => (
                    [item["id"].as_str().filter(|id| !id.is_empty()), None],
                    true,
                ),
                _ => return None,
            };
            (handles.iter().any(Option::is_some) || external).then_some((handles, external))
        })
    }

    /// Validate known shapes without building a canonical or portable message.
    pub fn validate_known_items(&self) -> anyhow::Result<()> {
        self.validate()
            .map_err(|reason| anyhow::anyhow!("invalid provider replay envelope: {reason}"))?;
        let protocol = self.protocol().expect("validated protocol");
        for (index, item) in self.items.iter().enumerate() {
            match protocol {
                ReplayProtocol::Anthropic => crate::anthropic::ContentBlock::validate_known(item)
                    .with_context(|| {
                    format!("invalid Anthropic content block at index {index}")
                })?,
                ReplayProtocol::Responses => {
                    Output::validate_known(item).with_context(|| {
                        format!("invalid OpenAI Responses output item at index {index}")
                    })?;
                    anyhow::ensure!(
                        item["type"] != "function_call" || item["call_id"] != "",
                        "OpenAI Responses function_call at index {index} had an empty call_id"
                    );
                }
            }
        }
        Ok(())
    }

    /// Validate the envelope before it is trusted as provider input.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.protocol().is_none() {
            return Err("unknown_provider");
        }
        if let Some(binding) = &self.prefix_binding
            && (self.protocol() != Some(ReplayProtocol::Anthropic)
                || binding.len() != 64
                || !binding
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        {
            return Err("invalid_prefix_binding");
        }
        if self.version != PROVIDER_REPLAY_VERSION {
            return Err("unsupported_version");
        }
        if self.source_profile.provider.trim().is_empty()
            || self.source_profile.model.trim().is_empty()
        {
            return Err("invalid_source_profile");
        }
        if self.items.is_empty() {
            return Err("empty_items");
        }
        if self.items.iter().any(|item| !item.is_object()) {
            return Err("invalid_item");
        }
        Ok(())
    }

    /// Native OpenAI items, when this is a valid current envelope.
    pub fn openai_responses_items(&self) -> Option<&[serde_json::Value]> {
        self.validate()
            .ok()
            .filter(|()| self.protocol() == Some(ReplayProtocol::Responses))
            .map(|()| self.items.as_slice())
    }

    /// Native items are safe only for the exact configured source profile.
    pub fn native_items_for(
        &self,
        target_profile: &ModelProfileRef,
        protocol: ReplayProtocol,
    ) -> anyhow::Result<Option<&[serde_json::Value]>> {
        self.validate()
            .map_err(|reason| anyhow::anyhow!("invalid provider replay envelope: {reason}"))?;
        Ok(
            (&self.source_profile == target_profile && self.protocol() == Some(protocol))
                .then_some(self.items.as_slice()),
        )
    }

    /// Derive a deterministic provider-neutral projection for a foreign
    /// profile. Visible text/refusals and function calls survive; reasoning,
    /// encrypted data, unknown output types, message IDs, and native output
    /// item IDs are deliberately omitted.
    pub fn portable_projection(&self) -> anyhow::Result<PortableReplayProjection> {
        self.validate()
            .map_err(|reason| anyhow::anyhow!("invalid provider replay envelope: {reason}"))?;

        if self.protocol() == Some(ReplayProtocol::Anthropic) {
            return self.anthropic_portable_projection();
        }
        let mut content = Vec::new();
        let mut tool_correlations = BTreeMap::new();
        for (index, item) in self.items.iter().enumerate() {
            match decode_responses_item(item, index)? {
                Some(Output::Message(message)) => content.extend(message.into_portable_content()),
                Some(Output::FunctionCall(function)) => {
                    let portable_id = portable_tool_call_id(
                        &self.source_profile,
                        &function.call_id,
                        &function.name,
                        function.arguments.as_str(),
                    );
                    tool_correlations.insert(function.call_id.clone(), portable_id.clone());
                    if !function.id.is_empty() {
                        tool_correlations.insert(function.id, portable_id.clone());
                    }
                    let id = CallId::from_wire(portable_id);
                    content.push(AssistantContent::ToolCall(ToolCall::new(
                        id,
                        ToolFunction::parse(function.name, function.arguments.as_str()),
                    )));
                }
                _ => {}
            }
        }

        let message = (!content.is_empty()).then_some(Message::from(content));
        Ok(PortableReplayProjection {
            message,
            tool_correlations,
        })
    }

    /// Derive the canonical assistant message represented by this replay.
    ///
    /// Native item order is authoritative. Unknown output-item types remain in
    /// the replay ledger but have no provider-neutral message representation.
    /// Known items are decoded strictly so a malformed native completion can
    /// never be persisted beside an independently assembled fallback message.
    pub fn to_message(&self) -> anyhow::Result<Message> {
        #[cfg(any(test, feature = "test-support"))]
        CANONICAL_DERIVATIONS.with(|count| {
            if let Some(value) = count.get() {
                count.set(Some(value + 1));
            }
        });
        self.validate()
            .map_err(|reason| anyhow::anyhow!("invalid provider replay envelope: {reason}"))?;

        if self.protocol() == Some(ReplayProtocol::Anthropic) {
            let mut content = Vec::new();
            for (index, item) in self.items.iter().enumerate() {
                if let Some(block) = decode_anthropic_block(item, index)? {
                    content.extend(block.canonical(item));
                }
            }
            anyhow::ensure!(
                !content.is_empty(),
                "provider replay contained no assistant content"
            );
            return Ok(Message::from(content));
        }
        let mut content = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            let Some(output) = decode_responses_item(item, index)? else {
                continue;
            };
            match output {
                Output::Message(message) => {
                    content.extend(message.content.into_iter().map(|block| match block {
                        OpenAiAssistantContent::OutputText(text) => {
                            // The portable conversion retains non-empty unknown
                            // output-text siblings in `additional_params`.
                            let AssistantContent::Text(text) =
                                OpenAiAssistantContent::OutputText(text).into()
                            else {
                                unreachable!("an output_text block must convert to canonical text")
                            };
                            AssistantContent::Text(text)
                        }
                        OpenAiAssistantContent::Refusal { refusal } => {
                            AssistantContent::Text(Text::new(refusal))
                        }
                    }));
                }
                Output::FunctionCall(function) => {
                    content.push(AssistantContent::ToolCall(tool_call_from_wire_text(
                        function.id,
                        function.call_id,
                        function.name,
                        function.arguments.as_str().to_owned(),
                    )));
                }
                Output::Reasoning {
                    id,
                    summary,
                    content: reasoning_text,
                    encrypted_content,
                    ..
                } => {
                    let reasoning_content =
                        canonical_reasoning_content(summary, reasoning_text, encrypted_content);
                    if !reasoning_content.is_empty() {
                        content.push(AssistantContent::Reasoning(reasoning::from_blocks(
                            Some(id),
                            reasoning_content,
                        )));
                    }
                }
                Output::Unknown(_) => {}
            }
        }

        if content.is_empty() {
            anyhow::bail!("provider replay contained no assistant content");
        }

        Ok(Message::from(content))
    }

    fn anthropic_portable_projection(&self) -> anyhow::Result<PortableReplayProjection> {
        use crate::anthropic::ContentBlock;
        let mut content = Vec::new();
        let mut tool_correlations = BTreeMap::new();
        for (index, item) in self.items.iter().enumerate() {
            let Some(block) = decode_anthropic_block(item, index)? else {
                continue;
            };
            match block {
                ContentBlock::Text { text, .. } => content.push(AssistantContent::text(text)),
                ContentBlock::ToolUse { id, name, input } => {
                    let portable = portable_tool_call_id(
                        &self.source_profile,
                        &id,
                        name.as_ref(),
                        &serde_json::to_string(&input)?,
                    );
                    tool_correlations.insert(id, portable.clone());
                    content.push(AssistantContent::ToolCall(ToolCall::new(
                        CallId::from_wire(portable),
                        ToolFunction::new(name, serde_json::Value::Object(input)),
                    )));
                }
                _ => {}
            }
        }
        Ok(PortableReplayProjection {
            message: (!content.is_empty()).then(|| Message::from(content)),
            tool_correlations,
        })
    }

    /// Estimate a replay-only ledger. Known Responses output shapes are
    /// reduced to visible payload; unknown future shapes fall back to their
    /// opaque-safe serialized representation so capacity remains
    /// conservative without charging for ciphertext length.
    pub fn replay_only_token_estimate(&self) -> ContextTokenEstimate {
        self.replay_only_token_estimate_with_policy(
            &zevria_foundation::image_accounting::ImageAccountingPolicy::Unresolved,
        )
    }
    pub fn replay_only_token_estimate_with_policy(
        &self,
        policy: &zevria_foundation::image_accounting::ImageAccountingPolicy,
    ) -> ContextTokenEstimate {
        let mut estimate = match self.protocol() {
            Some(ReplayProtocol::Anthropic) => {
                crate::media_accounting::anthropic_replay(&self.items, policy)
            }
            _ => crate::media_accounting::responses_replay(&self.items, policy),
        };
        estimate.payload_tokens = self
            .items
            .iter()
            .map(|item| {
                let bytes = match self.protocol() {
                    Some(ReplayProtocol::Anthropic) => anthropic_replay_item_payload_bytes(item),
                    _ => replay_item_payload_bytes(item),
                };
                bytes.map_or_else(
                    || match self.protocol() {
                        Some(ReplayProtocol::Anthropic) => {
                            crate::media_accounting::anthropic_replay(
                                std::slice::from_ref(item),
                                policy,
                            )
                            .payload_tokens
                        }
                        _ => {
                            crate::media_accounting::responses_replay(
                                std::slice::from_ref(item),
                                policy,
                            )
                            .payload_tokens
                        }
                    },
                    approximate_tokens_from_bytes,
                )
            })
            .fold(0_u64, u64::saturating_add);
        estimate
    }

    /// Canonical native estimate. Destination-aware callers must estimate the
    /// portable projection instead when crossing profiles (citations expand).
    pub fn canonical_token_estimate(&self) -> anyhow::Result<ContextTokenEstimate> {
        self.to_message()
            .map(|message| estimate_message_tokens(&message))
    }
}

pub fn responses_tool_handles(item: &serde_json::Value) -> [Option<&str>; 2] {
    ["id", "call_id"].map(|key| item[key].as_str().filter(|id| !id.is_empty()))
}

pub fn decode_responses_item(
    item: &serde_json::Value,
    index: usize,
) -> anyhow::Result<Option<Output>> {
    let output = Output::decode_known(item)
        .with_context(|| format!("invalid OpenAI Responses output item at index {index}"))?;
    if let Some(Output::FunctionCall(function)) = &output {
        anyhow::ensure!(
            !function.call_id.is_empty(),
            "OpenAI Responses function_call at index {index} had an empty call_id"
        );
    }
    Ok(output)
}

fn decode_anthropic_block(
    item: &serde_json::Value,
    index: usize,
) -> anyhow::Result<Option<crate::anthropic::ContentBlock>> {
    crate::anthropic::ContentBlock::decode_known(item)
        .with_context(|| format!("invalid Anthropic content block at index {index}"))
}

fn semantic_argument_bytes(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::String(value) => serde_json::from_str::<serde_json::Value>(value)
            .as_ref()
            .map_or(value.len(), semantic_json_bytes),
        value => semantic_json_bytes(value),
    }
}

fn visible_text_bytes(value: Option<&serde_json::Value>) -> usize {
    value
        .and_then(serde_json::Value::as_str)
        .map_or(0, str::len)
}

fn anthropic_replay_item_payload_bytes(item: &serde_json::Value) -> Option<usize> {
    let object = item.as_object()?;
    match object.get("type")?.as_str()? {
        "text" => Some(visible_text_bytes(object.get("text"))),
        "thinking" => {
            Some(visible_text_bytes(object.get("thinking")).saturating_add("[signature]".len()))
        }
        "redacted_thinking" => Some("[encrypted reasoning]".len()),
        "tool_use" => Some(
            visible_text_bytes(object.get("name"))
                .saturating_add(object.get("input").map_or(0, semantic_argument_bytes)),
        ),
        _ => None,
    }
}

fn replay_item_payload_bytes(item: &serde_json::Value) -> Option<usize> {
    let object = item.as_object()?;
    let kind = object.get("type")?.as_str()?;
    match kind {
        "message" => {
            let content = object.get("content")?.as_array()?;
            content.iter().try_fold(0_usize, |total, block| {
                let block = block.as_object()?;
                let bytes = match block.get("type")?.as_str()? {
                    "output_text" | "input_text" => visible_text_bytes(block.get("text")),
                    "refusal" => visible_text_bytes(block.get("refusal")),
                    "input_image" | "input_file" => 0,
                    _ => return None,
                };
                Some(total.saturating_add(bytes))
            })
        }
        "function_call" | "custom_tool_call" => Some(
            visible_text_bytes(object.get("name"))
                .saturating_add(object.get("arguments").map_or(0, semantic_argument_bytes)),
        ),
        "function_call_output" | "custom_tool_call_output" => {
            Some(object.get("output").map_or(0, |value| {
                if let Some(blocks) = value.as_array() {
                    blocks
                        .iter()
                        .map(|block| match block["type"].as_str() {
                            Some("input_image" | "input_file") => 0,
                            Some("input_text") => visible_text_bytes(block.get("text")),
                            _ => semantic_json_bytes(block),
                        })
                        .sum()
                } else {
                    semantic_json_bytes(value)
                }
            }))
        }
        "reasoning" => {
            let mut total = 0_usize;
            if let Some(summary) = object.get("summary").and_then(serde_json::Value::as_array) {
                for block in summary {
                    total = total.saturating_add(
                        block
                            .as_object()
                            .and_then(|block| block.get("text"))
                            .map_or(0, semantic_json_bytes),
                    );
                }
            }
            if let Some(content) = object.get("content").and_then(serde_json::Value::as_array) {
                for block in content {
                    total = total.saturating_add(match block {
                        serde_json::Value::String(text) => text.len(),
                        serde_json::Value::Object(block) => block.get("text").map_or_else(
                            || semantic_json_bytes(&serde_json::Value::Object(block.clone())),
                            semantic_json_bytes,
                        ),
                        value => semantic_json_bytes(value),
                    });
                }
            }
            if object
                .get("encrypted_content")
                .is_some_and(|value| !value.is_null())
            {
                total = total.saturating_add("[encrypted reasoning]".len());
            }
            Some(total)
        }
        _ => None,
    }
}

fn portable_tool_call_id(
    source_profile: &ModelProfileRef,
    call_id: &str,
    name: &str,
    arguments: &str,
) -> String {
    let mut digest = Sha256::new();
    for component in [
        source_profile.provider.as_bytes(),
        source_profile.model.as_bytes(),
        call_id.as_bytes(),
        name.as_bytes(),
        arguments.as_bytes(),
    ] {
        digest.update((component.len() as u64).to_be_bytes());
        digest.update(component);
    }
    let digest = digest.finalize();
    let mut id = String::from("zevria_call_");
    for byte in digest.iter().take(12) {
        use std::fmt::Write as _;
        write!(&mut id, "{byte:02x}").expect("writing to a string cannot fail");
    }
    id
}

fn canonical_reasoning_content(
    summary: Vec<ReasoningSummary>,
    reasoning_text: Vec<String>,
    encrypted_content: Option<String>,
) -> Vec<ReasoningContent> {
    let mut content = summary
        .into_iter()
        .map(|summary| ReasoningContent::Summary(summary.text().to_owned()))
        .collect::<Vec<_>>();
    content.extend(
        reasoning_text
            .into_iter()
            .map(|text| ReasoningContent::Text {
                text,
                signature: None,
            }),
    );
    if let Some(encrypted) = encrypted_content.filter(|encrypted| !encrypted.is_empty()) {
        content.push(ReasoningContent::Encrypted(encrypted));
    }
    content
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_profile() -> ModelProfileRef {
        ModelProfileRef::new("test-provider", "test-model")
    }

    #[test]
    fn replay_only_input_images_remain_unmeasured_without_mutating_payloads() {
        let estimate = |data: String| {
            let replay = ProviderReplay::openai_responses(
                test_profile(),
                vec![
                    json!({"type":"message", "role":"user", "content":[{"type":"input_image", "image_url":data}]}),
                ],
            );
            let original = replay.clone();
            let estimate = replay.replay_only_token_estimate();
            assert_eq!(replay, original);
            estimate
        };
        let small = estimate("data:image/png;base64,abcd".into());
        let large = estimate(format!("data:image/png;base64,{}", "a".repeat(2_000_000)));
        assert_eq!(small, large);
        assert_eq!(small.payload_tokens, 0);
        assert_eq!(small.unresolved_media.images, 1);
        assert_eq!(small.complete_tokens(), None);
        assert!(small.known_tokens() < 100);
    }

    #[test]
    fn native_tool_argument_text_survives_the_canonical_projection() {
        let raw = r#"{ "command": "echo 界", "ratio": 1.0 }"#;
        let replay = ProviderReplay::openai_responses(
            ModelProfileRef::new("test", "model"),
            vec![json!({
                "type":"function_call", "id":"fc_raw", "call_id":"call_raw", "name":"command", "arguments":raw, "status":"completed",
            })],
        );
        let Message::Assistant(assistant) = replay.to_message().unwrap() else {
            panic!("assistant")
        };
        let AssistantContent::ToolCall(call) = &assistant.content[0] else {
            panic!("tool call")
        };
        assert_eq!(zevria_content::message::raw_tool_arguments(call), raw);
        assert_eq!(call.function.arguments["command"], "echo 界");
        assert_eq!(call.native.as_ref().unwrap().item["id"], "fc_raw");
        assert_eq!(replay.items[0]["arguments"], raw);
    }

    #[test]
    fn invalid_wire_text_survives_native_and_portable_projection() {
        for raw in [
            "[ 1, 2 ]",
            " 1.00e+2 ",
            r#""not an object""#,
            r#"{ "city": "Paris", "more":"#,
        ] {
            let replay = ProviderReplay::openai_responses(
                test_profile(),
                vec![json!({
                    "type":"function_call", "id":"fc_bad", "call_id":"call_bad", "name":"weather", "arguments":raw, "status":"completed"
                })],
            );
            for message in [
                replay.to_message().unwrap(),
                replay.portable_projection().unwrap().message.unwrap(),
            ] {
                let Message::Assistant(assistant) = message else {
                    panic!("assistant")
                };
                let AssistantContent::ToolCall(call) = &assistant.content[0] else {
                    panic!("tool call")
                };
                assert!(call.function.arguments.is_empty());
                assert_eq!(call.function.invalid_arguments.as_deref(), Some(raw));
                assert_eq!(zevria_content::message::raw_tool_arguments(call), raw);
                assert_eq!(
                    zevria_content::message::tool_arguments(&call.function),
                    json!(raw)
                );
                assert_eq!(call.function.raw_arguments(), raw);
            }
            assert_eq!(replay.items[0]["arguments"], raw);
        }
    }

    #[test]
    fn replay_conversion_is_ordered_lossless_and_normalizes_tool_arguments() {
        let annotated_extras = json!({
            "annotations": [{"type": "citation", "title": "source"}],
            "future_text_field": {"kept": true}
        });
        let annotated_text =
            zevria_content::citations::text_with_openai_extras("first block", annotated_extras);
        let malformed_arguments = r#"{"city":"#;
        let items = vec![
            json!({
                "type": "future_hosted_tool",
                "id": "hosted_1",
                "unknown": [null, true]
            }),
            json!({
                "type": "message",
                "id": "msg_first",
                "role": "assistant",
                "status": "completed",
                "content": [
                    {
                        "type": "output_text",
                        "text": "first block",
                        "annotations": [{"type": "citation", "title": "source"}],
                        "future_text_field": {"kept": true}
                    },
                    {"type": "refusal", "refusal": "cannot comply"}
                ],
                "future_message_field": "retained only natively"
            }),
            json!({
                "type": "reasoning",
                "id": "rs_1",
                "summary": [
                    {"type": "summary_text", "text": "summary one"},
                    {"type": "summary_text", "text": "summary two"}
                ],
                "content": [
                    {"type": "reasoning_text", "text": "private one"},
                    {"type": "reasoning_text", "text": "private two"}
                ],
                "encrypted_content": "ciphertext",
                "status": null,
                "future_reasoning_field": {"kept": 1}
            }),
            json!({
                "type": "function_call",
                "id": "fc_valid",
                "call_id": "call_valid",
                "name": "weather",
                "arguments": "{\"city\":\"Paris\",\"units\":1.0}",
                "status": "completed",
                "future_call_field": true
            }),
            json!({
                "type": "message",
                "id": "msg_second",
                "role": "assistant",
                "status": "completed",
                "content": [
                    {"type": "output_text", "text": "second block"}
                ]
            }),
            json!({
                "type": "function_call",
                "id": "fc_malformed",
                "call_id": "call_malformed",
                "name": "weather",
                "arguments": malformed_arguments,
                "status": "completed"
            }),
            json!({
                "type": "function_call",
                "id": "fc_empty",
                "call_id": "call_empty",
                "name": "refresh",
                "arguments": "  ",
                "status": "completed"
            }),
        ];
        let replay = ProviderReplay::openai_responses(test_profile(), items.clone());

        let message = replay.to_message().expect("replay should convert");

        assert_eq!(
            message,
            Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
                AssistantContent::Text(annotated_text),
                AssistantContent::text("cannot comply"),
                AssistantContent::Reasoning(zevria_content::reasoning::from_blocks(
                    Some("rs_1".to_string()),
                    vec![
                        ReasoningContent::Summary("summary one".to_string()),
                        ReasoningContent::Summary("summary two".to_string()),
                        ReasoningContent::Text {
                            text: "private one".to_string(),
                            signature: None,
                        },
                        ReasoningContent::Text {
                            text: "private two".to_string(),
                            signature: None,
                        },
                        ReasoningContent::Encrypted("ciphertext".to_string()),
                    ]
                )),
                AssistantContent::ToolCall(zevria_content::message::tool_call_from_wire(
                    "fc_valid",
                    "call_valid",
                    ToolFunction::new(
                        zevria_foundation::message::ToolName::new("weather".to_string())
                            .expect("nonempty tool name"),
                        json!({"city": "Paris", "units": 1.0})
                    ),
                )),
                AssistantContent::text("second block"),
                AssistantContent::ToolCall(zevria_content::message::tool_call_from_wire(
                    "fc_malformed",
                    "call_malformed",
                    ToolFunction::new(
                        zevria_foundation::message::ToolName::new("weather".to_string())
                            .expect("nonempty tool name"),
                        serde_json::Value::String(malformed_arguments.to_string())
                    ),
                )),
                AssistantContent::ToolCall(zevria_content::message::tool_call_from_wire(
                    "fc_empty",
                    "call_empty",
                    ToolFunction::new(
                        zevria_foundation::message::ToolName::new("refresh".to_string())
                            .expect("nonempty tool name"),
                        json!({})
                    ),
                )),
            ]))
        );
        assert_eq!(
            replay.items, items,
            "conversion must not alter native items"
        );
    }

    #[test]
    fn portable_projection_drops_provider_bound_content_and_rebuilds_tool_ids() {
        let replay = ProviderReplay::openai_responses(
            ModelProfileRef::new("source", "source-model"),
            vec![
                json!({
                    "type": "message",
                    "id": "msg_native",
                    "role": "assistant",
                    "status": "completed",
                    "content": [
                        {
                            "type": "output_text",
                            "text": "visible answer",
                            "annotations": [{"type": "citation", "secret": "native"}]
                        },
                        {"type": "refusal", "refusal": "visible refusal"}
                    ]
                }),
                json!({
                    "type": "reasoning",
                    "id": "rs_native",
                    "summary": [{"type": "summary_text", "text": "private summary"}],
                    "content": [{"type": "reasoning_text", "text": "private reasoning"}],
                    "encrypted_content": "ciphertext",
                    "status": null
                }),
                json!({
                    "type": "function_call",
                    "id": "fc_native",
                    "call_id": "call_native",
                    "name": "command",
                    "arguments": "{\"command\":\"pwd\"}",
                    "status": "completed"
                }),
                json!({
                    "type": "future_opaque_output",
                    "id": "opaque_native",
                    "secret": true
                }),
            ],
        );

        let first = replay.portable_projection().expect("portable projection");
        let second = replay
            .portable_projection()
            .expect("deterministic projection");
        assert_eq!(first, second);
        let message = first.message.expect("visible portable message");
        let Message::Assistant(assistant) = message else {
            panic!("portable replay must be an assistant message");
        };
        // Portable messages have no ledger or provider identity.
        assert!(
            !serde_json::to_string(&Message::Assistant(assistant.clone()))
                .unwrap()
                .contains("call_native")
        );
        let content = assistant.content;
        assert_eq!(content.len(), 3);
        assert_eq!(content[0], AssistantContent::text("visible answer"));
        assert_eq!(content[1], AssistantContent::text("visible refusal"));
        let AssistantContent::ToolCall(call) = &content[2] else {
            panic!("portable replay must retain the function call");
        };
        assert!(call.native.is_none());
        assert!(call.id.wire().as_ref().starts_with("zevria_call_"));
        assert_ne!(call.id.wire().as_ref(), "call_native");
        assert_eq!(call.function.name, "command");
        assert_eq!(call.function.arguments_value(), json!({"command": "pwd"}));
        assert_eq!(
            first.tool_correlations["call_native"],
            call.id.wire().as_ref()
        );
        assert_eq!(
            first.tool_correlations["fc_native"],
            call.id.wire().as_ref()
        );
        let serialized = serde_json::to_string(&content).expect("portable content JSON");
        for omitted in [
            "msg_native",
            "rs_native",
            "private summary",
            "private reasoning",
            "ciphertext",
            "fc_native",
            "call_native",
            "opaque_native",
            "annotations",
        ] {
            assert!(!serialized.contains(omitted), "portable leak: {omitted}");
        }
    }

    #[test]
    fn replay_conversion_rejects_malformed_known_items_and_no_content() {
        let malformed = ProviderReplay::openai_responses(
            test_profile(),
            vec![json!({
                "type": "message",
                "id": "msg_bad",
                "role": "assistant",
                "status": "completed",
                "content": [{"type": "output_text", "text": 7}]
            })],
        );
        assert!(malformed.to_message().is_err());

        let unknown_only = ProviderReplay::openai_responses(
            test_profile(),
            vec![json!({
                "type": "future_output_type",
                "payload": true
            })],
        );
        assert!(unknown_only.to_message().is_err());

        let empty_reasoning = ProviderReplay::openai_responses(
            test_profile(),
            vec![json!({
                "type": "reasoning",
                "id": "rs_empty",
                "summary": [],
                "content": [],
                "encrypted_content": "",
                "status": null
            })],
        );
        assert!(empty_reasoning.to_message().is_err());
    }

    #[test]
    fn replay_only_estimates_are_opaque_safe_for_known_and_future_shapes() {
        let known = |encrypted: String| {
            ProviderReplay::openai_responses(
                test_profile(),
                vec![json!({
                    "type": "reasoning",
                    "id": "reasoning-id",
                    "summary": [{"type": "summary_text", "text": "visible"}],
                    "content": [],
                    "encrypted_content": encrypted,
                    "status": null
                })],
            )
        };
        assert_eq!(
            known("short".to_string()).replay_only_token_estimate(),
            known("x".repeat(400_000)).replay_only_token_estimate()
        );

        let future = |encrypted: String| {
            ProviderReplay::openai_responses(
                test_profile(),
                vec![json!({
                    "type": "future_output_type",
                    "provider_payload": {"encrypted_content": encrypted},
                    "visible": "future envelope"
                })],
            )
        };
        assert_eq!(
            future("short".to_string()).replay_only_token_estimate(),
            future("x".repeat(400_000)).replay_only_token_estimate()
        );
    }

    #[test]
    fn canonical_replay_estimate_matches_its_message_projection() {
        let replay = ProviderReplay::openai_responses(
            test_profile(),
            vec![json!({
                "type": "function_call",
                "id": "fc_native",
                "call_id": "call_native",
                "name": "command",
                "arguments": "{\"id\":\"user-owned\",\"command\":\"pwd\"}",
                "status": "completed"
            })],
        );
        assert_eq!(
            replay
                .canonical_token_estimate()
                .expect("canonical estimate"),
            estimate_message_tokens(&replay.to_message().expect("canonical message"))
        );
    }
}
