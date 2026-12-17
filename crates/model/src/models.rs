//! Provider-neutral runtime model management. Management never becomes a turn.

use crate::{ContextTokenEstimate, ModelContextPolicy, ModelProfileRef, ModelRole, SessionMode};
use zevria_foundation::{ReasoningLevel, ServiceTier, policy::TurnId};

/// An exact profile identity and its selected request settings. Reasoning and
/// service tier are not part of the profile/cache identity.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSelection {
    pub profile: ModelProfileRef,
    pub reasoning_level: ReasoningLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<ServiceTier>,
}

impl ModelSelection {
    pub fn new(profile: ModelProfileRef, reasoning_level: ReasoningLevel) -> Self {
        Self {
            profile,
            reasoning_level,
            service_tier: None,
        }
    }

    pub fn with_service_tier(mut self, service_tier: Option<ServiceTier>) -> Self {
        self.service_tier = service_tier;
        self
    }
}

impl std::fmt::Display for ModelSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} · {}", self.profile, self.reasoning_level)?;
        if let Some(tier) = self.service_tier {
            write!(f, " · {tier}")?;
        }
        Ok(())
    }
}

/// Catalog capabilities, independent of any role's selected level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCandidate {
    pub context: ModelContextPolicy,
    pub reasoning_levels: Vec<ReasoningLevel>,
    pub service_tiers: Vec<ServiceTier>,
}

impl ModelCandidate {
    pub fn supports_service_tier(&self) -> bool {
        !self.service_tiers.is_empty()
    }
}

pub const SESSION_MODELS_VERSION: u32 = 1;

/// Complete selections for the two session-owned roles. New sessions stage
/// these in memory until the first accepted conversation is saved.
/// No reasoning defaults may be inferred on resume.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "SessionModelsWire")]
pub struct SessionModels {
    version: u32,
    build: ModelSelection,
    plan: ModelSelection,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionModelsWire {
    version: u32,
    build: ModelSelection,
    plan: ModelSelection,
}

impl TryFrom<SessionModelsWire> for SessionModels {
    type Error = anyhow::Error;

    fn try_from(value: SessionModelsWire) -> anyhow::Result<Self> {
        anyhow::ensure!(
            value.version == SESSION_MODELS_VERSION,
            "unsupported session models version {}; expected {SESSION_MODELS_VERSION} with complete Build/Plan selections; start a new session or explicitly repair the saved metadata",
            value.version
        );
        Self::new(value.build, value.plan)
    }
}

impl SessionModels {
    pub fn new(build: ModelSelection, plan: ModelSelection) -> anyhow::Result<Self> {
        for (role, selection) in [("Build", &build), ("Plan", &plan)] {
            anyhow::ensure!(
                !selection.profile.provider.trim().is_empty()
                    && !selection.profile.model.trim().is_empty(),
                "session {role} selection requires nonblank provider and model identities"
            );
        }
        Ok(Self {
            version: SESSION_MODELS_VERSION,
            build,
            plan,
        })
    }

    pub fn for_mode(&self, mode: SessionMode) -> &ModelSelection {
        match mode {
            SessionMode::Build => &self.build,
            SessionMode::Plan => &self.plan,
        }
    }

    pub fn reasoning_for_mode(&self, mode: SessionMode) -> ReasoningLevel {
        self.for_mode(mode).reasoning_level
    }

    /// Change the level within the complete selection; never an optional override.
    pub fn with_reasoning(&self, mode: SessionMode, level: ReasoningLevel) -> Self {
        let mut next = self.clone();
        match mode {
            SessionMode::Build => next.build.reasoning_level = level,
            SessionMode::Plan => next.plan.reasoning_level = level,
        }
        next
    }

    pub fn with_selection(
        &self,
        mode: SessionMode,
        target: ModelSelection,
    ) -> anyhow::Result<Self> {
        match mode {
            SessionMode::Build => Self::new(target, self.plan.clone()),
            SessionMode::Plan => Self::new(self.build.clone(), target),
        }
    }
}

/// Opaque checkpoints need an explicitly confirmed source-profile summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayPreflight {
    Compatible(ContextTokenEstimate),
    ConversionRequired { sources: Vec<ModelProfileRef> },
}

/// Both scopes update this session. Transcript durability starts with the first
/// saved conversation; only SessionAndDefault also writes global config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSelectionScope {
    SessionOnly,
    SessionAndDefault,
}

impl ModelSelectionScope {
    pub const fn command(self) -> &'static str {
        match self {
            Self::SessionOnly => "/model-session",
            Self::SessionAndDefault => "/model",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelManagementRequest {
    List {
        mode: SessionMode,
        scope: ModelSelectionScope,
    },
    Select {
        mode: SessionMode,
        scope: ModelSelectionScope,
        target: ModelSelection,
        revision: String,
    },
    /// Register against the exact accepted turn, or retry its paused change.
    SelectAfterTurn(DeferredModelSelection),
    Confirm {
        preview: ModelSelectionPreview,
    },
    Cancel,
    /// Release only the model-change pause, without installing a new route.
    ContinueWithCurrent,
}

/// In-memory intent, never part of a conversation or a provider request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredModelSelection {
    pub turn_id: TurnId,
    /// Turn ids are local to one runtime, even when reopening the same session.
    pub session_generation: String,
    pub mode: SessionMode,
    pub scope: ModelSelectionScope,
    pub target: ModelSelection,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSelectionPreview {
    pub request_id: String,
    /// Fresh for each runtime, including reopening the same transcript.
    pub session_generation: String,
    pub generation: u64,
    pub mode: SessionMode,
    pub scope: ModelSelectionScope,
    pub target: ModelSelection,
    pub source: ModelSelection,
    pub revision: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelManagementResult {
    Catalog {
        mode: SessionMode,
        scope: ModelSelectionScope,
        current: ModelSelection,
        profiles: Vec<ModelCandidate>,
        revision: String,
        session_generation: String,
    },
    /// Accepted for the turn boundary, not installed or persisted.
    Registered(DeferredModelSelection),
    ConfirmationRequired(ModelSelectionPreview),
    Changed {
        role: ModelRole,
        scope: ModelSelectionScope,
        context: ModelContextPolicy,
        reasoning_level: ReasoningLevel,
        service_tier: Option<ServiceTier>,
        snapshot: Option<crate::ContextTokenSnapshot>,
        revision: String,
        unchanged: bool,
    },
    Cancelled,
    ContinuedWithCurrent,
    Rejected {
        code: String,
        message: String,
        checkpoint_installed: bool,
        /// Present after config committed but the session header failed.
        current_revision: Option<String>,
        /// The FIFO is still held by this deferred change.
        queue_paused: bool,
    },
}

impl ModelManagementResult {
    pub fn rejected(code: &str, message: impl Into<String>) -> Self {
        Self::Rejected {
            code: code.into(),
            message: message.into(),
            checkpoint_installed: false,
            current_revision: None,
            queue_paused: false,
        }
    }

    pub fn paused(code: &str, message: impl Into<String>) -> Self {
        Self::Rejected {
            code: code.into(),
            message: message.into(),
            checkpoint_installed: false,
            current_revision: None,
            queue_paused: true,
        }
    }
}

/// Short local settings operations; no config lock crosses provider inference.
pub trait ModelSettingsService: Send + Sync + 'static {
    fn validate(&self, expected_revision: &str) -> anyhow::Result<()>;
    fn save(
        &self,
        expected_revision: &str,
        role: ModelRole,
        target: &ModelSelection,
    ) -> anyhow::Result<String>;
}

pub const fn mode_role(mode: SessionMode) -> ModelRole {
    match mode {
        SessionMode::Build => ModelRole::Build,
        SessionMode::Plan => ModelRole::Plan,
    }
}
