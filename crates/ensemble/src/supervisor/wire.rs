//! ACP v1 worker notification decoding and enum names for transcripts.

use agent_client_protocol::v1::schema::{
    PermissionOptionKind, PlanEntryPriority, PlanEntryStatus, PlanId, PlanRemoved, SessionId,
    SessionNotification, SessionUpdate, StopReason, ToolCallStatus, ToolKind,
};
use agent_client_protocol::{
    Error as AcpError, JsonRpcMessage, JsonRpcNotification, UntypedMessage,
};
use serde_json::Value;

#[derive(Debug, Clone)]
pub(super) struct WorkerSessionNotification(pub(super) SessionNotification);

impl JsonRpcNotification for WorkerSessionNotification {}

impl JsonRpcMessage for WorkerSessionNotification {
    fn matches_method(method: &str) -> bool {
        SessionNotification::matches_method(method)
    }

    fn method(&self) -> &str {
        self.0.method()
    }

    fn to_untyped_message(&self) -> Result<UntypedMessage, AcpError> {
        self.0.to_untyped_message()
    }

    fn parse_message(method: &str, params: &Value) -> Result<Self, AcpError> {
        let update = &params["update"];
        let plan = &update["plan"];
        // A legacy file replacement invalidates the matching plan, but the
        // file itself is not supported. Preserve the removal in wire order
        // without reading its URI or recording it as new plan evidence.
        if Self::matches_method(method)
            && update["sessionUpdate"] == "plan_update"
            && plan["type"] == "file"
            && let (Some(session_id), Some(plan_id)) =
                (params["sessionId"].as_str(), plan["planId"].as_str())
        {
            return Ok(Self(
                SessionNotification::new(
                    SessionId::new(session_id),
                    SessionUpdate::PlanRemoved(PlanRemoved::new(PlanId::new(plan_id))),
                )
                .meta(params["_meta"].as_object().cloned()),
            ));
        }
        SessionNotification::parse_message(method, params).map(Self)
    }
}

pub(super) const fn permission_name(value: &PermissionOptionKind) -> &'static str {
    match value {
        PermissionOptionKind::AllowOnce => "allow_once",
        PermissionOptionKind::AllowAlways => "allow_always",
        PermissionOptionKind::RejectOnce => "reject_once",
        PermissionOptionKind::RejectAlways => "reject_always",
        _ => "unknown",
    }
}

pub(super) const fn plan_priority_name(value: &PlanEntryPriority) -> &'static str {
    match value {
        PlanEntryPriority::High => "high",
        PlanEntryPriority::Medium => "medium",
        PlanEntryPriority::Low => "low",
        _ => "unknown",
    }
}

pub(super) const fn plan_status_name(value: &PlanEntryStatus) -> &'static str {
    match value {
        PlanEntryStatus::Pending => "pending",
        PlanEntryStatus::InProgress => "in_progress",
        PlanEntryStatus::Completed => "completed",
        _ => "unknown",
    }
}

pub(super) const fn stop_reason_name(value: &StopReason) -> &'static str {
    match value {
        StopReason::EndTurn => "end_turn",
        StopReason::MaxTokens => "max_tokens",
        StopReason::MaxTurnRequests => "max_turn_requests",
        StopReason::Refusal => "refusal",
        StopReason::Cancelled => "cancelled",
        _ => "unknown",
    }
}

pub(super) const fn tool_status_name(value: &ToolCallStatus) -> &'static str {
    match value {
        ToolCallStatus::Pending => "pending",
        ToolCallStatus::InProgress => "in_progress",
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        _ => "unknown",
    }
}

pub(super) const fn tool_kind_name(value: &ToolKind) -> &'static str {
    match value {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Delete => "delete",
        ToolKind::Move => "move",
        ToolKind::Search => "search",
        ToolKind::Execute => "execute",
        ToolKind::Think => "think",
        ToolKind::Fetch => "fetch",
        ToolKind::SwitchMode => "switch_mode",
        ToolKind::Other => "other",
        _ => "unknown",
    }
}
