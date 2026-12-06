//! Provider-neutral host boundary for cross-session implementation tracking.
use std::{future::Future, path::PathBuf, pin::Pin};

use zevria_model::models::ModelSelection;
use zevria_workflow::{
    CodeDriftReport, ExecutedCommandEvidence, ImplementationFinding, ImplementationFixStatus,
    PlanArtifact, PlanFixId, PlanImplementationId, PlanImplementationRecord, PlanReviewId,
    WorkspaceCodeState, WorkspaceSnapshot,
};

use crate::{SessionEventSender, TurnContext};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedImplementation {
    pub record: PlanImplementationRecord,
    pub build_session_active: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImplementationFixRequest {
    pub fix_id: PlanFixId,
    pub plan_session_id: String,
    pub implementation_id: PlanImplementationId,
    pub review_id: PlanReviewId,
    pub plan_artifact: PlanArtifact,
    pub authorized_findings: Vec<ImplementationFinding>,
    pub authorized_scope: String,
    pub reviewed_code_state: WorkspaceCodeState,
    pub build_model: ModelSelection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplementationFixOutcome {
    pub status: ImplementationFixStatus,
    pub summary: String,
    pub addressed_finding_ids: Vec<String>,
    pub stale_finding_ids: Vec<String>,
    pub changed_files: Vec<String>,
    pub commands_run: Vec<ExecutedCommandEvidence>,
    pub post_fix_workspace: WorkspaceSnapshot,
    pub fix_transcript_path: Option<PathBuf>,
}

pub trait PlanImplementationService: Send + Sync + 'static {
    fn record_approved(&self, record: PlanImplementationRecord) -> anyhow::Result<()>;
    fn save_implementation(&self, record: PlanImplementationRecord) -> anyhow::Result<()>;
    fn load_for_plan_session(
        &self,
        plan_session_id: &str,
    ) -> anyhow::Result<Vec<LoadedImplementation>>;
    fn capture_workspace_snapshot(
        &self,
        files_to_fingerprint: &[String],
        baseline_git_head: Option<&str>,
    ) -> anyhow::Result<(WorkspaceSnapshot, WorkspaceCodeState)>;
    fn check_code_drift(
        &self,
        reviewed_state: &WorkspaceCodeState,
    ) -> anyhow::Result<Option<CodeDriftReport>>;
    fn run_fix<'a>(
        &'a self,
        request: ImplementationFixRequest,
        events: SessionEventSender,
        turn: TurnContext,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<ImplementationFixOutcome>> + Send + 'a>>;
}
