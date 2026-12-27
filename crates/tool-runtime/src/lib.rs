//! In-process tool execution. Neither capabilities nor candidate state are
//! serializable. Committing any side effects to history belongs to the engine.
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{fmt::Display, future::Future, pin::Pin, sync::Arc};
use zevria_foundation::{
    McpToolAccess, ToolResultDetail,
    message::{ToolName, ToolResultContent},
};
use zevria_instructions::skill::SkillContext;
use zevria_model::ToolDeclaration;
use zevria_session_api::{TurnContext, WebSearchProgress};
use zevria_workflow::{
    ensemble::{ReportReconciliationCatalog, ValidatedReportReconciliation},
    plan::{PlanCandidate, PlanDraft, PlanDraftScope},
};

mod registry;
pub use registry::{Ownership, Registry, RegistryBuilder, Snapshot};
#[cfg(test)]
mod execution_contract;

#[derive(Default)]
pub struct ToolContext {
    pub call_id: Option<String>,
    pub turn: Option<TurnContext>,
    pub progress: Option<WebSearchProgress>,
    pub skills: Option<SkillContext>,
    pub plan: Option<PlanDraftScope>,
    pub reports: Option<ReportReconciliationCatalog>,
    pub access: Option<McpToolAccess>,
    pub effects: Effects,
}

#[derive(Default)]
pub struct Effects {
    /// Commit only after the correlated tool results are retained by the engine.
    pub job_reads: Vec<zevria_session_api::DeliveryReceipt>,
    pub detail: Option<ToolResultDetail>,
    pub cancelled: bool,
    pub candidate: Option<PlanCandidate>,
    pub draft: Option<PlanDraft>,
    pub reconciliation: Option<ValidatedReportReconciliation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolErrorKind {
    InvalidArgs,
    NotFound,
    Other,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ToolExecutionError {
    kind: ToolErrorKind,
    message: String,
}
impl ToolExecutionError {
    pub fn kind(&self) -> ToolErrorKind {
        self.kind
    }
    pub fn invalid_args(message: impl Into<String>) -> Self {
        Self {
            kind: ToolErrorKind::InvalidArgs,
            message: message.into(),
        }
    }
    pub fn other(message: impl Into<String>) -> Self {
        Self {
            kind: ToolErrorKind::Other,
            message: message.into(),
        }
    }
    fn missing(name: &str) -> Self {
        Self {
            kind: ToolErrorKind::NotFound,
            message: format!("tool `{name}` not found"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolOutput(Vec<ToolResultContent>);
impl ToolOutput {
    pub fn as_content(&self) -> &[ToolResultContent] {
        &self.0
    }
    pub fn text(text: impl Into<String>) -> Self {
        Self::one(ToolResultContent::text(text.into()))
    }
    pub fn json(value: Value) -> Self {
        Self::one(ToolResultContent::Json { value })
    }
    pub fn one(block: ToolResultContent) -> Self {
        Self(vec![block])
    }
    pub fn content(blocks: Vec<ToolResultContent>) -> anyhow::Result<Self> {
        anyhow::ensure!(!blocks.is_empty(), "empty tool output");
        Ok(Self(blocks))
    }
    pub fn render(&self) -> String {
        self.0
            .iter()
            .map(|block| match block {
                ToolResultContent::Text(t) => t.text.clone(),
                ToolResultContent::Json { value } => value.to_string(),
                ToolResultContent::Image(_) => "[image]".to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
impl From<String> for ToolOutput {
    fn from(value: String) -> Self {
        Self::text(value)
    }
}

pub struct Execution {
    output: ToolOutput,
    error: Option<ToolErrorKind>,
    pub effects: Effects,
}
impl Execution {
    fn finish(result: Result<ToolOutput, ToolExecutionError>, effects: Effects) -> Self {
        match result {
            Ok(output) => Self {
                output,
                error: None,
                effects,
            },
            Err(e) => Self {
                output: ToolOutput::text(e.message),
                error: Some(e.kind),
                effects,
            },
        }
    }
    pub fn is_success(&self) -> bool {
        self.error.is_none()
    }
    pub fn is_error_kind(&self, kind: ToolErrorKind) -> bool {
        self.error == Some(kind)
    }
    pub fn output(&self) -> &ToolOutput {
        &self.output
    }
}

pub trait Tool: Send + Sync + 'static {
    const NAME: &'static str;
    type Args: DeserializeOwned + Send;
    type Output: Into<ToolOutput>;
    type Error: Display;
    fn description(&self) -> String;
    fn parameters(&self) -> Value;
    fn map_error(&self, e: Self::Error) -> ToolExecutionError {
        ToolExecutionError::other(e.to_string())
    }
    fn call(
        &self,
        context: &mut ToolContext,
        args: Self::Args,
    ) -> impl Future<Output = Result<Self::Output, Self::Error>> + Send;
}

type Call<'a> = Pin<Box<dyn Future<Output = Result<ToolOutput, ToolExecutionError>> + Send + 'a>>;
type Handler = dyn for<'a> Fn(&'a mut ToolContext, String) -> Call<'a> + Send + Sync;

/// Entries are immutable after publication. The dynamic adapter decodes a JSON
/// value, whereas built-ins deserialize their actual Args directly from text.
#[derive(Clone)]
pub struct Registration {
    declaration: Arc<ToolDeclaration>,
    handler: Arc<Handler>,
    live: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

/// Decode a tool invocation, including engine-managed tools that never run
/// through a registered handler. Only `null` may fall back to an empty object.
pub fn decode_arguments<T: DeserializeOwned>(raw: &str) -> Result<T, ToolExecutionError> {
    let args = serde_json::from_str(raw)
        .or_else(|original| {
            if raw.trim() == "null" {
                serde_json::from_str("{}").map_err(|_| original)
            } else {
                Err(original)
            }
        })
        .map_err(|error| {
            ToolExecutionError::invalid_args(format!("failed to parse tool arguments: {error}"))
        })?;
    // Serde also accepts positional arrays for named structs. An invalid
    // provider call must not become executable just because its arity fits.
    if !raw.trim_start().starts_with('{') && raw.trim() != "null" {
        return Err(ToolExecutionError::invalid_args(
            "tool arguments must be an object",
        ));
    }
    Ok(args)
}
impl Registration {
    /// Check the definition on the same registration that will execute the call.
    pub fn declaration(&self) -> &ToolDeclaration {
        &self.declaration
    }

    pub fn builtin<T: Tool>(tool: T) -> Self {
        let declaration = Arc::new(ToolDeclaration {
            name: T::NAME.into(),
            description: tool.description(),
            parameters: tool.parameters(),
            strict: None,
        });
        let tool = Arc::new(tool);
        let handler: Arc<Handler> = Arc::new(move |context, raw| {
            let tool = tool.clone();
            Box::pin(async move {
                let args = decode_arguments(&raw)?;
                tool.call(context, args)
                    .await
                    .map(Into::into)
                    .map_err(|e| tool.map_error(e))
            })
        });
        Self {
            declaration,
            handler,
            live: None,
        }
    }
    pub fn dynamic(
        name: ToolName,
        description: impl Into<String>,
        parameters: Value,
        call: impl for<'a> Fn(&'a mut ToolContext, Value) -> Call<'a> + Send + Sync + 'static,
    ) -> Self {
        let strict = zevria_foundation::is_mcp_external_tool_name(name.as_str()).then_some(false);
        Self {
            declaration: Arc::new(ToolDeclaration {
                name: name.to_string(),
                description: description.into(),
                parameters,
                strict,
            }),
            handler: Arc::new(move |context, raw| match decode_arguments(&raw) {
                Ok(value) => call(context, value),
                Err(e) => Box::pin(async move { Err(e) }),
            }),
            live: None,
        }
    }
    pub fn with_liveness(mut self, test: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.live = Some(Arc::new(test));
        self
    }
    fn available(&self) -> bool {
        self.live.as_ref().is_none_or(|test| test())
    }
    pub async fn execute(&self, raw: String, mut context: ToolContext) -> Execution {
        context.effects = Effects::default();
        let result = if self.available() {
            (self.handler)(&mut context, raw).await
        } else {
            Err(ToolExecutionError::missing(&self.declaration.name))
        };
        Execution::finish(result, context.effects)
    }
}
