//! Correlated, renderer-independent model picker lifecycle.
//!
//! Frontends own filtering, focus, geometry and navigation. This state owns the
//! captured root mode/scope and all protocol identity, including cancellation.
use zevria_foundation::{ServiceTier, SessionMode, policy::TurnId};
use zevria_model::models::{
    DeferredModelSelection, ModelCandidate, ModelManagementRequest as Request,
    ModelManagementResult as Result, ModelSelection, ModelSelectionPreview, ModelSelectionScope,
    mode_role,
};
use zevria_session_api::{ManagementCommand, SessionCommand};

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StagedSelection {
    pub profile: usize,
    pub reasoning: usize,
    pub service_tier: Option<ServiceTier>,
}

// Reduce the signed delta before adding so even isize::MIN/MAX are safe.
fn wrap_index(index: usize, delta: isize, len: usize) -> usize {
    (index + delta.rem_euclid(len as isize) as usize) % len
}

pub fn service_tier_label(tier: Option<ServiceTier>) -> &'static str {
    tier.map_or("unset (omit)", ServiceTier::as_str)
}

#[derive(Default)]
pub enum ModelPhase {
    #[default]
    Settled,
    Loading,
    Selecting(Option<StagedSelection>),
    Conversion {
        preview: ModelSelectionPreview,
        staged: Option<StagedSelection>,
    },
    PendingChange {
        target: ModelSelection,
        staged: Option<StagedSelection>,
    },
    Registered {
        staged: Option<StagedSelection>,
    },
    Cancelling {
        target: Option<ModelSelection>,
        staged: Option<StagedSelection>,
    },
    ContinuingWithCurrent,
    Error {
        message: String,
        staged: Option<StagedSelection>,
    },
}
impl ModelPhase {
    fn target(&self) -> Option<&ModelSelection> {
        match self {
            Self::Conversion { preview, .. } => Some(&preview.target),
            Self::PendingChange { target, .. } => Some(target),
            Self::Cancelling { target, .. } => target.as_ref(),
            _ => None,
        }
    }
}

struct TurnBinding {
    id: TurnId,
    selection: Option<DeferredModelSelection>,
    // Whether this request also owns an engine-side barrier. The submitted
    // selection keeps the frontend paused even if registration was refused.
    held: bool,
}

#[derive(Default)]
pub struct ModelPicker {
    pub phase: ModelPhase,
    pub commands: crate::outbox::CommandOutbox,
    pub request_id: String,
    pub mode: Option<SessionMode>,
    pub scope: Option<ModelSelectionScope>,
    pub profiles: Vec<ModelCandidate>,
    pub current: Option<ModelSelection>,
    pub revision: String,
    visible: bool,
    turn: Option<TurnBinding>,
    session_generation: String,
    profile_drafts: Vec<Option<(usize, Option<ServiceTier>)>>,
    settlement_notice: Option<String>,
}
impl ModelPicker {
    /// Selectable profiles matching the query, in catalog order.
    pub fn filter_indices(&self, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        self.profiles
            .iter()
            .enumerate()
            .filter(|(_, profile)| !profile.reasoning_levels.is_empty())
            .filter_map(|(index, profile)| {
                profile
                    .context
                    .profile
                    .to_string()
                    .to_lowercase()
                    .contains(&query)
                    .then_some(index)
            })
            .collect()
    }

    pub fn service_tier_options(&self, profile: usize) -> Vec<Option<ServiceTier>> {
        let Some(candidate) = self
            .profiles
            .get(profile)
            .filter(|candidate| candidate.supports_service_tier())
        else {
            return Vec::new();
        };
        std::iter::once(None)
            .chain(candidate.service_tiers.iter().copied().map(Some))
            .collect()
    }

    pub fn is_open(&self) -> bool {
        self.visible
    }
    pub fn is_settled(&self) -> bool {
        matches!(self.phase, ModelPhase::Settled)
    }
    pub fn reopen(&mut self) -> bool {
        if self.is_settled() || self.visible {
            return false;
        }
        self.visible = true;
        true
    }
    fn settle(&mut self) {
        self.visible = false;
        self.phase = ModelPhase::Settled;
        self.turn = None;
    }
    pub fn turn_bound(&self) -> bool {
        self.turn.is_some()
    }
    fn deferred_selection(&self) -> Option<&DeferredModelSelection> {
        self.turn.as_ref()?.selection.as_ref()
    }
    pub fn deferred_status(&self) -> Option<String> {
        let selection = self.deferred_selection()?;
        let state = match self.phase {
            ModelPhase::Selecting(_) | ModelPhase::Error { .. } | ModelPhase::Conversion { .. } => {
                "paused"
            }
            _ => "pending",
        };
        Some(format!(
            "Next turn ({}): {} ({state})",
            selection.mode, selection.target
        ))
    }
    pub fn can_continue_with_current(&self) -> bool {
        self.deferred_selection().is_some()
            && matches!(
                self.phase,
                ModelPhase::Selecting(_) | ModelPhase::Error { .. } | ModelPhase::Conversion { .. }
            )
    }
    pub fn continue_with_current(&mut self) -> bool {
        if !self.can_continue_with_current() {
            return false;
        }
        if self.turn.as_ref().is_some_and(|turn| turn.held) {
            self.phase = ModelPhase::ContinuingWithCurrent;
            self.send(Request::ContinueWithCurrent);
        } else {
            // A stale or foreign turn cannot acquire a barrier in this engine.
            // Only the frontend is paused, and this explicit choice releases it.
            self.settle();
        }
        true
    }
    pub fn can_withdraw(&self) -> bool {
        self.deferred_selection().is_some()
            && matches!(
                self.phase,
                ModelPhase::PendingChange { .. }
                    | ModelPhase::Registered { .. }
                    | ModelPhase::Conversion { .. }
            )
    }
    /// Closing never cancels an already submitted turn-bound change.
    pub fn close(&mut self) {
        if self.turn_bound() {
            if self.deferred_selection().is_none() {
                self.settle();
            } else {
                self.visible = false;
            }
        } else {
            self.cancel();
        }
    }
    pub fn pending(&self) -> bool {
        matches!(
            self.phase,
            ModelPhase::Loading
                | ModelPhase::PendingChange { .. }
                | ModelPhase::Registered { .. }
                | ModelPhase::Cancelling { .. }
                | ModelPhase::ContinuingWithCurrent
        )
    }
    pub fn preview(&self) -> Option<&ModelSelectionPreview> {
        match &self.phase {
            ModelPhase::Conversion { preview, .. } => Some(preview),
            _ => None,
        }
    }
    pub fn error(&self) -> Option<&str> {
        match &self.phase {
            ModelPhase::Error { message, .. } => Some(message),
            _ => None,
        }
    }
    /// Duplicate activation never replaces an outstanding request/cancellation.
    pub fn show(&mut self, mode: SessionMode, scope: ModelSelectionScope) -> bool {
        self.show_at(mode, scope, None)
    }
    pub fn show_at(
        &mut self,
        mode: SessionMode,
        scope: ModelSelectionScope,
        turn: Option<TurnId>,
    ) -> bool {
        if !self.is_settled() {
            return false;
        }
        *self = Self {
            phase: ModelPhase::Loading,
            visible: true,
            turn: turn.map(|id| TurnBinding {
                id,
                selection: None,
                held: false,
            }),
            mode: Some(mode),
            scope: Some(scope),
            request_id: crate::outbox::RequestIdAllocator::allocate("model-"),
            ..Self::default()
        };
        self.send(Request::List { mode, scope });
        true
    }
    fn send(&mut self, request: Request) {
        self.commands
            .push_back(SessionCommand::Manage(ManagementCommand::Models {
                request_id: self.request_id.clone(),
                request,
            }));
    }
    pub fn cancel(&mut self) {
        if self.turn_bound() && !self.can_withdraw() {
            self.close();
        } else if !self.is_settled() && !matches!(self.phase, ModelPhase::Cancelling { .. }) {
            self.phase = ModelPhase::Cancelling {
                target: self.target().cloned(),
                staged: self.staged(),
            };
            self.send(Request::Cancel);
        }
    }
    fn target(&self) -> Option<&ModelSelection> {
        self.phase
            .target()
            .or_else(|| self.deferred_selection().map(|selection| &selection.target))
    }
    /// A cancellation can race a partially durable failure. The sheet may
    /// close, but the caller must surface this correlated outcome as a notice.
    pub fn take_settlement_notice(&mut self) -> Option<String> {
        self.settlement_notice.take()
    }
    /// Disconnect/session replacement retires request identity, not just the sheet.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn staged(&self) -> Option<StagedSelection> {
        match self.phase {
            ModelPhase::Selecting(staged)
            | ModelPhase::Conversion { staged, .. }
            | ModelPhase::PendingChange { staged, .. }
            | ModelPhase::Registered { staged }
            | ModelPhase::Cancelling { staged, .. }
            | ModelPhase::Error { staged, .. } => staged,
            _ => None,
        }
    }
    pub fn staged_selection(&self) -> Option<ModelSelection> {
        let staged = self.staged()?;
        let candidate = self.profiles.get(staged.profile)?;
        let level = *candidate.reasoning_levels.get(staged.reasoning)?;
        Some(
            ModelSelection::new(candidate.context.profile.clone(), level)
                .with_service_tier(staged.service_tier),
        )
    }
    pub fn has_changes(&self) -> bool {
        self.staged_selection()
            .is_some_and(|staged| self.current.as_ref() != Some(&staged))
    }
    fn editing(&self) -> bool {
        matches!(
            self.phase,
            ModelPhase::Selecting(_) | ModelPhase::Error { .. }
        )
    }
    fn stage_profile(&self, profile: usize) -> Option<StagedSelection> {
        let candidate = self.profiles.get(profile)?;
        if candidate.reasoning_levels.is_empty() {
            return None;
        }
        let (reasoning, service_tier) = self.profile_drafts[profile].unwrap_or_else(|| {
            let reasoning = self
                .current
                .as_ref()
                .and_then(|current| {
                    candidate
                        .reasoning_levels
                        .iter()
                        .position(|level| *level == current.reasoning_level)
                })
                .unwrap_or(0);
            let service_tier = self
                .current
                .as_ref()
                .and_then(|current| current.service_tier)
                .filter(|tier| candidate.service_tiers.contains(tier));
            (reasoning, service_tier)
        });
        Some(StagedSelection {
            profile,
            reasoning,
            service_tier,
        })
    }
    pub fn choose_model(&mut self, profile: usize) -> bool {
        if !self.editing() {
            return false;
        }
        let Some(staged) = self.stage_profile(profile) else {
            return false;
        };
        if self.staged() == Some(staged) {
            return false;
        }
        self.phase = ModelPhase::Selecting(Some(staged));
        true
    }
    fn save_draft(&mut self, staged: StagedSelection) -> bool {
        if self.staged() == Some(staged) {
            return false;
        }
        self.profile_drafts[staged.profile] = Some((staged.reasoning, staged.service_tier));
        self.phase = ModelPhase::Selecting(Some(staged));
        true
    }
    pub fn choose_effort(&mut self, selected: usize) -> bool {
        let Some(mut staged) = self.staged().filter(|_| self.editing()) else {
            return false;
        };
        if self
            .profiles
            .get(staged.profile)
            .is_none_or(|candidate| selected >= candidate.reasoning_levels.len())
        {
            return false;
        }
        staged.reasoning = selected;
        self.save_draft(staged)
    }
    pub fn choose_service_tier(&mut self, tier: Option<ServiceTier>) -> bool {
        let Some(mut staged) = self.staged().filter(|_| self.editing()) else {
            return false;
        };
        if !self.service_tier_options(staged.profile).contains(&tier) {
            return false;
        }
        staged.service_tier = tier;
        self.save_draft(staged)
    }
    pub fn step_effort(&mut self, delta: isize) -> bool {
        let Some(staged) = self.staged().filter(|_| self.editing()) else {
            return false;
        };
        let Some(candidate) = self.profiles.get(staged.profile) else {
            return false;
        };
        let len = candidate.reasoning_levels.len();
        if len < 2 {
            return false;
        }
        self.choose_effort(wrap_index(staged.reasoning, delta, len))
    }
    pub fn step_service_tier(&mut self, delta: isize) -> bool {
        let Some(staged) = self.staged().filter(|_| self.editing()) else {
            return false;
        };
        let options = self.service_tier_options(staged.profile);
        let Some(index) = options.iter().position(|tier| *tier == staged.service_tier) else {
            return false;
        };
        let next = wrap_index(index, delta, options.len());
        self.choose_service_tier(options[next])
    }
    /// A real conversion needs its own subsequent confirmation using the
    /// exact engine-issued preview.
    pub fn apply(&mut self) -> bool {
        if !self.editing() {
            return false;
        }
        let Some(target) = self.staged_selection() else {
            return false;
        };
        self.phase = ModelPhase::PendingChange {
            target: target.clone(),
            staged: self.staged(),
        };
        let mode = self.mode.expect("open mode");
        let scope = self.scope.expect("open scope");
        let revision = self.revision.clone();
        if let Some(turn) = &mut self.turn {
            let selection = DeferredModelSelection {
                turn_id: turn.id,
                session_generation: self.session_generation.clone(),
                mode,
                scope,
                target,
                revision,
            };
            turn.selection = Some(selection.clone());
            self.visible = false;
            self.send(Request::SelectAfterTurn(selection));
        } else {
            self.send(Request::Select {
                mode,
                scope,
                target,
                revision,
            });
        }
        true
    }
    pub fn confirm_conversion(&mut self) -> bool {
        let Some(preview) = self.preview().cloned() else {
            return false;
        };
        self.phase = ModelPhase::PendingChange {
            target: preview.target.clone(),
            staged: self.staged(),
        };
        self.send(Request::Confirm { preview });
        true
    }
    /// Only a correlated result may authorize root metadata installation. Late
    /// catalog/preview results cannot reopen cancellation; a committed success
    /// racing cancellation must still be installed by the caller.
    pub fn accept(&mut self, request_id: &str, result: &Result) -> bool {
        if self.is_settled() || self.request_id != request_id {
            return false;
        }
        let correlated = match result {
            Result::Catalog { mode, scope, .. } => {
                matches!(
                    self.phase,
                    ModelPhase::Loading | ModelPhase::Cancelling { .. }
                ) && Some(*mode) == self.mode
                    && Some(*scope) == self.scope
            }
            Result::Registered(selection) => {
                self.deferred_selection() == Some(selection)
                    && matches!(
                        self.phase,
                        ModelPhase::PendingChange { .. } | ModelPhase::Cancelling { .. }
                    )
            }
            Result::ConfirmationRequired(preview) => {
                matches!(
                    self.phase,
                    ModelPhase::PendingChange { .. }
                        | ModelPhase::Registered { .. }
                        | ModelPhase::Cancelling { .. }
                ) && preview.request_id == self.request_id
                    && Some(preview.mode) == self.mode
                    && Some(preview.scope) == self.scope
                    && preview.revision == self.revision
                    && self.target() == Some(&preview.target)
                    && (!self.turn_bound() || preview.session_generation == self.session_generation)
            }
            Result::Changed {
                role,
                scope,
                context,
                reasoning_level,
                service_tier,
                ..
            } => {
                matches!(
                    self.phase,
                    ModelPhase::PendingChange { .. }
                        | ModelPhase::Registered { .. }
                        | ModelPhase::Cancelling { .. }
                ) && self.mode.map(mode_role) == Some(*role)
                    && Some(*scope) == self.scope
                    && self.target().is_some_and(|target| {
                        target.profile == context.profile
                            && target.reasoning_level == *reasoning_level
                            && target.service_tier == *service_tier
                    })
            }
            Result::Cancelled => {
                !self.turn_bound() || matches!(self.phase, ModelPhase::Cancelling { .. })
            }
            Result::ContinuedWithCurrent => matches!(self.phase, ModelPhase::ContinuingWithCurrent),
            Result::Rejected { .. } => true,
        };
        if !correlated {
            return false;
        }
        let cancelling = matches!(self.phase, ModelPhase::Cancelling { .. });
        match result {
            Result::Catalog {
                current,
                profiles,
                revision,
                session_generation,
                ..
            } => {
                self.profiles = profiles.clone();
                self.profile_drafts = vec![None; profiles.len()];
                self.current = Some(current.clone());
                self.revision = revision.clone();
                self.session_generation = session_generation.clone();
                if !cancelling {
                    let mut selectable = profiles
                        .iter()
                        .enumerate()
                        .filter(|(_, candidate)| !candidate.reasoning_levels.is_empty());
                    let first = selectable.clone().next();
                    let staged = selectable
                        .find(|(_, candidate)| candidate.context.profile == current.profile)
                        .or(first)
                        .and_then(|(profile, _)| self.stage_profile(profile));
                    self.phase = ModelPhase::Selecting(staged);
                }
            }
            Result::Registered(_) => {
                self.turn.as_mut().expect("correlated turn").held = true;
                if !cancelling {
                    self.phase = ModelPhase::Registered {
                        staged: self.staged(),
                    };
                }
            }
            Result::ConfirmationRequired(preview) => {
                if let Some(turn) = &mut self.turn {
                    turn.held = true;
                }
                if !cancelling {
                    self.visible = true;
                    self.phase = ModelPhase::Conversion {
                        preview: preview.clone(),
                        staged: self.staged(),
                    };
                }
            }
            Result::Changed { .. } | Result::Cancelled | Result::ContinuedWithCurrent => {
                self.settle()
            }
            Result::Rejected {
                message,
                current_revision,
                checkpoint_installed,
                queue_paused,
                ..
            } => {
                if cancelling && (*checkpoint_installed || current_revision.is_some()) {
                    self.settlement_notice = Some(message.clone());
                }
                if let Some(revision) = current_revision
                    && self.scope == Some(ModelSelectionScope::SessionAndDefault)
                {
                    self.revision = revision.clone();
                }
                if let Some(turn) = &mut self.turn {
                    turn.held |= *queue_paused;
                }
                if cancelling && self.deferred_selection().is_none() {
                    self.settle();
                } else {
                    self.visible = true;
                    self.phase = ModelPhase::Error {
                        message: message.clone(),
                        staged: self.staged(),
                    };
                }
            }
        }
        true
    }
    pub fn scope_label(&self) -> &'static str {
        match self.scope {
            Some(ModelSelectionScope::SessionOnly) => {
                "This session only. Kept on /new, fresh handoff and resume; config unchanged."
            }
            Some(ModelSelectionScope::SessionAndDefault) => {
                "This session and global default. Kept on /new, fresh handoff and resume; updates config."
            }
            None => "",
        }
    }
}
