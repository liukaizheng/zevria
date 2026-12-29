//! Window-level session selection and active-session controls.
mod event_pump;
mod runtime_lifecycle;
mod slot;

pub use slot::{QueuedComposerDraft, SessionActivityBadge, SessionAttention, SessionSlot, SlotId};

use crate::{
    engine::{EngineRuntime, LOG_FILE, LogGuard},
    session::{DraftContent, InputRoute, WorkspaceModel},
};
use gpui_kit::{Context, Subscription, Task};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::watch, task::JoinHandle};
use zevria_content::{
    PromptImage,
    prompt::{MAX_PROMPT_IMAGE_BYTES, MAX_PROMPT_IMAGES},
};
use zevria_foundation::{CommandJobId, SideChatId, SubtaskId};
use zevria_host::{
    Config, SessionStart,
    sessions::{self, SessionSummary},
};
use zevria_presentation::{
    blocks::PresentationBlockId,
    command::{ClassifiedInput, SlashCommand},
    edit::RecallEdit,
    models::ModelPicker,
    queue::{MAX_QUEUED_FOLLOW_UPS, QueuePause, QueuedFollowUp, QueuedWork},
};
use zevria_session_api::{ControlCommand, SessionCommand, SideChatCommand};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Starting,
    Live,
    Stopping,
    Failed(String),
}
pub struct SessionRequest {
    pub workspace: PathBuf,
    pub start: SessionStart,
}
#[derive(Debug)]
pub struct SavedComposerDraft {
    draft: DraftContent,
    orchestrate: bool,
}

struct PendingSideChatDraft {
    request_id: String,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ImageAttachmentTarget {
    slot: SlotId,
    side: Option<SideChatId>,
    draft_epoch: u64,
}

// Check the incoming batch during decoding and the combined draft on delivery:
// its contents may have changed while the background worker was running.
pub(crate) fn check_image_count(count: usize) -> Result<(), String> {
    if count > MAX_PROMPT_IMAGES {
        return Err(format!(
            "Attach at most {MAX_PROMPT_IMAGES} images per message."
        ));
    }
    Ok(())
}

pub(crate) fn check_image_bytes(total: usize) -> Result<(), String> {
    if total > MAX_PROMPT_IMAGE_BYTES {
        return Err(format!(
            "Images exceed the {} MiB per-message limit.",
            MAX_PROMPT_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

/// Bound at the source, not inferred from whichever inspector is visible
/// when a click, load or selection command is delivered.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FileQuoteTarget {
    pub slot: SlotId,
    pub side: Option<SideChatId>,
    pub root: PathBuf,
    switch: u64,
    side_generation: u64,
}

impl FileQuoteTarget {
    pub fn current(&self, controller: &SessionController) -> bool {
        self.switch == controller.active_switch_generation
            && controller.active().is_some_and(|slot| {
                slot.id == self.slot
                    && slot.workspace == self.root
                    && slot.model.controls.selected_child.is_none()
                    && self.side.is_none_or(|id| {
                        slot.model.controls.side_chat_open
                            && slot.model.controls.side_chat_generation == self.side_generation
                            && slot.model.controls.selected_side_chat == Some(id)
                            && slot
                                .model
                                .side_chats
                                .iter()
                                .any(|pane| pane.descriptor.id == id)
                    })
            })
    }
}

pub struct ActiveWorkSummary {
    pub active_sessions: usize,
    pub side_chats_running: bool,
    pub background_jobs_running: bool,
    pub queued_sessions: usize,
}

struct RetiringSession {
    id: SlotId,
    workspace: PathBuf,
    transcript_path: Option<PathBuf>,
    looking_up_latest: bool,
    done: watch::Receiver<bool>,
    handle: JoinHandle<()>,
    _watcher: Task<()>,
}

// Use the same path spelling for discovery and host startup, including during
// the gap before a slot receives the host's resolved workspace.
fn catalog_workspace(workspace: &Path) -> PathBuf {
    #[cfg(windows)]
    let canonical = zevria_foundation::windows_io::checked_directory_path(workspace);
    #[cfg(not(windows))]
    let canonical = workspace.canonicalize();
    canonical.unwrap_or_else(|_| workspace.to_owned())
}

pub struct SessionController {
    pub config: Option<Arc<Config>>,
    pub config_error: Option<String>,
    slots: Vec<SessionSlot>,
    active_slot: Option<SlotId>,
    next_slot_id: u64,
    retiring: Vec<RetiringSession>,
    default_workspace: Option<PathBuf>,
    empty_model: WorkspaceModel,
    pub sessions: Vec<SessionSummary>,
    catalog: Option<Task<()>>,
    catalog_generation: u64,
    config_reload: Option<Task<()>>,
    pub show_sessions: bool,
    pub resume_reveal_generation: u64,
    pub(crate) shortcuts_reveal_generation: u64,
    pub(crate) active_switch_generation: u64,
    pub(crate) main_draft_focus_generation: u64,
    pub(crate) queue_edit_generation: u64,
    pub(crate) side_draft_focus_generation: u64,
    pub recall_generation: u64,
    capturing_dialog: bool,
    pending_quit: bool,
    quit_requested: bool,
    quit_done: Option<watch::Receiver<bool>>,
    quit_task: Option<Task<()>>,
    tick: Option<Task<()>>,
    _quit: Subscription,
}

impl SessionController {
    pub fn new(
        config: Result<Config, String>,
        workspace: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (config, config_error) = match config {
            Ok(config) => (Some(Arc::new(config)), None),
            Err(error) => (None, Some(error)),
        };
        let quit = cx.on_app_quit(|this, cx| {
            this.quit_requested = true;
            let jobs = this.drain_shutdown(cx);
            let quitting = this.quit_done.clone();
            async move {
                Self::await_shutdowns(jobs).await;
                if let Some(mut done) = quitting {
                    let _ = done.wait_for(|done| *done).await;
                }
            }
        });
        Self {
            config,
            config_error,
            slots: Vec::new(),
            active_slot: None,
            next_slot_id: 1,
            retiring: Vec::new(),
            default_workspace: workspace,
            empty_model: WorkspaceModel::default(),
            sessions: Vec::new(),
            catalog: None,
            catalog_generation: 0,
            config_reload: None,
            show_sessions: false,
            resume_reveal_generation: 0,
            shortcuts_reveal_generation: 0,
            active_switch_generation: 0,
            main_draft_focus_generation: 0,
            queue_edit_generation: 0,
            side_draft_focus_generation: 0,
            recall_generation: 0,
            capturing_dialog: false,
            pending_quit: false,
            quit_requested: false,
            quit_done: None,
            quit_task: None,
            tick: None,
            _quit: quit,
        }
    }

    pub fn active_slot_id(&self) -> Option<SlotId> {
        self.active_slot
    }
    pub fn active(&self) -> Option<&SessionSlot> {
        self.slot(self.active_slot?)
    }
    pub fn active_mut(&mut self) -> Option<&mut SessionSlot> {
        self.slot_mut(self.active_slot?)
    }
    pub fn slots(&self) -> &[SessionSlot] {
        &self.slots
    }
    pub fn slot(&self, id: SlotId) -> Option<&SessionSlot> {
        self.slots.iter().find(|slot| slot.id == id)
    }
    pub fn slot_mut(&mut self, id: SlotId) -> Option<&mut SessionSlot> {
        self.slots.iter_mut().find(|slot| slot.id == id)
    }

    pub fn phase(&self) -> &Phase {
        if self.is_quitting() {
            &Phase::Stopping
        } else {
            self.active().map_or(&Phase::Idle, |slot| &slot.phase)
        }
    }

    pub fn workspace(&self) -> Option<&Path> {
        self.active()
            .map(|slot| slot.workspace.as_path())
            .or(self.default_workspace.as_deref())
    }

    pub fn model(&self) -> &WorkspaceModel {
        self.active().map_or(&self.empty_model, |slot| &slot.model)
    }

    pub fn has_pane(&self, slot: SlotId, child: Option<&SubtaskId>) -> bool {
        self.slot(slot).is_some_and(|slot| {
            child.is_none_or(|id| {
                slot.model
                    .children
                    .iter()
                    .any(|child| &child.state.id == id)
            })
        })
    }

    pub fn has_side_chat(&self, slot: SlotId, id: SideChatId) -> bool {
        self.slot(slot).is_some_and(|slot| {
            slot.model
                .side_chats
                .iter()
                .any(|side| side.descriptor.id == id)
        })
    }

    pub fn pending_quit(&self) -> bool {
        self.pending_quit
    }
    pub fn is_quitting(&self) -> bool {
        self.quit_requested
    }
    #[cfg(test)]
    pub(crate) fn quit_settled(&self) -> bool {
        self.quit_requested && self.quit_done.as_ref().is_none_or(|done| *done.borrow())
    }
    pub fn has_any_active_work(&self) -> bool {
        self.slots.iter().any(SessionSlot::has_active_work)
    }
    pub fn has_any_queued_messages(&self) -> bool {
        self.slots.iter().any(SessionSlot::has_queued_messages)
    }
    pub fn active_work_summary(&self) -> ActiveWorkSummary {
        let mut summary = ActiveWorkSummary {
            active_sessions: 0,
            side_chats_running: false,
            background_jobs_running: false,
            queued_sessions: 0,
        };
        for slot in &self.slots {
            if slot.has_active_work() {
                summary.active_sessions += 1;
                summary.side_chats_running |= slot.side_chat_running();
                summary.background_jobs_running |= slot.has_running_jobs();
            }
            if slot.has_queued_messages() {
                summary.queued_sessions += 1;
            }
        }
        summary
    }

    pub fn background_activity_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| Some(slot.id) != self.active_slot && slot.should_retain_in_background())
            .count()
    }

    pub(crate) fn capturing_dialog(&self) -> bool {
        self.capturing_dialog || self.pending_quit
    }

    pub(crate) fn set_capturing_dialog(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.capturing_dialog != value {
            self.capturing_dialog = value;
            if !value {
                self.dispatch_active_queues_or_jobs(cx);
            }
            cx.notify();
        }
    }

    /// An actual editor change, including undo to identical text, retires the
    /// old submitted draft's replacement token. Programmatic sync emits no edit.
    pub fn edit_draft(&mut self, text: String, cx: &mut Context<Self>) {
        self.edit_composer_draft(text, cx);
        cx.notify();
    }

    // The native editor already owns its redraw. Only an admitted continuation
    // goes through `send`, which notifies session/transcript observers.
    pub fn edit_composer_draft(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(slot) = self
            .active_mut()
            .filter(|slot| !slot.edit.is_awaiting_acceptance())
        else {
            return;
        };
        if let Some(origin) = &mut slot.recalled_origin {
            origin.text_changed(&text);
        }
        slot.draft = text;
        slot.draft_generation += 1;
        self.dispatch_active_job_continuation(cx);
    }

    fn side_editor_available(&self, slot: SlotId, id: SideChatId) -> bool {
        self.active_slot == Some(slot)
            && !self.capturing_dialog()
            && self.active().is_some_and(|slot| {
                let controls = &slot.model.controls;
                slot.phase == Phase::Live
                    && controls.side_chat_open
                    && controls.selected_side_chat == Some(id)
                    && controls.selected_child.is_none()
                    && controls.question.is_none()
                    && !controls.models.is_open()
                    && slot.model.root.workflow.dialog().is_none()
            })
    }

    pub fn side_edit_state(&self, slot: SlotId, id: SideChatId) -> (bool, Option<usize>) {
        if !self.side_editor_available(slot, id) {
            return (false, None);
        }
        self.model()
            .side_chats
            .iter()
            .find(|pane| pane.descriptor.id == id)
            .map(|pane| (pane.can_begin_edit(), pane.edit.active_target_index()))
            .unwrap_or_default()
    }

    fn side_editor_mut(
        &mut self,
        slot: SlotId,
        id: SideChatId,
    ) -> Option<&mut zevria_presentation::side_chats::SideChatPane> {
        if !self.side_editor_available(slot, id) {
            return None;
        }
        self.active_mut()?
            .model
            .side_chats
            .iter_mut()
            .find(|pane| pane.descriptor.id == id)
    }

    pub fn recall_side_prompt(
        &mut self,
        slot: SlotId,
        id: SideChatId,
        (index, block): (usize, PresentationBlockId),
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pane) = self.side_editor_mut(slot, id) else {
            return false;
        };
        if !pane.recall(index, block) {
            return false;
        }
        self.side_draft_focus_generation = self.side_draft_focus_generation.wrapping_add(1);
        cx.notify();
        true
    }

    pub fn cancel_side_recall(
        &mut self,
        slot: SlotId,
        id: SideChatId,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pane) = self.side_editor_mut(slot, id) else {
            return false;
        };
        if !pane.cancel_recall() {
            return false;
        }
        self.side_draft_focus_generation = self.side_draft_focus_generation.wrapping_add(1);
        cx.notify();
        true
    }

    pub fn can_begin_transcript_edit(&self) -> bool {
        !self.capturing_dialog()
            && self.active().is_some_and(|slot| {
                slot.phase == Phase::Live
                    && !slot.cancelling
                    && !slot.draft_slot.has_pending()
                    && !slot.edit.is_awaiting_acceptance()
                    && !slot.queue.is_running_nonempty()
                    && slot.model.can_edit_transcript()
            })
    }

    pub fn is_prompt_editable(&self, (index, block): (usize, PresentationBlockId)) -> bool {
        self.can_begin_transcript_edit() && self.model().recallable_prompt(index, block).is_some()
    }

    pub fn active_edit_history_index(&self) -> Option<usize> {
        let slot = self.active()?;
        if slot.model.controls.selected_child.is_some() {
            return None;
        }
        slot.edit.active_target_index()
    }

    pub fn recall_prompt(
        &mut self,
        (index, block): (usize, PresentationBlockId),
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_begin_transcript_edit() {
            return false;
        }
        let Some(slot) = self.active_mut() else {
            return false;
        };
        let Some((prompt, target, target_index)) = slot.model.recallable_prompt(index, block)
        else {
            return false;
        };
        if slot.edit.active_target_index() == Some(target_index) {
            return false;
        }
        if slot.edit.is_recalling() {
            slot.edit.switch_target(target, target_index);
        } else {
            let saved_input = SavedComposerDraft {
                draft: slot.draft_content(),
                orchestrate: slot.orchestrate,
            };
            slot.edit.recall(RecallEdit {
                saved_input,
                target,
                target_index,
            });
        }
        let (draft, origin) = DraftContent::from_user_prompt(&prompt);
        slot.replace_draft(draft);
        slot.recalled_origin = Some(origin);
        slot.orchestrate = false;
        self.recall_generation += 1;
        cx.notify();
        true
    }

    pub fn cancel_recall(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(slot) = self.active_mut() else {
            return false;
        };
        let Some(recall) = slot.edit.cancel_recall() else {
            return false;
        };
        slot.replace_draft(recall.saved_input.draft);
        slot.orchestrate = recall.saved_input.orchestrate;
        slot.recalled_origin = None;
        self.recall_generation += 1;
        self.dispatch_active_queues_or_jobs(cx);
        cx.notify();
        true
    }

    pub(crate) fn file_quote_target(&self, side: Option<SideChatId>) -> Option<FileQuoteTarget> {
        let slot = self.active()?;
        let target = FileQuoteTarget {
            slot: slot.id,
            side,
            root: slot.workspace.clone(),
            switch: self.active_switch_generation,
            side_generation: if side.is_some() {
                slot.model.controls.side_chat_generation
            } else {
                0
            },
        };
        target.current(self).then_some(target)
    }

    pub(crate) fn change_quote(
        &mut self,
        target: &FileQuoteTarget,
        change: impl FnOnce(&mut zevria_foundation::PromptSelections) -> Result<(), String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !target.current(self) || self.image_attachment_target(target.side).is_none() {
            return Err("The destination changed. Reopen the file from the intended draft.".into());
        }
        let slot = self.active_mut().ok_or("No active draft")?;
        if let Some(id) = target.side {
            let pane = slot
                .model
                .side_chats
                .iter_mut()
                .find(|p| p.descriptor.id == id)
                .ok_or("Side Chat closed")?;
            change(&mut pane.selections)?;
            pane.draft_generation += 1;
        } else {
            change(&mut slot.selections)?;
            slot.draft_generation += 1;
            self.dispatch_active_job_continuation(cx);
        }
        cx.notify();
        Ok(())
    }

    pub(crate) fn image_attachment_target(
        &self,
        side: Option<SideChatId>,
    ) -> Option<ImageAttachmentTarget> {
        if self.capturing_dialog() {
            return None;
        }
        Self::attachment_target(self.active()?, side)
    }

    fn attachment_target(
        slot: &SessionSlot,
        side: Option<SideChatId>,
    ) -> Option<ImageAttachmentTarget> {
        if slot.phase != Phase::Live
            || slot.model.controls.selected_child.is_some()
            || slot.model.controls.models.is_open()
            || slot.model.controls.question.is_some()
            || slot.model.root.workflow.dialog().is_some()
        {
            return None;
        }
        let draft_epoch = match side {
            Some(id) => {
                slot.model
                    .side_chats
                    .iter()
                    .find(|pane| pane.descriptor.id == id && !pane.edit.is_awaiting_acceptance())?
                    .draft_epoch
            }
            None if !slot.edit.is_awaiting_acceptance() => slot.draft_epoch,
            None => return None,
        };
        Some(ImageAttachmentTarget {
            slot: slot.id,
            side,
            draft_epoch,
        })
    }

    pub(crate) fn begin_image_dialog(
        &mut self,
        side: Option<SideChatId>,
        cx: &mut Context<Self>,
    ) -> Option<ImageAttachmentTarget> {
        let target = self.image_attachment_target(side)?;
        self.set_capturing_dialog(true, cx);
        Some(target)
    }

    pub(crate) fn finish_image_dialog(
        &mut self,
        target: ImageAttachmentTarget,
        cx: &mut Context<Self>,
    ) -> bool {
        self.set_capturing_dialog(false, cx);
        self.slot(target.slot)
            .is_some_and(|slot| Self::attachment_target(slot, target.side) == Some(target))
    }

    pub(crate) fn finish_image_attachment(
        &mut self,
        target: ImageAttachmentTarget,
        result: Result<Vec<PromptImage>, String>,
        cx: &mut Context<Self>,
    ) {
        if self.capturing_dialog() {
            return;
        }
        let visible = self.active_slot == Some(target.slot);
        let Some(slot) = self
            .slot_mut(target.slot)
            .filter(|slot| Self::attachment_target(slot, target.side) == Some(target))
        else {
            return;
        };
        match result {
            Ok(images) => Self::attach_images(slot, target.side, images),
            Err(error) => Self::image_attachment_error(slot, target.side, error),
        }
        if visible {
            cx.notify();
        }
    }

    fn attach_images(slot: &mut SessionSlot, side: Option<SideChatId>, images: Vec<PromptImage>) {
        let (target, side_update) = if let Some(id) = side {
            let pane = slot
                .model
                .side_chats
                .iter_mut()
                .find(|pane| pane.descriptor.id == id)
                .expect("attachment target was checked");
            (
                &mut pane.draft_images,
                Some((&mut pane.error, &mut pane.draft_generation)),
            )
        } else {
            (&mut slot.draft_images, None)
        };
        if let Err(error) = check_image_count(target.len() + images.len()) {
            Self::image_attachment_error(slot, side, error);
            return;
        }
        let total = target
            .iter()
            .chain(&images)
            .map(PromptImage::encoded_len)
            .sum();
        if let Err(error) = check_image_bytes(total) {
            Self::image_attachment_error(slot, side, error);
            return;
        }
        target.extend(images);
        if let Some((error, generation)) = side_update {
            *error = None;
            *generation += 1;
        } else {
            slot.draft_generation += 1;
        }
    }

    fn image_attachment_error(slot: &mut SessionSlot, side: Option<SideChatId>, error: String) {
        if let Some(id) = side {
            if let Some(pane) = slot
                .model
                .side_chats
                .iter_mut()
                .find(|pane| pane.descriptor.id == id)
            {
                pane.error = Some(error);
            }
        } else {
            slot.model.root.conversation.push_error(error);
        }
    }

    pub fn remove_side_image(
        &mut self,
        id: zevria_foundation::SideChatId,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.capturing_dialog() {
            return;
        }
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase != Phase::Live {
            return;
        }
        if let Some(pane) = slot
            .model
            .side_chats
            .iter_mut()
            .find(|pane| pane.descriptor.id == id)
            && !pane.edit.is_awaiting_acceptance()
            && index < pane.draft_images.len()
        {
            pane.draft_images.remove(index);
            pane.draft_generation += 1;
            cx.notify();
        }
    }

    pub fn remove_draft_image(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if !slot.edit.is_awaiting_acceptance() && index < slot.draft_images.len() {
            slot.draft_images.remove(index);
            slot.draft_generation += 1;
            self.dispatch_active_job_continuation(cx);
            cx.notify();
        }
    }

    pub fn recover_draft(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.edit.is_none()
            && slot.draft_is_empty()
            && let Some(draft) = slot.draft_slot.recover()
        {
            slot.replace_draft(draft);
            cx.notify();
        }
    }

    pub(crate) fn awaiting_user_question(&self) -> bool {
        self.active()
            .is_some_and(SessionSlot::awaiting_user_question)
    }

    pub(crate) fn clock_required(&self) -> bool {
        self.active().is_some_and(SessionSlot::clock_required)
    }

    fn ensure_tick(&mut self, cx: &mut Context<Self>) {
        if !self.clock_required() {
            self.tick = None;
            return;
        }
        if self.tick.is_some() {
            return;
        }
        const ACTIVE_SESSION_REFRESH: Duration = Duration::from_millis(250);
        self.tick = Some(cx.spawn(async move |owner, cx| {
            loop {
                cx.background_executor().timer(ACTIVE_SESSION_REFRESH).await;
                let busy = owner.update(cx, |this, cx| {
                    let now = Instant::now();
                    if let Some(slot) = this.active_mut().filter(|slot| slot.clock_required()) {
                        slot.model.observe_clock(now);
                        slot.model.root.jobs_inspector_mut().tick(now);
                        slot.flush_job_commands();
                        cx.notify();
                    }
                    let keep_going = this.clock_required();
                    if !keep_going {
                        this.tick = None;
                    }
                    keep_going
                });
                if !matches!(busy, Ok(true)) {
                    break;
                }
            }
        }));
    }

    pub fn send(&mut self, command: SessionCommand, cx: &mut Context<Self>) {
        let Some(slot) = self.active().filter(|slot| slot.phase == Phase::Live) else {
            return;
        };
        if !slot.send_command(command) {
            self.runtime_disconnected(
                slot.id,
                "The session engine is no longer available.".into(),
                cx,
            );
        }
        self.ensure_tick(cx);
        cx.notify();
    }

    /// One admission check for status, keyboard, menu and slash entry.
    pub fn model_selection_available(&self) -> Result<(), &'static str> {
        let Some(slot) = self.active().filter(|slot| slot.phase == Phase::Live) else {
            return Err("Model selection requires a live interactive session.");
        };
        if self.capturing_dialog() {
            return Err("Close the current dialog before changing models.");
        }
        if slot.edit.is_active() {
            return Err("Cancel or finish editing the message before changing models.");
        }
        if slot.model.controls.models.is_settled() && slot.draft_slot.has_pending() {
            return Err("Wait for the pending operation before changing models.");
        }
        slot.model.model_selection_available()
    }
    fn flush_model_commands(&mut self, cx: &mut Context<Self>) {
        if let Some(slot) = self.active_mut()
            && !slot.flush_model_commands()
        {
            let id = slot.id;
            self.runtime_disconnected(id, "The session engine is no longer available.".into(), cx);
        }
        cx.notify();
    }
    pub fn open_model_picker(
        &mut self,
        scope: zevria_model::models::ModelSelectionScope,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.model_selection_available().is_err() {
            return false;
        }
        let Some(slot) = self.active_mut() else {
            return false;
        };
        if !slot.model.open_model_picker(scope) {
            return false;
        }
        slot.cancel_pending_empty_side_create();
        slot.flush_side_chat_discards();
        self.flush_model_commands(cx);
        *self.phase() == Phase::Live && self.model().controls.models.is_open()
    }
    pub fn select_model(&mut self, profile: usize, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        slot.model.controls.models.choose_model(profile);
        cx.notify();
    }
    pub fn select_model_effort(&mut self, effort: usize, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        slot.model.controls.models.choose_effort(effort);
        cx.notify();
    }
    pub fn select_model_service_tier(
        &mut self,
        tier: Option<zevria_foundation::ServiceTier>,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.model.controls.models.choose_service_tier(tier) {
            cx.notify();
        }
    }
    pub fn step_model_effort(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.model.controls.models.step_effort(delta) {
            cx.notify();
        }
    }
    pub fn step_model_service_tier(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.model.controls.models.step_service_tier(delta) {
            cx.notify();
        }
    }
    pub fn apply_model_selection(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase == Phase::Live && slot.model.controls.models.apply() {
            self.flush_model_commands(cx);
        }
    }
    pub fn confirm_model_conversion(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase == Phase::Live && slot.model.controls.models.confirm_conversion() {
            self.flush_model_commands(cx);
        }
    }
    pub fn cancel_model_selection(&mut self, cx: &mut Context<Self>) {
        self.dismiss_model_picker(ModelPicker::cancel, cx);
    }
    pub fn close_model_picker(&mut self, cx: &mut Context<Self>) {
        self.dismiss_model_picker(ModelPicker::close, cx);
    }
    pub fn continue_with_current_model(&mut self, cx: &mut Context<Self>) {
        self.dismiss_model_picker(
            |picker| {
                picker.continue_with_current();
            },
            cx,
        );
    }
    fn dismiss_model_picker(
        &mut self,
        dismiss: impl FnOnce(&mut ModelPicker),
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.active_mut().filter(|slot| slot.phase == Phase::Live) else {
            return;
        };
        let picker = &mut slot.model.controls.models;
        if picker.is_settled() {
            return;
        }
        dismiss(picker);
        let settled_locally = picker.is_settled();
        slot.model.finish_model_picker_if_settled();
        self.flush_model_commands(cx);
        if settled_locally {
            // No engine acknowledgement will arrive to recheck queued work or offers.
            self.dispatch_active_queues_or_jobs(cx);
        }
    }
    pub fn flush_job_commands(&mut self, cx: &mut Context<Self>) {
        if let Some(slot) = self.active_mut() {
            slot.flush_job_commands();
        }
        self.ensure_tick(cx);
        cx.notify();
    }
    fn can_open_session_panel(&self) -> bool {
        *self.phase() == Phase::Live
            && self.model().root.workflow.dialog().is_none()
            && !self.capturing_dialog()
            && !self.model().controls.models.is_open()
    }
    pub fn flush_mcp_commands(&mut self, cx: &mut Context<Self>) {
        if let Some(slot) = self.active_mut() {
            slot.flush_mcp_commands();
        }
        cx.notify();
    }

    fn open_mcp(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.can_open_session_panel() {
            return false;
        }
        let Some(slot) = self.active_mut() else {
            return false;
        };
        if slot.model.controls.selected_child.is_some() {
            return false;
        }
        slot.model.root.jobs_inspector_mut().close();
        slot.model.controls.subtasks_open = false;
        slot.close_side_chat_panel();
        slot.model.controls.mcp.show();
        self.flush_mcp_commands(cx);
        true
    }

    pub fn run_mcp_prompt(
        &mut self,
        arguments: std::collections::BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.edit.is_active() {
            return;
        }
        if let Some(draft) = &mut slot.model.controls.mcp.draft {
            draft.values = arguments;
        }
        if slot.model.root.ready_revision_target().is_some() {
            slot.model.controls.mcp.notice =
                Some("Finish reviewing the current Plan first.".into());
            cx.notify();
            return;
        }
        let mode = slot.model.root.next_mode();
        if let Some(command) = slot
            .model
            .controls
            .mcp
            .run_prompt(mode, slot.model.root.is_busy())
            && slot.model.root.begin_mcp_prompt(mode)
        {
            slot.queue.resume();
            self.send(SessionCommand::Turn(command), cx);
        }
        cx.notify();
    }

    pub(crate) fn can_inspect_jobs(&self) -> bool {
        self.can_open_session_panel() && self.model().controls.selected_child.is_none()
    }

    fn open_jobs(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.can_inspect_jobs() {
            return false;
        }
        let Some(slot) = self.active_mut() else {
            return false;
        };
        slot.model.controls.subtasks_open = false;
        slot.model.controls.mcp.close();
        slot.close_side_chat_panel();
        slot.model.root.jobs_inspector_mut().show();
        slot.model.select_default_job();
        self.flush_job_commands(cx);
        self.ensure_tick(cx);
        cx.notify();
        self.model().root.jobs_inspector().is_open()
    }
    pub fn toggle_jobs(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.model.jobs_panel_visible() {
            slot.model.root.jobs_inspector_mut().close();
            cx.notify();
        } else {
            self.open_jobs(cx);
        }
    }
    fn open_subtasks(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.can_open_session_panel() {
            return false;
        }
        let Some(slot) = self.active_mut() else {
            return false;
        };
        if slot.model.children.is_empty() {
            return false;
        }
        slot.model.root.jobs_inspector_mut().close();
        slot.model.controls.mcp.close();
        slot.close_side_chat_panel();
        slot.model.controls.subtasks_open = true;
        cx.notify();
        true
    }
    pub fn toggle_subtasks(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.model.controls.subtasks_open {
            slot.model.controls.subtasks_open = false;
            cx.notify();
        } else {
            self.open_subtasks(cx);
        }
    }
    pub fn select_pane(&mut self, child: Option<SubtaskId>, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        slot.model.controls.selected_child = child;
        cx.notify();
    }
    pub fn inspect_job(&mut self, id: CommandJobId, cx: &mut Context<Self>) {
        if self.open_jobs(cx)
            && let Some(slot) = self.active_mut()
        {
            slot.model.root.jobs_inspector_mut().inspect(id);
            self.flush_job_commands(cx);
        }
    }
    pub fn terminate_job(&mut self, id: CommandJobId, cx: &mut Context<Self>) {
        self.control_job(id, true, cx);
    }
    pub fn background_job(&mut self, id: CommandJobId, cx: &mut Context<Self>) {
        self.control_job(id, false, cx);
    }
    fn control_job(&mut self, id: CommandJobId, terminate: bool, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase != Phase::Live {
            return;
        }
        let notice = if terminate {
            slot.model.root.jobs_inspector_mut().terminate(id)
        } else {
            slot.model.root.jobs_inspector_mut().move_to_background(id)
        };
        if let Some(notice) = notice {
            slot.model.root.conversation.push_error(notice);
        }
        self.flush_job_commands(cx);
        cx.notify();
    }
    pub fn quote_side_answer(
        &mut self,
        id: zevria_foundation::SideChatId,
        answer: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        let Some(pane) = slot
            .model
            .side_chats
            .iter()
            .find(|pane| pane.descriptor.id == id)
        else {
            return;
        };
        let quote =
            zevria_presentation::side_chats::format_quote_for_main(&pane.descriptor.title, answer);
        if slot.edit.is_awaiting_acceptance() {
            return;
        }
        slot.model.controls.selected_child = None;
        let mut draft = slot.draft.clone();
        if !draft.is_empty() {
            draft.push_str("\n\n");
        }
        draft.push_str(&quote);
        self.main_draft_focus_generation = self.main_draft_focus_generation.wrapping_add(1);
        self.edit_draft(draft, cx);
    }

    pub fn insert_side_reference(
        &mut self,
        id: zevria_foundation::SideChatId,
        turn: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.edit.is_awaiting_acceptance() {
            return;
        }
        let Some(pane) = slot
            .model
            .side_chats
            .iter()
            .find(|pane| pane.descriptor.id == id)
        else {
            return;
        };
        let mut draft = slot.draft.clone();
        if draft
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace())
        {
            draft.push(' ');
        }
        draft.push_str(&format!("@side:{}#{turn} ", pane.descriptor.short_id));
        slot.model.controls.selected_child = None;
        self.main_draft_focus_generation = self.main_draft_focus_generation.wrapping_add(1);
        self.edit_draft(draft, cx);
    }

    pub fn side_chat_running(&self) -> bool {
        self.active().is_some_and(SessionSlot::side_chat_running)
    }

    pub fn toggle_side_chat(&mut self, cx: &mut Context<Self>) {
        if self.model().controls.side_chat_open {
            self.close_side_chat_panel(cx);
        } else {
            self.ensure_side_chat_open(cx);
        }
    }

    pub(crate) fn ensure_side_chat_open(&mut self, cx: &mut Context<Self>) {
        if self.model().side_chats.is_empty() {
            if self.active().is_some_and(|slot| {
                slot.pending_empty_side_create.is_none() && slot.pending_side_creates.is_empty()
            }) {
                self.create_side_chat(None, None, cx);
            }
        } else {
            self.open_side_chat_panel(cx);
        }
    }

    pub fn open_plan_review(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.edit.is_none() && slot.model.root.workflow.open_review() {
            slot.close_side_chat_panel();
            cx.notify();
        }
    }

    pub fn close_side_chat_panel(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        slot.close_side_chat_panel();
        cx.notify();
    }

    fn open_side_chat_panel(&mut self, cx: &mut Context<Self>) -> bool {
        if self.capturing_dialog() {
            return false;
        }
        let Some(slot) = self.active_mut() else {
            return false;
        };
        if slot.phase != Phase::Live {
            return false;
        }
        let selected = slot
            .model
            .controls
            .selected_side_chat
            .or_else(|| slot.model.side_chats.last().map(|pane| pane.descriptor.id));
        let opened = slot.model.open_side_chat(selected);
        if opened {
            cx.notify();
        }
        opened
    }

    pub fn select_side_chat(&mut self, id: zevria_foundation::SideChatId, cx: &mut Context<Self>) {
        if self.capturing_dialog() {
            return;
        }
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase != Phase::Live
            || !slot
                .model
                .side_chats
                .iter()
                .any(|pane| pane.descriptor.id == id)
        {
            return;
        }
        let outgoing = slot
            .model
            .controls
            .selected_side_chat
            .filter(|&current| current != id);
        if slot.model.open_side_chat(Some(id)) {
            slot.cancel_pending_empty_side_create();
            if let Some(previous) = outgoing
                && slot.model.discard_unused_side_chat(previous)
            {
                slot.send_side_chat_discard(previous);
            }
            cx.notify();
        }
    }

    pub fn create_side_chat(
        &mut self,
        prompt: Option<zevria_content::UserPrompt>,
        excerpt: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.request_side_chat(prompt, excerpt, false, cx);
    }

    fn request_side_chat(
        &mut self,
        prompt: Option<zevria_content::UserPrompt>,
        excerpt: Option<String>,
        from_draft: bool,
        cx: &mut Context<Self>,
    ) {
        if self.capturing_dialog() {
            return;
        }
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase != Phase::Live
            || (from_draft && slot.pending_side_chat_draft.is_some())
            || !slot.model.open_side_chat(None)
        {
            return;
        }
        slot.cancel_pending_empty_side_create();
        if let Some(current) = slot.model.controls.selected_side_chat
            && slot.model.discard_unused_side_chat(current)
        {
            slot.send_side_chat_discard(current);
        }
        let empty_create = prompt.is_none();
        let command = zevria_presentation::side_chats::new_side_chat(prompt, excerpt);
        let SideChatCommand::Create { request_id, .. } = &command else {
            unreachable!("new Side Chat command");
        };
        if empty_create {
            slot.pending_empty_side_create = Some(request_id.clone());
        } else {
            slot.pending_side_creates.insert(request_id.clone());
        }
        if from_draft {
            // Leave input in the editor until this specific request succeeds.
            slot.pending_side_chat_draft = Some(PendingSideChatDraft {
                request_id: request_id.clone(),
                generation: slot.draft_generation,
            });
        }
        self.send(
            SessionCommand::Control(ControlCommand::SideChat(command)),
            cx,
        );
    }

    pub fn update_side_draft(
        &mut self,
        id: zevria_foundation::SideChatId,
        draft: String,
        cx: &mut Context<Self>,
    ) {
        if self.capturing_dialog() {
            return;
        }
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase != Phase::Live {
            return;
        }
        if let Some(pane) = slot
            .model
            .side_chats
            .iter_mut()
            .find(|pane| pane.descriptor.id == id)
            && !pane.edit.is_awaiting_acceptance()
        {
            pane.edit_text(draft);
            cx.notify();
        }
    }

    pub fn submit_side_chat(&mut self, id: zevria_foundation::SideChatId, cx: &mut Context<Self>) {
        let edit_available = self
            .active_slot
            .is_some_and(|slot| self.side_editor_available(slot, id));
        if self.capturing_dialog() {
            return;
        }
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase != Phase::Live {
            return;
        }
        let Some(pane) = slot
            .model
            .side_chats
            .iter_mut()
            .find(|pane| pane.descriptor.id == id)
        else {
            return;
        };
        if pane.draft.trim().is_empty() && pane.draft_images.is_empty() {
            if !pane.selections.is_empty() {
                pane.error = Some("Add a question or image to send your quotes.".into());
                cx.notify();
                return;
            }
            if pane.can_send_queued_now() {
                self.send_side_queued_now(id, cx);
            }
            return;
        }
        if pane.edit.is_active() {
            if edit_available && let Some(command) = pane.stage_edit() {
                self.send(
                    SessionCommand::Control(ControlCommand::SideChat(command)),
                    cx,
                );
            }
            return;
        }
        let draft = pane.draft_content();
        let Ok(text) = zevria_content::UserPrompt::new(
            std::iter::once(zevria_content::PromptBlock::Text(draft.text.clone()))
                .filter(|_| !draft.text.trim().is_empty())
                .chain(
                    draft
                        .images
                        .iter()
                        .cloned()
                        .map(zevria_content::PromptBlock::Image),
                )
                .collect(),
        ) else {
            return;
        };
        let text = text.with_selections(draft.selections.clone());
        if pane.is_queue_mode() {
            let item = QueuedFollowUp::new(
                draft,
                QueuedWork::Message {
                    text,
                    behavior: zevria_foundation::RequestBehavior::SideChat,
                },
                pane.descriptor.forked_mode,
            );
            if pane.queue.push(item).is_err() {
                pane.error = Some(format!(
                    "Follow-up queue is full (maximum {MAX_QUEUED_FOLLOW_UPS}). Edit or clear queued items first."
                ));
                cx.notify();
                return;
            }
            pane.clear_draft();
            pane.error = None;
            self.ensure_tick(cx);
            cx.notify();
            return;
        }
        if pane
            .model
            .submit_in_mode(
                text.clone(),
                zevria_foundation::RequestBehavior::SideChat,
                pane.descriptor.forked_mode,
            )
            .is_none()
        {
            return;
        }
        pane.clear_draft();
        pane.draft_slot.stage(draft, pane.draft_generation);
        pane.queue.resume();
        pane.error = None;
        self.send(
            SessionCommand::Control(zevria_session_api::ControlCommand::SideChat(
                zevria_session_api::SideChatCommand::Submit { id, text },
            )),
            cx,
        );
    }

    pub fn cancel_side_chat(&mut self, id: zevria_foundation::SideChatId, cx: &mut Context<Self>) {
        if self.capturing_dialog() {
            return;
        }
        let Some(slot) = self.active_mut().filter(|slot| slot.phase == Phase::Live) else {
            return;
        };
        let Some(pane) = slot
            .model
            .side_chats
            .iter_mut()
            .find(|pane| pane.descriptor.id == id)
        else {
            return;
        };
        if !pane.is_running() || pane.cancelling {
            return;
        }
        if !pane.queue.is_paused() {
            pane.queue.pause(QueuePause::Cancelled);
        }
        pane.cancelling = true;
        self.send(
            SessionCommand::Control(zevria_session_api::ControlCommand::SideChat(
                zevria_session_api::SideChatCommand::Cancel { id },
            )),
            cx,
        );
    }

    pub fn send_side_queued_now(&mut self, id: SideChatId, cx: &mut Context<Self>) -> bool {
        if self.capturing_dialog() {
            return false;
        }
        let Some(slot_id) = self.active_slot else {
            return false;
        };
        let Some(slot) = self
            .slot_mut(slot_id)
            .filter(|slot| slot.phase == Phase::Live)
        else {
            return false;
        };
        let Some(pane_index) = slot
            .model
            .side_chats
            .iter()
            .position(|pane| pane.descriptor.id == id && pane.can_send_queued_now())
        else {
            return false;
        };
        slot.model.side_chats[pane_index].queue.resume();
        match slot.dispatch_side_chat_head(pane_index, false) {
            event_pump::QueueDispatchOutcome::Dispatched => {
                self.ensure_tick(cx);
                cx.notify();
                true
            }
            event_pump::QueueDispatchOutcome::Disconnected => {
                self.runtime_disconnected(
                    slot_id,
                    "The session engine is no longer available.".into(),
                    cx,
                );
                false
            }
            event_pump::QueueDispatchOutcome::None => false,
        }
    }

    pub fn edit_side_queued(
        &mut self,
        id: SideChatId,
        index: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.capturing_dialog() {
            return false;
        }
        let Some(slot) = self.active_mut().filter(|slot| slot.phase == Phase::Live) else {
            return false;
        };
        let Some(pane) = slot
            .model
            .side_chats
            .iter_mut()
            .find(|pane| pane.descriptor.id == id && pane.can_edit_queued())
        else {
            return false;
        };
        let Some(item) = pane.queue.remove(index) else {
            return false;
        };
        pane.replace_draft(item.draft);
        pane.error = None;
        self.side_draft_focus_generation = self.side_draft_focus_generation.wrapping_add(1);
        self.dispatch_active_queues_or_jobs(cx);
        self.ensure_tick(cx);
        cx.notify();
        true
    }

    pub fn edit_newest_side_queued(&mut self, id: SideChatId, cx: &mut Context<Self>) -> bool {
        let Some(last) = self
            .active()
            .filter(|slot| slot.phase == Phase::Live)
            .and_then(|slot| {
                slot.model
                    .side_chats
                    .iter()
                    .find(|pane| pane.descriptor.id == id && pane.can_edit_queued())
            })
            .and_then(|pane| pane.queue.len().checked_sub(1))
        else {
            return false;
        };
        self.edit_side_queued(id, last, cx)
    }

    pub fn remove_side_queued(
        &mut self,
        id: SideChatId,
        index: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.capturing_dialog() {
            return false;
        }
        let Some(slot) = self.active_mut().filter(|slot| slot.phase == Phase::Live) else {
            return false;
        };
        let Some(pane) = slot
            .model
            .side_chats
            .iter_mut()
            .find(|pane| pane.descriptor.id == id)
        else {
            return false;
        };
        if pane.edit.is_active() || pane.queue.remove(index).is_none() {
            return false;
        }
        self.dispatch_active_queues_or_jobs(cx);
        self.ensure_tick(cx);
        cx.notify();
        true
    }

    pub fn clear_side_queue(&mut self, id: SideChatId, cx: &mut Context<Self>) -> usize {
        if self.capturing_dialog() {
            return 0;
        }
        let Some(slot) = self.active_mut().filter(|slot| slot.phase == Phase::Live) else {
            return 0;
        };
        let Some(pane) = slot
            .model
            .side_chats
            .iter_mut()
            .find(|pane| pane.descriptor.id == id)
        else {
            return 0;
        };
        if pane.edit.is_active() {
            return 0;
        }
        let removed = pane.queue.clear();
        if removed > 0 {
            self.dispatch_active_queues_or_jobs(cx);
            self.ensure_tick(cx);
            cx.notify();
        }
        removed
    }

    pub fn recover_side_draft(&mut self, id: SideChatId, cx: &mut Context<Self>) -> bool {
        if self.capturing_dialog() {
            return false;
        }
        let Some(slot) = self.active_mut().filter(|slot| slot.phase == Phase::Live) else {
            return false;
        };
        let Some(pane) = slot
            .model
            .side_chats
            .iter_mut()
            .find(|pane| pane.descriptor.id == id)
        else {
            return false;
        };
        if pane.edit.is_none()
            && pane.draft_is_empty()
            && let Some(draft) = pane.draft_slot.recover()
        {
            pane.replace_draft(draft);
            self.side_draft_focus_generation = self.side_draft_focus_generation.wrapping_add(1);
            cx.notify();
            return true;
        }
        false
    }

    pub fn send_queued_now(&mut self, cx: &mut Context<Self>) -> bool {
        if self.capturing_dialog() {
            return false;
        }
        let Some(slot_id) = self.active_slot else {
            return false;
        };
        let Some(slot) = self
            .slot_mut(slot_id)
            .filter(|slot| slot.can_send_queued_now())
        else {
            return false;
        };
        slot.queue.resume();
        match slot.dispatch_queue_head(false) {
            event_pump::QueueDispatchOutcome::Dispatched => {
                self.ensure_tick(cx);
                cx.notify();
                true
            }
            event_pump::QueueDispatchOutcome::Disconnected => {
                self.runtime_disconnected(
                    slot_id,
                    "The session engine is no longer available.".into(),
                    cx,
                );
                false
            }
            event_pump::QueueDispatchOutcome::None => false,
        }
    }

    pub fn edit_queued(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        if self.capturing_dialog() {
            return false;
        }
        let Some(slot) = self.active_mut().filter(|slot| slot.can_edit_queued()) else {
            return false;
        };
        let Some(item) = slot.queue.remove(index) else {
            return false;
        };
        slot.replace_draft(item.draft.draft);
        slot.orchestrate = item.draft.orchestrate;
        self.queue_edit_generation = self.queue_edit_generation.wrapping_add(1);
        self.dispatch_active_queues_or_jobs(cx);
        self.ensure_tick(cx);
        cx.notify();
        true
    }

    pub fn edit_newest_queued(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(last) = self
            .active()
            .filter(|slot| slot.can_edit_queued())
            .and_then(|slot| slot.queue.len().checked_sub(1))
        else {
            return false;
        };
        self.edit_queued(last, cx)
    }

    pub fn remove_queued(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        if self.capturing_dialog() {
            return false;
        }
        let Some(slot) = self.active_mut().filter(|slot| slot.phase == Phase::Live) else {
            return false;
        };
        if slot.queue.remove(index).is_none() {
            return false;
        }
        self.dispatch_active_queues_or_jobs(cx);
        self.ensure_tick(cx);
        cx.notify();
        true
    }

    pub fn clear_queue(&mut self, cx: &mut Context<Self>) -> usize {
        if self.capturing_dialog() {
            return 0;
        }
        let Some(slot) = self.active_mut().filter(|slot| slot.phase == Phase::Live) else {
            return 0;
        };
        let removed = slot.queue.clear();
        if removed > 0 {
            self.dispatch_active_queues_or_jobs(cx);
            self.ensure_tick(cx);
            cx.notify();
        }
        removed
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if self.capturing_dialog() {
            return;
        }
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase != Phase::Live
            || slot.model.controls.selected_child.is_some()
            || slot.model.controls.question.is_some()
            || slot.model.controls.models.is_open()
            || slot.edit.is_awaiting_acceptance()
        {
            return;
        }
        let draft = slot.draft_content();
        let prompt = draft.to_user_prompt(slot.recalled_origin.as_ref());
        if prompt.is_blank() && !draft.selections.is_empty() {
            slot.model
                .root
                .conversation
                .push_error("Add a question or image to send your quotes.".into());
            cx.notify();
            return;
        }
        if !slot.edit.is_active() && prompt.is_blank() {
            if slot.can_send_queued_now() {
                self.send_queued_now(cx);
            }
            return;
        }
        if let Some((target, target_index)) = slot.edit.recalled_target() {
            let route = slot.model.route_edit_input(&prompt, target, target_index);
            self.finish_submit_route(draft, route, cx);
            return;
        }
        let classified = slot.model.controls.registry.classify_prompt(&prompt);
        let local_route = match &classified {
            Ok(ClassifiedInput::SideChat(prompt)) => Some(InputRoute::SideChat(prompt.clone())),
            Ok(ClassifiedInput::Builtin(SlashCommand::Jobs)) => Some(InputRoute::Jobs),
            Ok(ClassifiedInput::Builtin(SlashCommand::Mcp)) => Some(InputRoute::Mcp),
            Ok(ClassifiedInput::Builtin(SlashCommand::Subtasks)) => Some(InputRoute::Subtasks),
            Ok(ClassifiedInput::Builtin(SlashCommand::Shortcuts)) => Some(InputRoute::Shortcuts),
            Ok(ClassifiedInput::Builtin(SlashCommand::New)) => Some(InputRoute::New),
            Ok(ClassifiedInput::Builtin(SlashCommand::Resume)) => Some(InputRoute::Resume),
            Ok(ClassifiedInput::Builtin(
                command @ (SlashCommand::Model | SlashCommand::ModelSession),
            )) => {
                use zevria_model::models::ModelSelectionScope;
                Some(InputRoute::Models(if *command == SlashCommand::Model {
                    ModelSelectionScope::SessionAndDefault
                } else {
                    ModelSelectionScope::SessionOnly
                }))
            }
            _ => None,
        };
        if let Some(route) = local_route {
            self.finish_submit_route(draft, route, cx);
            return;
        }
        if slot.is_queue_mode() {
            let mode = slot.model.root.next_mode();
            let classified = match classified {
                Ok(value) => value,
                Err(error) => {
                    slot.model.root.conversation.push_error(error.to_string());
                    cx.notify();
                    return;
                }
            };
            let work = match classified {
                ClassifiedInput::Message(text) => {
                    let behavior =
                        if slot.orchestrate && mode == zevria_foundation::SessionMode::Build {
                            zevria_foundation::RequestBehavior::Orchestrate
                        } else {
                            zevria_foundation::RequestBehavior::Standard
                        };
                    QueuedWork::Message { text, behavior }
                }
                ClassifiedInput::Orchestrate(_)
                    if mode != zevria_foundation::SessionMode::Build =>
                {
                    slot.model.root.conversation.push_error(
                        "Orchestration is available only in Build mode; the draft was retained."
                            .into(),
                    );
                    cx.notify();
                    return;
                }
                ClassifiedInput::Orchestrate(text) => QueuedWork::Message {
                    text,
                    behavior: zevria_foundation::RequestBehavior::Orchestrate,
                },
                ClassifiedInput::Skill { name, args } => QueuedWork::Skill { name, args },
                _ => return,
            };
            let item = QueuedFollowUp::new(
                QueuedComposerDraft {
                    draft,
                    orchestrate: slot.orchestrate,
                },
                work,
                mode,
            );
            if slot.queue.push(item).is_err() {
                slot.model.root.conversation.push_error(format!(
                    "Follow-up queue is full (maximum {MAX_QUEUED_FOLLOW_UPS}). Edit or clear queued items first."
                ));
                cx.notify();
                return;
            }
            slot.clear_draft();
            slot.orchestrate = false;
            self.ensure_tick(cx);
            cx.notify();
            return;
        }
        let route = slot.model.route_prompt(&prompt, slot.orchestrate);
        self.finish_submit_route(draft, route, cx);
    }

    fn finish_submit_route(
        &mut self,
        draft: DraftContent,
        route: InputRoute,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        match route {
            InputRoute::Prompt(command) => {
                slot.clear_draft();
                slot.draft_slot.stage(draft, slot.draft_generation);
                slot.queue.resume();
                self.send(*command, cx);
            }
            InputRoute::Control(command) => {
                slot.clear_draft();
                self.send(*command, cx);
            }
            InputRoute::Edit(command) => {
                // Keep the edit and caret locked in place until acceptance.
                slot.edit.stage_submission();
                self.send(*command, cx);
            }
            InputRoute::Models(scope) => match self.model_selection_available() {
                Ok(()) if self.open_model_picker(scope, cx) => self.clear_active_draft(),
                Ok(()) => {}
                Err(reason) => {
                    if let Some(slot) = self.active_mut() {
                        slot.model.root.conversation.push_error(reason.into());
                    }
                }
            },
            InputRoute::Mcp => {
                if self.open_mcp(cx) {
                    self.clear_active_draft();
                }
            }
            InputRoute::Jobs => {
                if self.open_jobs(cx) {
                    self.clear_active_draft();
                }
            }
            InputRoute::Subtasks => {
                if self.can_open_session_panel() && self.model().children.is_empty() {
                    if let Some(slot) = self.active_mut() {
                        slot.model
                            .root
                            .conversation
                            .push_error("No subtasks in this session.".into());
                        slot.clear_draft();
                    }
                } else if self.open_subtasks(cx) {
                    self.clear_active_draft();
                }
            }
            InputRoute::Shortcuts => {
                slot.clear_draft();
                self.shortcuts_reveal_generation += 1;
            }
            InputRoute::SideChat(prompt) => {
                if prompt.is_some() || slot.model.side_chats.is_empty() {
                    self.request_side_chat(prompt, None, true, cx);
                } else if self.open_side_chat_panel(cx) {
                    self.clear_active_draft();
                }
            }
            InputRoute::New => {
                // Clear the slash command in its origin, not in the new session.
                let origin = slot.id;
                if self.new_session(cx)
                    && let Some(slot) = self.slot_mut(origin)
                {
                    slot.clear_draft();
                    slot.dispatch_job_continuation();
                }
            }
            InputRoute::Resume => {
                slot.clear_draft();
                slot.dispatch_job_continuation();
                self.show_sessions = true;
                self.resume_reveal_generation += 1;
                self.refresh_sessions(cx);
            }
            InputRoute::Notice(notice) => slot.model.root.conversation.push_error(notice),
            InputRoute::Retained => {}
        }
        cx.notify();
    }
    fn clear_active_draft(&mut self) {
        if let Some(slot) = self.active_mut() {
            slot.clear_draft();
        }
    }

    fn dispatch_active_job_continuation(&mut self, cx: &mut Context<Self>) {
        if let Some(slot) = self.active_mut()
            && slot.dispatch_job_continuation()
        {
            self.ensure_tick(cx);
            cx.notify();
        }
    }

    fn dispatch_slot_queues_or_jobs(
        &mut self,
        id: SlotId,
        background: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_quitting() || self.pending_quit || (!background && self.capturing_dialog) {
            return false;
        }
        let Some(slot) = self.slot_mut(id).filter(|slot| slot.phase == Phase::Live) else {
            return false;
        };
        let mut dispatched = false;
        match slot.dispatch_side_chat_queues(background) {
            event_pump::QueueDispatchOutcome::Dispatched => dispatched = true,
            event_pump::QueueDispatchOutcome::None => {}
            event_pump::QueueDispatchOutcome::Disconnected => {
                self.runtime_disconnected(
                    id,
                    "The session engine is no longer available.".into(),
                    cx,
                );
                return false;
            }
        }
        match slot.dispatch_next_queued(background) {
            event_pump::QueueDispatchOutcome::Dispatched => dispatched = true,
            event_pump::QueueDispatchOutcome::None => {
                if slot.dispatch_job_continuation() {
                    dispatched = true;
                }
            }
            event_pump::QueueDispatchOutcome::Disconnected => {
                self.runtime_disconnected(
                    id,
                    "The session engine is no longer available.".into(),
                    cx,
                );
                return false;
            }
        }
        dispatched
    }

    pub(super) fn dispatch_active_queues_or_jobs(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.active_slot else {
            return;
        };
        if self.dispatch_slot_queues_or_jobs(id, false, cx) {
            self.ensure_tick(cx);
            cx.notify();
        }
    }

    pub(super) fn dispatch_all_queues(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<SlotId> = self
            .slots
            .iter()
            .filter(|slot| slot.phase == Phase::Live)
            .map(|slot| slot.id)
            .collect();
        let mut dispatched = false;
        for id in ids {
            let background = self.active_slot != Some(id);
            dispatched |= self.dispatch_slot_queues_or_jobs(id, background, cx);
        }
        if dispatched {
            self.ensure_tick(cx);
            cx.notify();
        }
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.pending_quit {
            self.cancel_quit(cx);
            return;
        }
        if self.capturing_dialog() {
            return;
        }
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.model.controls.models.is_open() && slot.model.controls.question.is_none() {
            self.close_model_picker(cx);
            return;
        }
        if slot.phase != Phase::Live || slot.cancelling {
            return;
        }
        if let Some(command) = slot.model.root.cancel() {
            slot.queue.pause(QueuePause::Cancelled);
            slot.cancelling = true;
            self.send(SessionCommand::Control(command), cx);
        }
    }
    pub fn select_mode(&mut self, mode: zevria_foundation::SessionMode, cx: &mut Context<Self>) {
        if self.capturing_dialog() {
            return;
        }
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase != Phase::Live
            || slot.model.controls.models.is_open()
            || slot.edit.is_active()
        {
            return;
        }
        if let Some(command) = slot.model.root.select_mode(mode) {
            self.send(SessionCommand::Manage(command), cx);
        }
    }
    pub fn plan_decision(
        &mut self,
        decision: zevria_workflow::PlanDecision,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.active_mut() else {
            return;
        };
        if slot.phase != Phase::Live
            || slot.edit.is_active()
            || slot.model.controls.models.is_open()
        {
            return;
        }
        if let Some(artifact) = slot.model.root.workflow.dialog_artifact() {
            let version = artifact.version;
            if let Some(command) = slot.model.root.resolve_plan(version, decision) {
                self.send(SessionCommand::Turn(command), cx);
            }
        }
    }
    pub fn answer_question(&mut self, dismiss: bool, cx: &mut Context<Self>) {
        if self.capturing_dialog() || self.pending_quit() {
            return;
        }
        let Some(slot) = self
            .active_mut()
            .filter(|slot| slot.phase == Phase::Live && !slot.cancelling)
        else {
            return;
        };
        let Some(form) = slot.model.controls.question.as_mut() else {
            return;
        };
        if let Some(response) = form.advance(dismiss) {
            let request_id = form.request.id.clone();
            self.send(
                SessionCommand::Control(ControlCommand::AnswerQuestion {
                    request_id,
                    response,
                }),
                cx,
            );
        }
        cx.notify();
    }
    pub fn refresh_sessions(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace().map(Path::to_owned) else {
            return;
        };
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        let generation = self.catalog_generation;
        let task = cx
            .background_executor()
            .spawn(async move { sessions::resumable(&catalog_workspace(&workspace), None) });
        self.catalog = Some(cx.spawn(async move |owner, cx| {
            let result = task.await;
            let _ = owner.update(cx, |this, cx| {
                if this.catalog_generation != generation || this.quit_requested {
                    return;
                }
                match result {
                    Ok(sessions) => {
                        this.sessions = sessions;
                        this.prune_catalog_for_live_slots();
                    }
                    Err(error) => {
                        if let Some(slot) = this.active_mut() {
                            slot.model
                                .root
                                .conversation
                                .push_error(format!("Couldn't load earlier sessions: {error:#}"));
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn prune_catalog_for_live_slots(&mut self) {
        let workspace = self.workspace().map(Path::to_owned);
        self.sessions.retain(|session| {
            !self.slots.iter().any(|slot| {
                slot.matches_transcript(&session.path)
                    || (workspace.as_ref() == Some(&slot.workspace)
                        && slot.model.session_id == session.id)
            })
        });
    }

    pub fn retry_config(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async {
            let config = Config::load().map_err(|e| format!("{e:#}"))?;
            let tokens = crate::ui::theme::prepare(&config).map_err(|e| format!("{e:#}"))?;
            Ok::<_, String>((config, tokens))
        });
        self.config_reload = Some(cx.spawn(async move |owner, cx| {
            let config = task.await;
            let _ = owner.update(cx, |this, cx| {
                match config {
                    Ok((config, tokens)) => {
                        if !cx.has_global::<LogGuard>() {
                            match zevria_foundation::logging::init_named(config.log(), LOG_FILE) {
                                Ok(guard) => cx.set_global(LogGuard(Some(guard))),
                                Err(error) => {
                                    this.config_error = Some(error.to_string());
                                    cx.notify();
                                    return;
                                }
                            }
                        }
                        crate::ui::theme::select(tokens, cx);
                        this.config = Some(Arc::new(config));
                        this.config_error = None;
                        this.start_initial(false, cx);
                    }
                    Err(error) => this.config_error = Some(error),
                }
                cx.notify();
            });
        }));
    }
    #[cfg(any(test, feature = "fixtures"))]
    pub fn fixture(
        sender: tokio::sync::mpsc::UnboundedSender<SessionCommand>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(Err("fixture".into()), Some(PathBuf::from("/tmp")), cx);
        this.config_error = None;
        this.active_slot = Some(this.fixture_add_slot(PathBuf::from("/tmp"), sender, cx));
        this
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub fn fixture_add_slot(
        &mut self,
        workspace: PathBuf,
        sender: tokio::sync::mpsc::UnboundedSender<SessionCommand>,
        cx: &mut Context<Self>,
    ) -> SlotId {
        let mut slot = self.allocate_slot(workspace);
        slot.phase = Phase::Live;
        slot.command = Some(sender);
        let id = slot.id;
        self.slots.push(slot);
        cx.notify();
        id
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub fn fixture_clear_workspace(&mut self) {
        assert!(
            self.slots
                .iter()
                .all(|slot| slot.running.is_none() && slot.startup_handle.is_none())
        );
        self.default_workspace = None;
        self.active_slot = None;
        self.slots.clear();
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub fn fixture_event(
        &mut self,
        event: impl Into<zevria_session_api::SessionUpdate>,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.active_slot {
            self.fixture_event_for(id, event, cx);
        }
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub fn fixture_event_for(
        &mut self,
        id: SlotId,
        event: impl Into<zevria_session_api::SessionUpdate>,
        cx: &mut Context<Self>,
    ) {
        self.apply_batch(id, [event.into()], cx);
    }
}

#[cfg(test)]
pub(crate) mod tests;
