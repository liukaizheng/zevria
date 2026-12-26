//! Context boundaries carry only display metadata, never the replacement history.
use zevria_model::{CompactionBackend, CompactionTrigger};

pub const COMPACTING: &str = "Compacting context…";
pub const COMPACTED: &str = "Context compacted";
pub const EXPLANATION: &str =
    "Earlier messages remain in this conversation. The model now uses the compacted context.";

pub fn activity_hint(trigger: CompactionTrigger) -> &'static str {
    match trigger {
        CompactionTrigger::Manual => "Manual compaction",
        CompactionTrigger::AutomaticPreTurn => "Making room for the next request.",
        CompactionTrigger::AutomaticMidTurn => "Making room to continue this turn.",
    }
}

/// One installed checkpoint. Usage snapshots are not measurements of the
/// same input on both sides of this boundary, so they cannot imply savings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactionEntry {
    pub trigger: CompactionTrigger,
    pub backend: CompactionBackend,
}

impl CompactionEntry {
    pub fn label(self) -> &'static str {
        match self.trigger {
            CompactionTrigger::Manual => "Manual",
            CompactionTrigger::AutomaticPreTurn | CompactionTrigger::AutomaticMidTurn => "Auto",
        }
    }

    pub fn reason(self) -> &'static str {
        match self.trigger {
            CompactionTrigger::Manual => "Manual",
            CompactionTrigger::AutomaticPreTurn => "Automatic, before turn",
            CompactionTrigger::AutomaticMidTurn => "Automatic, during turn",
        }
    }

    pub fn method(self) -> &'static str {
        match self.backend {
            CompactionBackend::LocalSummary => "Model summary",
            CompactionBackend::OpenaiResponsesCompact => "Provider-native compaction",
        }
    }
}

/// These are notices, not fold boundaries. A rejection *after* installation
/// must not turn an already committed checkpoint into a failed compaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompactionIssue {
    Failed(String),
    Cancelled,
    MessageNotSent(String),
}

impl CompactionIssue {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Failed(_) => "Compaction failed",
            Self::Cancelled => "Compaction cancelled",
            Self::MessageNotSent(_) => "Message not sent",
        }
    }

    pub fn explanation(&self) -> Option<&'static str> {
        matches!(self, Self::Failed(_)).then_some("Previous context is still active.")
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Failed(error) | Self::MessageNotSent(error) => error,
            Self::Cancelled => self.title(),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub const TEST_CHECKPOINT: CompactionEntry = CompactionEntry {
    trigger: CompactionTrigger::Manual,
    backend: CompactionBackend::LocalSummary,
};
