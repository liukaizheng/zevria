//! Request lifecycle validation, independent of the skill ledger and launch evidence.
use crate::TranscriptItem;
use rig_core::message::{AssistantContent, Message};
use std::{collections::BTreeSet, sync::Arc};
use zevria_foundation::{RequestBehavior, RequestMetadata};
use zevria_instructions::{RequestDirective, RequestDirectiveKind};
use zevria_workflow::PlanRecord;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RequestReplayState {
    expected: Option<RequestMetadata>,
    boundary_allowed: bool,
    current: Option<RequestMetadata>,
    corrected: bool,
    final_response: bool,
    seen: Arc<BTreeSet<String>>,
}

pub(crate) fn is_request_owner(item: &TranscriptItem) -> bool {
    crate::is_prompt_item(item)
        || matches!(item, TranscriptItem::CommandJobNotice(notice) if notice.kind() == zevria_foundation::CommandJobNoticeKind::Continuation)
        || matches!(
            item.plan_record(),
            Some(
                PlanRecord::Handoff { .. }
                    | PlanRecord::ImplementationReviewStarted { .. }
                    | PlanRecord::ImplementationFixStarted { .. }
            )
        )
        || matches!(
            item.ensemble_record(),
            Some(zevria_workflow::EnsembleRecord::ReportsReady { .. })
        )
}

fn ends_request(item: &TranscriptItem) -> bool {
    matches!(item, TranscriptItem::Error { .. })
        || matches!(
            item.plan_record(),
            Some(
                PlanRecord::ImplementationReviewCompleted { .. }
                    | PlanRecord::ImplementationFixCompleted { .. }
            )
        )
}

impl RequestReplayState {
    pub(crate) fn has_boundaries(&self) -> bool {
        !self.seen.is_empty()
    }

    pub(crate) fn is_implementation_fix(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|request| request.behavior == RequestBehavior::FixImplementation)
    }

    pub(crate) fn is_complete(&self) -> bool {
        self.expected.is_none()
    }

    pub(crate) fn validate_complete(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.expected.is_none(),
            "request prompt is missing its immediately following boundary directive"
        );
        Ok(())
    }

    pub(crate) fn apply(
        &mut self,
        item: &TranscriptItem,
        pending_empty: bool,
        decoded: bool,
    ) -> anyhow::Result<()> {
        if let TranscriptItem::ToolDeclarations(declarations) = item {
            if declarations.placement == crate::ToolDeclarationPlacement::Additional {
                let behavior = self
                    .expected
                    .as_ref()
                    .or(self.current.as_ref())
                    .map(|request| request.behavior);
                anyhow::ensure!(
                    behavior != Some(RequestBehavior::ReviewImplementation),
                    "implementation review cannot introduce additional tools"
                );
                anyhow::ensure!(behavior != Some(RequestBehavior::FixImplementation)
                    || declarations.tools.iter().all(|tool| tool.name == zevria_foundation::SUBMIT_FIX_RESULT_TOOL_NAME),
                    "implementation fix can append only its result submission tool");
            }
            return Ok(());
        }
        if self.expected.is_some() {
            anyhow::ensure!(
                matches!(item, TranscriptItem::RequestDirective(d) if d.kind == RequestDirectiveKind::Boundary),
                "request boundary must immediately follow its owning prompt"
            );
        }
        if matches!(item, TranscriptItem::IncompleteResponse(_)) {
            return Ok(());
        }
        match item {
            TranscriptItem::RequestDirective(directive) => {
                if !decoded {
                    directive.validate()?;
                }
                anyhow::ensure!(
                    pending_empty,
                    "a request directive cannot split a tool call/result batch"
                );
                match directive.kind {
                    RequestDirectiveKind::Boundary => {
                        anyhow::ensure!(
                            self.boundary_allowed,
                            "request boundary has no immediately preceding owner"
                        );
                        if let Some(expected) = self.expected.take() {
                            anyhow::ensure!(
                                expected == directive.request,
                                "request directive ownership mismatch"
                            );
                        } else {
                            anyhow::ensure!(
                                directive.request.behavior == RequestBehavior::Standard,
                                "non-standard behavior requires typed intent on the owning user prompt"
                            );
                        }
                        anyhow::ensure!(
                            Arc::make_mut(&mut self.seen).insert(directive.request.id.clone()),
                            "duplicate request identity"
                        );
                        self.current = Some(directive.request.clone());
                        self.corrected = false;
                    }
                    RequestDirectiveKind::Correction => {
                        anyhow::ensure!(
                            self.current.as_ref() == Some(&directive.request),
                            "correction must belong to the current accepted request"
                        );
                        anyhow::ensure!(
                            !self.corrected && self.final_response,
                            "request permits one correction after a premature final response"
                        );
                        self.corrected = true;
                    }
                }
                self.boundary_allowed = false;
                self.final_response = false;
            }
            _ => {
                self.boundary_allowed = is_request_owner(item);
                if self.boundary_allowed {
                    self.current = None;
                    self.corrected = false;
                    if let TranscriptItem::RequestPrompt {
                        message,
                        request,
                        references,
                    } = item
                    {
                        if !decoded {
                            zevria_content::UserPrompt::from_message(message)?;
                            request.validate()?;
                            if let Some(references) = references {
                                references.validate_projection(message)?;
                            }
                        }
                        anyhow::ensure!(
                            request.behavior != RequestBehavior::ReviewImplementation,
                            "implementation review intent belongs to a typed review start"
                        );
                        anyhow::ensure!(
                            request.behavior != RequestBehavior::FixImplementation,
                            "implementation fix intent belongs to a typed fix start"
                        );
                        self.expected = Some(request.clone());
                    } else if let Some(PlanRecord::ImplementationReviewStarted {
                        request,
                        prompt,
                        ..
                    }) = item.plan_record()
                    {
                        request.validate()?;
                        zevria_content::UserPrompt::from_message(prompt)?;
                        anyhow::ensure!(
                            request.behavior == RequestBehavior::ReviewImplementation,
                            "review start requires implementation review intent"
                        );
                        self.expected = Some(request.clone());
                    } else if let Some(PlanRecord::ImplementationFixStarted {
                        request,
                        prompt,
                        ..
                    }) = item.plan_record()
                    {
                        request.validate()?;
                        zevria_content::UserPrompt::from_message(prompt)?;
                        anyhow::ensure!(
                            request.behavior == RequestBehavior::FixImplementation,
                            "fix start requires implementation fix intent"
                        );
                        self.expected = Some(request.clone());
                    }
                }
                if ends_request(item) {
                    self.current = None;
                }
                self.final_response = matches!(item.message(), Some(Message::Assistant(assistant)) if !assistant.content.iter().any(|block| matches!(block, AssistantContent::ToolCall(_))));
            }
        }
        Ok(())
    }
}

/// Reproject only the latest typed request contract around a checkpoint. Never
/// derive authorization or qualifying launch evidence from summary prose.
pub(crate) fn effective_request_directives<'a>(
    items: impl Iterator<Item = &'a TranscriptItem>,
) -> Vec<&'a RequestDirective> {
    let mut directives = Vec::new();
    for item in items {
        if is_request_owner(item) || ends_request(item) {
            directives.clear();
        }
        if let TranscriptItem::RequestDirective(directive) = item {
            if directive.kind == RequestDirectiveKind::Boundary {
                directives.clear();
            }
            directives.push(directive.as_ref());
        }
    }
    directives
}
