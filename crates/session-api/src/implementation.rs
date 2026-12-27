//! Read-only host boundary for Plan and Build session routing.
use std::path::PathBuf;

use zevria_workflow::{PlanHandoff, PlanImplementationId, PlanReviewId};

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
    /// Resolve an unused reservation from the exact source root. Before lease
    /// acquisition, reject a busy target. At admission the engine already owns
    /// its lease and must instead match its own ID to the reservation.
    fn check_handoff(
        &self,
        handoff: &PlanHandoff,
        leased_build_id: Option<&str>,
    ) -> anyhow::Result<String>;
    /// Advisory only: check path occupancy and lease, without opening either history.
    fn build_target_available(&self, build_session_id: &str) -> anyhow::Result<bool>;
    fn session_transcript_path(&self, session_id: &str) -> anyhow::Result<Option<PathBuf>>;
}
