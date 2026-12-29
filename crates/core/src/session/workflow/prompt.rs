//! Staged prompt admission: preflight, persistence, preparation, measurement,
//! optional checkpoint/rebuild, authoritative commit, then acceptance events.

use crate::session::SessionEngine;
use crate::session::kernel::accounting::{
    CapacityAssessment, CapacityBand, CapacityCandidates, TurnInputCountState,
    compaction_armed_after_history,
};
use crate::session::kernel::capacity::{
    CapacityCompactionState, prepared_fixed_tokens, prepared_request_identity,
};
use crate::session::kernel::records::{RecordChange, TurnAnchor};
use crate::session::kernel::request_plan::{HistoryView, RequestPlan};
use crate::session::kernel::state::RequestShapeFingerprint;
use crate::session::kernel::timing::{PromptPhase, PromptTimings};
use crate::session::turn::execution::{AcceptedKind, AcceptedTurn, Rejection};
use crate::session::workflow::compaction::CheckpointPlacement;
use crate::session::workflow::plan::workflow_transition_for_mode;
use std::sync::Arc;
use zevria_foundation::config::ModelContextPolicy;
use zevria_foundation::message::Message;
use zevria_foundation::policy::{SessionMode, TurnPolicy};
use zevria_instructions::RequestDirective;
use zevria_instructions::skill::{ActiveSkills, SkillApplication, SkillInvocation, SkillName};
use zevria_model::compaction::CompactionCheckpoint;
use zevria_model::request::{InputTokenCount, ModelRequest, ModelRequestItem};
use zevria_model::telemetry::{ContextTokenSnapshot, ContextTokenSource};
use zevria_session_api::TurnEvent;
use zevria_session_api::command::{
    TranscriptEdit, TranscriptEditReplacement, TranscriptEditTarget,
};
use zevria_session_api::event::{ProgressReporter, SessionEvent, SessionEventSender};
use zevria_session_api::provider::ModelProvider;
use zevria_session_api::turn::TurnContext;
use zevria_transcript::SessionReplayError;
use zevria_transcript::transcript::{TranscriptItem, replay_active_skills};
use zevria_workflow::plan::{
    PlanRecord, PlanVersion, PlanWorkflowState, apply_plan_record, replay_plan_state,
};

use std::borrow::Cow;
use zevria_content::UserPrompt;
use zevria_transcript::InstructionReplayState;

#[cfg(test)]
thread_local! {
    pub(in crate::session) static PROMPT_PLAN_PREFIX_REPLAYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Admission-local only: never carried across counting, compaction, or commit.
/// Appends borrow the coherent committed state; edits own one prefix reduction.
pub(in crate::session) struct PromptAnchorState<'a> {
    pub(in crate::session) instructions: Cow<'a, InstructionReplayState>,
    plan: Cow<'a, PlanWorkflowState>,
    replaced_invocation: Option<&'a SkillInvocation>,
}

/// Checked before persistence repair. In particular, rejected orchestration
/// cannot repair or otherwise mutate the transcript as a side effect.
pub(in crate::session) struct PromptPreflight {
    anchor: TurnAnchor,
    mode: SessionMode,
    policy: TurnPolicy,
    input: PromptTurnInput,
}

/// Immutable, admission-local material shared by preparation and every distinct
/// measurement. No replay borrow or history payload survives preparation.
pub(in crate::session) struct PromptContext {
    mode: SessionMode,
    pub(in crate::session) policy: TurnPolicy,
    instructions: Arc<RequestPlan>,
    irreducible_tokens: u64,
    limits: ModelContextPolicy,
    request_boundaries: bool,
}

/// Off-loop, admission-only normalization. Retained history is never passed here.
/// A cancelled blocking job may finish privately, but can never commit its result.
pub(in crate::session) async fn prepare_new_prompt(
    prompt: UserPrompt,
    turn: &TurnContext,
) -> Result<UserPrompt, Rejection> {
    if turn.is_cancelled() {
        return Err(Rejection::Cancelled);
    }
    let prepared = if zevria_content::image_preparation::prompt_needs_preparation(&prompt) {
        tokio::select! {
            biased;
            () = turn.cancellation().cancelled() => return Err(Rejection::Cancelled),
            result = tokio::task::spawn_blocking(move || zevria_content::image_preparation::prepare_prompt(prompt)) => {
                result.map_err(|_| Rejection::Rejected("image preparation task failed; prompt was not accepted".into()))?
                    .map_err(|error| Rejection::Rejected(error.to_string()))?
            }
        }
    } else {
        prompt
    };
    if turn.is_cancelled() {
        return Err(Rejection::Cancelled);
    }
    prepared
        .validate()
        .map_err(|error| Rejection::Rejected(error.to_string()))?;
    Ok(prepared)
}

pub(in crate::session) enum PromptTurnInput {
    Message {
        text: UserPrompt,
        behavior: zevria_foundation::RequestBehavior,
        references: Vec<zevria_foundation::SideChatReferenceAttachment>,
    },
    Skill {
        name: SkillName,
        args: UserPrompt,
    },
    RevisionMessage {
        expected: PlanVersion,
        text: UserPrompt,
    },
    RevisionSkill {
        expected: PlanVersion,
        name: SkillName,
        args: UserPrompt,
    },
}

#[derive(Clone, Copy)]
pub(in crate::session) enum PromptTurnKind {
    Message,
    Skill,
}

/// The final ordered prompt suffix, prepared exactly once. Checkpoints are
/// separate because append compaction is durable even if this prompt is rejected.
pub(in crate::session) struct PreparedPrompt {
    pub(in crate::session) anchor: TurnAnchor,
    pub(in crate::session) records: Vec<TranscriptItem>,
    pub(in crate::session) display: Message,
    pub(in crate::session) references: Vec<zevria_foundation::SideChatReferenceAttachment>,
    pub(in crate::session) selections: zevria_foundation::PromptSelections,
    pub(in crate::session) kind: PromptTurnKind,
    pub(in crate::session) request: Option<zevria_foundation::RequestMetadata>,
    pub(in crate::session) plan_transition: Option<PlanRecord>,
}

impl PreparedPrompt {
    fn project<'a>(
        &'a self,
        committed: zevria_transcript::Items<'a>,
        checkpoint: Option<&'a CompactionCheckpoint>,
    ) -> Vec<ModelRequestItem<'a>> {
        #[cfg(feature = "test-support")]
        crate::session::pipeline_probe::record(|counts| counts.projections += 1);
        let retained = match self.anchor {
            TurnAnchor::Append => committed,
            TurnAnchor::ReplaceFrom(index) => committed.range(..index),
        };
        if let Some(checkpoint) = checkpoint {
            let mut input = zevria_transcript::transcript::model_input_with_checkpoint(
                retained.iter(),
                checkpoint,
            );
            input.extend(
                self.records
                    .iter()
                    .filter_map(TranscriptItem::model_request_item),
            );
            input
        } else {
            zevria_transcript::transcript::model_input_from_records(
                retained.iter().chain(self.records.iter()),
            )
        }
    }
}

pub(in crate::session) struct PromptMeasurement {
    assessment: CapacityAssessment,
    exact: Option<(u64, ContextTokenSource)>,
    identity: Option<RequestShapeFingerprint>,
}

impl<P: ModelProvider> SessionEngine<P> {
    /// Resolve a typed edit target without mutating transcript state.
    pub(in crate::session) fn resolve_edit_target(
        &self,
        target: &TranscriptEditTarget,
    ) -> Result<usize, String> {
        match target {
            TranscriptEditTarget::PromptOrdinal(prompt_ordinal) => {
                let position = if self.side_chat.is_some() {
                    self.conversation.side_prompt_position(*prompt_ordinal)
                } else {
                    self.conversation.prompt_position(*prompt_ordinal)
                };
                position.ok_or_else(|| {
                    format!("the edited prompt #{prompt_ordinal} is not in the session history")
                })
            }
            TranscriptEditTarget::EnsembleRun(run_id) => self
                .conversation
                .ensemble_start_position(run_id)
                .ok_or_else(|| format!("ensemble run {run_id} is not in the session history")),
        }
    }

    pub(in crate::session) fn prompt_anchor_state(
        &self,
        anchor: TurnAnchor,
    ) -> Result<PromptAnchorState<'_>, Rejection> {
        let replay = self.conversation.replay()?;
        let (instructions, plan) = (&replay.instructions, &replay.plan);
        match anchor {
            TurnAnchor::Append => Ok(PromptAnchorState {
                instructions: Cow::Borrowed(instructions),
                plan: Cow::Borrowed(plan),
                replaced_invocation: None,
            }),
            TurnAnchor::ReplaceFrom(index) => {
                let source = (index <= self.conversation.items().len())
                    .then(|| self.conversation.items().range(..index))
                    .ok_or_else(|| {
                        Rejection::Rejected("replacement index is outside the transcript".into())
                    })?;
                let instructions = InstructionReplayState::replay(source).map_err(|error| {
                    format!(
                        "cannot edit a transcript with an invalid instruction lifecycle: {error:#}"
                    )
                })?;
                #[cfg(test)]
                PROMPT_PLAN_PREFIX_REPLAYS.set(PROMPT_PLAN_PREFIX_REPLAYS.get() + 1);
                #[cfg(feature = "test-support")]
                crate::session::pipeline_probe::record(|counts| counts.plan_prefix_replays += 1);
                let plan = replay_plan_state(source.iter().filter_map(TranscriptItem::plan_record))
                    .map_err(|error| {
                        format!("cannot edit a transcript with an invalid Plan workflow: {error:#}")
                    })?;
                Ok(PromptAnchorState {
                    instructions: Cow::Owned(instructions),
                    plan: Cow::Owned(plan),
                    replaced_invocation: self.conversation.items().get(index).and_then(|item| {
                        match item {
                            TranscriptItem::SkillInvocation(invocation) => {
                                Some(invocation.as_ref())
                            }
                            _ => None,
                        }
                    }),
                })
            }
        }
    }

    pub(in crate::session) fn preflight_prompt(
        &self,
        anchor: TurnAnchor,
        input: PromptTurnInput,
        mode: SessionMode,
    ) -> Result<PromptPreflight, Rejection> {
        self.ensure_replay_valid()?;
        match &input {
            PromptTurnInput::Message { text, .. }
            | PromptTurnInput::RevisionMessage { text, .. } => {
                text.selections().validate()?;
                if !text.selections().conversations().is_empty()
                    && !matches!(&input,
                    PromptTurnInput::Message { behavior: zevria_foundation::RequestBehavior::SideChat, .. } if self.side_chat.is_some())
                {
                    return Err(Rejection::Rejected(
                        "Conversation quotes require a Side Chat question".into(),
                    ));
                }
            }
            PromptTurnInput::Skill { args, .. } | PromptTurnInput::RevisionSkill { args, .. }
                if !args.selections().is_empty() =>
            {
                return Err(Rejection::Rejected(
                    "Remove file quotes before invoking a skill".into(),
                ));
            }
            _ => (),
        }
        if let PromptTurnInput::Message {
            behavior,
            references,
            ..
        } = &input
        {
            zevria_foundation::SideChatReferenceAttachment::validate_all(references)?;
            if matches!(
                behavior,
                zevria_foundation::RequestBehavior::ReviewImplementation
            ) {
                return Err(Rejection::Rejected(
                    "implementation workflow intent requires its dedicated command".into(),
                ));
            }
            if (*behavior == zevria_foundation::RequestBehavior::SideChat)
                != self.side_chat.is_some()
            {
                return Err("Side Chat requests require an isolated fork"
                    .to_string()
                    .into());
            }
        }
        let policy = self.policies.policy(mode).clone();
        if matches!(
            &input,
            PromptTurnInput::Message {
                behavior: zevria_foundation::RequestBehavior::Orchestrate,
                ..
            }
        ) {
            self.admit_orchestration(mode, &policy)?;
        }
        Ok(PromptPreflight {
            anchor,
            input,
            mode,
            policy,
        })
    }

    pub(in crate::session) fn prepare_prompt(
        &self,
        checked: PromptPreflight,
    ) -> Result<(PromptContext, PreparedPrompt), Rejection> {
        #[cfg(feature = "test-support")]
        crate::session::pipeline_probe::record(|counts| counts.prompt_preparations += 1);
        let PromptPreflight {
            anchor,
            mode,
            policy,
            input,
        } = checked;
        let instructions = self.instruction_preparation(&policy)?;
        let limits = self.context_policy(policy.model_role).clone();
        let context = PromptContext {
            mode,
            irreducible_tokens: instructions.irreducible_tokens,
            // Use the committed session's capability/history, even if an edit
            // will discard the last historical typed boundary.
            request_boundaries: self.request_boundaries_enabled(&policy),
            policy,
            instructions,
            limits,
        };
        let captured = self.prompt_anchor_state(anchor)?;
        let plan_transition = if let PromptTurnInput::RevisionMessage { expected, .. }
        | PromptTurnInput::RevisionSkill { expected, .. } = &input
        {
            if anchor != TurnAnchor::Append || mode != SessionMode::Plan {
                return Err("Ready Plan revisions must append in Plan mode"
                    .to_string()
                    .into());
            }
            let artifact = match captured.plan.as_ref() {
                PlanWorkflowState::Ready { artifact } if &artifact.version == expected => {
                    artifact.clone()
                }
                _ => {
                    return Err(Rejection::Rejected(
                        "the Ready Plan revision changed; refresh before revising it".into(),
                    ));
                }
            };
            Some(PlanRecord::RevisionRequested { artifact })
        } else if self.side_chat.is_some() {
            None
        } else {
            self.prepare_prompt_plan_workflow(&captured.plan, mode)?
        };
        let mut before = context.instructions.prepare_updates(
            captured.instructions.directives(),
            captured.instructions.skills(),
        )?;
        let mut records = std::mem::take(&mut before.records);
        let behavior = match &input {
            PromptTurnInput::Message { behavior, .. } => *behavior,
            _ => zevria_foundation::RequestBehavior::Standard,
        };
        let references = match &input {
            PromptTurnInput::Message { references, .. } => references.clone(),
            _ => Vec::new(),
        };
        let selections = match &input {
            PromptTurnInput::Message { text, .. }
            | PromptTurnInput::RevisionMessage { text, .. } => text.selections().clone(),
            _ => Default::default(),
        };
        let (display, kind, request) = match input {
            PromptTurnInput::Message { text, .. }
            | PromptTurnInput::RevisionMessage { text, .. } => {
                text.validate().map_err(|error| error.to_string())?;
                if text.is_blank() {
                    return Err("a message turn requires text or an image"
                        .to_string()
                        .into());
                }
                let prompt = text.trimmed();
                let message = prompt.to_message();
                let request = (context.request_boundaries
                    || !references.is_empty()
                    || !selections.is_empty())
                .then(|| zevria_foundation::RequestMetadata::new(behavior));
                let display = if behavior == zevria_foundation::RequestBehavior::Orchestrate {
                    prompt.with_prefix("/orchestrate ").to_message()
                } else if request.is_some()
                    && matches!(prompt.blocks().first(), Some(zevria_content::PromptBlock::Text(text)) if text.starts_with('/') || text.starts_with('$'))
                {
                    prompt.with_prefix(" ").to_message()
                } else {
                    message.clone()
                };
                if let Some(request) = &request {
                    let excerpt = self
                        .side_chat
                        .as_ref()
                        .filter(|_| captured.instructions.side_prompt_count() == 0)
                        .and_then(|side| side.quoted_excerpt.clone());
                    let references = zevria_transcript::ReferencedPrompt::with_selections(
                        &message,
                        references.clone(),
                        excerpt,
                        selections.clone(),
                    )?;
                    records.push(TranscriptItem::RequestPrompt {
                        message,
                        request: request.clone(),
                        references,
                    });
                    records.push(TranscriptItem::RequestDirective(Box::new(
                        RequestDirective::boundary_with_file_mutation_scope(
                            request.clone(),
                            if self.side_chat.is_some() {
                                zevria_foundation::FileMutationScope::WorkspaceOnly
                            } else {
                                context.policy.file_mutation_scope
                            },
                        ),
                    )));
                } else {
                    records.push(TranscriptItem::Message(message));
                }
                (display, PromptTurnKind::Message, request)
            }
            PromptTurnInput::Skill { name, args }
            | PromptTurnInput::RevisionSkill { name, args, .. } => {
                args.validate().map_err(|error| error.to_string())?;
                let available = context.instructions.skill_activation_available();
                if !available {
                    return Err(
                        format!("the skill capability is unavailable in {mode} mode").into(),
                    );
                }
                // Only the replaced same-name first use may supply a discarded
                // snapshot. Every other pin comes from the retained prefix.
                let historical = captured
                    .replaced_invocation
                    .filter(|invocation| invocation.name() == &name)
                    .and_then(|invocation| match invocation.application() {
                        SkillApplication::Activate(snapshot) => Some(snapshot.clone()),
                        SkillApplication::Reapply(_) => None,
                    });
                let skills = self.captured_skill_context(captured.instructions.skills(), available);
                let application = crate::session::manage::skills::SkillApplicationPreparation {
                    context: &skills,
                    instructions: &context.instructions,
                    state: &before.state,
                    fixed_tokens: context.irreducible_tokens,
                    input_token_limit: context.limits.input_token_limit,
                }
                .prepare(
                    &name,
                    zevria_instructions::skill::SkillInvocationOrigin::Explicit,
                    historical,
                )
                .map_err(|error| error.to_string())?;
                let invocation = SkillInvocation::new(name, args, application.application);
                let display = invocation.display_message();
                let request = context.request_boundaries.then(|| {
                    zevria_foundation::RequestMetadata::new(
                        zevria_foundation::RequestBehavior::Standard,
                    )
                });
                records.push(TranscriptItem::SkillInvocation(Box::new(invocation)));
                records.extend(
                    request
                        .clone()
                        .map(|request| {
                            RequestDirective::boundary_with_file_mutation_scope(
                                request,
                                context.policy.file_mutation_scope,
                            )
                        })
                        .map(|record| TranscriptItem::RequestDirective(Box::new(record))),
                );
                // Reuse the post-invocation update that passed the skill capacity
                // check. Its body follows its owner, never pre-prompt reconciliation.
                records.extend(application.updates.records);
                (display, PromptTurnKind::Skill, request)
            }
        };
        before.ensure_capacity(&context.policy, &context.limits, context.irreducible_tokens)?;
        // Validate only the prospective instruction tail. Final cross-domain
        // validation belongs to commit, after asynchronous counting/compaction.
        captured
            .instructions
            .into_owned()
            .apply_suffix(&records)
            .map_err(|error| error.to_string())?;
        tracing::debug!(transcript_index = anchor.replacement_index(), %mode, skill = matches!(kind, PromptTurnKind::Skill), "anchored prompt prepared");
        Ok((
            context,
            PreparedPrompt {
                anchor,
                records,
                display,
                references,
                selections,
                kind,
                request,
                plan_transition,
            },
        ))
    }

    pub(in crate::session) fn skill_state_for_anchor(
        &self,
        anchor: TurnAnchor,
        invalid_prefix_context: &str,
    ) -> Result<ActiveSkills, String> {
        match anchor {
            TurnAnchor::Append => self
                .active_skills()
                .cloned()
                .map_err(|error| error.to_string()),
            TurnAnchor::ReplaceFrom(index) => {
                replay_active_skills(self.conversation.items().range(..index))
                    .map_err(|error| format!("{invalid_prefix_context}: {error:#}"))
            }
        }
    }

    pub(in crate::session) fn plan_state_for_anchor(
        &self,
        anchor: TurnAnchor,
        invalid_prefix_context: &str,
    ) -> Result<PlanWorkflowState, String> {
        match anchor {
            TurnAnchor::Append => self
                .plan_state()
                .cloned()
                .map_err(|error| error.to_string()),
            TurnAnchor::ReplaceFrom(index) => replay_plan_state(
                self.conversation
                    .items()
                    .range(..index)
                    .iter()
                    .filter_map(TranscriptItem::plan_record),
            )
            .map_err(|error| format!("{invalid_prefix_context}: {error:#}")),
        }
    }

    pub(in crate::session) fn prepare_prompt_plan_workflow(
        &self,
        plan: &PlanWorkflowState,
        mode: SessionMode,
    ) -> Result<Option<PlanRecord>, String> {
        // A direct Plan prompt (including a skill or transcript replacement)
        // may only review the publication. The first accepted Plan mutation
        // decides whether to revise it or open a fresh plan.
        if matches!(
            (plan, mode),
            (PlanWorkflowState::Published { .. }, SessionMode::Plan)
        ) {
            return Ok(None);
        }
        let transition = workflow_transition_for_mode(plan, mode)?;
        if let Some(record) = &transition {
            apply_plan_record(plan.clone(), record)
                .map_err(|error| format!("cannot construct the edited Plan workflow: {error:#}"))?;
        }
        Ok(transition)
    }

    pub(in crate::session) async fn edit_transcript(
        &mut self,
        edit: TranscriptEdit,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        let index = match self.resolve_edit_target(&edit.target) {
            Ok(index) => index,
            Err(error) => return self.finish_rejected(turn, events, error.into()).await,
        };
        let anchor = TurnAnchor::ReplaceFrom(index);
        let (input, mode) = match edit.replacement {
            TranscriptEditReplacement::Message {
                text,
                mode,
                behavior,
                references,
            } => (
                PromptTurnInput::Message {
                    text,
                    behavior,
                    references,
                },
                mode,
            ),
            TranscriptEditReplacement::Skill { name, args, mode } => {
                (PromptTurnInput::Skill { name, args }, mode)
            }
            TranscriptEditReplacement::Ensemble { workflow, prompt } => {
                return self
                    .run_ensemble(anchor, workflow, prompt, events, turn)
                    .await;
            }
        };
        self.run_prompt_turn(anchor, input, mode, events, turn)
            .await
    }

    pub(in crate::session) async fn measure_prompt(
        &mut self,
        context: &PromptContext,
        prepared: &PreparedPrompt,
        checkpoint: Option<&CheckpointPlacement>,
        force_exact: bool,
        turn: &TurnContext,
    ) -> Result<PromptMeasurement, Rejection> {
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        #[cfg(feature = "test-support")]
        crate::session::pipeline_probe::record(|counts| counts.measurements += 1);
        let policy = &context.policy;
        let limits = &context.limits;
        let folded = checkpoint.and_then(CheckpointPlacement::folded);
        // The only projection for this measurement version. These are borrowed
        // model items, shared by estimation, active-image detection, and counting.
        let mut input = prepared.project(self.conversation.items(), folded);
        let history = if checkpoint.is_some() {
            HistoryView::Prospective((&[]).into())
        } else {
            match prepared.anchor {
                TurnAnchor::Append => HistoryView::Committed,
                TurnAnchor::ReplaceFrom(index) => {
                    HistoryView::Prospective(self.conversation.items().range(..index))
                }
            }
        };
        let plan = self.request_plan_for(history, policy);
        let tools = &plan.tools;
        let tool_update = &plan.tool_update;
        input.extend(
            tool_update
                .as_ref()
                .and_then(TranscriptItem::model_request_item),
        );
        let fixed_tokens = plan.fixed_tokens;
        let shape = plan.shape;
        debug_assert_eq!(
            fixed_tokens,
            prepared_fixed_tokens(&context.instructions.instructions, &plan.tool_bytes)
        );
        // Extend trusted lineage with only the prospective suffix. This lets
        // accounting reuse historical image facts/projections without recopying media.
        let accounting_identity = if prepared.anchor == TurnAnchor::Append && checkpoint.is_none() {
            self.conversation
                .input_identity()
                .filter(|identity| identity.len() <= input.len())
                .map(|identity| {
                    let mut next = identity.clone();
                    next.extend(input[identity.len()..].iter().copied())?;
                    Ok::<_, anyhow::Error>(next)
                })
                .transpose()
                .map_err(Rejection::from)?
        } else {
            None
        };
        let request = ModelRequest {
            input_identity: accounting_identity.as_ref(),
            instructions: &context.instructions.instructions,
            tools,
            forbid_tool_calls: false,
            input: input.clone(),
            model_role: policy.model_role,
            allowed_tool_names: policy.allowed_tool_names.as_deref(),
        };
        let explicit = match self
            .provider
            .assess_request(limits, &request)
            .map_err(|error| {
                format!(
                    "cannot assess prepared request for {}: {error:#}",
                    limits.profile
                )
            })? {
            zevria_model::models::ReplayPreflight::Compatible(estimate) => estimate,
            zevria_model::models::ReplayPreflight::ConversionRequired { .. } => {
                return Err(Rejection::Rejected(format!(
                    "profile {} requires history conversion",
                    limits.profile
                )));
            }
        };
        let baseline = if prepared.anchor == TurnAnchor::Append
            && checkpoint.is_none()
            && (tool_update.is_none()
                || self.provider.tool_append_preserves_prefix(&limits.profile))
        {
            self.context
                .projected_estimate(&limits.profile, shape, fixed_tokens)
        } else {
            None
        };
        let addition = zevria_model::estimates::estimate_model_input_with_policy(
            &prepared
                .records
                .iter()
                .filter_map(TranscriptItem::model_request_item)
                .chain(
                    tool_update
                        .as_ref()
                        .and_then(TranscriptItem::model_request_item),
                )
                .collect::<Vec<_>>(),
            &limits.profile,
            &limits.image_accounting,
        )
        .map_err(|error| {
            Rejection::Rejected(format!("cannot estimate prepared suffix: {error:#}"))
        })?;
        let usage = baseline.map(|existing| {
            let mut delta = addition;
            delta.estimated_tokens = delta.payload_tokens;
            existing.saturating_add(delta)
        });
        let candidates = |exact| CapacityCandidates {
            local: explicit,
            usage,
            exact,
        };
        let trigger = self.compaction.trigger_tokens(policy.model_role);
        let mut assessment =
            self.context
                .assess(candidates(None), trigger, limits.input_token_limit);
        let has_images = explicit.image_count > 0 || !explicit.unresolved_media.is_empty();
        let added_images = addition.image_count > 0 || !addition.unresolved_media.is_empty();
        let unmeasured_images = self.context.needs_image_count(
            &limits.profile,
            has_images,
            baseline.is_some(),
            added_images,
        );
        let mut exact = None;
        if unmeasured_images || assessment.needs_exact() || force_exact {
            let request = ModelRequest {
                input_identity: accounting_identity.as_ref(),
                instructions: &context.instructions.instructions,
                tools,
                forbid_tool_calls: false,
                input: input.clone(),
                model_role: policy.model_role,
                allowed_tool_names: policy.allowed_tool_names.as_deref(),
            };
            match self
                .context
                .count_input_tokens(&mut self.provider, request, turn)
                .await
            {
                Ok(count @ (InputTokenCount::Exact(_) | InputTokenCount::Approximate(_))) => {
                    exact = Some(match count {
                        InputTokenCount::Exact(tokens) => (tokens, ContextTokenSource::Exact),
                        InputTokenCount::Approximate(tokens) => {
                            (tokens, ContextTokenSource::ProviderEstimate)
                        }
                        _ => unreachable!(),
                    });
                    assessment =
                        self.context
                            .assess(candidates(exact), trigger, limits.input_token_limit);
                }
                Ok(InputTokenCount::Unsupported | InputTokenCount::Suppressed) => {}
                Err(_) if turn.is_cancelled() => return Err(Rejection::Cancelled),
                Err(error) => {
                    tracing::warn!(profile = %limits.profile, role = policy.model_role.name(), %error, "provider prepared-prompt counting failed; retaining local accounting (best effort if incomplete)")
                }
            }
        }
        let identity = exact.and_then(|_| {
            prepared_request_identity(shape, &context.instructions.instructions, &input).ok()
        });
        tracing::debug!(profile=%limits.profile,role=policy.model_role.name(),
            checkpoint_reassessment=checkpoint.is_some(),source=assessment.source.label(),
            projected_input_tokens=?assessment.tokens,known_input_tokens=assessment.known_tokens,
            unresolved_media=?assessment.unresolved_media,image_policy=limits.image_accounting.label(),
            image_policy_version=limits.image_accounting.version(),
            "prospective prepared-input assessment before/after checkpoint");
        Ok(PromptMeasurement {
            assessment,
            exact,
            identity,
        })
        // The projection is dropped here, before any compaction can start.
    }

    fn ensure_prompt_fits(
        &self,
        context: &PromptContext,
        prepared: &PreparedPrompt,
        checkpoint: Option<&CheckpointPlacement>,
        measurement: &PromptMeasurement,
    ) -> Result<(), Rejection> {
        if measurement.assessment.band != CapacityBand::OverLimit {
            return Ok(());
        }
        let role = context.policy.model_role;
        let limits = &context.limits;
        let snapshot = ContextTokenSnapshot {
            profile: limits.profile.clone(),
            model_role: role,
            projected_input_tokens: measurement.assessment.tokens,
            known_input_tokens: measurement.assessment.known_tokens,
            unresolved_media: measurement.assessment.unresolved_media,
            source: measurement.assessment.source,
            automatic_trigger: self.compaction.trigger_tokens(role),
            input_token_limit: limits.input_token_limit,
            context_window_tokens: limits.context_window_tokens,
        };
        let available = match prepared.anchor {
            TurnAnchor::Append => self.conversation.has_compaction_prompt(),
            TurnAnchor::ReplaceFrom(index) => self
                .conversation
                .items()
                .range(..index)
                .iter()
                .any(zevria_transcript::transcript::is_compaction_prompt_item),
        };
        let state = if self.side_chat.is_some() {
            CapacityCompactionState::DisabledForSideChat
        } else {
            match checkpoint {
                Some(CheckpointPlacement::FoldedIntoCommit(_)) => {
                    CapacityCompactionState::PreparedForEdit
                }
                Some(CheckpointPlacement::InstalledBeforeCommit) => {
                    CapacityCompactionState::Completed
                }
                None if available => CapacityCompactionState::NotAttempted,
                None => CapacityCompactionState::Unavailable,
            }
        };
        Err(Rejection::Rejected(format!(
            "{}; the prompt was not committed",
            Self::dispatch_capacity_error(&snapshot, state)
        )))
    }

    pub(in crate::session) async fn prepare_and_accept_prompt(
        &mut self,
        anchor: TurnAnchor,
        input: PromptTurnInput,
        mode: SessionMode,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<AcceptedTurn, Rejection> {
        let mut timings = PromptTimings::new(turn.id);
        let preparation = timings.phase(PromptPhase::Prepare);
        let mut checked = self.preflight_prompt(anchor, input, mode)?;
        let prompt = match &mut checked.input {
            PromptTurnInput::Message { text, .. }
            | PromptTurnInput::RevisionMessage { text, .. } => text,
            PromptTurnInput::Skill { args, .. } | PromptTurnInput::RevisionSkill { args, .. } => {
                args
            }
        };
        *prompt = prepare_new_prompt(std::mem::take(prompt), turn).await?;
        let role = checked.policy.model_role;
        let progress = ProgressReporter::for_turn(
            events.clone(),
            turn.clone(),
            role,
            self.context_policy(role),
        );
        drop(preparation);
        {
            let _phase = timings.phase(PromptPhase::PersistenceGate);
            self.gate_persistence(progress.events()).await?;
        }
        let (context, prepared) = {
            let _phase = timings.phase(PromptPhase::Prepare);
            self.prepare_prompt(checked)?
        };
        let initial = {
            let _phase = timings.phase(PromptPhase::Count);
            self.measure_prompt(&context, &prepared, None, false, progress.turn())
                .await?
        };
        let due = self.side_chat.is_none()
            && initial.assessment.band != CapacityBand::Fits
            && match prepared.anchor {
                TurnAnchor::Append => self.context.is_armed(role),
                // A discarded tail can neither authorize nor block this edit.
                TurnAnchor::ReplaceFrom(index) => {
                    compaction_armed_after_history(self.conversation.items().range(..index))
                }
            };
        // At most one checkpoint attempt. An unavailable checkpoint does not
        // change the request and must not repeat an Unsupported exact count.
        let checkpoint = {
            let _phase = timings.phase(PromptPhase::Compaction);
            self.automatic_checkpoint_for_prompt(
                prepared.anchor,
                &context.policy,
                due,
                progress.events(),
                progress.turn(),
            )
            .await?
        };
        let measurement = if checkpoint.is_some() {
            let _phase = timings.phase(PromptPhase::Count);
            self.measure_prompt(
                &context,
                &prepared,
                checkpoint.as_ref(),
                initial.exact.is_some(),
                progress.turn(),
            )
            .await?
        } else {
            initial
        };
        self.ensure_prompt_fits(&context, &prepared, checkpoint.as_ref(), &measurement)?;

        // Commit one authoritative proposal against the post-compaction branch.
        if turn.is_cancelled() {
            return Err(Rejection::Cancelled);
        }
        let attempted = checkpoint.is_some();
        let mut records = Vec::new();
        let metadata = if let Some(CheckpointPlacement::FoldedIntoCommit(checkpoint)) = checkpoint {
            let metadata = (checkpoint.trigger, checkpoint.backend);
            records.push(TranscriptItem::Compaction(Box::new(checkpoint)));
            Some(metadata)
        } else {
            None
        };
        let mut plan_transition = prepared.plan_transition;
        if matches!(plan_transition, Some(PlanRecord::RevisionRequested { .. })) {
            // Match an explicit Revise followed by a prompt so editing the feedback
            // sees a Planning prefix. The record is not model-visible, so request
            // bytes are unchanged. Started/Abandoned still follow their prompt.
            records.extend(
                plan_transition
                    .take()
                    .map(|record| TranscriptItem::Plan(Box::new(record))),
            );
        }
        records.extend(prepared.records);
        records.extend(plan_transition.map(|record| TranscriptItem::Plan(Box::new(record))));
        let previous = self.plan_state()?.clone();
        let replacing = matches!(prepared.anchor, TurnAnchor::ReplaceFrom(_));
        let had_approval = replacing && self.has_implementation_approval()?;
        let committed = {
            let _phase = timings.phase(PromptPhase::Commit);
            self.commit(RecordChange::anchored(
                prepared.anchor,
                records,
                context.mode,
            ))
        };
        match committed {
            Ok(_) => (),
            Err(error) => {
                let operation = match (prepared.anchor, prepared.kind) {
                    (TurnAnchor::Append, PromptTurnKind::Message) => "submitted prompt",
                    (TurnAnchor::Append, PromptTurnKind::Skill) => "skill invocation",
                    (TurnAnchor::ReplaceFrom(_), PromptTurnKind::Message) => "edited prompt",
                    (TurnAnchor::ReplaceFrom(_), PromptTurnKind::Skill) => {
                        "edited skill invocation"
                    }
                };
                return Err(self.acceptance_failed(operation, error, events).await);
            }
        };
        if replacing {
            self.capabilities.job_follow.raise_floor(turn.id);
        }
        if let (Some((tokens, source)), Some(identity)) = (measurement.exact, measurement.identity)
        {
            self.context.input_count = TurnInputCountState::Prepared {
                turn_id: turn.id,
                role: context.policy.model_role,
                identity,
                tokens,
                source,
            };
        }
        drop(timings);
        // Acceptance effects follow durability, in their established order.
        if let Some((trigger, backend)) = metadata {
            self.announce_compaction_completed(trigger, backend, events, turn)
                .await?;
        }
        self.emit_selected_mode(events).await;
        if events
            .send(SessionEvent::Turn(TurnEvent::Started {
                turn_id: turn.id,
                message: prepared.display,
                mode: context.mode,
                references: prepared.references,
                selections: prepared.selections,
            }))
            .await
            .is_ok()
        {
            self.mark_model_turn_started();
        }
        self.emit_plan_state_if_changed(previous, events).await?;
        if replacing {
            self.emit_implementation_approval_if_changed(had_approval, events)
                .await?;
        }
        Ok(AcceptedTurn {
            kind: AcceptedKind::Prompt { mode: context.mode },
            request: prepared.request,
            compaction_attempted_for_first_dispatch: attempted,
        })
    }

    pub(in crate::session) async fn run_prompt_turn(
        &mut self,
        anchor: TurnAnchor,
        input: PromptTurnInput,
        mode: SessionMode,
        events: &SessionEventSender,
        turn: &TurnContext,
    ) -> Result<(), SessionReplayError> {
        match self
            .prepare_and_accept_prompt(anchor, input, mode, events, turn)
            .await
        {
            Err(rejection) => self.finish_rejected(turn, events, rejection).await,
            Ok(accepted) => {
                let outcome = self.run_turn(&accepted, events, turn).await;
                self.finish_accepted(&accepted, turn, events, outcome).await
            }
        }
    }
}
