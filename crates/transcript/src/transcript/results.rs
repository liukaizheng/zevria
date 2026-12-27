//! The disk unit is one call, not three parallel collections. Borrow content
//! while writing so base64 and mutation evidence need not be cloned.
use super::item::TranscriptItem;
use serde::{Deserialize, Serialize};
use zevria_foundation::{
    ToolCallOutcome, ToolResultDetail, ToolResultMetadata,
    message::{CallId, Message, ToolName, ToolResult, ToolResultContent, UserContent},
};
use zevria_instructions::{SkillApplication, SkillToolApplication};

#[derive(Serialize)]
pub(super) struct EntryRef<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    local_only: bool,
    name: &'a ToolName,
    content: &'a [ToolResultContent],
    outcome: ToolCallOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostic: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a ToolResultDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skill: Option<&'a SkillApplication>,
}

pub(super) fn encode<'a>(
    message: &'a Message,
    metadata: &'a [ToolResultMetadata],
    skills: &'a [SkillToolApplication],
) -> anyhow::Result<Vec<EntryRef<'a>>> {
    let Message::User { content } = message else {
        anyhow::bail!("expected a user tool result batch")
    };
    anyhow::ensure!(
        !content.is_empty() && content.len() == metadata.len(),
        "tool result metadata count mismatch"
    );
    let mut skills = skills.iter().peekable();
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::with_capacity(content.len());
    for (block, meta) in content.iter().zip(metadata) {
        let UserContent::ToolResult(result) = block else {
            anyhow::bail!("unexpected block in tool results")
        };
        anyhow::ensure!(
            seen.insert(&meta.id)
                && result.call.wire() == meta.id
                && result.name == meta.tool_name
                && meta
                    .call_id
                    .as_deref()
                    .is_none_or(|id| Some(id) == result.call.provider().map(|v| v.as_str())),
            "mismatched or out-of-order tool result {}",
            meta.id
        );
        // Never commit a batch that would project differently after reopening.
        anyhow::ensure!(
            result.is_error == !meta.outcome.is_success(),
            "tool result status disagrees with outcome for {}",
            meta.id
        );
        let skill = skills
            .next_if(|s| s.call_id == meta.id)
            .map(|v| &v.application);
        check(&result.name, &result.content, meta.outcome, skill.is_some())?;
        entries.push(EntryRef {
            id: &meta.id,
            call_id: meta.call_id.as_deref(),
            local_only: result.call.provider().is_none(),
            name: &result.name,
            content: &result.content,
            outcome: meta.outcome,
            diagnostic: meta.diagnostic.as_deref(),
            detail: meta.detail.as_ref(),
            skill,
        });
    }
    anyhow::ensure!(skills.next().is_none(), "unmatched skill application");
    Ok(entries)
}

fn check(
    name: &ToolName,
    content: &[ToolResultContent],
    outcome: ToolCallOutcome,
    skill: bool,
) -> anyhow::Result<()> {
    anyhow::ensure!(!content.is_empty(), "empty tool result");
    anyhow::ensure!(
        !skill || (name.as_str() == zevria_foundation::SKILL_TOOL_NAME && outcome.is_success()),
        "unexpected skill application"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    id: String,
    call_id: Option<String>,
    #[serde(default)]
    local_only: bool,
    name: ToolName,
    content: Vec<ToolResultContent>,
    outcome: ToolCallOutcome,
    diagnostic: Option<String>,
    detail: Option<ToolResultDetail>,
    skill: Option<SkillApplication>,
}

pub(super) fn decode(entries: Vec<Entry>) -> anyhow::Result<TranscriptItem> {
    anyhow::ensure!(!entries.is_empty(), "empty tool result batch");
    let mut seen = std::collections::HashSet::new();
    let mut metadata = Vec::with_capacity(entries.len());
    let mut blocks = Vec::with_capacity(entries.len());
    let mut skill_applications = Vec::new();
    for Entry {
        id,
        call_id,
        local_only,
        name,
        content,
        outcome,
        diagnostic,
        detail,
        skill,
    } in entries
    {
        anyhow::ensure!(
            !id.is_empty() && seen.insert(id.clone()),
            "missing or duplicate tool result id"
        );
        let call = if local_only {
            CallId::Local(id.parse()?)
        } else {
            CallId::from_wire(&id)
        };
        anyhow::ensure!(
            call.wire() == id
                && call_id
                    .as_deref()
                    .is_none_or(|v| Some(v) == call.provider().map(|p| p.as_str())),
            "mismatched provider call ID"
        );
        check(&name, &content, outcome, skill.is_some())?;
        if let Some(application) = skill {
            skill_applications.push(SkillToolApplication {
                call_id: id.clone(),
                application,
            });
        }
        metadata.push(ToolResultMetadata {
            id,
            call_id,
            tool_name: name.to_string(),
            outcome,
            diagnostic,
            detail,
        });
        blocks.push(UserContent::ToolResult(ToolResult::for_outcome(
            call, name, content, outcome,
        )));
    }
    Ok(TranscriptItem::ToolResults {
        message: Message::User { content: blocks },
        metadata,
        skill_applications,
    })
}
