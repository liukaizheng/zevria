use crate::*;
use std::{fmt, sync::Arc};
/// Invalid committed session replay. The engine cannot resume work after this error.
/// Repair must happen outside the failed engine, preserving the original evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionReplayError {
    Directives(String),
    Skills(String),
    Plan(String),
    Ensemble(String),
    Both { skills: String, plan: String },
}

impl fmt::Display for SessionReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directives(error) => write!(
                f,
                "invalid instruction replay: {error}; start a fresh session"
            ),
            Self::Skills(error) => write!(f, "invalid skill replay: {error}"),
            Self::Plan(error) => write!(f, "invalid Plan replay: {error}"),
            Self::Ensemble(error) => write!(f, "invalid ensemble replay: {error}"),
            Self::Both { skills, plan } => write!(
                f,
                "invalid skill replay: {skills}; invalid Plan replay: {plan}"
            ),
        }
    }
}
impl std::error::Error for SessionReplayError {}
impl SessionReplayError {
    /// Preflight replay linkage and reducers before opening writable handles or publishing projections.
    pub fn validate<'a>(items: impl Into<crate::Items<'a>>) -> Result<(), Self> {
        let items = items.into();
        validate_session_replay(items).map(|_| ())
    }
}

/// All reducers validated together, including the context needed for suffix replay.
#[derive(Debug, Clone, Default)]
pub struct ValidatedSessionReplay {
    pub instructions: InstructionReplayState,
    pub plan: Arc<PlanWorkflowState>,
    pub plan_ledger: Arc<zevria_workflow::PlanImplementationLedger>,
    ensemble: crate::ensemble_review_history::EnsembleReviewReplay,
}

impl ValidatedSessionReplay {
    /// Consume staging state: partially failed reductions can never be installed.
    /// Failure is deliberately not a classified SessionReplayError: independent
    /// Skills/Plan/Both precedence requires the full committed evidence. Owners
    /// must fall back to validate_session_replay before exposing such an error.
    pub fn apply_suffix<'a>(self, items: impl Into<Items<'a>>) -> anyhow::Result<Self> {
        self.extend(items.into(), false)
    }
    pub(crate) fn extend(mut self, items: Items<'_>, decoded: bool) -> anyhow::Result<Self> {
        self.ensemble = self
            .ensemble
            .apply_suffix(items)
            .map_err(anyhow::Error::msg)?;
        self.instructions = if decoded {
            self.instructions.apply_records(items, true)?
        } else {
            self.instructions.apply_suffix(items)?
        };
        for item in items {
            if let TranscriptItem::Plan(record) = item {
                Arc::make_mut(&mut self.plan_ledger).apply(record)?;
                self.plan = Arc::new(zevria_workflow::plan::apply_plan_record(
                    Arc::unwrap_or_clone(self.plan),
                    record,
                )?);
            }
        }
        Ok(self)
    }
}

pub fn validate_session_replay<'a>(
    items: impl Into<crate::Items<'a>>,
) -> Result<ValidatedSessionReplay, SessionReplayError> {
    let items = items.into();
    validate_replay(items, false)
}

/// Typed decoding already checked local record fields. Reduce cross-record
/// constraints without revalidating image prompts, rendered directives, etc.
pub(crate) fn validate_replay<'a>(
    items: impl Into<crate::Items<'a>>,
    decoded: bool,
) -> Result<ValidatedSessionReplay, SessionReplayError> {
    validate_located(items.into(), decoded, &mut None)
}

/// Report the location from the reducer that won error precedence, not the
/// last reducer to run. Locations never become part of the replay state.
pub(crate) fn validate_located(
    items: Items<'_>,
    decoded: bool,
    at: &mut Option<usize>,
) -> Result<ValidatedSessionReplay, SessionReplayError> {
    #[cfg(feature = "test-support")]
    crate::replay_probe::record(|counts| counts.validations += 1);
    let ensemble = crate::ensemble_review_history::EnsembleReviewReplay::default()
        .apply_located(items, at)
        .map_err(SessionReplayError::Ensemble)?;
    let instructions = InstructionReplayState::replay_with(items, decoded, at);
    let mut plan_at = None;
    let plan = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| item.plan_record().map(|r| (i, r)))
        .try_fold(
            (
                PlanWorkflowState::Idle,
                zevria_workflow::PlanImplementationLedger::default(),
            ),
            |(state, mut ledger), (index, record)| -> anyhow::Result<_> {
                plan_at = Some(index);
                ledger.apply(record)?;
                Ok((zevria_workflow::apply_plan_record(state, record)?, ledger))
            },
        )
        .map_err(|error| format!("{error:#}"));
    match instructions {
        Ok(instructions) => {
            let (plan, ledger) = plan.map_err(|e| {
                *at = plan_at;
                SessionReplayError::Plan(e)
            })?;
            Ok(ValidatedSessionReplay {
                instructions,
                plan: Arc::new(plan),
                plan_ledger: Arc::new(ledger),
                ensemble,
            })
        }
        Err(error) => {
            // Preserve Skills/Plan/Both priority for invalid committed evidence.
            let skills = replay_active_skills(items).map_err(|error| {
                *at = error
                    .downcast_ref::<crate::instruction_replay::SkillLifecycleLocation>()
                    .map(|loc| loc.0);
                format!("{error:#}")
            });
            match (skills, plan) {
                (Err(skills), Err(plan)) => Err(SessionReplayError::Both { skills, plan }),
                (Err(error), _) => Err(SessionReplayError::Skills(error)),
                (_, Err(error)) => {
                    *at = plan_at;
                    Err(SessionReplayError::Plan(error))
                }
                (Ok(_), Ok(_)) => Err(SessionReplayError::Directives(error.to_string())),
            }
        }
    }
}
