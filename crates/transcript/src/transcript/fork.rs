//! Only a validated root cut can supply inherited items. It cannot be paired
//! with replay from another cut, or be used to create a second-level fork.
use super::{
    TranscriptItem,
    disk::{Base, Header, Scope},
    history::History,
};
use crate::{SideChatFork, ValidatedSessionReplay, models::SessionModels};
use anyhow::Context;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug)]
pub struct ParentPrefix {
    pub(super) header: Arc<Header>,
    pub(super) durable_bytes: u64,
    pub(super) items: History,
    pub(super) replay: ValidatedSessionReplay,
    safe: Arc<OnceLock<bool>>,
}

impl ParentPrefix {
    pub(super) fn new(header: Arc<Header>, items: History, replay: ValidatedSessionReplay) -> Self {
        Self {
            header,
            items,
            replay,
            safe: Default::default(),
            durable_bytes: 0,
        }
    }
    pub(super) fn verify(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            matches!(self.header.scope, Scope::Root | Scope::Snapshot)
                && self.items.len() == self.replay.instructions.fork_cursor().0,
            "unsafe parent prefix"
        );
        anyhow::ensure!(
            *self.safe.get_or_init(|| {
                let input = super::model_input(&self.items);
                zevria_model::compaction::replay::replay_safe_prefixes(&input)
                    .is_ok_and(|cuts| cuts.last() == Some(&true))
            }),
            "the parent prefix has unpaired provider tool calls"
        );
        Ok(())
    }
    pub fn bind(
        &self,
        fork: &SideChatFork,
        models: Option<SessionModels>,
    ) -> anyhow::Result<ValidatedFork> {
        self.verify()?;
        let parent_session_id = self.header.sid.clone();
        anyhow::ensure!(
            fork.origin.parent_session_id == parent_session_id,
            "wrong parent session"
        );
        let base = if self.items.len() == 0 {
            Base::Empty {
                parent_session_id,
                models: Box::new(models.context("missing empty Side Chat models")?),
            }
        } else {
            Base::ParentPrefix {
                parent_session_id,
                generation: self.header.generation.context("missing root generation")?,
                prefix_len: self.items.len(),
            }
        };
        ValidatedFork::from_header(Arc::new(Header::side(fork, base)), Some(self))
    }
}

#[derive(Clone, Debug)]
pub struct ValidatedFork {
    pub(super) header: Arc<Header>,
    pub(super) durable_bytes: u64,
    pub(super) items: History,
    pub(super) replay: ValidatedSessionReplay,
}
impl ValidatedFork {
    pub(super) fn from_header(
        header: Arc<Header>,
        parent: Option<&ParentPrefix>,
    ) -> anyhow::Result<Self> {
        let fork = header.fork()?;
        let mode = fork.origin.forked_mode;
        let mut items = History::default();
        let mut replay = match header.base.as_ref().context("missing Side Chat base")? {
            Base::Empty { models, .. } => {
                let metadata = vec![
                    TranscriptItem::SessionModels(models.clone()),
                    TranscriptItem::SessionMode(mode),
                ];
                let replay = ValidatedSessionReplay::default().apply_suffix(&metadata)?;
                items.push(TranscriptItem::SideChatOrigin(Box::new(fork.clone())));
                items.commit(metadata);
                replay
            }
            Base::ParentPrefix {
                parent_session_id,
                generation,
                prefix_len,
            } => {
                let prefix = parent.context("missing parent prefix")?;
                anyhow::ensure!(
                    prefix.header.sid == *parent_session_id
                        && prefix.header.generation == Some(*generation)
                        && prefix.items.len() == *prefix_len,
                    "wrong parent prefix"
                );
                prefix.verify()?;
                items.push(TranscriptItem::SideChatOrigin(Box::new(fork.clone())));
                items.append_shared(&prefix.items);
                prefix.replay.clone()
            }
        };
        replay.instructions.enter_fork(&fork)?;
        items.push(TranscriptItem::SideChatForkBoundary);
        Ok(Self {
            durable_bytes: parent.map_or(0, |p| p.durable_bytes),
            header,
            items,
            replay,
        })
    }
}
