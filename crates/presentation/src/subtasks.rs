//! One lifecycle projection for root launch rows and inspect-only child panes.
use crate::conversation::ConversationState;
use crate::workspace::RestoredChild;
use zevria_foundation::{
    SubtaskId, SubtaskKind, SubtaskLaunchMetadata, SubtaskStatus, ToolResultMetadata,
};
use zevria_session_api::{SessionEvent, SubtaskEvent, TurnEvent};
use zevria_transcript::TranscriptItem;

/// A child stream can precede both its launch descriptor and its first status.
/// Keep that live placeholder active until replay or its parent turn ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtaskState {
    pub id: SubtaskId,
    pub title: String,
    pub kind: SubtaskKind,
    pub workspace: Option<String>,
    pub status: Option<SubtaskStatus>,
    pub historical: bool,
}

pub(crate) fn merge_status(previous: Option<SubtaskStatus>, next: SubtaskStatus) -> SubtaskStatus {
    match previous {
        Some(status) if status.is_terminal() || next == SubtaskStatus::Starting => status,
        _ => next,
    }
}

impl SubtaskState {
    pub fn placeholder(id: &SubtaskId) -> Self {
        Self {
            id: id.clone(),
            title: id.to_string(),
            kind: SubtaskKind::Explore,
            workspace: None,
            status: None,
            historical: false,
        }
    }

    fn identify(&mut self, title: &str, kind: SubtaskKind, workspace: Option<&str>) {
        title.clone_into(&mut self.title);
        self.kind = kind;
        self.workspace = workspace.map(str::to_owned);
    }

    fn merge_launch(&mut self, launch: &SubtaskLaunchMetadata, status: Option<SubtaskStatus>) {
        self.identify(&launch.title, launch.kind, launch.workspace.as_deref());
        if let Some(status) = status {
            self.observe(status);
        }
    }

    fn observe(&mut self, next: SubtaskStatus) -> SubtaskStatus {
        let status = merge_status(self.status, next);
        self.status = Some(status);
        status
    }
}

pub(crate) fn launches(
    metadata: &[ToolResultMetadata],
) -> impl Iterator<Item = (&SubtaskLaunchMetadata, SubtaskStatus)> {
    metadata
        .iter()
        .flat_map(ToolResultMetadata::subtasks)
        .filter_map(|entry| Some((entry.launch.as_ref()?, entry.status)))
}

/// Keep only the launch snapshots, in transcript order, before the root consumes
/// its history. Rejected batch slots have no child identity.
pub fn restored_launches(items: &[TranscriptItem]) -> Vec<(SubtaskLaunchMetadata, SubtaskStatus)> {
    items
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::ToolResults(results) => Some(results),
            _ => None,
        })
        .flat_map(|results| results.metadata())
        .flat_map(|metadata| launches(std::slice::from_ref(metadata)))
        .map(|(launch, status)| (launch.clone(), status))
        .collect()
}

/// Frontends own the actual child session and any view derived from its state.
pub trait SubtaskPane {
    fn state_mut(&mut self) -> &mut SubtaskState;
    fn refresh(&mut self);
    fn restore_history(&mut self, items: Vec<TranscriptItem>);
    fn interrupt(&mut self);
}

pub trait SubtaskWorkspace {
    type Pane: SubtaskPane;

    fn child_mut(&mut self, id: &SubtaskId) -> &mut Self::Pane;
    fn subtask_parts(&mut self) -> (&mut ConversationState, &mut [Self::Pane]);

    /// Normalize live announcements before the same event reaches the root.
    /// The returned flag lets an open switcher refresh once per batch.
    fn project_subtasks(&mut self, event: &mut SessionEvent) -> bool {
        match event {
            SessionEvent::Subtask(SubtaskEvent::Launched { descriptor, .. }) => {
                let pane = self.child_mut(&descriptor.id);
                let state = pane.state_mut();
                state.identify(
                    &descriptor.title,
                    descriptor.kind,
                    descriptor.workspace.as_deref(),
                );
                descriptor.status = state.observe(descriptor.status);
                pane.refresh();
            }
            SessionEvent::Subtask(SubtaskEvent::Status { id, status, .. }) => {
                let pane = self.child_mut(id);
                *status = pane.state_mut().observe(*status);
                pane.refresh();
            }
            SessionEvent::Turn(TurnEvent::ToolResults { metadata, .. }) => {
                let mut changed = false;
                for (launch, status) in launches(metadata) {
                    let pane = self.child_mut(&launch.id);
                    pane.state_mut().merge_launch(launch, Some(status));
                    pane.refresh();
                    changed = true;
                }
                return changed;
            }
            _ => return false,
        }
        true
    }

    fn restore_subtasks(
        &mut self,
        launches: Vec<(SubtaskLaunchMetadata, SubtaskStatus)>,
        children: impl IntoIterator<Item = RestoredChild>,
    ) {
        for (launch, status) in launches {
            let pane = self.child_mut(&launch.id);
            let state = pane.state_mut();
            state.historical = true;
            state.merge_launch(&launch, Some(status));
            pane.refresh();
        }
        for child in children {
            let pane = self.child_mut(&child.id);
            let state = pane.state_mut();
            state.historical = true;
            if let Some(launch) = child.launch.filter(|launch| launch.id == child.id) {
                state.merge_launch(&launch, None);
            }
            // Set the inspect role before replaying role-specific usage.
            pane.refresh();
            pane.restore_history(child.items);
        }
        // A later result can complete an earlier in-flight snapshot. Never
        // synthesize cancellation while the root and child files are merging.
        self.settle_subtasks();
    }

    fn settle_subtasks(&mut self) {
        let (root, panes) = self.subtask_parts();
        for pane in panes {
            // A child session may still be busy even after a terminal report.
            pane.interrupt();
            let state = pane.state_mut();
            if state.status.is_none_or(|status| !status.is_terminal()) {
                let status = state.observe(SubtaskStatus::Cancelled);
                // Includes finished calls no longer in the executing-tool index.
                root.update_subtask_status(&state.id, status);
                pane.refresh();
            }
        }
    }
}

pub fn active_count(statuses: impl IntoIterator<Item = Option<SubtaskStatus>>) -> usize {
    statuses
        .into_iter()
        .filter(|status| status.is_none_or(|status| !status.is_terminal()))
        .count()
}

pub fn summary_title(statuses: impl IntoIterator<Item = Option<SubtaskStatus>>) -> String {
    let mut total = 0;
    let running = active_count(statuses.into_iter().inspect(|_| total += 1));
    format!("Subtasks · {running} running · {total} total")
}

pub fn chip_label(active: usize) -> String {
    match active {
        0 => "Subtasks".into(),
        1 => "1 subtask".into(),
        n => format!("{n} subtasks"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SubtaskStatus::*;

    #[test]
    fn missing_and_nonterminal_statuses_count_as_active() {
        let statuses = [
            None,
            Some(Starting),
            Some(Running),
            Some(Completed),
            Some(Failed),
            Some(Cancelled),
        ];
        assert_eq!(active_count(statuses), 3);
        assert_eq!(summary_title(statuses), "Subtasks · 3 running · 6 total");
        assert_eq!(summary_title([]), "Subtasks · 0 running · 0 total");
    }

    #[test]
    fn chip_uses_the_active_count() {
        assert_eq!(chip_label(0), "Subtasks");
        assert_eq!(chip_label(1), "1 subtask");
        assert_eq!(chip_label(2), "2 subtasks");
    }
}
