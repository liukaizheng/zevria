//! Side Chat pane state and explicit quotations shared by native frontends.
use crate::{
    PaneScope, SessionModel,
    blocks::{PresentationBlockId, PresentationBlockKind, PresentationRole},
    conversation::HistoryEntry,
    draft::DraftSlot,
    edit::{EditState, RecallEdit},
    queue::{FollowUpQueue, QueuePause},
};
use zevria_content::{PromptBlock, PromptImage, UserPrompt};
use zevria_foundation::{
    ModelRole, SIDE_CHAT_ATTACHMENTS_BYTES, SIDE_CHAT_ATTACHMENTS_COUNT, SIDE_CHAT_EXCERPT_BYTES,
    SideChatDescriptor, SideChatId, SideChatReferenceAttachment, SideChatStatus,
    bound_side_chat_text,
};
use zevria_session_api::{
    SessionEvent, SideChatCommand, SideChatEvent, TranscriptEditTarget, TurnEvent,
};
use zevria_transcript::TranscriptItem;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SideChatDraft {
    pub text: String,
    pub images: Vec<PromptImage>,
    pub selections: zevria_foundation::PromptSelections,
}

/// The native textarea omits images. Track their UTF-8 boundaries through
/// each change, so edits on opposite sides of an image stay independent.
pub struct RecalledOrigin {
    prompt: UserPrompt,
    text: String,
    image_offsets: Vec<usize>,
    escaped_sigil: bool,
}

impl RecalledOrigin {
    fn prompt_text<'a>(&self, text: &'a str) -> &'a str {
        if self.escaped_sigil
            && let Some(literal) = text.strip_prefix(' ')
            && literal.starts_with(['/', '$'])
        {
            return literal;
        }
        text
    }

    fn offsets_for(&self, text: &str) -> Vec<usize> {
        let mut offsets = self.image_offsets.clone();
        if offsets.is_empty() || self.text == text {
            return offsets;
        }
        // A textarea change replaces the span between the common prefix and
        // suffix. A leading image stays first; a trailing image stays last.
        let prefix: usize = self
            .text
            .chars()
            .zip(text.chars())
            .take_while(|(a, b)| a == b)
            .map(|(c, _)| c.len_utf8())
            .sum();
        let suffix: usize = self.text[prefix..]
            .chars()
            .rev()
            .zip(text[prefix..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(c, _)| c.len_utf8())
            .sum();
        let old_end = self.text.len() - suffix;
        let new_end = text.len() - suffix;
        for offset in &mut offsets {
            if *offset == 0 || *offset < prefix {
                continue;
            }
            if *offset >= old_end {
                *offset = new_end + (*offset - old_end);
            } else if *offset > prefix {
                // A selection spanning the image has no visible marker. Keep
                // its relative position in the replacement, on a UTF-8 boundary.
                let relative = (*offset - prefix) * (new_end - prefix) / (old_end - prefix);
                *offset = text.floor_char_boundary(prefix + relative);
            }
        }
        offsets
    }

    pub fn text_changed(&mut self, text: &str) {
        if self.image_offsets.is_empty() {
            return;
        }
        let text = self.prompt_text(text);
        self.image_offsets = self.offsets_for(text);
        text.clone_into(&mut self.text);
    }
}

impl SideChatDraft {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.images.is_empty() && self.selections.is_empty()
    }

    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty() && self.images.is_empty() && self.selections.is_empty()
    }

    pub fn from_user_prompt(prompt: &UserPrompt) -> (Self, RecalledOrigin) {
        let mut text = prompt.text_projection();
        let mut image_offsets = Vec::new();
        let mut offset = 0;
        for block in prompt.blocks() {
            match block {
                PromptBlock::Text(value) => offset += value.len(),
                PromptBlock::Image(_) => image_offsets.push(offset),
            }
        }
        // Keep the textarea's literal escape if the user removes the leading image.
        let escaped_sigil = matches!(prompt.blocks().first(), Some(PromptBlock::Image(_)))
            && text.starts_with(['/', '$']);
        let origin = RecalledOrigin {
            prompt: prompt.clone(),
            text: text.clone(),
            image_offsets,
            escaped_sigil,
        };
        if escaped_sigil {
            text.insert(0, ' ');
        }
        let draft = Self {
            text,
            images: prompt.images().cloned().collect(),
            selections: prompt.selections().clone(),
        };
        (draft, origin)
    }

    pub fn to_user_prompt(&self, origin: Option<&RecalledOrigin>) -> UserPrompt {
        let mut text = self.text.as_str();
        let mut offsets = Vec::new();
        if let Some(origin) = origin
            && self
                .images
                .iter()
                .take(origin.image_offsets.len())
                .eq(origin.prompt.images())
        {
            text = origin.prompt_text(text);
            if self.images.len() == origin.image_offsets.len()
                && text == origin.prompt.text_projection()
            {
                return origin
                    .prompt
                    .clone()
                    .with_selections(self.selections.clone());
            }
            offsets = origin.offsets_for(text);
        }
        let mut blocks = Vec::new();
        let mut cursor = 0;
        for (index, image) in self.images.iter().enumerate() {
            // New attachments still go at the end of the draft.
            let offset = offsets.get(index).copied().unwrap_or(text.len());
            if cursor < offset {
                blocks.push(PromptBlock::Text(text[cursor..offset].into()));
            }
            blocks.push(PromptBlock::Image(image.clone()));
            cursor = offset;
        }
        if cursor < text.len() {
            blocks.push(PromptBlock::Text(text[cursor..].into()));
        }
        UserPrompt::new(blocks)
            .expect("desktop draft images come from a validated prompt and can only be removed")
            .with_selections(self.selections.clone())
    }
}

pub struct SideChatPane {
    pub descriptor: SideChatDescriptor,
    pub model: SessionModel,
    pub quoted_excerpt: Option<String>,
    pub draft: String,
    pub draft_images: Vec<PromptImage>,
    pub selections: zevria_foundation::PromptSelections,
    pub draft_generation: u64,
    /// Changes on replacement, not typing or attaching to the same draft.
    pub draft_epoch: u64,
    pub draft_slot: DraftSlot<SideChatDraft>,
    pub edit: EditState<SideChatDraft>,
    recalled: Option<(PresentationBlockId, RecalledOrigin)>,
    pub queue: FollowUpQueue<SideChatDraft>,
    pub cancelling: bool,
    pub awaiting_initial_turn: bool,
    pub error: Option<String>,
}

pub struct RestoredSidePane {
    pub descriptor: SideChatDescriptor,
    pub quoted_excerpt: Option<String>,
    pub items: Vec<TranscriptItem>,
}

impl SideChatPane {
    pub fn new(descriptor: SideChatDescriptor, quoted_excerpt: Option<String>) -> Self {
        let mut model = SessionModel::default();
        let role = match descriptor.forked_mode {
            zevria_foundation::SessionMode::Build => ModelRole::Build,
            zevria_foundation::SessionMode::Plan => ModelRole::Plan,
        };
        model.apply_selected_mode(descriptor.forked_mode);
        model.set_scope(PaneScope::SideChat {
            id: descriptor.id,
            role,
        });
        model
            .session
            .install_model(role, descriptor.forked_profile.clone(), None);
        model
            .session
            .install_reasoning(role, descriptor.forked_reasoning);
        model
            .session
            .install_service_tier(role, descriptor.forked_service_tier);
        Self {
            descriptor,
            model,
            quoted_excerpt,
            draft: String::new(),
            draft_images: Vec::new(),
            selections: Default::default(),
            draft_generation: 0,
            draft_epoch: 0,
            draft_slot: DraftSlot::default(),
            edit: EditState::default(),
            recalled: None,
            queue: FollowUpQueue::default(),
            cancelling: false,
            awaiting_initial_turn: false,
            error: None,
        }
    }

    pub fn restore(saved: RestoredSidePane) -> Self {
        let mut side = Self::new(saved.descriptor, saved.quoted_excerpt);
        side.model.conversation.restore(saved.items);
        side
    }

    pub fn banner(&self) -> String {
        let d = &self.descriptor;
        format!(
            "Forked from {} · {} turns · {}",
            d.forked_mode, d.inherited_turn_count, d.forked_profile
        )
    }

    pub fn is_running(&self) -> bool {
        self.awaiting_initial_turn
            || self.descriptor.status == SideChatStatus::Running
            || self.model.is_busy()
    }

    pub fn draft_content(&self) -> SideChatDraft {
        SideChatDraft {
            text: self.draft.clone(),
            images: self.draft_images.clone(),
            selections: self.selections.clone(),
        }
    }

    pub fn draft_is_empty(&self) -> bool {
        self.draft.is_empty() && self.draft_images.is_empty() && self.selections.is_empty()
    }

    pub fn replace_draft(&mut self, draft: SideChatDraft) {
        self.draft = draft.text;
        self.draft_images = draft.images;
        self.selections = draft.selections;
        self.draft_generation += 1;
        self.draft_epoch += 1;
    }

    pub fn edit_text(&mut self, text: String) {
        if let Some((_, origin)) = &mut self.recalled {
            origin.text_changed(&text);
        }
        self.draft = text;
        self.draft_generation += 1;
    }

    pub fn clear_draft(&mut self) {
        self.replace_draft(SideChatDraft::default());
    }

    pub fn can_begin_edit(&self) -> bool {
        !self.cancelling
            && !self.is_running()
            && !self.edit.is_awaiting_acceptance()
            && !self.model.conversation.has_executing_tool_calls()
            && !self.draft_slot.has_pending()
            && !self.queue.is_running_nonempty()
    }

    fn question(
        &self,
        index: usize,
        block: PresentationBlockId,
    ) -> Option<(UserPrompt, TranscriptEditTarget)> {
        let history = &self.model.conversation;
        let selection = history.selection_for_identity(index, block)?;
        let (prompt, target) = history.recallable_selection(selection)?;
        (matches!(target, TranscriptEditTarget::PromptOrdinal(_)) && !prompt.is_blank())
            .then_some((prompt, target))
    }

    pub fn recall(&mut self, index: usize, block: PresentationBlockId) -> bool {
        if !self.can_begin_edit() || self.edit.active_target_index() == Some(index) {
            return false;
        }
        let Some((prompt, target)) = self.question(index, block) else {
            return false;
        };
        if self.edit.is_recalling() {
            self.edit.switch_target(target, index);
        } else {
            self.edit.recall(RecallEdit {
                saved_input: self.draft_content(),
                target,
                target_index: index,
            });
        }
        let (draft, origin) = SideChatDraft::from_user_prompt(&prompt);
        self.recalled = Some((block, origin));
        self.replace_draft(draft);
        true
    }

    pub fn cancel_recall(&mut self) -> bool {
        let Some(recall) = self.edit.cancel_recall() else {
            return false;
        };
        self.recalled = None;
        self.replace_draft(recall.saved_input);
        true
    }

    pub fn stage_edit(&mut self) -> Option<SideChatCommand> {
        let (target, index) = self.edit.recalled_target()?;
        let (block, origin) = self.recalled.as_ref()?;
        if !self.can_begin_edit() {
            return None;
        }
        let text = self.draft_content().to_user_prompt(Some(origin));
        let command = self.model.edit_side_question(target, index, *block, text)?;
        self.edit.stage_submission();
        self.error = None;
        Some(command)
    }

    pub fn is_queue_mode(&self) -> bool {
        self.edit.is_none() && (self.is_running() || self.queue.is_running_nonempty())
    }

    pub fn queue_admits_dispatch(&self) -> bool {
        self.edit.is_none() && !self.is_running() && !self.draft_slot.has_pending()
    }

    pub fn can_send_queued_now(&self) -> bool {
        !self.queue.is_empty() && self.queue_admits_dispatch()
    }

    pub fn can_edit_queued(&self) -> bool {
        self.edit.is_none() && !self.queue.is_empty() && self.draft_is_empty()
    }

    pub fn restore_or_retain_staged_draft(&mut self) {
        if let Some(submitted) = self.draft_slot.take()
            && let Some(draft) = self.draft_slot.restore_or_retain(
                submitted.draft,
                submitted.generation,
                self.draft_generation,
                self.draft_is_empty(),
            )
        {
            self.replace_draft(draft);
        }
    }

    /// Whether this Side Chat has no turns, history, error, or unsent draft and
    /// can be discarded when the user leaves it.
    pub fn is_unused_empty(&self) -> bool {
        self.descriptor.turn_count == 0
            && self.descriptor.status == SideChatStatus::Idle
            && !self.is_running()
            && self.model.pending_prompt().is_none()
            && self.model.conversation.history().is_empty()
            && self.error.is_none()
            && self.draft.trim().is_empty()
            && self.draft_images.is_empty()
            && self.selections.is_empty()
            && self.queue.is_empty()
            && !self.draft_slot.has_pending()
    }

    pub fn apply(&mut self, event: SessionEvent) {
        self.model.retain_unsaved_partial(&event);
        let started = matches!(event, SessionEvent::Turn(TurnEvent::Started { .. }));
        let initial_error = self
            .awaiting_initial_turn
            .then(|| match &event {
                SessionEvent::Turn(TurnEvent::Rejected { error, .. }) => {
                    Some(crate::Settlement::Rejected(error.clone()))
                }
                SessionEvent::Turn(TurnEvent::Failed { error, .. }) => {
                    Some(crate::Settlement::Failed(error.clone()))
                }
                SessionEvent::Turn(TurnEvent::Cancelled { .. }) => {
                    Some(crate::Settlement::Cancelled)
                }
                _ => None,
            })
            .flatten();
        let reduction = self.model.reduce(event);
        if started && let Some(kind) = reduction.accepted {
            if kind.is_transcript_edit() {
                self.edit.accept();
                self.recalled = None;
                self.clear_draft();
            }
            self.awaiting_initial_turn = false;
            self.cancelling = false;
            self.draft_slot.accept();
            self.descriptor.turn_count =
                self.model.session.display_turn().expect("started prompt").0;
            self.descriptor.status = SideChatStatus::Running;
            self.error = None;
        }
        if let Some(settlement) = reduction.settled.map(|(_, s)| s).or(initial_error) {
            self.awaiting_initial_turn = false;
            self.cancelling = false;
            self.edit.reject();
            let reason = match settlement {
                crate::Settlement::Rejected(error) => (error, QueuePause::Rejected),
                crate::Settlement::Failed(error) => (error, QueuePause::Failed),
                _ => {
                    self.draft_slot.accept();
                    self.descriptor.status = SideChatStatus::Idle;
                    return;
                }
            };
            self.descriptor.status = SideChatStatus::Failed;
            self.error = Some(reason.0);
            if self.queue.paused().is_none() {
                self.queue.pause(reason.1);
            }
            self.restore_or_retain_staged_draft();
        }
    }

    pub fn stopped(&mut self, error: String) {
        self.awaiting_initial_turn = false;
        self.cancelling = false;
        self.descriptor.status = SideChatStatus::Failed;
        self.error = Some(error);
        self.model.stop_side_turn();
        self.edit.reject();
    }
}

pub fn apply_side_chat_event(panes: &mut Vec<SideChatPane>, event: SideChatEvent) {
    let id = match event {
        SideChatEvent::Created {
            descriptor,
            quoted_excerpt,
            awaiting_initial_turn,
            ..
        } => {
            let mut pane = SideChatPane::new(*descriptor, quoted_excerpt);
            pane.awaiting_initial_turn = awaiting_initial_turn;
            panes.push(pane);
            return;
        }
        SideChatEvent::CreateFailed { .. } => return,
        SideChatEvent::Session { id, .. }
        | SideChatEvent::Status { id, .. }
        | SideChatEvent::Failed { id, .. }
        | SideChatEvent::SubmitRejected { id, .. }
        | SideChatEvent::Unloaded { id } => id,
    };
    let Some(pane) = panes.iter_mut().find(|pane| pane.descriptor.id == id) else {
        return;
    };
    match event {
        SideChatEvent::Session { event, .. } => pane.apply(*event),
        SideChatEvent::Status { status, .. } => pane.descriptor.status = status,
        SideChatEvent::Failed { error, .. } => {
            if !pane.queue.is_paused() {
                pane.queue.pause(QueuePause::Failed);
            }
            pane.restore_or_retain_staged_draft();
            pane.stopped(error);
        }
        SideChatEvent::SubmitRejected { error, .. } => {
            if pane.model.active_turn_id().is_none() {
                if !pane.queue.is_paused() {
                    pane.queue.pause(QueuePause::Rejected);
                }
                pane.restore_or_retain_staged_draft();
                pane.stopped(error);
            }
        }
        SideChatEvent::Unloaded { .. } => {
            pane.descriptor.status = SideChatStatus::Idle;
            pane.model.session.observe_engine_idle();
        }
        _ => unreachable!(),
    }
}

pub fn new_side_chat(
    prompt: Option<UserPrompt>,
    quoted_excerpt: Option<String>,
) -> SideChatCommand {
    SideChatCommand::Create {
        request_id: SideChatId::random().to_string(),
        initial_prompt: prompt,
        quoted_excerpt,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatCompletionItem {
    pub label: String,
    pub insertion: String,
}

/// Locate a reference token at the caret, without hijacking normal file completion.
pub fn side_chat_query(text: &str, cursor: usize) -> Option<(&str, std::ops::Range<usize>)> {
    let before = text.get(..cursor)?;
    let start = before.rfind('@')?;
    if before[..start]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, '\\' | '_' | '.' | '@' | '-' | '+'))
    {
        return None;
    }
    let token = &text[start..];
    let rest = token.strip_prefix("@side")?;
    if cursor < start + "@side".len() {
        return None;
    }
    let mut end = start + "@side".len();
    if let Some(title) = rest.strip_prefix(':') {
        end += 1;
        end += title
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
            .map(char::len_utf8)
            .sum::<usize>();
        if let Some(turn) = text[end..].strip_prefix('#') {
            end += 1 + turn.bytes().take_while(u8::is_ascii_digit).count();
        }
    } else if rest
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        return None;
    }
    (cursor <= end).then_some((&text[start..cursor], start..end))
}

pub fn side_chat_reference_completions(
    panes: &[SideChatPane],
    query: &str,
) -> Vec<SideChatCompletionItem> {
    side_chat_completions_from(panes.iter().rev().map(|pane| &pane.descriptor), query)
}

pub fn side_chat_completions_from<'a>(
    descriptors: impl Iterator<Item = &'a SideChatDescriptor>,
    query: &str,
) -> Vec<SideChatCompletionItem> {
    let query = query
        .strip_prefix("@side:")
        .or_else(|| (query == "@side").then_some(""));
    let Some(query) = query else {
        return Vec::new();
    };
    let (query, turn) = query
        .split_once('#')
        .map_or((query, None), |(title, turn)| (title, Some(turn)));
    let query = query.to_lowercase();
    descriptors
        .filter(|descriptor| {
            descriptor.short_id.starts_with(&query)
                || descriptor
                    .short_id
                    .trim_start_matches("sc-")
                    .starts_with(&query)
                || descriptor.title.to_lowercase().contains(&query)
        })
        .take(8)
        .map(|descriptor| SideChatCompletionItem {
            label: descriptor.title.clone(),
            insertion: match turn.filter(|turn| !turn.is_empty()) {
                Some(turn) => format!("@side:{}#{turn}", descriptor.short_id),
                None => format!("@side:{}", descriptor.short_id),
            },
        })
        .collect()
}

/// One row per answer, grouped by the user's displayed turn ordinal. Only
/// assistant prose is reused; tool output and hidden reasoning aren't conclusions.
pub fn side_chat_answers(model: &SessionModel) -> Vec<(usize, String, String)> {
    let mut ordinal = 0;
    let mut question = String::new();
    let mut answers: Vec<(usize, String, String)> = Vec::new();
    for (index, row) in model.conversation.history().iter().enumerate() {
        let HistoryEntry::Conversation(entry) = row else {
            continue;
        };
        let is_user = entry
            .blocks
            .iter()
            .any(|block| block.role == Some(PresentationRole::User));
        if is_user {
            ordinal += 1;
        }
        let mut parts = entry
            .blocks
            .iter()
            .filter_map(|block| {
                let PresentationBlockKind::Text { text, .. } = &block.kind else {
                    return None;
                };
                (!text.trim().is_empty()
                    && matches!(
                        (is_user, block.role),
                        (true, Some(PresentationRole::User))
                            | (false, Some(PresentationRole::Assistant))
                    )
                    && (is_user || model.conversation.is_committed_answer(index, block.id)))
                .then_some(bound_side_chat_text(text, SIDE_CHAT_EXCERPT_BYTES))
            })
            .peekable();
        if is_user {
            question = parts.next().unwrap_or_default().to_owned();
        } else if ordinal != 0 && parts.peek().is_some() {
            let answer = parts.collect::<Vec<_>>().join("\n\n");
            if let Some((turn, _, last)) = answers.last_mut()
                && *turn == ordinal
            {
                *last = answer;
            } else {
                answers.push((ordinal, question.clone(), answer));
            }
        }
    }
    answers
}

pub fn format_quote_for_main(title: &str, answer: &str) -> String {
    let excerpt = bound_side_chat_text(answer, SIDE_CHAT_EXCERPT_BYTES);
    let body = excerpt
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "> Side Chat: {}\n>\n{body}\n\n",
        title.lines().next().unwrap_or_default()
    )
}

pub fn extract_side_chat_references(
    prompt: &UserPrompt,
    panes: &[SideChatPane],
) -> Vec<SideChatReferenceAttachment> {
    extract_side_chat_references_from(
        prompt,
        panes.iter().map(|pane| (&pane.descriptor, &pane.model)),
    )
}

pub fn extract_side_chat_references_from<'a>(
    prompt: &UserPrompt,
    panes: impl Iterator<Item = (&'a SideChatDescriptor, &'a SessionModel)> + Clone,
) -> Vec<SideChatReferenceAttachment> {
    let mut references: Vec<SideChatReferenceAttachment> = Vec::new();
    let mut remaining = SIDE_CHAT_ATTACHMENTS_BYTES;
    let text = prompt.text_projection();
    for (index, rest) in text.match_indices("@side:") {
        if text[..index]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '\\' | '_' | '.' | '@' | '-' | '+'))
        {
            continue;
        }
        let token: String = text[index + rest.len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '#'))
            .collect();
        if text[index + rest.len() + token.len()..].starts_with('@') {
            continue;
        }
        let token = token.to_ascii_lowercase();
        let (short, turn) = match token.split_once('#') {
            Some((short, turn)) => match turn.parse::<usize>() {
                Ok(turn) if turn > 0 => (short, Some(turn)),
                _ => continue,
            },
            None => (token.as_str(), None),
        };
        let prefix = short.strip_prefix("sc-").unwrap_or(short);
        if prefix.len() < 6 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let mut matches = panes.clone().filter(|(descriptor, _)| {
            descriptor
                .short_id
                .trim_start_matches("sc-")
                .starts_with(prefix)
        });
        let Some((descriptor, model)) = matches.next() else {
            continue;
        };
        if matches.next().is_some() {
            continue;
        }
        if references
            .iter()
            .any(|item| item.id == descriptor.id && item.turn_ordinal == turn)
        {
            continue;
        }
        let Some((_, question, answer)) = side_chat_answers(model)
            .into_iter()
            .rev()
            .find(|(ordinal, _, _)| turn.is_none_or(|turn| *ordinal == turn))
        else {
            continue;
        };
        let mut item = SideChatReferenceAttachment {
            id: descriptor.id,
            short_id: descriptor.short_id.clone(),
            title: descriptor.title.clone(),
            turn_ordinal: turn,
            question_preview: bound_side_chat_text(&question, 320).to_owned(),
            excerpt: String::new(),
        };
        item.excerpt = bound_side_chat_text(
            &answer,
            remaining
                .min(SIDE_CHAT_EXCERPT_BYTES)
                .saturating_sub(item.bytes()),
        )
        .into();
        if item.excerpt.is_empty() {
            continue;
        }
        remaining -= item.bytes();
        references.push(item);
        if references.len() == SIDE_CHAT_ATTACHMENTS_COUNT {
            break;
        }
    }
    references
}

pub fn selected_side_chat(panes: &[SideChatPane], id: SideChatId) -> Option<&SideChatPane> {
    panes.iter().find(|pane| pane.descriptor.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zevria_foundation::{ModelProfileRef, RequestBehavior, SessionMode};

    #[test]
    fn side_chat_commands_bypass_root_busy_admission() {
        let mut workspace = crate::workspace::WorkspaceModel::default();
        assert!(
            workspace
                .root
                .submit("root turn".into(), RequestBehavior::Standard)
                .is_some()
        );
        assert!(workspace.root.is_busy());
        assert!(
            matches!(workspace.route_prompt(&"/btw while busy".into(), false),
            crate::workspace::InputRoute::SideChat(Some(prompt)) if prompt.text_projection() == "while busy")
        );
        assert!(matches!(
            workspace.route_prompt(&"/side".into(), false),
            crate::workspace::InputRoute::SideChat(None)
        ));
        assert!(workspace.root.is_busy());
    }

    #[test]
    fn references_project_identically_on_acceptance_and_restore() {
        use zevria_foundation::message::Message;
        use zevria_foundation::{RequestMetadata, TurnId};
        let id = SideChatId::random();
        let reference = SideChatReferenceAttachment {
            id,
            short_id: id.short(),
            title: "Replay check".into(),
            turn_ordinal: Some(1),
            question_preview: "Which prefix?".into(),
            excerpt: "The inherited prefix.".into(),
        };
        let message = Message::user(format!("See @side:{}#1", id.short()));
        let mut live = SessionModel::default();
        live.reduce(SessionEvent::Turn(TurnEvent::Started {
            turn_id: TurnId::new(1),
            message: message.clone(),
            mode: SessionMode::Build,
            selections: Default::default(),
            references: vec![reference.clone()],
        }));
        let saved = TranscriptItem::RequestPrompt {
            references: zevria_transcript::ReferencedPrompt::new(&message, vec![reference.clone()])
                .unwrap(),
            message,
            request: RequestMetadata::new(RequestBehavior::Standard),
        };
        let mut restored = SessionModel::default();
        restored.conversation.restore(vec![saved]);
        for model in [live, restored] {
            let Some(HistoryEntry::Conversation(entry)) = model.conversation.entry(0) else {
                panic!("user row")
            };
            assert_eq!(entry.references, std::slice::from_ref(&reference));
            assert_eq!(
                entry.blocks.len(),
                1,
                "references are not editable transcript blocks"
            );
        }
    }

    #[test]
    fn completion_replaces_a_whole_unicode_token_and_keeps_an_explicit_turn() {
        let id = SideChatId::random();
        let descriptor = SideChatDescriptor {
            id,
            short_id: id.short(),
            title: "缓存_检查 Cache".into(),
            forked_mode: SessionMode::Build,
            forked_profile: ModelProfileRef::new("test", "root"),
            forked_reasoning: zevria_foundation::ReasoningLevel::Medium,
            forked_service_tier: None,
            inherited_turn_count: 0,
            turn_count: 12,
            status: SideChatStatus::Idle,
        };
        let token = "@side:缓存_检查#12";
        let text = format!("See {token}, please");
        let (query, range) = side_chat_query(&text, 4 + "@side:缓存_".len()).unwrap();
        assert_eq!(query, "@side:缓存_");
        assert_eq!(&text[range], token);
        let matches = side_chat_completions_from([&descriptor].into_iter(), token);
        assert_eq!(matches[0].insertion, format!("@side:{}#12", id.short()));
        assert!(side_chat_query("@sidekick", "@side".len()).is_none());
    }

    #[test]
    fn side_chat_reference_matching_is_explicit_and_deduplicates() {
        let id = SideChatId::random();
        let mut pane = SideChatPane::new(
            SideChatDescriptor {
                id,
                short_id: id.short(),
                title: "Fixture".into(),
                forked_mode: SessionMode::Build,
                forked_profile: ModelProfileRef::new("test", "root"),
                forked_reasoning: zevria_foundation::ReasoningLevel::Medium,
                forked_service_tier: None,
                inherited_turn_count: 0,
                turn_count: 1,
                status: SideChatStatus::Idle,
            },
            None,
        );
        use zevria_foundation::message::Message;
        pane.model.conversation.restore(vec![
            TranscriptItem::Message(Message::user("question")),
            TranscriptItem::Message(Message::assistant("conclusion")),
        ]);
        let id = pane.descriptor.short_id.clone();
        let prompt = format!(
            "See @side:{id} twice: @side:{id}; literal \\@side:{id}#1 and a@side:{id}#1 and @side:{id}#1@example.com"
        );
        let references = extract_side_chat_references(&prompt.into(), &[pane]);
        assert_eq!(references.len(), 1);
        assert_eq!(references[0].excerpt, "conclusion");
        assert_eq!(references[0].turn_ordinal, None);
    }

    #[test]
    fn edited_text_keeps_recalled_images_between_their_text_blocks() {
        let image = PromptBlock::Image(PromptImage::from_rgba(1, 1, &[0, 1, 2, 255]).unwrap());
        let text = |s: &str| PromptBlock::Text(s.into());
        let prompt = UserPrompt::new(vec![text("before"), image.clone(), text("after")]).unwrap();
        let (mut draft, mut origin) = SideChatDraft::from_user_prompt(&prompt);
        draft.text.push('!');
        assert_eq!(
            draft.to_user_prompt(Some(&origin)).blocks(),
            &[text("before"), image.clone(), text("after!")]
        );

        // The editor reports a sequence of replacements, not one final diff.
        for value in ["beforeafter!", "前文after!", "前文后文"] {
            origin.text_changed(value);
            draft.text = value.into();
        }
        assert_eq!(
            draft.to_user_prompt(Some(&origin)).blocks(),
            &[text("前文"), image.clone(), text("后文")]
        );

        let prompt = UserPrompt::new(vec![image.clone(), text("/literal"), image.clone()]).unwrap();
        let (mut draft, origin) = SideChatDraft::from_user_prompt(&prompt);
        draft.text.push('!');
        assert_eq!(
            draft.to_user_prompt(Some(&origin)).blocks(),
            &[image.clone(), text("/literal!"), image]
        );
    }

    #[test]
    fn side_edit_preserves_attachments_queue_and_reference_snapshots() {
        use crate::queue::{QueuedFollowUp, QueuedWork};
        use zevria_foundation::{TurnId, message::Message};
        let id = SideChatId::random();
        let mut pane = SideChatPane::new(
            SideChatDescriptor {
                id,
                short_id: id.short(),
                title: "original title".into(),
                forked_mode: SessionMode::Build,
                forked_profile: ModelProfileRef::new("test", "root"),
                forked_reasoning: zevria_foundation::ReasoningLevel::Medium,
                forked_service_tier: None,
                inherited_turn_count: 4,
                turn_count: 0,
                status: SideChatStatus::Idle,
            },
            Some("excerpt".into()),
        );
        let image = PromptImage::from_rgba(1, 1, &[0, 1, 2, 255]).unwrap();
        let mut files = zevria_foundation::PromptSelections::default();
        files
            .push_file(zevria_foundation::FileSelectionReference {
                path: "file.rs".into(),
                start_line: 1,
                end_line: 1,
                start_column: None,
                end_column: None,
                excerpt: "line".into(),
            })
            .unwrap();
        files
            .push_conversation(zevria_foundation::ConversationSelection {
                excerpt: "original answer".into(),
            })
            .unwrap();
        let middle = UserPrompt::new(vec![
            PromptBlock::Text("before".into()),
            PromptBlock::Image(image.clone()),
            PromptBlock::Text("after".into()),
        ])
        .unwrap()
        .with_selections(files.clone());
        let start = |n, prompt: &UserPrompt| {
            SessionEvent::Turn(TurnEvent::Started {
                turn_id: TurnId::new(n),
                mode: SessionMode::Build,
                message: prompt.to_message(),
                selections: prompt.selections().clone(),
                references: vec![],
            })
        };
        let finish = |pane: &mut SideChatPane, n, text: &str| {
            let turn_id = TurnId::new(n);
            pane.apply(SessionEvent::Turn(TurnEvent::ModelCallStarted {
                turn_id,
                call: 1,
            }));
            pane.apply(SessionEvent::Turn(TurnEvent::Completed {
                turn_id,
                message: Message::assistant(text),
                attempt_id: None,
            }));
        };
        let only_image = UserPrompt::new(vec![PromptBlock::Image(image.clone())]).unwrap();
        for (n, prompt, answer) in [
            (1, only_image.clone(), "A"),
            (2, middle.clone(), "B"),
            (3, "last".into(), "C"),
        ] {
            pane.apply(start(n, &prompt));
            finish(&mut pane, n, answer);
        }
        let lookup = |p: &SideChatPane| {
            extract_side_chat_references(
                &format!("@side:{}#2", id.short()).into(),
                std::slice::from_ref(p),
            )
        };
        let snapshot = lookup(&pane);
        assert_eq!(snapshot[0].excerpt, "B");
        let block = |index| {
            pane.model
                .conversation
                .selection_identity(
                    pane.model
                        .conversation
                        .message_recall_selection(index)
                        .unwrap(),
                )
                .unwrap()
        };
        let (a, b) = (block(0), block(2));
        let draft = SideChatDraft {
            text: "saved".into(),
            images: vec![image],
            selections: files,
        };
        pane.replace_draft(draft.clone());
        pane.queue
            .push(QueuedFollowUp::new(
                draft.clone(),
                QueuedWork::Message {
                    text: "queued".into(),
                    behavior: RequestBehavior::SideChat,
                },
                SessionMode::Build,
            ))
            .unwrap();
        pane.queue.pause(QueuePause::Cancelled);
        assert!(!pane.recall(1, b));
        assert!(pane.recall(0, a));
        assert_eq!(pane.draft_content().to_user_prompt(None), only_image);
        assert!(pane.recall(2, b));
        assert!(pane.cancel_recall());
        assert_eq!(pane.draft_content(), draft);
        assert!(pane.recall(2, b));
        assert!(!pane.queue_admits_dispatch() && !pane.can_edit_queued());
        assert_eq!(
            pane.stage_edit(),
            Some(SideChatCommand::Edit {
                id,
                prompt_ordinal: 1,
                text: middle
            })
        );
        pane.stopped("offline".into());
        assert!(pane.edit.is_recalling());
        pane.draft = "$literal".into();
        let Some(SideChatCommand::Edit { text, .. }) = pane.stage_edit() else {
            panic!("retry")
        };
        assert_eq!(text.selections(), &draft.selections);
        assert_eq!(lookup(&pane), snapshot);
        pane.apply(start(1, &text));
        assert!(pane.edit.is_none() && pane.draft_is_empty());
        assert_eq!(pane.descriptor.turn_count, 2);
        assert!(lookup(&pane).is_empty());
        assert!(!pane.recall(0, a));
        finish(&mut pane, 1, "revised");
        assert_eq!(lookup(&pane)[0].excerpt, "revised");
        assert_eq!(snapshot[0].excerpt, "B");
        assert_eq!(pane.queue.len(), 1);
        assert_eq!(pane.queue.paused(), Some(QueuePause::Cancelled));
        assert!(!pane.recall(2, b));
    }

    #[test]
    fn unused_empty_side_chat_preserves_drafts_errors_and_turns() {
        let id = SideChatId::random();
        let make = |excerpt| {
            SideChatPane::new(
                SideChatDescriptor {
                    id,
                    short_id: id.short(),
                    title: "New side chat".into(),
                    forked_mode: SessionMode::Build,
                    forked_profile: ModelProfileRef::new("test", "root"),
                    forked_reasoning: zevria_foundation::ReasoningLevel::Medium,
                    forked_service_tier: None,
                    inherited_turn_count: 2,
                    turn_count: 0,
                    status: SideChatStatus::Idle,
                },
                excerpt,
            )
        };

        let mut pane = make(Some("quoted excerpt".into()));
        assert!(pane.is_unused_empty());

        pane.draft = "   \n\t ".into();
        assert!(pane.is_unused_empty());

        pane.draft = "draft question".into();
        assert!(!pane.is_unused_empty());
        pane.draft.clear();
        assert!(pane.is_unused_empty());

        pane.draft_images
            .push(PromptImage::from_rgba(1, 1, &[10, 20, 30, 255]).unwrap());
        assert!(!pane.is_unused_empty());
        pane.draft_images.clear();
        assert!(pane.is_unused_empty());

        pane.awaiting_initial_turn = true;
        assert!(!pane.is_unused_empty());
        pane.awaiting_initial_turn = false;

        pane.error = Some("failed".into());
        assert!(!pane.is_unused_empty());
        pane.error = None;

        pane.descriptor.status = SideChatStatus::Failed;
        assert!(!pane.is_unused_empty());
        pane.descriptor.status = SideChatStatus::Idle;

        pane.descriptor.turn_count = 1;
        assert!(!pane.is_unused_empty());
        pane.descriptor.turn_count = 0;

        pane.model
            .conversation
            .push_error("conversation notice".into());
        assert!(!pane.is_unused_empty());
    }

    #[test]
    fn side_chat_draft_slot_and_queue_preserve_in_progress_drafts() {
        use crate::queue::{QueuedFollowUp, QueuedWork};
        use zevria_foundation::TurnId;
        use zevria_foundation::message::Message;

        let id = SideChatId::random();
        let mut pane = SideChatPane::new(
            SideChatDescriptor {
                id,
                short_id: id.short(),
                title: "Queue pane".into(),
                forked_mode: SessionMode::Build,
                forked_profile: ModelProfileRef::new("test", "root"),
                forked_reasoning: zevria_foundation::ReasoningLevel::Medium,
                forked_service_tier: None,
                inherited_turn_count: 1,
                turn_count: 0,
                status: SideChatStatus::Idle,
            },
            None,
        );

        // Enqueued items prevent discarding the empty pane.
        pane.queue
            .push(QueuedFollowUp::new(
                SideChatDraft {
                    text: "queued follow-up".into(),
                    ..Default::default()
                },
                QueuedWork::Message {
                    text: "queued follow-up".into(),
                    behavior: RequestBehavior::SideChat,
                },
                SessionMode::Build,
            ))
            .unwrap();
        assert!(!pane.is_unused_empty());
        pane.queue.clear();
        assert!(pane.is_unused_empty());

        // Submit stages the draft; typing a newer draft before TurnEvent::Started
        // is NOT wiped out when the turn starts.
        pane.replace_draft(SideChatDraft {
            text: "first question".into(),
            ..Default::default()
        });
        assert!(
            pane.model
                .submit_in_mode(
                    "first question".into(),
                    RequestBehavior::SideChat,
                    SessionMode::Build
                )
                .is_some()
        );
        let staged = pane.draft_content();
        pane.clear_draft();
        pane.draft_slot.stage(staged, pane.draft_generation);
        assert!(!pane.is_unused_empty());

        pane.replace_draft(SideChatDraft {
            text: "typing second while pending".into(),
            ..Default::default()
        });
        pane.apply(SessionEvent::Turn(TurnEvent::Started {
            turn_id: TurnId::new(1),
            message: Message::user("first question"),
            mode: SessionMode::Build,
            selections: Default::default(),
            references: Vec::new(),
        }));
        assert!(!pane.draft_slot.has_pending());
        assert_eq!(pane.draft, "typing second while pending");

        // Complete turn and verify EngineIdle restores quiescence.
        pane.apply(SessionEvent::Turn(TurnEvent::Completed {
            turn_id: TurnId::new(1),
            message: Message::assistant("answer"),
            attempt_id: None,
        }));
        assert!(!pane.model.session.is_quiescent());
        pane.apply(SessionEvent::EngineIdle);
        assert!(pane.model.session.is_quiescent());

        // SubmitRejected pauses the queue and retains the staged draft in recovery
        // when the user already typed a newer draft.
        pane.queue
            .push(QueuedFollowUp::new(
                SideChatDraft {
                    text: "queued third".into(),
                    ..Default::default()
                },
                QueuedWork::Message {
                    text: "queued third".into(),
                    behavior: RequestBehavior::SideChat,
                },
                SessionMode::Build,
            ))
            .unwrap();
        assert!(
            pane.model
                .submit_in_mode(
                    "second question".into(),
                    RequestBehavior::SideChat,
                    SessionMode::Build
                )
                .is_some()
        );
        pane.draft_slot.stage(
            SideChatDraft {
                text: "second question".into(),
                ..Default::default()
            },
            pane.draft_generation,
        );
        let mut panes = vec![pane];
        apply_side_chat_event(
            &mut panes,
            SideChatEvent::SubmitRejected {
                id,
                error: "All Side Chat slots are busy.".into(),
            },
        );
        let pane = &panes[0];
        assert_eq!(pane.queue.paused(), Some(QueuePause::Rejected));
        assert_eq!(pane.draft, "typing second while pending");
        assert_eq!(pane.draft_slot.recovery().len(), 1);
        assert_eq!(pane.draft_slot.recovery()[0].text, "second question");
        assert!(pane.model.session.is_quiescent());
    }
}
