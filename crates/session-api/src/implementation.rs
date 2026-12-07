//! Provider-neutral host boundary for cross-session implementation tracking.
use std::path::PathBuf;

use zevria_workflow::{
    ImplementationFinding, ImplementationFixRecord, PendingImplementationFix, PlanFixId,
    PlanImplementationId, PlanImplementationRecord, PlanReviewId, PlanVersion, WorkspaceCodeState,
    WorkspaceSnapshot,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedImplementation {
    pub record: PlanImplementationRecord,
    pub build_session_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplementationReviewRequest {
    pub plan_session_id: String,
    pub plan_transcript_path: PathBuf,
    pub implementation_id: PlanImplementationId,
    pub plan_version: PlanVersion,
    pub build_session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplementationFixRequest {
    pub fix_id: PlanFixId,
    pub plan_session_id: String,
    pub build_session_id: String,
    pub build_transcript_path: PathBuf,
    pub implementation_id: PlanImplementationId,
    pub review_id: PlanReviewId,
    pub plan_version: PlanVersion,
    pub plan_digest: String,
    pub plan_markdown_path: String,
    pub authorized_findings: Vec<ImplementationFinding>,
    pub authorized_scope: String,
}

pub trait PlanImplementationService: Send + Sync + 'static {
    fn record_approved(&self, record: PlanImplementationRecord) -> anyhow::Result<()>;
    fn save_implementation(&self, record: PlanImplementationRecord) -> anyhow::Result<()>;
    fn load_for_plan_session(
        &self,
        plan_session_id: &str,
    ) -> anyhow::Result<Vec<LoadedImplementation>>;
    fn session_transcript_path(&self, session_id: &str) -> anyhow::Result<Option<PathBuf>>;
    /// Collect Git evidence and workspace-relative paths without hashing file contents.
    fn workspace_evidence(
        &self,
        observed_paths: &[String],
        baseline_git_head: Option<&str>,
    ) -> anyhow::Result<(WorkspaceSnapshot, Vec<String>)>;
    /// Capture transient file state for reporting what a fix changed, not for admission.
    fn capture_workspace_state(
        &self,
        observed_paths: &[String],
        baseline_git_head: Option<&str>,
    ) -> anyhow::Result<(WorkspaceSnapshot, WorkspaceCodeState)>;
    fn claim_fix(
        &self,
        plan_session_id: &str,
        implementation_id: PlanImplementationId,
        pending: PendingImplementationFix,
    ) -> anyhow::Result<()>;
    fn finish_fix(&self, fix: ImplementationFixRecord) -> anyhow::Result<()>;
    fn changed_paths(
        &self,
        structured_edits: &[String],
        before: &WorkspaceCodeState,
        after: &WorkspaceCodeState,
    ) -> Vec<String>;
}
