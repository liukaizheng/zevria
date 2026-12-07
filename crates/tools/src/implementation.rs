//! Structured submissions for request-scoped implementation reviews and fixes.
use rig_agent::tool::{Tool, ToolContext};
use rig_core::tool::ToolExecutionError;
use schemars::schema_for;
use zevria_foundation::{SUBMIT_FIX_RESULT_TOOL_NAME, SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME};
use zevria_workflow::{
    ImplementationFixScope, ImplementationFixSubmission, ImplementationReviewScope,
    ImplementationReviewSubmission,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct SubmitImplementationReviewTool;

impl Tool for SubmitImplementationReviewTool {
    const NAME: &'static str = SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME;
    type Args = ImplementationReviewSubmission;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        "Record the verdict, inspected files, test evidence, and actionable findings for the active implementation review.".into()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for!(ImplementationReviewSubmission).to_value()
    }

    fn map_error(&self, error: Self::Error) -> ToolExecutionError {
        error
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<String, Self::Error> {
        context
            .scope::<ImplementationReviewScope>()
            .ok_or_else(|| {
                ToolExecutionError::other(
                    "submit_implementation_review is unavailable outside an implementation review",
                )
            })?;
        let review = args
            .validate()
            .map_err(|error| ToolExecutionError::invalid_args(error.to_string()))?;
        context
            .insert_result(review)
            .map_err(|error| ToolExecutionError::other(error.to_string()))?;
        Ok("Implementation review accepted. Give your final report now.".into())
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SubmitFixResultTool;

impl Tool for SubmitFixResultTool {
    const NAME: &'static str = SUBMIT_FIX_RESULT_TOOL_NAME;
    type Args = ImplementationFixSubmission;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        "Record the outcome of the authorized implementation fix and identify which findings were addressed or are stale.".into()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for!(ImplementationFixSubmission).to_value()
    }

    fn map_error(&self, error: Self::Error) -> ToolExecutionError {
        error
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<String, Self::Error> {
        let scope = context.scope::<ImplementationFixScope>().ok_or_else(|| {
            ToolExecutionError::other(
                "submit_fix_result is unavailable outside an authorized implementation fix",
            )
        })?;
        let fix = args
            .validate(&scope)
            .map_err(|error| ToolExecutionError::invalid_args(error.to_string()))?;
        context
            .insert_result(fix)
            .map_err(|error| ToolExecutionError::other(error.to_string()))?;
        Ok("Fix result accepted. Summarize the outcome now.".into())
    }
}
