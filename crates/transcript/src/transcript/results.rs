//! A tool result and its evidence are one ordered unit from execution through
//! replay. The message cache shares each result (including large image/text
//! payloads); it never owns a second copy of the content or any private data.
use std::sync::{Arc, OnceLock};
use zevria_foundation::{
    ToolResultMetadata,
    message::{Message, ToolResult, UserContent},
};
use zevria_instructions::SkillToolApplication;

#[derive(Clone, Debug, PartialEq)]
pub struct ToolResultEntry {
    pub result: Arc<ToolResult>,
    pub metadata: ToolResultMetadata,
    pub skill: Option<SkillToolApplication>,
}

impl ToolResultEntry {
    fn validate(&self) -> anyhow::Result<()> {
        let result = &self.result;
        let meta = &self.metadata;
        anyhow::ensure!(
            result.call.wire() == meta.id
                && result.name == meta.tool_name
                && meta
                    .call_id
                    .as_deref()
                    .is_none_or(|id| Some(id) == result.call.provider().map(|p| p.as_str())),
            "mismatched tool result identity"
        );
        anyhow::ensure!(
            result.is_error != meta.outcome.is_success(),
            "tool result status disagrees with outcome"
        );
        anyhow::ensure!(!result.content.is_empty(), "empty tool result");
        let accepted =
            result.name.as_str() == zevria_foundation::SKILL_TOOL_NAME && meta.outcome.is_success();
        match (&self.skill, accepted) {
            (None, true) => {
                anyhow::bail!("successful skill result is missing its typed application")
            }
            (Some(skill), true) => {
                anyhow::ensure!(skill.call_id == meta.id, "mismatched skill application")
            }
            (Some(_), false) => anyhow::bail!("unexpected skill application"),
            (None, false) => {}
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct ToolResults(Arc<Batch>);
#[derive(Debug, Clone)]
struct Batch {
    entries: Vec<ToolResultEntry>,
    message: OnceLock<Message>,
}
impl PartialEq for ToolResults {
    fn eq(&self, other: &Self) -> bool {
        self.entries() == other.entries()
    }
}
impl ToolResults {
    pub fn new(entries: Vec<ToolResultEntry>) -> Self {
        Self(Arc::new(Batch {
            entries,
            message: OnceLock::new(),
        }))
    }
    pub fn entries(&self) -> &[ToolResultEntry] {
        &self.0.entries
    }
    pub fn entries_mut(&mut self) -> &mut [ToolResultEntry] {
        let batch = Arc::make_mut(&mut self.0);
        batch.message.take();
        &mut batch.entries
    }
    pub fn metadata(
        &self,
    ) -> impl ExactSizeIterator<Item = &ToolResultMetadata> + DoubleEndedIterator + Clone {
        self.entries().iter().map(|e| &e.metadata)
    }
    pub fn skills(&self) -> impl Iterator<Item = &SkillToolApplication> {
        self.entries().iter().filter_map(|e| e.skill.as_ref())
    }
    pub fn message(&self) -> &Message {
        self.0.message.get_or_init(|| Message::User {
            content: self
                .entries()
                .iter()
                .map(|entry| UserContent::ToolResult(entry.result.clone()))
                .collect(),
        })
    }
    pub fn display_metadata(&self) -> Vec<ToolResultMetadata> {
        self.metadata().cloned().collect()
    }
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.entries().is_empty(), "empty tool result batch");
        let mut seen = std::collections::HashSet::new();
        for entry in self.entries() {
            entry.validate()?;
            anyhow::ensure!(seen.insert(&entry.metadata.id), "duplicate tool result id");
        }
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
impl super::TranscriptItem {
    /// Synthetic input adapter for independent model and frontend fixtures.
    /// Production admission and decode both construct ordered entries directly.
    #[doc(hidden)]
    pub fn fixture_results(
        message: Message,
        metadata: Vec<ToolResultMetadata>,
        skills: Vec<SkillToolApplication>,
    ) -> Self {
        let Message::User { content } = message else {
            panic!("expected tool results")
        };
        assert_eq!(content.len(), metadata.len());
        let mut skills = skills.into_iter().peekable();
        let entries = content
            .into_iter()
            .zip(metadata)
            .map(|(result, meta)| {
                let skill = skills.next_if(|s| s.call_id == meta.id);
                let UserContent::ToolResult(result) = result else {
                    panic!("expected result fixture")
                };
                ToolResultEntry {
                    result,
                    metadata: meta,
                    skill,
                }
            })
            .collect();
        assert!(skills.next().is_none());
        Self::ToolResults(ToolResults::new(entries))
    }
}
