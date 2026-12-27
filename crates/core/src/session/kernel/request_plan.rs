//! Shared immutable request policy, independent of model-input ownership.
use crate::session::SessionEngine;
use crate::session::kernel::capacity::{prepared_fixed_tokens, prepared_request_shape};
use crate::session::kernel::state::RequestShapeFingerprint;
use std::sync::Arc;
use zevria_foundation::policy::TurnPolicy;
use zevria_foundation::{ModelRole, config::ModelContextPolicy};
use zevria_instructions::skill::SkillCatalog;
use zevria_model::ToolDeclarations;
use zevria_session_api::provider::ModelProvider;
use zevria_transcript::tool_window;
use zevria_transcript::transcript::{Conversation, TranscriptItem};

#[derive(Clone, Copy)]
pub(in crate::session) enum HistoryView<'a> {
    Committed,
    Prospective(zevria_transcript::Items<'a>),
}
impl<'a> HistoryView<'a> {
    pub(in crate::session) fn items(
        self,
        conversation: &'a Conversation,
    ) -> zevria_transcript::Items<'a> {
        match self {
            Self::Committed => conversation.items(),
            Self::Prospective(items) => items,
        }
    }
}

/// Turn-local. Never change the rendered workflow policy to restrict a review.
pub(in crate::session) enum ToolDeclarationPolicy {
    Reconcile,
    PreserveExisting,
    /// Compatible subset of the effective window, also the next Initial after compaction.
    ReviewSnapshot(ToolDeclarations),
}

pub(in crate::session) struct RequestPlan {
    pub(in crate::session) policy: TurnPolicy,
    pub(in crate::session) application: String,
    pub(in crate::session) context: ModelContextPolicy,
    pub(in crate::session) instructions: Arc<str>,
    pub(in crate::session) tools: Arc<ToolDeclarations>,
    pub(in crate::session) tool_bytes: Arc<[u8]>,
    pub(in crate::session) tool_update: Option<TranscriptItem>,
    pub(in crate::session) review_tools: Option<ToolDeclarations>,
    pub(in crate::session) shape: RequestShapeFingerprint,
    pub(in crate::session) fixed_tokens: u64,
    pub(in crate::session) irreducible_tokens: u64,
    pub(in crate::session) catalog: Arc<SkillCatalog>,
    pub(in crate::session) catalog_available: bool,
    pub(in crate::session) bodies_enabled: bool,
    pub(in crate::session) mcp_instructions: Vec<zevria_foundation::McpServerInstruction>,
    pub(in crate::session) mcp_pending: bool,
    validation: Option<String>,
    pub(in crate::session) frozen: bool,
}

impl RequestPlan {
    pub(in crate::session) fn validate(&self) -> anyhow::Result<()> {
        if let Some(error) = &self.validation {
            anyhow::bail!("{error}");
        }
        Ok(())
    }
}

/// Older root policies placed the corresponding submission tool last in the
/// rendered allow-list. Recover that session policy from the durable records,
/// including declarations before checkpoints. Only the tool window rotates;
/// do not put the historical name back in `TurnPolicy` or the registry.
fn legacy_policy_tail(
    policy: &TurnPolicy,
    items: zevria_transcript::Items<'_>,
) -> Option<&'static str> {
    if policy.scope != policy.model_role.name() {
        return None;
    }
    let name = match policy.model_role {
        ModelRole::Build => "submit_fix_result",
        ModelRole::Plan => "submit_implementation_review",
        _ => return None,
    };
    let allowed = policy.allowed_tool_names.as_ref()?;
    (!allowed.iter().any(|tool| tool == name) && items.iter().any(|item| {
        matches!(item, TranscriptItem::ToolDeclarations(record) if record.tools.iter().any(|tool| tool.name == name))
    })).then_some(name)
}

impl<P: ModelProvider> SessionEngine<P> {
    /// Leave the provider's current Initial and ordered additions untouched. Only
    /// compatible definitions can execute or seed a fresh window after a checkpoint.
    pub(in crate::session) fn review_snapshot(&self, policy: &TurnPolicy) -> ToolDeclarations {
        let Some(window) = zevria_transcript::folded_tool_window(self.conversation.items()) else {
            return self.desired_tool_declarations(policy);
        };
        let live = self.tools.snapshot();
        let compatible = window.iter().filter(|tool| {
            self.allows_tool(policy, &tool.name)
                && live
                    .get(&tool.name)
                    .is_some_and(|entry| entry.declaration() == *tool)
        });
        ToolDeclarations::new(compatible.cloned().collect())
            .expect("subset of validated declarations")
    }

    pub(in crate::session) fn set_declaration_policy(&mut self, policy: ToolDeclarationPolicy) {
        self.declaration_policy = policy;
        // Prospective declarations participate in capacity checks as well as dispatch.
        self.invalidate_request_plans();
        self.context.invalidate_prepared_count();
    }

    pub(in crate::session) fn request_plan(&self, policy: &TurnPolicy) -> Arc<RequestPlan> {
        let mut cache = self
            .request_plans
            .lock()
            .expect("request plan cache poisoned");
        if let Some(plan) = cache.iter().find(|plan| {
            plan.policy == *policy
                && plan.application == self.application_prompt
                && plan.context == *self.context_policy(policy.model_role)
        }) {
            return plan.clone();
        }
        let plan = self.build_request_plan(policy, HistoryView::Committed, None);
        if cache.len() >= 8 {
            cache.clear();
        }
        cache.push(plan.clone());
        plan
    }

    fn build_request_plan(
        &self,
        policy: &TurnPolicy,
        history: HistoryView<'_>,
        previous: Option<&RequestPlan>,
    ) -> Arc<RequestPlan> {
        let items = history.items(&self.conversation);
        let desired = self.desired_tool_declarations(policy);
        let window = tool_window(items);
        let (instructions, validation, available) = if let Some(previous) = previous {
            (
                previous.instructions.clone(),
                previous.validation.clone(),
                previous.catalog_available,
            )
        } else {
            #[cfg(feature = "test-support")]
            crate::session::pipeline_probe::record(|counts| counts.instruction_renders += 1);
            let available = self.skill_activation_available(policy);
            if let Some(side) = &self.side_chat {
                (side.instructions.clone(), None, available)
            } else {
                let mut set = self.instruction_set(policy);
                let validation = set.validate().err().map(|error| format!("{error:#}"));
                if let Some(name) = legacy_policy_tail(policy, self.conversation.items()) {
                    set.workflow
                        .allowed_tool_names
                        .as_mut()
                        .expect("explicit tool list")
                        .push(name.into());
                }
                (Arc::<str>::from(set.render()), validation, available)
            }
        };
        let tools = Arc::new(window.initial.cloned().unwrap_or_else(|| desired.clone()));
        let tool_bytes: Arc<[u8]> = serde_json::to_vec(tools.as_ref())
            .expect("tools serialize")
            .into();
        let tool_update = self.tool_declaration_update_from(&desired, &window);
        let review_tools = match &self.declaration_policy {
            ToolDeclarationPolicy::ReviewSnapshot(snapshot) => Some(snapshot.clone()),
            _ => None,
        };
        let access = if review_tools.is_some() && !policy.mcp_access.is_none() {
            zevria_foundation::McpToolAccess::ReadOnlyPlanScoped
        } else {
            policy.mcp_access
        };
        Arc::new(RequestPlan {
            policy: policy.clone(),
            application: self.application_prompt.clone(),
            context: self.context_policy(policy.model_role).clone(),
            shape: prepared_request_shape(
                policy,
                self.context_policy(policy.model_role),
                &instructions,
                &tool_bytes,
            ),
            fixed_tokens: prepared_fixed_tokens(&instructions, &tool_bytes),
            irreducible_tokens: zevria_model::compaction::approximate_tokens(&instructions)
                .saturating_add(desired.approximate_tokens()),
            instructions,
            tools,
            tool_bytes,
            tool_update,
            review_tools,
            catalog: self.skills.catalog.clone(),
            catalog_available: available,
            bodies_enabled: available,
            mcp_instructions: self
                .capabilities
                .mcp
                .as_ref()
                .map_or_else(Vec::new, |mcp| mcp.active_instructions(access)),
            mcp_pending: !policy.mcp_access.is_none()
                && self
                    .capabilities
                    .mcp
                    .as_ref()
                    .is_some_and(|mcp| mcp.pending_server_count() > 0),
            validation,
            frozen: self.side_chat.is_some(),
        })
    }

    pub(in crate::session) fn request_plan_for(
        &self,
        history: HistoryView<'_>,
        policy: &TurnPolicy,
    ) -> Arc<RequestPlan> {
        let committed = self.request_plan(policy);
        match history {
            HistoryView::Committed => committed,
            HistoryView::Prospective(_) => {
                self.build_request_plan(policy, history, Some(&committed))
            }
        }
    }

    pub(in crate::session) fn request_tools(
        &self,
        history: HistoryView<'_>,
        policy: &TurnPolicy,
    ) -> Arc<ToolDeclarations> {
        self.request_plan_for(history, policy).tools.clone()
    }

    pub(in crate::session) fn tool_declaration_update(
        &self,
        history: HistoryView<'_>,
        policy: &TurnPolicy,
    ) -> Option<TranscriptItem> {
        self.request_plan_for(history, policy).tool_update.clone()
    }

    pub(in crate::session) fn rendered_instructions(&self, policy: &TurnPolicy) -> Arc<str> {
        self.request_plan(policy).instructions.clone()
    }

    pub(in crate::session) fn instruction_preparation(
        &self,
        policy: &TurnPolicy,
    ) -> anyhow::Result<Arc<RequestPlan>> {
        #[cfg(feature = "test-support")]
        crate::session::pipeline_probe::record(|counts| counts.instruction_snapshots += 1);
        let plan = self.request_plan(policy);
        plan.validate()?;
        Ok(plan)
    }

    /// Guidance/catalog/policy changes can change the fixed instruction prefix.
    pub(in crate::session) fn invalidate_request_plans(&mut self) {
        self.request_plans
            .get_mut()
            .expect("request plan cache poisoned")
            .clear();
    }

    /// Rebuild the tool projection without replacing the rendered session policy.
    pub(in crate::session) fn refresh_request_tools(&mut self) {
        let old = std::mem::take(
            self.request_plans
                .get_mut()
                .expect("request plan cache poisoned"),
        );
        let updated = old
            .into_iter()
            .filter(|plan| {
                plan.application == self.application_prompt
                    && plan.context == *self.context_policy(plan.policy.model_role)
            })
            .map(|plan| self.build_request_plan(&plan.policy, HistoryView::Committed, Some(&plan)))
            .collect();
        *self
            .request_plans
            .get_mut()
            .expect("request plan cache poisoned") = updated;
    }
}
