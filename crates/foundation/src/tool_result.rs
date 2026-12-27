//! Structured tool-result metadata kept outside model messages.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{question::QuestionTerminalDisposition, subtask::SubtaskEntryMetadata};

/// ACP extension key for display-only outcome, diagnostic and mutation evidence.
pub const TOOL_RESULT_META_KEY: &str = "zevria.toolResult";

/// The filesystem operation represented by an omitted file change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeOperation {
    Add,
    Delete,
    Update,
}

/// A captured file mutation for frontend rendering and transcript restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum FileChange {
    Add {
        content: String,
    },
    Delete {
        content: String,
    },
    Update {
        unified_diff: String,
        move_path: Option<PathBuf>,
    },
    Omitted {
        operation: FileChangeOperation,
        reason: String,
        added: usize,
        removed: usize,
        bytes: usize,
    },
}

/// One changed path and the structured representation of its mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeOutput {
    pub path: PathBuf,
    pub change: FileChange,
}

/// Display-only evidence of a stored Plan working copy. This is engine state,
/// not a workspace mutation, even when a convenience Markdown mirror exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanDraftDetail {
    pub title: String,
    pub target_revision: u32,
    pub sequence: Option<u32>,
    pub bytes: usize,
    pub change: Option<FileChange>,
    pub projection: Option<PathBuf>,
}

/// Per-call budget requested by the model, also shown with the result.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchDepth {
    #[default]
    Quick,
    Standard,
    Deep,
}

impl WebSearchDepth {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Quick => "quick",
            Self::Standard => "standard",
            Self::Deep => "deep",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchActionSummary {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queries: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchSourceSummary {
    pub title: String,
    pub url: String,
}

/// Isolated search evidence, persisted for display but not replayed as input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchResultDetail {
    pub provider: String,
    pub model: String,
    pub depth: WebSearchDepth,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<WebSearchActionSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<WebSearchSourceSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
}

/// Model-independent lifecycle outcome for one correlated tool result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallOutcome {
    Success,
    Error,
    Skipped,
    Denied,
    Cancelled,
    /// The call failed after changing external state; the file-change detail
    /// records the state that actually survived.
    Partial,
}

impl ToolCallOutcome {
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Success)
    }
}

/// Exclusive tool-specific payload, also used as an in-process execution
/// effect. Its presence is independent of the call's lifecycle outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ToolResultDetail {
    /// Captured mutations, including any that survive a failed edit.
    FileChanges(Vec<FileChangeOutput>),
    CommandJob(crate::CommandJobDetail),
    PlanDraft(PlanDraftDetail),
    Mcp(crate::McpCallDetail),
    WebSearch(WebSearchResultDetail),
    /// Input-ordered terminal slots, retaining every accepted child identity.
    Subtasks(Vec<SubtaskEntryMetadata>),
    /// Terminal root-question semantics, including frontend errors. Malformed
    /// model calls and cancellation do not produce a question disposition.
    QuestionDisposition(QuestionTerminalDisposition),
}

impl ToolResultDetail {
    pub fn web_search(&self) -> Option<&WebSearchResultDetail> {
        match self {
            Self::WebSearch(detail) => Some(detail),
            _ => None,
        }
    }

    pub fn command_job(&self) -> Option<&crate::CommandJobDetail> {
        match self {
            Self::CommandJob(job) => Some(job),
            _ => None,
        }
    }

    pub fn plan_draft(&self) -> Option<&PlanDraftDetail> {
        match self {
            Self::PlanDraft(draft) => Some(draft),
            _ => None,
        }
    }

    pub fn file_changes(&self) -> &[FileChangeOutput] {
        match self {
            Self::FileChanges(changes) => changes,
            _ => &[],
        }
    }

    pub fn subtasks(&self) -> &[SubtaskEntryMetadata] {
        match self {
            Self::Subtasks(entries) => entries,
            _ => &[],
        }
    }

    pub fn question_disposition(&self) -> Option<QuestionTerminalDisposition> {
        match self {
            Self::QuestionDisposition(disposition) => Some(*disposition),
            _ => None,
        }
    }
}

/// Display/persistence metadata correlated with one ordinary tool result.
///
/// This type deliberately has no conversion into `Message`, `Text`, or
/// `ToolResultContent`; model history stores only the separate plain result
/// message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolResultMetadata {
    /// Local correlation handle, matching `ToolCall::id` and `ToolResult::call`.
    pub id: String,
    /// Provider-issued call identifier, when the provider supplied one.
    pub call_id: Option<String>,
    pub tool_name: String,
    pub outcome: ToolCallOutcome,
    /// Human-readable diagnostic captured before constructing model-facing
    /// envelopes. Display-only; never copied into a model message implicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
    /// Optional per-call detail for frontend rendering and transcript recovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<ToolResultDetail>,
}

impl ToolResultMetadata {
    pub fn web_search(&self) -> Option<&WebSearchResultDetail> {
        self.detail.as_ref().and_then(ToolResultDetail::web_search)
    }

    pub fn mcp_call(&self) -> Option<&crate::McpCallDetail> {
        match self.detail.as_ref()? {
            ToolResultDetail::Mcp(detail) => Some(detail),
            _ => None,
        }
    }

    pub fn command_job(&self) -> Option<&crate::CommandJobDetail> {
        self.detail.as_ref().and_then(ToolResultDetail::command_job)
    }

    pub fn with_diagnostic(mut self, diagnostic: impl Into<String>) -> Self {
        self.diagnostic = Some(diagnostic.into());
        self
    }

    pub fn file_changes(&self) -> &[FileChangeOutput] {
        self.detail
            .as_ref()
            .map_or(&[], ToolResultDetail::file_changes)
    }

    pub fn subtasks(&self) -> &[SubtaskEntryMetadata] {
        self.detail.as_ref().map_or(&[], ToolResultDetail::subtasks)
    }

    pub fn question_disposition(&self) -> Option<QuestionTerminalDisposition> {
        self.detail
            .as_ref()
            .and_then(ToolResultDetail::question_disposition)
    }
}

#[cfg(test)]
#[path = "tool_result_tests.rs"]
mod tests;

pub fn validate_tool_result_message(message: &crate::message::Message) -> anyhow::Result<()> {
    anyhow::ensure!(
        matches!(message, crate::message::Message::User { content } if content.iter().any(|block| matches!(block, crate::message::UserContent::ToolResult(_)))),
        "tool-result sidecars require a user message containing tool results"
    );
    Ok(())
}
