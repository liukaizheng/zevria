//! State owned by one interactive desktop session, whether visible or parked.

use super::{PendingSideChatDraft, Phase, SavedComposerDraft};
use crate::session::{DraftContent, RecalledOrigin, WorkspaceModel};
use gpui_kit::Task;
use std::{collections::HashSet, path::PathBuf};
use zevria_content::PromptImage;
use zevria_foundation::{SessionMode, SideChatId};
use zevria_host::RunningSession;
use zevria_presentation::{
    blocks::{PresentationBlockKind, PresentationRole},
    conversation::HistoryEntry,
    draft::DraftSlot,
    edit::EditState,
    queue::FollowUpQueue,
};
use zevria_session_api::{ControlCommand, SessionCommand, SideChatCommand};
use zevria_workflow::PlanWorkflowState;

#[derive(Debug)]
pub struct QueuedComposerDraft {
    pub draft: DraftContent,
    pub orchestrate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotId(pub(crate) u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionAttention {
    #[default]
    None,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionActivityBadge {
    Starting,
    Stopping,
    Failed,
    NeedsInput,
    Running,
    PlanReady,
    Completed,
    Idle,
}

#[derive(PartialEq, Eq)]
pub(super) struct SidebarFingerprint {
    phase: std::mem::Discriminant<Phase>,
    title: String,
    workspace: PathBuf,
    badge: SessionActivityBadge,
    attention: SessionAttention,
    has_active_work: bool,
    root_actively_working: bool,
    mode: SessionMode,
    queue_len: usize,
    queue_paused: bool,
    side_queue_len: usize,
    side_queue_paused: bool,
}

pub struct SessionSlot {
    pub id: SlotId,
    pub workspace: PathBuf,
    pub phase: Phase,
    pub model: WorkspaceModel,
    pub draft: String,
    pub draft_images: Vec<PromptImage>,
    pub file_selections: zevria_foundation::FileSelections,
    pub edit: EditState<SavedComposerDraft>,
    pub(super) recalled_origin: Option<RecalledOrigin>,
    pub orchestrate: bool,
    pub cancelling: bool,
    pub(super) draft_generation: u64,
    /// Attachment requests survive typing, but never cross draft replacements.
    pub(super) draft_epoch: u64,
    pub(crate) rejected_edit_generation: u64,
    pub(super) pending_side_chat_draft: Option<PendingSideChatDraft>,
    pub(super) pending_side_creates: HashSet<String>,
    pub(super) pending_empty_side_create: Option<String>,
    pub(super) discard_empty_side_creates: HashSet<String>,
    pub draft_slot: DraftSlot<DraftContent>,
    pub queue: FollowUpQueue<QueuedComposerDraft>,
    pub(super) pending_queued_dispatch: bool,
    pub(super) running: Option<RunningSession>,
    pub(super) command: Option<tokio::sync::mpsc::UnboundedSender<SessionCommand>>,
    pub(super) pump: Option<Task<()>>,
    pub(super) startup: Option<Task<()>>,
    pub(super) startup_handle: Option<tokio::task::JoinHandle<()>>,
    /// Only while Phase::Starting. Once live, the shared session owns the turn.
    pub(super) starts_with_work: bool,
    pub(super) handoff_source: Option<SlotId>,
    /// Keep a linked target provisional until its runtime is installed.
    pub(super) linked_startup_source: Option<SlotId>,
    pub(super) looking_up_latest: bool,
    pub(super) resume_target: Option<PathBuf>,
    pub(super) initial_title: Option<String>,
    pub attention: SessionAttention,
}

impl SessionSlot {
    pub(super) fn new(id: SlotId, workspace: PathBuf) -> Self {
        Self {
            id,
            workspace,
            phase: Phase::Starting,
            model: WorkspaceModel::default(),
            draft: String::new(),
            draft_images: Vec::new(),
            file_selections: Default::default(),
            edit: EditState::default(),
            recalled_origin: None,
            orchestrate: false,
            cancelling: false,
            draft_generation: 0,
            draft_epoch: 0,
            rejected_edit_generation: 0,
            pending_side_chat_draft: None,
            pending_side_creates: HashSet::new(),
            pending_empty_side_create: None,
            discard_empty_side_creates: HashSet::new(),
            draft_slot: DraftSlot::default(),
            queue: FollowUpQueue::default(),
            pending_queued_dispatch: false,
            running: None,
            command: None,
            pump: None,
            startup: None,
            startup_handle: None,
            starts_with_work: false,
            handoff_source: None,
            linked_startup_source: None,
            looking_up_latest: false,
            resume_target: None,
            initial_title: None,
            attention: SessionAttention::None,
        }
    }

    pub fn has_active_work(&self) -> bool {
        match self.phase {
            Phase::Starting => self.starts_with_work,
            Phase::Live => {
                self.model.root.is_busy()
                    || self.draft_slot.has_pending()
                    || self.edit.is_awaiting_acceptance()
                    || self.queue.is_running_nonempty()
                    || self.side_chat_running()
                    || self.pending_side_chat_draft.is_some()
                    || !self.pending_side_creates.is_empty()
                    || self.has_running_jobs()
                    || self.model.controls.question.is_some()
            }
            Phase::Idle | Phase::Stopping | Phase::Failed(_) => false,
        }
    }

    pub fn has_queued_messages(&self) -> bool {
        self.phase == Phase::Live
            && (!self.queue.is_empty()
                || self
                    .model
                    .side_chats
                    .iter()
                    .any(|pane| !pane.queue.is_empty()))
    }

    pub fn is_queue_mode(&self) -> bool {
        self.phase == Phase::Live
            && self.model.controls.selected_child.is_none()
            && !self.edit.is_active()
            && self.model.controls.question.is_none()
            && !self.model.controls.models.is_open()
            && self.model.root.workflow.dialog().is_none()
            && !matches!(
                self.model.root.workflow.snapshot(),
                PlanWorkflowState::Ready { .. }
            )
            && (self.model.root.session.has_turn_work()
                || self.model.root.session.has_deferred_model_picker()
                || self.queue.is_running_nonempty())
    }

    pub fn queue_admits_dispatch(&self) -> bool {
        self.phase == Phase::Live
            && !self.model.root.is_busy()
            && !matches!(
                self.model.root.workflow.snapshot(),
                PlanWorkflowState::Ready { .. }
            )
            && self.model.root.workflow.dialog().is_none()
            && self.model.controls.question.is_none()
            && self.model.controls.models.is_settled()
            && self.edit.is_none()
            && !self.draft_slot.has_pending()
    }

    pub fn can_send_queued_now(&self) -> bool {
        self.model.controls.selected_child.is_none()
            && !self.queue.is_empty()
            && self.queue_admits_dispatch()
    }

    pub fn can_edit_queued(&self) -> bool {
        self.phase == Phase::Live
            && self.model.controls.selected_child.is_none()
            && !self.queue.is_empty()
            && self.edit.is_none()
            && self.draft_is_empty()
            && self.model.controls.question.is_none()
            && !self.model.controls.models.is_open()
            && self.model.root.workflow.dialog().is_none()
    }

    pub(super) fn should_retain_in_background(&self) -> bool {
        self.has_active_work()
            || self.has_queued_messages()
            || self.attention != SessionAttention::None
    }

    pub fn title(&self) -> String {
        self.model
            .root
            .conversation
            .history()
            .iter()
            .find_map(|entry| {
                let HistoryEntry::Conversation(entry) = entry else {
                    return None;
                };
                entry.blocks.iter().find_map(|block| match &block.kind {
                    PresentationBlockKind::Text { text, .. }
                        if block.role == Some(PresentationRole::User) =>
                    {
                        text.lines()
                            .map(str::trim)
                            .find(|line| !line.is_empty())
                            .map(str::to_owned)
                    }
                    _ => None,
                })
            })
            .or_else(|| self.initial_title.clone())
            .unwrap_or_else(|| "New session".into())
    }

    pub fn badge(&self) -> SessionActivityBadge {
        use SessionActivityBadge::*;
        match self.phase {
            Phase::Starting => Starting,
            Phase::Stopping => Stopping,
            Phase::Failed(_) => Failed,
            _ if self.model.root.session.persistence_error().is_some() => Failed,
            _ if self.awaiting_user_question() => NeedsInput,
            _ if self.has_active_work() => Running,
            _ if self.attention == SessionAttention::Failed => Failed,
            _ if self.attention != SessionAttention::None
                && self.model.root.workflow.dialog().is_some() =>
            {
                PlanReady
            }
            _ if self.attention == SessionAttention::Completed => Completed,
            _ => Idle,
        }
    }

    pub(super) fn sidebar_fingerprint(&self) -> SidebarFingerprint {
        SidebarFingerprint {
            phase: std::mem::discriminant(&self.phase),
            title: self.title(),
            workspace: self.workspace.clone(),
            badge: self.badge(),
            attention: self.attention,
            has_active_work: self.has_active_work(),
            root_actively_working: self.root_actively_working(),
            mode: self.model.root.next_mode(),
            queue_len: self.queue.len(),
            queue_paused: self.queue.is_paused(),
            side_queue_len: self.model.side_chats.iter().map(|p| p.queue.len()).sum(),
            side_queue_paused: self.model.side_chats.iter().any(|p| p.queue.is_paused()),
        }
    }

    pub(crate) fn awaiting_user_question(&self) -> bool {
        !self.cancelling
            && self
                .model
                .controls
                .question
                .as_ref()
                .is_some_and(|question| !question.pending)
    }

    /// Turn work, excluding local management and unanswered questions.
    pub(crate) fn root_actively_working(&self) -> bool {
        self.phase == Phase::Live
            && self.model.root.session.has_turn_work()
            && !self.awaiting_user_question()
    }

    pub(super) fn has_running_jobs(&self) -> bool {
        self.phase == Phase::Live && self.model.root.jobs_inspector().has_running_runtime_jobs()
    }

    pub(super) fn side_chat_running(&self) -> bool {
        self.model
            .side_chats
            .iter()
            .any(|pane| pane.is_running() || pane.queue.is_running_nonempty())
    }

    pub(crate) fn clock_required(&self) -> bool {
        self.phase == Phase::Live
            && (self.root_actively_working()
                || self.side_chat_running()
                || self.model.root.jobs_inspector().is_open()
                || self.has_running_jobs())
    }

    pub(super) fn settle_for_shutdown(&mut self) {
        // Drop the sole event receiver first, unblocking bounded lifecycle sends.
        self.pump.take();
        self.command.take();
        self.pending_side_chat_draft = None;
        self.pending_side_creates.clear();
        self.pending_empty_side_create = None;
        self.discard_empty_side_creates.clear();
        self.queue.clear();
        self.pending_queued_dispatch = false;
        for pane in &mut self.model.side_chats {
            pane.queue.clear();
            pane.draft_slot.accept();
            pane.cancelling = false;
        }
        // Intentional shutdown must not recover the submitted draft.
        self.draft_slot.accept();
        if self.model.root.pending_prompt().is_some() || self.edit.is_awaiting_acceptance() {
            let reduction = self.model.disconnected();
            self.apply_reduction(reduction);
        }
        self.model.controls.models.reset();
        self.model.root.session.finish_model_management();
    }

    /// An attached pump handles disconnect after consuming any buffered acceptance.
    /// A detached sender (used by fixtures) must instead report failure to its caller.
    pub(super) fn send_command(&self, command: SessionCommand) -> bool {
        self.phase == Phase::Live
            && (self
                .command
                .as_ref()
                .is_some_and(|sender| sender.send(command).is_ok())
                || self.pump.is_some())
    }

    pub(super) fn flush_job_commands(&mut self) {
        while let Some(command) = self.model.root.jobs_inspector_mut().commands.pop_front() {
            if !self.send_command(command) {
                break;
            }
        }
    }

    pub(super) fn flush_mcp_commands(&mut self) {
        while let Some(command) = self.model.controls.mcp.commands.pop_front() {
            if !self.send_command(command) {
                break;
            }
        }
    }

    pub(super) fn flush_skill_commands(&mut self) {
        while let Some(command) = self.model.controls.skills.commands.pop_front() {
            if !self.send_command(command) {
                break;
            }
        }
    }

    pub(super) fn flush_model_commands(&mut self) -> bool {
        while let Some(command) = self.model.controls.models.commands.pop_front() {
            if !self.send_command(command) {
                return false;
            }
        }
        true
    }

    pub(super) fn send_side_chat_discard(&self, id: SideChatId) {
        self.send_command(SessionCommand::Control(ControlCommand::SideChat(
            SideChatCommand::Discard { id },
        )));
    }

    pub(super) fn flush_side_chat_discards(&mut self) {
        while let Some(id) = self.model.controls.discarded_side_chats.pop_front() {
            self.send_side_chat_discard(id);
        }
    }

    pub(super) fn cancel_pending_empty_side_create(&mut self) {
        if let Some(request_id) = self.pending_empty_side_create.take() {
            self.discard_empty_side_creates.insert(request_id);
        }
    }

    pub(super) fn close_side_chat_panel(&mut self) {
        self.cancel_pending_empty_side_create();
        self.model.close_side_chat();
        self.flush_side_chat_discards();
    }

    pub(super) fn draft_content(&self) -> DraftContent {
        DraftContent {
            text: self.draft.clone(),
            images: self.draft_images.clone(),
            file_selections: self.file_selections.clone(),
        }
    }

    pub(super) fn draft_is_empty(&self) -> bool {
        self.draft.is_empty() && self.draft_images.is_empty() && self.file_selections.is_empty()
    }

    pub(super) fn replace_draft(&mut self, draft: DraftContent) {
        self.draft = draft.text;
        self.draft_images = draft.images;
        self.file_selections = draft.file_selections;
        self.draft_generation += 1;
        self.draft_epoch += 1;
    }

    pub(super) fn clear_draft(&mut self) {
        self.replace_draft(DraftContent::default());
    }
}
