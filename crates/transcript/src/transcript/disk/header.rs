use super::super::{UnsupportedHistory, sessions::read_record_line};
use crate::SideChatFork;
use anyhow::Context;
use serde::{Deserialize, Deserializer, Serialize};
use std::{io::BufReader, path::Path};
use uuid::Uuid;
use zevria_foundation::{
    ModelProfileRef, ModelRole, ReasoningLevel, ServiceTier, SessionMode, SideChatOrigin,
};
use zevria_model::{ToolDeclarations, models::SessionModels};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::transcript) enum Scope {
    Root,
    Child,
    Worker,
    SideChat,
    Snapshot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::transcript) enum Base {
    Empty {
        parent_session_id: String,
        models: Box<SessionModels>,
    },
    ParentPrefix {
        parent_session_id: String,
        generation: Uuid,
        prefix_len: usize,
    },
}
impl Base {
    pub fn parent(&self) -> &str {
        match self {
            Self::Empty {
                parent_session_id, ..
            }
            | Self::ParentPrefix {
                parent_session_id, ..
            } => parent_session_id,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frozen {
    title: String,
    forked_mode: SessionMode,
    forked_model_role: ModelRole,
    forked_profile: ModelProfileRef,
    forked_reasoning: ReasoningLevel,
    #[serde(skip_serializing_if = "Option::is_none")]
    forked_service_tier: Option<ServiceTier>,
    inherited_turn_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    quoted_excerpt: Option<String>,
    instructions: String,
    initial_tools: ToolDeclarations,
    skills_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::transcript) struct Header {
    #[serde(rename = "type")]
    tag: String,
    format: u32,
    pub sid: String,
    pub scope: Scope,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub generation: Option<Uuid>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub prefix_len: Option<usize>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub base: Option<Base>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    frozen: Option<Box<Frozen>>,
}
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

pub(in crate::transcript) fn check_id(id: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            && !id.ends_with('.'),
        "invalid transcript identity"
    );
    Ok(())
}
fn directory_scope(dir: &Path) -> Scope {
    let name = dir.file_name().and_then(|v| v.to_str());
    let parent = dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|v| v.to_str());
    match (name, parent) {
        (Some("ensemble-sessions"), _) => Scope::Worker,
        (_, Some("subsessions")) => Scope::Child,
        (_, Some("side-chats")) => Scope::SideChat,
        (Some("snapshots"), _)
            if dir
                .ancestors()
                .nth(2)
                .and_then(Path::file_name)
                .is_some_and(|n| n == "side-chats") =>
        {
            Scope::Snapshot
        }
        _ => Scope::Root,
    }
}
impl Header {
    pub fn new(dir: &Path, sid: &str) -> Self {
        let scope = directory_scope(dir);
        Self {
            tag: "session".into(),
            format: 3,
            sid: sid.into(),
            scope,
            generation: (scope == Scope::Root).then(Uuid::new_v4),
            prefix_len: None,
            base: None,
            frozen: None,
        }
    }
    pub fn snapshot(sid: &str, generation: Uuid, len: usize) -> Self {
        Self {
            scope: Scope::Snapshot,
            generation: Some(generation),
            prefix_len: Some(len),
            ..Self::new(Path::new(""), sid)
        }
    }
    pub fn side(fork: &SideChatFork, base: Base) -> Self {
        let o = &fork.origin;
        let frozen = Frozen {
            title: o.title.clone(),
            forked_mode: o.forked_mode,
            forked_model_role: o.forked_model_role,
            forked_profile: o.forked_profile.clone(),
            forked_reasoning: o.forked_reasoning,
            forked_service_tier: o.forked_service_tier,
            inherited_turn_count: o.inherited_turn_count,
            quoted_excerpt: o.quoted_excerpt.clone(),
            instructions: fork.instructions.clone(),
            initial_tools: fork.initial_tools.clone(),
            skills_enabled: fork.skills_enabled,
        };
        Self {
            scope: Scope::SideChat,
            generation: None,
            base: Some(base),
            frozen: Some(Box::new(frozen)),
            ..Self::new(Path::new(""), &o.id.to_string())
        }
    }
    pub fn fork(&self) -> anyhow::Result<SideChatFork> {
        let f = self.frozen.as_ref().context("missing Side Chat settings")?;
        let fork = SideChatFork {
            origin: SideChatOrigin {
                version: 1,
                id: Uuid::parse_str(&self.sid)?
                    .try_into()
                    .map_err(anyhow::Error::msg)?,
                parent_session_id: self
                    .base
                    .as_ref()
                    .context("missing Side Chat base")?
                    .parent()
                    .to_owned(),
                title: f.title.clone(),
                forked_mode: f.forked_mode,
                forked_model_role: f.forked_model_role,
                forked_profile: f.forked_profile.clone(),
                forked_reasoning: f.forked_reasoning,
                forked_service_tier: f.forked_service_tier,
                inherited_turn_count: f.inherited_turn_count,
                quoted_excerpt: f.quoted_excerpt.clone(),
            },
            instructions: f.instructions.clone(),
            initial_tools: f.initial_tools.clone(),
            skills_enabled: f.skills_enabled,
        };
        fork.validate()?;
        Ok(fork)
    }
    pub fn local_start(&self) -> usize {
        match &self.base {
            None => 0,
            Some(Base::Empty { .. }) => 4,
            Some(Base::ParentPrefix { prefix_len, .. }) => 2 + prefix_len,
        }
    }
    pub fn check(&self, path: &Path) -> anyhow::Result<()> {
        check_id(&self.sid)?;
        let dir = path.parent().context("missing transcript directory")?;
        let stem = path
            .file_stem()
            .and_then(|v| v.to_str())
            .context("missing transcript filename")?;
        let parent = dir.file_name().and_then(|v| v.to_str());
        anyhow::ensure!(
            self.format == 3 && self.tag == "session" && directory_scope(dir) == self.scope,
            "expected ZT3 session and matching scope"
        );
        anyhow::ensure!(
            self.scope == Scope::Snapshot || stem == self.sid,
            "wrong session identity"
        );
        let v4 = |g: Uuid| g.get_version() == Some(uuid::Version::Random);
        anyhow::ensure!(
            match (
                &self.scope,
                self.generation,
                self.prefix_len,
                &self.base,
                &self.frozen
            ) {
                (Scope::Root, Some(g), None, None, None) => v4(g),
                (Scope::Child | Scope::Worker, None, None, None, None) => true,
                (Scope::Snapshot, Some(g), Some(n), None, None) =>
                    n > 0
                        && v4(g)
                        && stem == g.to_string()
                        && dir
                            .parent()
                            .and_then(Path::file_name)
                            .is_some_and(|name| name == self.sid.as_str()),
                (Scope::SideChat, None, None, Some(base), Some(_)) => {
                    check_id(base.parent())?;
                    let fork = self.fork()?;
                    parent == Some(base.parent())
                        && fork.origin.id.to_string() == self.sid
                        && match base {
                            Base::Empty { .. } => fork.origin.inherited_turn_count == 0,
                            Base::ParentPrefix {
                                generation,
                                prefix_len,
                                ..
                            } => {
                                v4(*generation) && *prefix_len > 0 && *prefix_len <= usize::MAX - 2
                            }
                        }
                }
                _ => false,
            },
            "invalid ZT3 header shape or identity"
        );
        Ok(())
    }
}

pub(in crate::transcript) fn regular(path: &Path) -> anyhow::Result<std::fs::File> {
    anyhow::ensure!(
        std::fs::symlink_metadata(path)?.is_file(),
        "not a regular transcript file: {}",
        path.display()
    );
    Ok(std::fs::File::open(path)?)
}
pub(in crate::transcript) fn parse(path: &Path, line: &[u8]) -> anyhow::Result<Header> {
    let invalid = || {
        UnsupportedHistory::new(
            path,
            Some(1),
            "a ZT3 session header with matching identity and scope; legacy transcripts are unsupported",
        )
    };
    // Check the first field without buffering the remaining object in a Value.
    let mut bytes = line.iter().copied().filter(|c| !c.is_ascii_whitespace());
    if !bytes.by_ref().take(7).eq(b"{\"type\"".iter().copied()) {
        return Err(invalid().into());
    }
    let header: Header = serde_json::from_slice(line).map_err(|_| invalid())?;
    header.check(path).map_err(|_| invalid())?;
    Ok(header)
}
pub(in crate::transcript) fn read(path: &Path) -> anyhow::Result<Header> {
    let mut line = Vec::new();
    read_record_line(&mut BufReader::new(regular(path)?), &mut line)?;
    parse(path, &line)
}
