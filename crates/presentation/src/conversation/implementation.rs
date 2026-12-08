//! Shared timeline projection for implementation review and fix prompts.
use super::{ConversationState, HistoryEntry, NativeHeader};
use zevria_workflow::{PlanFixId, PlanReviewId};

#[derive(Debug)]
pub struct ImplementationReviewStart {
    pub review_id: PlanReviewId,
    pub build_session_id: String,
    pub prompt: String,
    pub status: ImplementationActivity,
    pub header: NativeHeader,
}

#[derive(Debug)]
pub struct ImplementationFixHistory {
    pub fix_id: PlanFixId,
    pub review_id: PlanReviewId,
    pub build_session_id: String,
    pub prompt: String,
    pub status: ImplementationActivity,
    pub header: NativeHeader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplementationActivity {
    Running,
    Completed,
    Interrupted,
}

impl HistoryEntry {
    pub fn is_implementation_prompt(&self) -> bool {
        matches!(
            self,
            Self::ImplementationReviewStart(_) | Self::ImplementationFix(_)
        )
    }

    /// The label is display-only; the body is exactly the engine-saved user message.
    pub fn implementation_prompt(&self) -> Option<(&'static str, &str)> {
        Some(match self {
            Self::ImplementationReviewStart(entry) => (
                match entry.status {
                    ImplementationActivity::Running => "Reviewing implementation",
                    ImplementationActivity::Completed => "Implementation review",
                    ImplementationActivity::Interrupted => "Implementation review interrupted",
                },
                &entry.prompt,
            ),
            Self::ImplementationFix(entry) => (
                match entry.status {
                    ImplementationActivity::Running => "Fixing implementation",
                    ImplementationActivity::Completed => "Implementation fix",
                    ImplementationActivity::Interrupted => "Implementation fix interrupted",
                },
                &entry.prompt,
            ),
            _ => return None,
        })
    }
}

impl ConversationState {
    pub(crate) fn finish_implementation_review(&mut self, review_id: PlanReviewId) {
        for (index, entry) in self.history.iter_mut().enumerate().rev() {
            if let HistoryEntry::ImplementationReviewStart(start) = entry
                && start.review_id == review_id
            {
                start.status = ImplementationActivity::Completed;
                self.touch_entry(index);
                break;
            }
        }
    }

    pub(crate) fn finish_implementation_fix(&mut self, fix_id: PlanFixId) {
        for (index, entry) in self.history.iter_mut().enumerate().rev() {
            if let HistoryEntry::ImplementationFix(fix) = entry
                && fix.fix_id == fix_id
            {
                fix.status = ImplementationActivity::Completed;
                self.touch_entry(index);
                break;
            }
        }
    }

    pub(crate) fn interrupt_implementation_work(&mut self) {
        let mut changed = Vec::new();
        for (index, entry) in self.history.iter_mut().enumerate().rev() {
            let status = match entry {
                HistoryEntry::ImplementationReviewStart(start) => &mut start.status,
                HistoryEntry::ImplementationFix(fix) => &mut fix.status,
                _ => continue,
            };
            if *status == ImplementationActivity::Running {
                *status = ImplementationActivity::Interrupted;
                changed.push(index);
            }
        }
        for index in changed {
            self.touch_entry(index);
        }
    }
}
