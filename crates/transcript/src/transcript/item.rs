//! Transcript item responsibilities.
use crate::ModelRequestItem;
use crate::ProviderReplay;
use crate::compaction::CompactionCheckpoint;
use crate::ensemble::EnsembleRecord;
use crate::models::SessionModels;
use crate::plan::PlanRecord;
use crate::skill::SkillInvocation;
use zevria_foundation::CommandJobNotice;
use zevria_foundation::message::Message;
use zevria_model::MessageRecord;

pub use crate::replay_active_skills;
pub use crate::{ToolDeclarationPlacement, ToolDeclarationRecord, ToolWindow, tool_window};

/// Maximum physical ZT3 line size, including one byte for the terminating LF
/// even when the last line ends at EOF. Allows the maximum 20 MiB image
/// prompt, typed control records, base64 expansion, and protocol envelopes.
pub const MAX_ROOT_RECORD_BYTES: usize = 64 * 1024 * 1024;

/// One logical fact. Only the private commit codec defines its wire shape. Skill directives retain
/// their exact ordered model-input positions; invocations and tool applications
/// intentionally retain their full historical activation pins.
#[derive(Debug, PartialEq)]
pub enum TranscriptItem {
    /// Model structure only: top-level window anchor or ordered inline additions.
    ToolDeclarations(Box<ToolDeclarationRecord>),
    /// Immutable display-only evidence of an abandoned response.
    IncompleteResponse(Box<crate::IncompleteResponse>),
    /// Last-wins Build/Plan selections; never model-visible.
    /// Never conversation content, model input, or response provenance.
    SessionModels(Box<SessionModels>),
    /// Model-inert, last-wins mode selection.
    SessionMode(crate::SessionMode),
    SideChatOrigin(Box<crate::SideChatFork>),
    SideChatForkBoundary,
    /// Validated skill instructions, persisted without their derived rendered text.
    Directive(Box<crate::DirectiveContent>),
    RequestDirective(Box<zevria_instructions::RequestDirective>),
    /// One editable prompt, with model-inert validated request intent.
    RequestPrompt {
        message: Message,
        request: zevria_foundation::RequestMetadata,
        references: Option<Box<crate::ReferencedPrompt>>,
    },
    Message(Message),
    /// A provider-native replay plus its internally cached canonical message.
    /// The private cache prevents callers from constructing mismatched halves.
    ProviderMessage(ReplayBackedMessage),
    ToolResults(super::ToolResults),
    /// An owning direct invocation. Its bodyless canonical model message is
    /// derived privately from name and ordered arguments, never its application.
    SkillInvocation(Box<SkillInvocation>),
    /// Append-only untrusted command data with verbatim model-visible text.
    CommandJobNotice(Box<CommandJobNotice>),
    /// Engine-owned Plan workflow state. `Handoff`, `ImplementationReviewStarted`,
    /// and `ImplementationFixStarted` project messages into model history.
    /// The other records are lifecycle metadata.
    Plan(Box<PlanRecord>),
    /// Engine-owned ensemble workflow state. Only `ReportsReady` projects its
    /// bounded, untrusted synthesis input into model history.
    Ensemble(Box<EnsembleRecord>),
    /// A durable context checkpoint used only by model projection.
    Compaction(Box<CompactionCheckpoint>),
    /// A manual maintenance failure; it does not terminate a conversation turn.
    CompactionError {
        error: String,
    },
    Error {
        error: String,
    },
}

impl Clone for TranscriptItem {
    fn clone(&self) -> Self {
        #[cfg(feature = "test-support")]
        crate::replay_probe::record(|counts| counts.item_clones += 1);
        match self {
            Self::ToolDeclarations(record) => Self::ToolDeclarations(record.clone()),
            Self::IncompleteResponse(record) => Self::IncompleteResponse(record.clone()),
            Self::SessionModels(models) => Self::SessionModels(models.clone()),
            Self::SessionMode(mode) => Self::SessionMode(*mode),
            Self::SideChatOrigin(origin) => Self::SideChatOrigin(origin.clone()),
            Self::SideChatForkBoundary => Self::SideChatForkBoundary,
            Self::Directive(record) => Self::Directive(record.clone()),
            Self::RequestDirective(record) => Self::RequestDirective(record.clone()),
            Self::RequestPrompt {
                message,
                request,
                references,
            } => Self::RequestPrompt {
                message: message.clone(),
                request: request.clone(),
                references: references.clone(),
            },
            Self::Message(message) => Self::Message(message.clone()),
            Self::ProviderMessage(message) => Self::ProviderMessage(message.clone()),
            Self::ToolResults(results) => Self::ToolResults(results.clone()),
            Self::SkillInvocation(record) => Self::SkillInvocation(record.clone()),
            Self::CommandJobNotice(record) => Self::CommandJobNotice(record.clone()),
            Self::Plan(record) => Self::Plan(record.clone()),
            Self::Ensemble(record) => Self::Ensemble(record.clone()),
            Self::Compaction(record) => Self::Compaction(record.clone()),
            Self::CompactionError { error } => Self::CompactionError {
                error: error.clone(),
            },
            Self::Error { error } => Self::Error {
                error: error.clone(),
            },
        }
    }
}

/// The inseparable native and provider-neutral views of one provider response.
///
/// The private content shares [`crate::ReplayMessage`]'s trusted-pair invariant.
/// Construction derives it from replay once or moves it from a completed
/// [`MessageRecord`]; display metadata never belongs to the native envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayBackedMessage {
    content: std::sync::Arc<crate::ReplayMessage>,
}

impl From<MessageRecord> for TranscriptItem {
    fn from(record: MessageRecord) -> Self {
        record.into_parts(Self::Message, |content| {
            Self::ProviderMessage(ReplayBackedMessage {
                content: content.into(),
            })
        })
    }
}

impl TranscriptItem {
    pub fn plan_record(&self) -> Option<&PlanRecord> {
        match self {
            Self::Plan(record) => Some(record),
            _ => None,
        }
    }

    pub fn ensemble_record(&self) -> Option<&EnsembleRecord> {
        match self {
            Self::Ensemble(record) => Some(record),
            _ => None,
        }
    }

    /// Build a provider response whose cached message is derived from replay.
    pub fn provider_message(replay: ProviderReplay) -> anyhow::Result<Self> {
        Ok(Self::ProviderMessage(ReplayBackedMessage {
            content: crate::ReplayMessage::new(replay)?.into(),
        }))
    }

    /// The ordinary message represented by this item, if any.
    pub fn message(&self) -> Option<&Message> {
        match self {
            Self::Message(message) | Self::RequestPrompt { message, .. } => Some(message),
            Self::ToolResults(results) => Some(results.message()),
            Self::SkillInvocation(invocation) => Some(invocation.model_message()),
            Self::CommandJobNotice(notice) => Some(notice.model_message()),
            Self::ProviderMessage(provider_message) => Some(provider_message.content.message()),
            Self::Plan(record) => record.model_message(),
            Self::Ensemble(record) => record.model_message(),
            Self::SessionModels(_)
            | Self::SessionMode(_)
            | Self::SideChatOrigin(_)
            | Self::SideChatForkBoundary
            | Self::Directive(_)
            | Self::RequestDirective(_)
            | Self::ToolDeclarations(_)
            | Self::Compaction(_)
            | Self::IncompleteResponse(_)
            | Self::CompactionError { .. }
            | Self::Error { .. } => None,
        }
    }

    /// Frontend-only projection; request prefixes never enter model input.
    pub fn display_message(&self) -> Option<Message> {
        if let Self::RequestPrompt {
            message, request, ..
        } = self
        {
            let prompt = zevria_content::UserPrompt::from_message(message).ok()?;
            return Some(match request.behavior {
                zevria_foundation::RequestBehavior::Orchestrate => {
                    prompt.with_prefix("/orchestrate ").to_message()
                }
                zevria_foundation::RequestBehavior::Standard if matches!(prompt.blocks().first(), Some(zevria_content::PromptBlock::Text(text)) if text.starts_with('/') || text.starts_with('$')) => {
                    prompt.with_prefix(" ").to_message()
                }
                _ => message.clone(),
            });
        }
        self.message().cloned()
    }

    /// Provider-native replay data associated with this message, if any.
    pub fn provider_replay(&self) -> Option<&ProviderReplay> {
        match self {
            Self::ProviderMessage(provider_message) => Some(provider_message.content.replay()),
            Self::Message(_)
            | Self::RequestPrompt { .. }
            | Self::ToolResults(_)
            | Self::SessionModels(_)
            | Self::SessionMode(_)
            | Self::SideChatOrigin(_)
            | Self::SideChatForkBoundary
            | Self::Directive(_)
            | Self::RequestDirective(_)
            | Self::SkillInvocation(_)
            | Self::CommandJobNotice(_)
            | Self::ToolDeclarations(_)
            | Self::Plan(_)
            | Self::Ensemble(_)
            | Self::Compaction(_)
            | Self::IncompleteResponse(_)
            | Self::CompactionError { .. }
            | Self::Error { .. } => None,
        }
    }

    /// Exact model-request representation for an ordinary transcript item.
    /// Checkpoints themselves are expanded by [`Conversation::model_input`].
    pub fn model_request_item(&self) -> Option<ModelRequestItem<'_>> {
        match self {
            Self::ToolDeclarations(record) => match record.placement {
                ToolDeclarationPlacement::Initial => None,
                ToolDeclarationPlacement::Additional => {
                    Some(ModelRequestItem::AdditionalTools(&record.tools))
                }
            },
            Self::Directive(directive) => Some(ModelRequestItem::DeveloperInstruction(directive)),
            Self::RequestDirective(directive) => {
                Some(ModelRequestItem::RequestInstruction(directive))
            }
            Self::ProviderMessage(provider_message) => {
                Some(ModelRequestItem::replay_backed(&provider_message.content))
            }
            Self::RequestPrompt {
                message,
                references,
                ..
            } => Some(ModelRequestItem::message(
                references
                    .as_ref()
                    .map_or(message, |value| value.model_message()),
            )),
            Self::ToolResults(results) => Some(ModelRequestItem::message(results.message())),
            Self::Message(message) => Some(ModelRequestItem::message(message)),
            Self::SkillInvocation(invocation) => {
                Some(ModelRequestItem::message(invocation.model_message()))
            }
            Self::CommandJobNotice(notice) => {
                Some(ModelRequestItem::message(notice.model_message()))
            }
            Self::Plan(record) => match record.as_ref() {
                PlanRecord::ImplementationReviewStarted {
                    prompt,
                    review_context: Some(context),
                    ..
                } => Some(ModelRequestItem::ReviewPrompt {
                    context,
                    message: prompt,
                }),
                _ => record.model_message().map(ModelRequestItem::message),
            },
            Self::Ensemble(record) => record.model_message().map(ModelRequestItem::message),
            Self::SessionModels(_)
            | Self::SessionMode(_)
            | Self::SideChatOrigin(_)
            | Self::SideChatForkBoundary
            | Self::Compaction(_)
            | Self::IncompleteResponse(_)
            | Self::CompactionError { .. }
            | Self::Error { .. } => None,
        }
    }
}

#[cfg(test)]
#[path = "item_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "record.rs"]
mod record;
