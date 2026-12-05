//! Lifecycle boundary between the engine and a session's MCP adapter.
use std::{collections::BTreeMap, future::Future, pin::Pin};

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use zevria_content::UserPrompt;
use zevria_foundation::{
    McpManagementRequest, McpManagementResult, McpPromptInfo, McpServerInstruction, McpServerName,
    McpToolAccess,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSyncSummary {
    pub revision: String,
    pub connected: usize,
    pub total: usize,
    pub tool_count: usize,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct McpEnsureOutcome {
    pub summary: Option<McpSyncSummary>,
    /// Enabled `required = true` servers that are still not connected after the
    /// startup attempt.
    pub required_failures: Vec<String>,
}

pub trait McpSessionService: Send + Sync {
    fn tool_allowed(&self, access: McpToolAccess, name: &str) -> bool;
    fn active_instructions(&self, access: McpToolAccess) -> Vec<McpServerInstruction>;
    fn prompt_catalog(&self) -> Vec<(McpServerName, McpPromptInfo)>;
    fn query_view(&self, request: &McpManagementRequest) -> McpManagementResult;
    fn changes(&self) -> watch::Receiver<u64>;
    /// Number of enabled servers waiting for initial lazy connection (including
    /// any enabled `required = true` server that previously failed to connect).
    fn pending_server_count(&self) -> usize;
    /// Connect any pending enabled servers (and retry failed required servers).
    /// When `mark_synced` is true (root engine), clears `sync_needed` and returns
    /// diagnostics directly; when false (Side Chat), signals `changes()` so the
    /// root engine invalidates its plans and publishes diagnostics.
    fn ensure_connected(
        &self,
        cancellation: CancellationToken,
        mark_synced: bool,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<McpEnsureOutcome>> + Send + '_>>;
    fn sync_pending_updates(
        &self,
    ) -> Pin<Box<dyn Future<Output = Option<McpSyncSummary>> + Send + '_>>;
    fn manage(
        &self,
        request: McpManagementRequest,
    ) -> Pin<Box<dyn Future<Output = McpManagementResult> + Send + '_>>;
    fn get_prompt(
        &self,
        access: McpToolAccess,
        server: McpServerName,
        prompt: String,
        arguments: BTreeMap<String, String>,
        cancellation: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<UserPrompt>> + Send + '_>>;
}
