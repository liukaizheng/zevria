//! Provider-neutral host boundary for cross-session implementation tracking.
use std::path::PathBuf;

use zevria_workflow::{PlanImplementationId, PlanImplementationRecord, PlanReviewId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedImplementation {
    pub record: PlanImplementationRecord,
    pub build_session_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImplementationReviewFixState {
    /// The latest `/fix-implementation` for `review_id` completed. `reply` is the
    /// latest settled non-blank Build assistant reply since that fix (including
    /// subsequent completed Build turns), or `None` when none is available.
    Completed {
        review_id: PlanReviewId,
        reply: Option<String>,
    },
    /// The latest `/fix-implementation` for `review_id` started, but did not complete.
    Incomplete { review_id: PlanReviewId },
}

impl ImplementationReviewFixState {
    pub const fn review_id(&self) -> PlanReviewId {
        match self {
            Self::Completed { review_id, .. } | Self::Incomplete { review_id } => *review_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplementationReviewRequest {
    pub implementation_id: PlanImplementationId,
    pub plan_session_id: String,
    pub build_session_id: String,
    pub plan_transcript_path: PathBuf,
    pub latest_fix: Option<ImplementationReviewFixState>,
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
