//! Provider-neutral host boundary for cross-session implementation tracking.
use std::path::PathBuf;

use zevria_workflow::{
    CodeDriftReport, ImplementationFinding, ImplementationFixRecord, PendingImplementationFix,
    PlanArtifact, PlanFixId, PlanImplementationId, PlanImplementationRecord, PlanReviewId,
    PlanVersion, WorkspaceCodeState, WorkspaceSnapshot,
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

#[derive(Debug, Clone, PartialEq)]
pub struct ImplementationFixRequest {
    pub fix_id: PlanFixId,
    pub plan_session_id: String,
    pub build_session_id: String,
    pub build_transcript_path: PathBuf,
    pub implementation_id: PlanImplementationId,
    pub review_id: PlanReviewId,
    pub plan_artifact: PlanArtifact,
    pub authorized_findings: Vec<ImplementationFinding>,
    pub authorized_scope: String,
    pub reviewed_code_state: WorkspaceCodeState,
}

pub trait PlanImplementationService: Send + Sync + 'static {
    fn record_approved(&self, record: PlanImplementationRecord) -> anyhow::Result<()>;
    fn save_implementation(&self, record: PlanImplementationRecord) -> anyhow::Result<()>;
    fn load_for_plan_session(
        &self,
        plan_session_id: &str,
    ) -> anyhow::Result<Vec<LoadedImplementation>>;
    fn session_transcript_path(&self, session_id: &str) -> anyhow::Result<Option<PathBuf>>;
    fn capture_workspace_snapshot(
        &self,
        files_to_fingerprint: &[String],
        baseline_git_head: Option<&str>,
    ) -> anyhow::Result<(WorkspaceSnapshot, WorkspaceCodeState)>;
    fn check_code_drift(
        &self,
        reviewed_state: &WorkspaceCodeState,
    ) -> anyhow::Result<Option<CodeDriftReport>>;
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
