//! Memory-only, pane-local follow-ups. Items acquire engine identity only when
//! admitted through the ordinary presentation APIs.
use crate::composer::ComposerDraft;

pub(crate) use zevria_presentation::queue::QueueView;
pub(super) use zevria_presentation::queue::{MAX_QUEUED_FOLLOW_UPS, QueuePause, QueuedWork};

pub(super) type QueuedFollowUp = zevria_presentation::queue::QueuedFollowUp<ComposerDraft>;
pub(super) type FollowUpQueue = zevria_presentation::queue::FollowUpQueue<ComposerDraft>;
