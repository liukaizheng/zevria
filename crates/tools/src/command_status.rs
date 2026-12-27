//! Incremental model-facing command job inspection.
use crate::command::CommandError;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use zevria_foundation::{CommandJobEntry, CommandJobId, command_job_window};
use zevria_session_api::CommandJobs;
use zevria_session_api::command_render as render;
use zevria_tool_runtime::{Tool, ToolContext, ToolExecutionError};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommandStatusArgs {
    /// Job ID; omit or use null to list this session's jobs.
    #[serde(default)]
    pub id: Option<String>,
    /// Optionally wait for this job to finish, capped at the foreground timeout.
    #[serde(default)]
    pub wait_seconds: Option<u64>,
}
#[derive(Debug, Clone)]
pub struct CommandStatusTool {
    jobs: CommandJobs,
    wait_timeout_override: Option<Duration>,
}
impl CommandStatusTool {
    pub fn new(jobs: CommandJobs) -> Self {
        Self {
            jobs,
            wait_timeout_override: None,
        }
    }
    /// Override the status wait cap; `None` inherits the foreground timeout.
    pub fn with_wait_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.wait_timeout_override = timeout;
        self
    }
    fn effective_wait_timeout(&self) -> Duration {
        self.wait_timeout_override
            .unwrap_or_else(|| self.jobs.limits().foreground_timeout)
    }
    async fn execute(
        &self,
        context: &mut ToolContext,
        args: CommandStatusArgs,
    ) -> Result<String, CommandError> {
        let Some(id) = args.id else {
            if args.wait_seconds.is_some() {
                return Err(CommandError::InvalidArgs(
                    "wait_seconds requires a job id".into(),
                ));
            }
            let runtime = self.jobs.list_model_jobs();
            let history = self.jobs.history();
            let jobs = command_job_window(&runtime, &history);
            if jobs.is_empty() {
                return Ok("No command jobs in this session. Jobs do not survive restarts or session replacement.".into());
            }
            let mut lines = Vec::new();
            for entry in jobs {
                match entry {
                    CommandJobEntry::History(job) => lines.push(render::history_line(job)),
                    CommandJobEntry::Runtime(job) => {
                        lines.push(render::job_line(job));
                        if job.status.is_terminal() {
                            context
                                .effects
                                .job_reads
                                .extend(self.jobs.prepare_listing(&job.id));
                        }
                    }
                }
            }
            return Ok(lines.join("\n"));
        };
        let id = CommandJobId::new(id);
        // Protected runtime jobs remain readable even when outside the list.
        let job = match self.jobs.job(&id) {
            Ok(job) => job,
            Err(error) => {
                let runtime = self.jobs.list_model_jobs();
                let history = self.jobs.history();
                return command_job_window(&runtime, &history)
                    .into_iter()
                    .find_map(|entry| match entry {
                        CommandJobEntry::History(job) if job.id == id => {
                            Some(render::history_report(job))
                        }
                        _ => None,
                    })
                    .ok_or_else(|| job_error(error));
            }
        };
        if let Some(seconds) = args.wait_seconds {
            let cancellation = context
                .turn
                .as_ref()
                .map(|t| t.cancellation().clone())
                .unwrap_or_default();
            if seconds > 0 {
                let timeout = Duration::from_secs(seconds).min(self.effective_wait_timeout());
                job.wait_terminal(timeout, &cancellation).await;
            }
            if cancellation.is_cancelled() {
                context.effects.cancelled = true;
                return Err(CommandError::Cancelled { output: "Status wait cancelled; the command job is still running or has completed independently.".into() });
            }
        }
        Ok(report_read(context, job.read()))
    }
}
impl Tool for CommandStatusTool {
    const NAME: &'static str = "command_status";
    type Args = CommandStatusArgs;
    type Error = CommandError;
    type Output = String;
    fn description(&self) -> String {
        format!(
            "List this session's model-visible command jobs, or inspect one job and read stdout/stderr produced since the last model read. With an id, optionally wait up to {} seconds for completion; waiting never stops the job and turn cancellation only cancels the wait. Finished jobs are reported automatically before your next model request; use this tool to read running output, wait, or list jobs. Jobs do not survive restarts. Frontend inspection does not consume model output.",
            self.effective_wait_timeout().as_secs()
        )
    }
    fn parameters(&self) -> serde_json::Value {
        let mut schema = schema_for!(CommandStatusArgs).to_value();
        schema["required"] = serde_json::json!([]);
        let wait_seconds = schema["properties"]["wait_seconds"]
            .as_object_mut()
            .unwrap();
        // The portable schema needs only integer/null, not Rust's uint64 format.
        wait_seconds.remove("format");
        if self.wait_timeout_override.is_some() {
            wait_seconds.insert(
                "description".into(),
                format!(
                    "Optionally wait for this job to finish, capped at {} seconds.",
                    self.effective_wait_timeout().as_secs()
                )
                .into(),
            );
        }
        schema
    }
    fn map_error(&self, error: Self::Error) -> ToolExecutionError {
        match error {
            CommandError::InvalidArgs(_) => ToolExecutionError::invalid_args(error.to_string()),
            _ => ToolExecutionError::other(error.to_string()),
        }
    }
    async fn call(
        &self,
        context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<String, CommandError> {
        self.execute(context, args).await
    }
}
pub(crate) fn job_error(error: impl std::fmt::Display) -> CommandError {
    CommandError::Job(error.to_string())
}

pub(crate) fn report_read(context: &mut ToolContext, read: zevria_session_api::JobRead) -> String {
    context.effects.job_reads.extend(read.receipt);
    render::job_report(
        &read.snapshot,
        &read.streams,
        read.output_detached.then_some(render::DETACHED_OUTPUT_NOTE),
    )
}
