//! Model changes apply between turns. Checkpoint-first persistence is deliberate:
//! failure saving defaults may leave a useful portable checkpoint, never a
//! new route with history it cannot read.
use crate::session::SessionEngine;
use crate::session::kernel::request_plan::HistoryView;
use crate::session::kernel::state::{EnginePhase, ModelManagement, ModelManagementContext};
use crate::session::turn::tools::assistant_tool_calls;
use crate::session::workflow::compaction::{
    append_plan_context, append_task_snapshot_context, snapshot_model_input,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use zevria_content::assistant_plain_text;
use zevria_foundation::config::{ModelContextPolicy, ModelProfileRef};
use zevria_foundation::policy::{ModelRole, SessionMode, TurnId, TurnPolicy};
use zevria_model::compaction::{
    CompactionBackend, CompactionCheckpoint, CompactionTrigger, local_replacement_history,
    select_recent_user_messages,
};
use zevria_model::config::CompactionPolicy;
use zevria_model::request::{
    InputTokenCount, ModelRequest, ModelRequestItem, OwnedModelRequestItem,
};
use zevria_model::telemetry::{ContextTokenSnapshot, ContextTokenSource};
use zevria_session_api::ManagementEvent;
use zevria_session_api::event::{ProgressReporter, SessionEvent, SessionEventSender};
use zevria_session_api::provider::ModelProvider;
use zevria_session_api::turn::TurnContext;
use zevria_transcript::SessionReplayError;
use zevria_transcript::transcript::{TranscriptItem, latest_successful_task_snapshot};
use zevria_workflow::plan::PlanWorkflowState;

use anyhow::Context as _;
use zevria_model::models::{
    DeferredModelSelection, ModelCandidate, ModelManagementRequest as Request,
    ModelManagementResult as Result, ModelSelection, ModelSelectionPreview, ModelSelectionScope,
    ModelSettingsService, ReplayPreflight, SessionModels, mode_role,
};

/// Read-only turn projection. No provider borrow, config I/O or history work
/// is needed to answer List or check registration while inference owns the engine.
pub(in crate::session) struct ModelCatalogProjection {
    current: SessionModels,
    profiles: Vec<ModelCandidate>,
    revision: String,
    session_generation: String,
}

impl ModelCatalogProjection {
    pub(in crate::session) fn catalog(
        &self,
        mode: SessionMode,
        scope: ModelSelectionScope,
    ) -> Result {
        Result::Catalog {
            mode,
            scope,
            current: self.current.for_mode(mode).clone(),
            profiles: self.profiles.clone(),
            revision: self.revision.clone(),
            session_generation: self.session_generation.clone(),
        }
    }

    pub(in crate::session) fn matches_runtime(&self, selection: &DeferredModelSelection) -> bool {
        self.session_generation == selection.session_generation
    }

    pub(in crate::session) fn check_target(
        &self,
        selection: &DeferredModelSelection,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.revision == selection.revision,
            "model settings changed; reopen {} before selecting",
            selection.scope.command()
        );
        let target = &selection.target;
        anyhow::ensure!(
            self.profiles.iter().any(|candidate| {
                candidate.context.profile == target.profile
                    && candidate.reasoning_levels.contains(&target.reasoning_level)
                    && target
                        .service_tier
                        .is_none_or(|tier| candidate.service_tiers.contains(&tier))
            }),
            "the selected profile, reasoning level or service tier is unavailable"
        );
        Ok(())
    }
}

/// One validated selection intent, carried through preview/conversion/commit.
struct ModelSelectionProposal {
    models: ModelManagementContext,
    mode: SessionMode,
    scope: ModelSelectionScope,
    target: ModelSelection,
    confirmed: Option<ModelSelectionPreview>,
    role: ModelRole,
    selections: zevria_model::models::SessionModels,
    context: ModelContextPolicy,
    prepared_compaction: CompactionPolicy,
    current: ModelSelection,
    policy: TurnPolicy,
}
enum SelectionPreparation {
    ConfirmationRequired(Box<ModelSelectionPreview>),
    Ready(Option<CompactionCheckpoint>),
}

fn cancelled_deferred_change() -> Result {
    Result::paused(
        "change_cancelled",
        "Model change cancelled. Retry, choose another model, or continue with the current model to release queued messages.",
    )
}

impl<P: ModelProvider> SessionEngine<P> {
    /// Local restoration telemetry for root modes, never a startup model call.
    pub fn restored_model_contexts(
        &self,
    ) -> std::result::Result<Vec<ContextTokenSnapshot>, SessionReplayError> {
        self.ensure_replay_valid()?;
        Ok([SessionMode::Build, SessionMode::Plan]
            .into_iter()
            .filter_map(|mode| {
                let policy = self.policies.policy(mode);
                let role = policy.model_role;
                let context = self.context_policy(role);
                let (local, usage) = self.local_context_candidates(policy).ok()?;
                let estimate = usage.unwrap_or(local);
                Some(ContextTokenSnapshot {
                    profile: context.profile.clone(),
                    model_role: role,
                    projected_input_tokens: estimate.complete_tokens(),
                    known_input_tokens: estimate.known_tokens(),
                    unresolved_media: estimate.unresolved_media,
                    source: if estimate.complete_tokens().is_none() {
                        ContextTokenSource::IncompleteEstimate
                    } else if usage.is_some() {
                        ContextTokenSource::UsagePlusDelta
                    } else {
                        ContextTokenSource::LocalEstimate
                    },
                    automatic_trigger: self.compaction.trigger_tokens(role),
                    input_token_limit: context.input_token_limit,
                    context_window_tokens: context.context_window_tokens,
                })
            })
            .collect())
    }

    pub fn with_model_management(
        mut self,
        service: Arc<dyn ModelSettingsService>,
        revision: String,
    ) -> Self {
        self.clear_model_preview();
        let context = ModelManagementContext {
            service,
            revision,
            generation: 0,
            session_generation: zevria_transcript::transcript::pick_session_id(),
        };
        self.capabilities.models = Some(ModelManagement {
            context,
            preview: None,
        });
        self
    }

    pub(in crate::session) fn model_management(&self) -> Option<&ModelManagementContext> {
        self.capabilities
            .models
            .as_ref()
            .map(|models| &models.context)
    }
    pub(in crate::session) fn model_management_mut(
        &mut self,
    ) -> Option<&mut ModelManagementContext> {
        self.capabilities
            .models
            .as_mut()
            .map(|models| &mut models.context)
    }
    pub(in crate::session) fn model_preview(&self) -> Option<&ModelSelectionPreview> {
        self.capabilities
            .models
            .as_ref()
            .and_then(|models| models.preview.as_ref())
    }
    fn clear_model_preview(&mut self) {
        if let Some(models) = &mut self.capabilities.models {
            models.preview = None;
        }
    }

    pub(in crate::session) fn cancel_model_preview(&mut self, request_id: &str) {
        if self
            .model_preview()
            .is_some_and(|preview| preview.request_id == request_id)
        {
            self.clear_model_preview();
        }
    }

    pub(in crate::session) fn set_model_preview(
        &mut self,
        preview: ModelSelectionPreview,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            matches!(self.phase, EnginePhase::Idle) && self.capabilities.models.is_some(),
            "model confirmation requires idle management"
        );
        self.capabilities
            .models
            .as_mut()
            .expect("management checked")
            .preview = Some(preview);
        Ok(())
    }

    pub(in crate::session) fn invalidate_model_preview(&mut self) {
        self.clear_model_preview();
        if let Some(models) = self.model_management_mut() {
            models.generation = models.generation.saturating_add(1);
        }
        self.context.count_failures.clear();
    }

    pub(in crate::session) fn model_management_allowed(&self) -> anyhow::Result<()> {
        self.ensure_replay_valid()?;
        anyhow::ensure!(
            !self.conversation.is_read_only(),
            "model changes are unavailable for read-only history"
        );
        anyhow::ensure!(
            !matches!(self.plan_state()?, PlanWorkflowState::Ready { .. }),
            "resolve the pending Plan approval before changing models"
        );
        anyhow::ensure!(
            self.conversation.persistence_error().is_none(),
            "repair transcript persistence before changing models"
        );
        anyhow::ensure!(
            self.model_management().is_some(),
            "model management is unavailable in this session"
        );
        Ok(())
    }

    pub(in crate::session) fn model_catalog_projection(
        &self,
    ) -> anyhow::Result<ModelCatalogProjection> {
        let models = self
            .model_management()
            .context("model management is unavailable")?;
        Ok(ModelCatalogProjection {
            current: self
                .conversation
                .session_models()
                .context("session model metadata is missing")?
                .clone(),
            profiles: self.provider.model_catalog(),
            revision: models.revision.clone(),
            session_generation: models.session_generation.clone(),
        })
    }

    /// Return whether a deferred change still owns the dispatch barrier after
    /// its result has been published. Idle maintenance keeps its old behavior.
    pub(in crate::session) async fn manage_models(
        &mut self,
        request_id: String,
        request: Request,
        events: &SessionEventSender,
        cancellation: &CancellationToken,
        deferred: bool,
    ) -> std::result::Result<bool, SessionReplayError> {
        self.replay_changed()?;
        let result = self
            .prepare_model_selection(&request_id, request, events, cancellation)
            .await;
        self.ensure_replay_valid()?;
        let mut result = result.unwrap_or_else(|error| {
            if cancellation.is_cancelled() {
                Result::Cancelled
            } else {
                Result::rejected("selection_failed", format!("{error:#}"))
            }
        });
        if deferred {
            match &mut result {
                Result::Cancelled => result = cancelled_deferred_change(),
                Result::Rejected { queue_paused, .. } => *queue_paused = true,
                _ => {}
            }
            if matches!(result, Result::Rejected { .. }) {
                self.cancel_model_preview(&request_id);
            }
        }
        let hold = deferred && !matches!(result, Result::Changed { .. });
        if matches!(
            result,
            Result::Catalog { .. } | Result::ConfirmationRequired(_)
        ) {
            // Publication may wait on lifecycle backpressure after preparation
            // finished. A consumed cancellation must still yield a terminal
            // reply, not a catalog/preview that strands the cancelling picker.
            // Lifecycle send reserves capacity before sequencing, so dropping
            // this nonterminal send cannot publish a partial/duplicate event.
            tokio::select! {
                biased;
                () = cancellation.cancelled() => {
                    self.cancel_model_preview(&request_id);
                    let _ = events.send(SessionEvent::Manage(ManagementEvent::ModelsResult {
                        request_id: request_id.clone(),
                        result: Box::new(if deferred { cancelled_deferred_change() } else { Result::Cancelled }),
                    })).await;
                }
                _ = events.send(SessionEvent::Manage(ManagementEvent::ModelsResult { request_id: request_id.clone(), result: Box::new(result) })) => {}
            }
        } else {
            // Never hide an already committed success or partial-save failure
            // behind cancellation, even if its acknowledgement was delayed.
            let _ = events
                .send(SessionEvent::Manage(ManagementEvent::ModelsResult {
                    request_id,
                    result: Box::new(result),
                }))
                .await;
        }
        Ok(hold)
    }

    pub(in crate::session) async fn selection_fits(
        &mut self,
        context: &ModelContextPolicy,
        selection: &ModelSelection,
        input: &[OwnedModelRequestItem],
        policy: &TurnPolicy,
        fresh_window: bool,
        cancellation: &CancellationToken,
    ) -> anyhow::Result<bool> {
        let borrowed = input
            .iter()
            .map(OwnedModelRequestItem::as_borrowed)
            .collect::<Vec<_>>();
        self.selection_fits_view(
            context,
            selection,
            &borrowed,
            policy,
            fresh_window,
            cancellation,
        )
        .await
    }

    pub(in crate::session) async fn selection_fits_view(
        &mut self,
        context: &ModelContextPolicy,
        selection: &ModelSelection,
        input: &[ModelRequestItem<'_>],
        policy: &TurnPolicy,
        fresh_window: bool,
        cancellation: &CancellationToken,
    ) -> anyhow::Result<bool> {
        let mut projected = input.to_vec();
        let mut state = zevria_instructions::DirectiveState::default();
        for item in input {
            if let ModelRequestItem::DeveloperInstruction(directive) = item {
                state.apply(directive)?;
            }
        }
        let mut updates = Vec::new();
        if state.snapshot().directives.is_empty() {
            updates = self.directive_state()?.snapshot().directives;
            for directive in &updates {
                state.apply(directive)?;
            }
        }
        let items = if fresh_window {
            (&[]).into()
        } else {
            self.conversation.items()
        };
        let tools = self.request_tools(HistoryView::Prospective(items), policy);
        let tool_update = self.tool_declaration_update(HistoryView::Prospective(items), policy);
        projected.extend(
            tool_update
                .as_ref()
                .and_then(TranscriptItem::model_request_item),
        );
        updates.extend(self.reconcile_instruction_state(&state, policy, self.active_skills()?)?);
        projected.extend(updates.iter().map(ModelRequestItem::DeveloperInstruction));
        let instructions = self.rendered_instructions(policy);
        let request = ModelRequest {
            input_identity: None,
            instructions: &instructions,
            tools: &tools,
            forbid_tool_calls: false,
            input: projected,
            model_role: policy.model_role,
            allowed_tool_names: policy.allowed_tool_names.as_deref(),
        };
        self.request_fits_view(context, selection, request, cancellation)
            .await
    }

    /// Capacity admission for the actual request, including its exact prefix.
    /// Synthetic callers must not substitute maintenance instructions or tools.
    pub(in crate::session) async fn request_fits_view(
        &mut self,
        context: &ModelContextPolicy,
        selection: &ModelSelection,
        request: ModelRequest<'_>,
        cancellation: &CancellationToken,
    ) -> anyhow::Result<bool> {
        let ReplayPreflight::Compatible(estimate) =
            self.provider.assess_request(context, &request)?
        else {
            anyhow::bail!(
                "profile {} cannot read this opaque checkpoint; select its exact source or start a fresh session",
                context.profile
            );
        };
        let fallback_fits = estimate
            .complete_tokens()
            .is_none_or(|tokens| tokens <= context.input_token_limit);
        if estimate.complete_tokens().is_some_and(|tokens| {
            tokens < context.trigger_tokens(self.compaction.auto_trigger_percent())
        }) {
            return Ok(true);
        }
        if self.context.count_failures.contains(&context.profile) {
            return Ok(fallback_fits);
        }
        let count = {
            let count = self.provider.count_profile(selection, request);
            tokio::pin!(count);
            tokio::select! { biased; () = cancellation.cancelled() => anyhow::bail!("model selection cancelled"), result = &mut count => result }
        };
        match count {
            Ok(InputTokenCount::Exact(tokens) | InputTokenCount::Approximate(tokens)) => {
                Ok(tokens <= context.input_token_limit)
            }
            Ok(InputTokenCount::Unsupported | InputTokenCount::Suppressed) => Ok(fallback_fits),
            Err(error) => {
                self.context.count_failures.insert(context.profile.clone());
                tracing::warn!(%error, "request count failed; using local accounting (best effort if incomplete)");
                Ok(fallback_fits)
            }
        }
    }

    async fn prepare_model_selection(
        &mut self,
        request_id: &str,
        request: Request,
        events: &SessionEventSender,
        cancellation: &CancellationToken,
    ) -> anyhow::Result<Result> {
        if cancellation.is_cancelled() || matches!(request, Request::Cancel) {
            self.cancel_model_preview(request_id);
            return Ok(Result::Cancelled);
        }
        self.model_management_allowed()?;
        let models = self.model_management().expect("checked service").clone();
        let service = models.service.clone();
        service.validate(&models.revision)?;
        if let Request::List { mode, scope } = request {
            anyhow::ensure!(
                self.model_preview().is_none(),
                "a model conversion is awaiting confirmation; cancel it first"
            );
            return Ok(self.model_catalog_projection()?.catalog(mode, scope));
        }
        if matches!(
            request,
            Request::SelectAfterTurn(_) | Request::ContinueWithCurrent
        ) {
            return Ok(Result::rejected(
                "stale_selection",
                "No matching deferred model change.",
            ));
        }
        let proposal = self.validate_model_selection(request_id, request, models)?;
        // Effort and service tier are request properties. Even an
        // already over-capacity/opaque history must remain byte-for-byte native
        // here; ordinary next-turn admission owns counting and compaction.
        if proposal.current.profile == proposal.target.profile
            && proposal.context == *self.context_policy(proposal.role)
        {
            return self.commit_model_selection(proposal, None, cancellation);
        }
        match self
            .prepare_model_conversion(request_id, &proposal, events, cancellation)
            .await?
        {
            SelectionPreparation::ConfirmationRequired(preview) => {
                Ok(Result::ConfirmationRequired(*preview))
            }
            SelectionPreparation::Ready(checkpoint) => {
                self.commit_model_selection(proposal, checkpoint, cancellation)
            }
        }
    }

    fn validate_model_selection(
        &mut self,
        request_id: &str,
        request: Request,
        models: ModelManagementContext,
    ) -> anyhow::Result<ModelSelectionProposal> {
        let (mode, scope, target, confirmed) = match request {
            Request::Select {
                mode,
                scope,
                target,
                revision,
            } => {
                anyhow::ensure!(
                    self.model_preview().is_none(),
                    "another selection awaits confirmation"
                );
                anyhow::ensure!(
                    revision == models.revision,
                    "model settings changed; reopen {} before selecting",
                    scope.command()
                );
                self.context.count_failures.clear();
                (mode, scope, target, None)
            }
            Request::Confirm { preview } => {
                anyhow::ensure!(
                    self.model_preview() == Some(&preview)
                        && preview.request_id == request_id
                        && preview.generation == models.generation
                        && preview.session_generation == models.session_generation
                        && preview.revision == models.revision,
                    "stale model confirmation; reopen {}",
                    self.model_preview()
                        .map_or(preview.scope, |stored| stored.scope)
                        .command()
                );
                self.clear_model_preview();
                (
                    preview.mode,
                    preview.scope,
                    preview.target.clone(),
                    Some(preview),
                )
            }
            Request::List { .. }
            | Request::Cancel
            | Request::SelectAfterTurn(_)
            | Request::ContinueWithCurrent => unreachable!(),
        };
        let role = mode_role(mode);
        let selections = self.conversation.session_models()
            .context("session model metadata is missing; explicitly recover this root before changing models")?
            .with_selection(mode, target.clone())?;
        let context = self.provider.prepare_model_update(role, &target)?;
        let prepared_compaction = self.compaction.with_role(role, context.clone())?;
        let current = self
            .conversation
            .session_models()
            .expect("checked metadata")
            .for_mode(mode)
            .clone();
        let policy = self.policies.policy(mode).clone();
        Ok(ModelSelectionProposal {
            models,
            mode,
            scope,
            target,
            confirmed,
            role,
            selections,
            context,
            prepared_compaction,
            current,
            policy,
        })
    }

    async fn model_conversion_requirement(
        &mut self,
        proposal: &ModelSelectionProposal,
        cancellation: &CancellationToken,
    ) -> anyhow::Result<Option<(ModelProfileRef, String)>> {
        let context = &proposal.context;
        let target = &proposal.target;
        let policy = &proposal.policy;
        let current = &proposal.current;
        let history = snapshot_model_input(self.conversation.model_input())?;
        let borrowed = history
            .iter()
            .map(OwnedModelRequestItem::as_borrowed)
            .collect::<Vec<_>>();
        let preflight = self.provider.preflight_input(&target.profile, &borrowed)?;
        Ok(match preflight {
            ReplayPreflight::ConversionRequired { sources } => {
                anyhow::ensure!(
                    sources.len() == 1,
                    "multiple opaque sources cannot be safely summarized together; select a compatible source or start a fresh session"
                );
                Some((
                    sources[0].clone(),
                    "The effective checkpoint contains source-model-only opaque context."
                        .to_string(),
                ))
            }
            ReplayPreflight::Compatible(_) => {
                if self
                    .selection_fits(context, target, &history, policy, false, cancellation)
                    .await?
                {
                    None
                } else {
                    Some((
                        current.profile.clone(),
                        "The effective history exceeds the destination input limit.".to_string(),
                    ))
                }
            }
        })
    }

    fn create_model_conversion_preview(
        &mut self,
        request_id: &str,
        proposal: &ModelSelectionProposal,
        source: ModelSelection,
        reason: &str,
    ) -> anyhow::Result<ModelSelectionPreview> {
        let models = &proposal.models;
        let mode = proposal.mode;
        let scope = proposal.scope;
        let preview = ModelSelectionPreview {
            request_id: request_id.into(),
            generation: models.generation,
            session_generation: models.session_generation.clone(),
            mode,
            scope,
            target: proposal.target.clone(),
            source,
            revision: models.revision.clone(),
            reason: format!(
                "{reason} Conversion makes a model call, costs tokens, and can lose summary detail. It changes shared root context for both Build and Plan; {}",
                match scope {
                    ModelSelectionScope::SessionOnly =>
                        "only this mode's session selection changes, saved for resume; config unchanged.",
                    ModelSelectionScope::SessionAndDefault =>
                        "only this mode's session selection and global default change.",
                }
            ),
        };
        self.set_model_preview(preview.clone())?;
        Ok(preview)
    }

    async fn prepare_model_conversion(
        &mut self,
        request_id: &str,
        proposal: &ModelSelectionProposal,
        events: &SessionEventSender,
        cancellation: &CancellationToken,
    ) -> anyhow::Result<SelectionPreparation> {
        let models = &proposal.models;
        let service = &models.service;
        let target = &proposal.target;
        let current = &proposal.current;
        let context = &proposal.context;
        let policy = &proposal.policy;
        let confirmed = &proposal.confirmed;
        let conversion = self
            .model_conversion_requirement(proposal, cancellation)
            .await?;
        let checkpoint = if let Some((source, reason)) = conversion {
            let source_candidate = self.provider.model_catalog().into_iter().find(|entry| entry.context.profile == source)
                .ok_or_else(|| anyhow::anyhow!("source profile {source} is unavailable; restore its configured identity, stay with its source, or start a fresh session"))?;
            anyhow::ensure!(
                source_candidate
                    .reasoning_levels
                    .contains(&current.reasoning_level),
                "source profile {source} does not support the captured reasoning level {}; select that source with a supported level first, then retry conversion",
                current.reasoning_level
            );
            let service_tier = current
                .service_tier
                .filter(|tier| source_candidate.service_tiers.contains(tier));
            let source = ModelSelection::new(source, current.reasoning_level)
                .with_service_tier(service_tier);
            let source_context = source_candidate.context;
            if confirmed.is_none() {
                let preview =
                    self.create_model_conversion_preview(request_id, proposal, source, &reason)?;
                return Ok(SelectionPreparation::ConfirmationRequired(Box::new(
                    preview,
                )));
            }
            anyhow::ensure!(
                confirmed
                    .as_ref()
                    .is_some_and(|preview| preview.source == source),
                "conversion source changed; request a new preview"
            );
            service.validate(&models.revision)?;
            Some(
                self.convert_model_history(
                    (&source_context, &source),
                    (context, target),
                    policy,
                    events,
                    cancellation,
                )
                .await?,
            )
        } else {
            None
        };
        Ok(SelectionPreparation::Ready(checkpoint))
    }

    fn commit_model_selection(
        &mut self,
        proposal: ModelSelectionProposal,
        checkpoint: Option<CompactionCheckpoint>,
        cancellation: &CancellationToken,
    ) -> anyhow::Result<Result> {
        let ModelSelectionProposal {
            models,
            mode: _,
            scope,
            target,
            confirmed: _,
            role,
            selections,
            context,
            prepared_compaction,
            current,
            policy,
        } = proposal;
        let service = &models.service;
        let same_selection = current == target;
        let same_profile = current.profile == target.profile;
        if cancellation.is_cancelled() {
            return Ok(Result::Cancelled);
        }
        // No lock crosses counting or inference. Session-only commits cannot
        // rely on the config writer for this final stale-catalog check.
        if checkpoint.is_some() || scope == ModelSelectionScope::SessionOnly {
            service.validate(&models.revision)?;
        }
        if scope == ModelSelectionScope::SessionOnly
            && same_selection
            && checkpoint.is_none()
            && context == *self.context_policy(role)
        {
            return Ok(Result::Changed {
                role,
                scope,
                context,
                reasoning_level: target.reasoning_level,
                service_tier: target.service_tier,
                snapshot: None,
                revision: models.revision.clone(),
                unchanged: true,
            });
        }
        // Synchronous short local commit: cancellation cannot interrupt the
        // checkpoint/default/header/route sequence after persistence begins.
        let checkpoint_installed = checkpoint.is_some();
        if let Some(checkpoint) = checkpoint {
            self.commit(TranscriptItem::Compaction(Box::new(checkpoint)))?;
            self.reset_after_history_replacement()?;
        }
        let revision = match scope {
            // Never enter a configuration-writing transaction for this scope.
            ModelSelectionScope::SessionOnly => models.revision.clone(),
            ModelSelectionScope::SessionAndDefault => {
                let revision = match service.save(&models.revision, role, &target) {
                    Ok(revision) => revision,
                    Err(error) => {
                        return Ok(Result::Rejected {
                            code: "save_failed".into(),
                            message: if checkpoint_installed {
                                format!(
                                    "Portable checkpoint saved, but the active model and global default are unchanged: {error:#}. Retry /model to reuse the checkpoint without another summary call."
                                )
                            } else {
                                format!("Model and default unchanged: {error:#}")
                            },
                            checkpoint_installed,
                            current_revision: None,
                            queue_paused: false,
                        });
                    }
                };
                // These are two durable files, not one transaction. Retain the
                // committed global revision even if the session header fails.
                self.model_management_mut()
                    .expect("management retained")
                    .revision = revision.clone();
                revision
            }
        };
        if let Err(error) = self.conversation.replace_session_models(selections) {
            self.publish_fork();
            return Ok(Result::Rejected {
                code: "session_save_failed".into(),
                message: match scope {
                    ModelSelectionScope::SessionOnly => format!(
                        "{}This session's active and durable model selections are unchanged; config was not modified: {error:#}. Retry /model-session after fixing transcript persistence.{}",
                        if checkpoint_installed {
                            "Portable checkpoint saved. "
                        } else {
                            ""
                        },
                        if checkpoint_installed {
                            " Retry reuses the checkpoint without another summary call."
                        } else {
                            ""
                        },
                    ),
                    ModelSelectionScope::SessionAndDefault => format!(
                        "{}The global default was saved, but this session's active and durable model selections are unchanged: {error:#}. Retry /model after fixing transcript persistence.",
                        if checkpoint_installed {
                            "Portable checkpoint saved. "
                        } else {
                            ""
                        },
                    ),
                },
                checkpoint_installed,
                current_revision: (scope == ModelSelectionScope::SessionAndDefault)
                    .then_some(revision),
                queue_paused: false,
            });
        }
        if same_profile && !checkpoint_installed && context == *self.context_policy(role) {
            if !same_selection {
                self.provider.install_model_update(role, &target);
            }
            self.invalidate_request_plans();
            self.invalidate_model_preview();
            self.publish_fork();
            return Ok(Result::Changed {
                role,
                scope,
                context,
                reasoning_level: target.reasoning_level,
                service_tier: target.service_tier,
                snapshot: None,
                revision,
                unchanged: same_selection,
            });
        }
        if !same_selection {
            self.provider.install_model_update(role, &target);
        }
        self.compaction = prepared_compaction;
        self.context.count_failures.clear();
        self.invalidate_request_plans();
        self.invalidate_model_preview();
        // Same-profile request setting changes must not reset sockets, cache state
        // or the cacheable prefix. Request properties own continuation.
        if !same_profile || checkpoint_installed {
            self.provider.reset();
        }
        self.context.reset_for_model_update(role);
        self.reestimate_context_usage();
        self.publish_fork();
        let (estimate, _) = self.local_context_candidates(&policy)?;
        let snapshot = ContextTokenSnapshot {
            profile: context.profile.clone(),
            model_role: role,
            projected_input_tokens: estimate.complete_tokens(),
            known_input_tokens: estimate.known_tokens(),
            unresolved_media: estimate.unresolved_media,
            source: if estimate.complete_tokens().is_some() {
                ContextTokenSource::LocalEstimate
            } else {
                ContextTokenSource::IncompleteEstimate
            },
            automatic_trigger: self.compaction.trigger_tokens(role),
            input_token_limit: context.input_token_limit,
            context_window_tokens: context.context_window_tokens,
        };
        Ok(Result::Changed {
            role,
            scope,
            context,
            reasoning_level: target.reasoning_level,
            service_tier: target.service_tier,
            snapshot: Some(snapshot),
            revision,
            unchanged: false,
        })
    }

    async fn convert_model_history(
        &mut self,
        source: (&ModelContextPolicy, &ModelSelection),
        destination: (&ModelContextPolicy, &ModelSelection),
        policy: &TurnPolicy,
        events: &SessionEventSender,
        cancellation: &CancellationToken,
    ) -> anyhow::Result<CompactionCheckpoint> {
        let (source, source_selection) = source;
        let (destination, destination_selection) = destination;
        let captured = self.compaction_source(self.conversation.items(), policy)?;
        let prompt =
            zevria_model::compaction::summary_request_message(self.compaction.summary_prompt());
        let mut input = captured
            .request
            .input
            .iter()
            .map(OwnedModelRequestItem::as_borrowed)
            .collect::<Vec<_>>();
        input.push(ModelRequestItem::message(&prompt));
        let request = ModelRequest {
            input_identity: None,
            instructions: &captured.request.instructions,
            tools: &captured.request.tools,
            forbid_tool_calls: false,
            input,
            model_role: policy.model_role,
            allowed_tool_names: policy.allowed_tool_names.as_deref(),
        };
        anyhow::ensure!(
            self.request_fits_view(source, source_selection, request.clone(), cancellation)
                .await?,
            "source profile {} cannot fit its effective input plus summary request; stay with its source model or start a fresh session",
            source.profile
        );
        let turn = TurnContext::new(
            TurnId::new(0),
            if policy.model_role == ModelRole::Plan {
                SessionMode::Plan
            } else {
                SessionMode::Build
            },
            cancellation.clone(),
        );
        let progress =
            ProgressReporter::silent_for_turn(events.clone(), turn, policy.model_role, source);
        let mut summary = None;
        for forbid_tool_calls in [false, true] {
            let mut request = request.clone();
            request.forbid_tool_calls = forbid_tool_calls;
            let result = {
                let completion =
                    self.provider
                        .complete_profile(source_selection, request, progress.clone());
                tokio::pin!(completion);
                tokio::select! { biased; () = cancellation.cancelled() => None, result = &mut completion => Some(result) }
            };
            if result.is_none() {
                self.provider.cancel();
            }
            self.provider.reset();
            let response =
                result.ok_or_else(|| anyhow::anyhow!("model conversion cancelled"))??;
            if !assistant_tool_calls(response.message()).is_empty() && !forbid_tool_calls {
                tracing::warn!(
                    "source summary returned tool calls; retrying with tool_choice none (may invalidate the messages cache)"
                );
                continue;
            }
            anyhow::ensure!(
                assistant_tool_calls(response.message()).is_empty(),
                "source model returned tool calls instead of a summary; selection unchanged"
            );
            let text = assistant_plain_text(response.message());
            anyhow::ensure!(
                !text.trim().is_empty(),
                "source model returned an empty summary; selection unchanged"
            );
            summary = Some(text);
            break;
        }
        let summary = summary.expect("successful source summary");
        let retained = select_recent_user_messages(
            &self.conversation.retained_user_candidates(),
            destination.retained_user_tokens,
        );
        let mut replacement = local_replacement_history(&retained, &summary);
        append_task_snapshot_context(
            &mut replacement,
            latest_successful_task_snapshot(self.conversation.items()).as_ref(),
        );
        append_plan_context(
            &mut replacement,
            self.plan_state()?.checkpoint_context().as_deref(),
        );
        anyhow::ensure!(
            self.selection_fits(
                destination,
                destination_selection,
                &replacement,
                policy,
                true,
                cancellation
            )
            .await?,
            "portable summary still exceeds destination input limit; checkpoint and selection unchanged"
        );
        CompactionCheckpoint::new(
            CompactionTrigger::Manual,
            CompactionBackend::LocalSummary,
            replacement,
            retained,
        )
    }
}
