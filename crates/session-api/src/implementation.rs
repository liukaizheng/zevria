//! Provider-neutral host boundary for cross-session implementation tracking.
use std::path::PathBuf;

use zevria_workflow::{PlanImplementationId, PlanImplementationRecord, PlanReviewId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedImplementation {
    pub record: PlanImplementationRecord,
    pub build_session_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplementationReviewRequest {
    pub implementation_id: PlanImplementationId,
    pub plan_session_id: String,
    pub build_session_id: String,
    pub plan_transcript_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplementationFixRequest {
    pub review_id: PlanReviewId,
    pub implementation_id: PlanImplementationId,
    pub plan_session_id: String,
    pub build_session_id: String,
    pub build_transcript_path: PathBuf,
    pub prompt: String,
}

pub trait PlanImplementationService: Send + Sync + 'static {
    fn record_approved(&self, record: PlanImplementationRecord) -> anyhow::Result<()>;
    fn save_implementation(&self, record: PlanImplementationRecord) -> anyhow::Result<()>;
    fn load_for_plan_session(
        &self,
        plan_session_id: &str,
    ) -> anyhow::Result<Vec<LoadedImplementation>>;
    fn session_transcript_path(&self, session_id: &str) -> anyhow::Result<Option<PathBuf>>;
}
