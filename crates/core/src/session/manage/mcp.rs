//! MCP uses a session-local adapter and the same gate at declaration and dispatch.
use tokio_util::sync::CancellationToken;
use zevria_foundation::{McpManagementRequest, McpManagementResult, TurnPolicy, is_mcp_tool_name};
use zevria_session_api::ManagementEvent;
use zevria_session_api::{ModelProvider, SessionEvent, SessionEventSender, mcp::McpSessionService};

use crate::session::SessionEngine;
use crate::session::turn::execution::Rejection;
use zevria_session_api::turn::TurnContext;

pub(in crate::session) fn allows_tool(
    policy: &TurnPolicy,
    mcp: Option<&dyn McpSessionService>,
    name: &str,
) -> bool {
    if is_mcp_tool_name(name) {
        !policy.mcp_access.is_none()
            && mcp.is_some_and(|service| service.tool_allowed(policy.mcp_access, name))
    } else {
        policy.allows_tool(name)
    }
}

pub(in crate::session) fn query(
    mcp: Option<&dyn McpSessionService>,
    request: &McpManagementRequest,
) -> McpManagementResult {
    mcp.map_or_else(|| McpManagementResult::error("inactive", "No MCP servers are active in this session. Configure mcp.toml or .zevria/mcp.toml, then start or reopen a session."), |service| service.query_view(request))
}

impl<P: ModelProvider> SessionEngine<P> {
    pub(in crate::session) async fn ensure_mcp_connected(
        &mut self,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), Rejection> {
        if let Some(mcp) = self.side_chat.as_ref().and_then(|side| side.mcp.clone()) {
            if mcp.pending_server_count() == 0 {
                return Ok(());
            }
            let outcome = mcp
                .ensure_connected(turn.cancellation().clone(), false)
                .await;
            if turn.is_cancelled() {
                return Err(Rejection::Cancelled);
            }
            let outcome = outcome.map_err(|error| Rejection::Rejected(format!("{error:#}")))?;
            if !outcome.required_failures.is_empty() {
                return Err(Rejection::Rejected(format!(
                    "required MCP servers failed: {}. Use /mcp to inspect or reconnect.",
                    outcome.required_failures.join(", ")
                )));
            }
            return Ok(());
        }
        let Some(mcp) = self.capabilities.mcp.clone() else {
            return Ok(());
        };
        let pending = mcp.pending_server_count();
        if pending == 0 {
            return Ok(());
        }
        let _ = events
            .send(SessionEvent::Manage(ManagementEvent::McpLoading {
                loading: true,
                pending,
            }))
            .await;
        let outcome = mcp
            .ensure_connected(turn.cancellation().clone(), true)
            .await;
        let _ = events
            .send(SessionEvent::Manage(ManagementEvent::McpLoading {
                loading: false,
                pending: 0,
            }))
            .await;
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        let outcome = outcome.map_err(|error| Rejection::Rejected(format!("{error:#}")))?;
        if let Some(summary) = outcome.summary {
            self.invalidate_mode_accounting();
            self.publish_fork();
            let _ = events
                .send(SessionEvent::Manage(ManagementEvent::McpChanged {
                    revision: summary.revision,
                    connected: summary.connected,
                    total: summary.total,
                    tool_count: summary.tool_count,
                    diagnostics: summary.diagnostics,
                }))
                .await;
        }
        if !outcome.required_failures.is_empty() {
            return Err(Rejection::Rejected(format!(
                "required MCP servers failed: {}. Use /mcp to inspect or reconnect.",
                outcome.required_failures.join(", ")
            )));
        }
        Ok(())
    }

    pub(in crate::session) async fn sync_mcp(&mut self, events: &SessionEventSender) {
        if let Some(mcp) = self.capabilities.mcp.clone()
            && let Some(summary) = mcp.sync_pending_updates().await
        {
            self.invalidate_mode_accounting();
            self.publish_fork();
            let _ = events
                .send(SessionEvent::Manage(ManagementEvent::McpChanged {
                    revision: summary.revision,
                    connected: summary.connected,
                    total: summary.total,
                    tool_count: summary.tool_count,
                    diagnostics: summary.diagnostics,
                }))
                .await;
        }
    }

    pub(in crate::session) async fn manage_mcp(
        &mut self,
        request_id: String,
        request: McpManagementRequest,
        events: &SessionEventSender,
        cancellation: &CancellationToken,
    ) {
        let mcp = self.capabilities.mcp.clone();
        let result = if request.is_query() || mcp.is_none() {
            query(mcp.as_deref(), &request)
        } else if self.conversation.is_read_only()
            && matches!(request, McpManagementRequest::SetEnabled { .. })
        {
            McpManagementResult::error(
                "read_only",
                "MCP configuration changes require a writable session.",
            )
        } else if let Some(mcp) = mcp {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => McpManagementResult::error("cancelled", "MCP management cancelled."),
                result = mcp.manage(request) => result,
            }
        } else {
            unreachable!("checked MCP service")
        };
        if let McpManagementResult::Changed {
            revision,
            connected,
            total,
            tool_count,
            unchanged: false,
        } = &result
        {
            self.invalidate_mode_accounting();
            self.publish_fork();
            let _ = events
                .send(SessionEvent::Manage(ManagementEvent::McpChanged {
                    revision: revision.clone(),
                    connected: *connected,
                    total: *total,
                    tool_count: *tool_count,
                    diagnostics: Vec::new(),
                }))
                .await;
        }
        let _ = events
            .send(SessionEvent::Manage(ManagementEvent::McpResult {
                request_id,
                result: Box::new(result),
            }))
            .await;
    }
}
