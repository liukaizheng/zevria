//! Submission, transcript edit, and Plan operation admission.
use super::*;
use crate::clipboard::ClipboardResult;
use zevria_session_api::TurnCommand;

const RECALL_COMMAND_NOTICE: &str =
    "Built-in commands cannot replace transcript items; cancel the recall to run the command.";

impl App {
    pub(super) fn submit(&mut self) -> Option<UiAction> {
        if self.composer.is_paste_pending() {
            return None;
        }
        let editing_side =
            matches!(self.model.scope(), PaneScope::SideChat { .. }) && !self.edit.is_none();
        if !editing_side
            && zevria_presentation::file_view::open_command(self.composer.text()).is_some()
        {
            self.show_quotes(true);
            return None;
        }
        if !self.composer.file_selections().is_empty() {
            if self.pane.is_worker()
                || !(self.pane.is_root()
                    || matches!(self.model.scope(), PaneScope::SideChat { .. }))
            {
                self.push_error(
                    "This destination cannot send file quotes. Remove them first.".into(),
                );
                return None;
            }
            if self.composer.prompt().is_blank() {
                self.push_error("Add a question or image to send your quotes.".into());
                return None;
            }
        }
        if self.pane.is_worker() {
            return self.submit_worker();
        }
        if let PaneScope::SideChat { id, role } = self.model.scope() {
            if self.side_starting || self.engine_stopped {
                return None;
            }
            let text = self.composer.prompt();
            if editing_side {
                let recall = self.edit.recalling()?;
                let command = self.model.edit_side_question(
                    recall.target.clone(),
                    recall.target_index,
                    recall.target_block?,
                    text,
                )?;
                self.after_admission();
                self.edit.stage_submission();
                self.stage_draft();
                return Some(UiAction::Session(
                    zevria_session_api::SessionCommand::Control(
                        zevria_session_api::ControlCommand::SideChat(command),
                    ),
                ));
            }
            let mode = if role == ModelRole::Plan {
                SessionMode::Plan
            } else {
                SessionMode::Build
            };
            self.model.submit_in_mode(
                text.clone(),
                zevria_foundation::RequestBehavior::SideChat,
                mode,
            )?;
            self.after_admission();
            self.stage_draft();
            return Some(UiAction::Session(
                zevria_session_api::SessionCommand::Control(
                    zevria_session_api::ControlCommand::SideChat(
                        zevria_session_api::SideChatCommand::Submit { id, text },
                    ),
                ),
            ));
        }
        if !self.pane.is_root() {
            return None;
        }
        if self.composer.is_blank() {
            return self.send_queued_now();
        }
        // Local overlays and Side Chat are admitted before busy/queue gates.
        let classified = self.composer.classify();
        if let Ok(ClassifiedInput::SideChat(prompt)) = classified {
            if self.edit.is_recalling() {
                self.push_error(RECALL_COMMAND_NOTICE.into());
                return None;
            }
            self.composer.clear();
            if prompt
                .as_ref()
                .is_some_and(|p| !p.has_images() && p.text_projection() == "--clip")
            {
                return Some(UiAction::ReadSideChatExcerpt);
            }
            return Some(UiAction::OpenSideChat {
                prompt,
                excerpt: None,
            });
        }
        if let Ok(ClassifiedInput::Builtin(
            command @ (SlashCommand::Jobs
            | SlashCommand::Subtasks
            | SlashCommand::Mcp
            | SlashCommand::Shortcuts),
        )) = classified
        {
            return self.submit_nonqueued(ClassifiedInput::Builtin(command));
        }
        if let Ok(ClassifiedInput::Builtin(
            command @ (SlashCommand::Model | SlashCommand::ModelSession),
        )) = classified
        {
            return self.submit_classified_fresh(ClassifiedInput::Builtin(command));
        }
        let queueable = matches!(
            self.capabilities().queue_work,
            Ok(()) | Err(crate::input::DisabledReason::QueueFull)
        );
        if self.model.session.is_busy() && !queueable {
            return None;
        }
        let classified = match classified {
            Ok(classified) => classified,
            Err(error) => {
                self.push_error(error.to_string());
                return None;
            }
        };
        if queueable {
            let work = match classified {
                ClassifiedInput::Message(text) => QueuedWork::Message {
                    text,
                    behavior: zevria_foundation::RequestBehavior::Standard,
                },
                ClassifiedInput::Orchestrate(text) => QueuedWork::Message {
                    text,
                    behavior: zevria_foundation::RequestBehavior::Orchestrate,
                },
                ClassifiedInput::Skill { name, args } => QueuedWork::Skill { name, args },
                other => return self.submit_nonqueued(other),
            };
            return self.enqueue_composer(work);
        }
        self.submit_nonqueued(classified)
    }

    fn submit_nonqueued(&mut self, classified: ClassifiedInput) -> Option<UiAction> {
        if self.model.session.is_busy()
            && !matches!(
                classified,
                ClassifiedInput::Builtin(
                    SlashCommand::Jobs
                        | SlashCommand::Subtasks
                        | SlashCommand::Mcp
                        | SlashCommand::Shortcuts
                )
            )
        {
            return None;
        }
        if !matches!(classified, ClassifiedInput::Builtin(_)) && !self.can_submit_work() {
            return None;
        }
        if self.edit.is_recalling() {
            let replacement = match classified {
                ClassifiedInput::Message(text) => TranscriptEditReplacement::Message {
                    references: Vec::new(),
                    text,
                    mode: self.model.session.next_mode(),
                    behavior: zevria_foundation::RequestBehavior::Standard,
                },
                ClassifiedInput::Orchestrate(text) => TranscriptEditReplacement::Message {
                    references: Vec::new(),
                    text,
                    mode: self.model.session.next_mode(),
                    behavior: zevria_foundation::RequestBehavior::Orchestrate,
                },
                ClassifiedInput::Skill { name, args } => TranscriptEditReplacement::Skill {
                    name,
                    args,
                    mode: self.model.session.next_mode(),
                },
                ClassifiedInput::Ensemble { workflow, prompt } => {
                    TranscriptEditReplacement::Ensemble { workflow, prompt }
                }
                ClassifiedInput::Builtin(_)
                | ClassifiedInput::SideChat(_)
                | ClassifiedInput::McpPrompt { .. } => {
                    self.push_error(RECALL_COMMAND_NOTICE.into());
                    return None;
                }
            };
            return self.begin_transcript_edit(replacement);
        }
        self.submit_classified_fresh(classified)
    }

    pub(super) fn submit_classified_fresh(
        &mut self,
        classified: ClassifiedInput,
    ) -> Option<UiAction> {
        use zevria_presentation::workspace::{InputRoute, admit_work};
        if matches!(
            classified,
            ClassifiedInput::Builtin(
                SlashCommand::ReviewImplementation | SlashCommand::FixImplementation
            )
        ) && self.queue.len() > 0
        {
            self.push_error("Clear or send queued follow-ups before switching sessions.".into());
            return None;
        }
        match classified {
            ClassifiedInput::SideChat(prompt) => Some(UiAction::OpenSideChat {
                prompt,
                excerpt: None,
            }),
            work @ (ClassifiedInput::Message(_)
            | ClassifiedInput::Orchestrate(_)
            | ClassifiedInput::McpPrompt { .. }
            | ClassifiedInput::Skill { .. }
            | ClassifiedInput::Ensemble { .. }
            | ClassifiedInput::Builtin(
                SlashCommand::Compact
                | SlashCommand::ReviewImplementation
                | SlashCommand::FixImplementation,
            )) => {
                let mode = self.mcp_mode();
                let (command, authored) = match admit_work(
                    &mut self.model,
                    work,
                    zevria_foundation::RequestBehavior::Standard,
                    mode,
                ) {
                    InputRoute::Prompt(command) => (*command, true),
                    InputRoute::Control(command) => (*command, false),
                    InputRoute::Notice(notice) => {
                        self.push_error(notice);
                        return None;
                    }
                    _ => return None,
                };
                self.after_admission();
                if authored {
                    if matches!(
                        &command,
                        zevria_session_api::SessionCommand::Turn(
                            TurnCommand::Submit { .. } | TurnCommand::RevisePlanWithMessage { .. }
                        )
                    ) {
                        self.view.invalidate_rendered_geometry();
                    }
                    self.stage_draft();
                    self.queue.resume();
                } else {
                    self.composer.clear();
                }
                Some(UiAction::Session(command))
            }
            ClassifiedInput::Builtin(SlashCommand::Build) => {
                self.begin_mode_selection(SessionMode::Build, true)
            }
            ClassifiedInput::Builtin(SlashCommand::Plan) => {
                self.begin_mode_selection(SessionMode::Plan, true)
            }
            ClassifiedInput::Builtin(SlashCommand::Implement) => {
                self.implement_submitted_plan(PlanDecision::Implement)
            }
            ClassifiedInput::Builtin(
                command @ (SlashCommand::Model | SlashCommand::ModelSession),
            ) => {
                if self.edit.is_recalling() {
                    self.push_error(RECALL_COMMAND_NOTICE.into());
                    return None;
                }
                if !self.model_picker_available() || !self.composer.file_selections().is_empty() {
                    return None;
                }
                self.composer.clear();
                Some(UiAction::RunCommand(command))
            }
            ClassifiedInput::Builtin(command) => {
                if self.queue.len() > 0
                    && matches!(command, SlashCommand::New | SlashCommand::Resume)
                {
                    self.push_error(
                        "Clear or send queued follow-ups before replacing the session.".into(),
                    );
                    return None;
                }
                self.composer.clear();
                Some(UiAction::RunCommand(command))
            }
        }
    }

    fn enqueue_composer(&mut self, work: QueuedWork) -> Option<UiAction> {
        let item = QueuedFollowUp::new(
            self.composer.snapshot(),
            work,
            self.model.session.next_mode(),
        );
        if self.queue.push(item).is_err() {
            self.push_error(format!("Follow-up queue is full (maximum {MAX_QUEUED_FOLLOW_UPS}). Edit or clear queued items first."));
            return None;
        }
        self.composer.clear();
        self.close_composer_edit_group();
        self.interaction.enter_normal();
        self.view.jump_bottom();
        self.view.invalidate_rendered_geometry();
        None
    }

    fn queue_admits_dispatch(&self) -> bool {
        self.pane.is_root()
            && !self.model.session.is_busy()
            && !matches!(
                self.model.workflow.snapshot(),
                zevria_workflow::PlanWorkflowState::Ready { .. }
            )
            && self.model.workflow.dialog().is_none()
            && self.edit.is_none()
            && !self.drafts.has_pending()
    }

    /// Automatic dispatch waits until every event from the preceding work is reduced.
    pub(crate) fn dispatch_next_queued(&mut self) -> Option<UiAction> {
        if self.queue.len() == 0
            || !self.queue_admits_dispatch()
            || self.queue.is_paused()
            || !self.model.session.is_quiescent()
        {
            return None;
        }
        if self.queue.front()?.mode != self.model.session.next_mode() {
            self.queue.pause(QueuePause::ModeChanged);
            self.view.invalidate_rendered_geometry();
            return None;
        }
        self.dispatch_queue_head()
    }

    pub(crate) fn dispatch_job_continuation(&mut self) -> Option<UiAction> {
        if self.queue.len() != 0
            || !self.composer.is_empty()
            || self.composer.is_paste_pending()
            || !self.queue_admits_dispatch()
        {
            return None;
        }
        let TurnCommand::ContinueAfterJobs { mode } = self.model.continue_after_jobs()? else {
            unreachable!("job continuation admission")
        };
        self.after_admission();
        Some(UiAction::Session(zevria_session_api::SessionCommand::Turn(
            TurnCommand::ContinueAfterJobs { mode },
        )))
    }

    fn dispatch_queue_head(&mut self) -> Option<UiAction> {
        let item = self.queue.pop_front()?;
        let command = match item.work.clone() {
            QueuedWork::Message { text, behavior } => {
                self.model.submit_in_mode(text, behavior, item.mode)
            }
            QueuedWork::Skill { name, args } => {
                self.model.invoke_skill_in_mode(name, args, item.mode)
            }
        };
        let Some(command) = command else {
            self.queue.push_front(item);
            return None;
        };
        self.drafts
            .stage_detached(item.draft, self.composer.generation());
        self.view.invalidate_rendered_geometry();
        Some(match command {
            TurnCommand::Submit {
                text,
                mode,
                behavior,
                references,
            } => UiAction::Session(zevria_session_api::SessionCommand::Turn(
                TurnCommand::Submit {
                    text,
                    mode,
                    behavior,
                    references,
                },
            )),
            TurnCommand::InvokeSkill { name, args, mode } => {
                UiAction::Session(zevria_session_api::SessionCommand::Turn(
                    TurnCommand::InvokeSkill { name, args, mode },
                ))
            }
            _ => unreachable!("queued admission only submits prompts and skills"),
        })
    }

    pub(super) fn can_send_queued(&self) -> bool {
        self.composer.is_blank() && self.queue.len() > 0 && self.queue_admits_dispatch()
    }

    pub(super) fn send_queued_now(&mut self) -> Option<UiAction> {
        if !self.can_send_queued() {
            return None;
        }
        self.queue.resume();
        let action = self.dispatch_queue_head()?;
        self.interaction.enter_normal();
        self.interaction.clear_chords();
        self.view.jump_bottom();
        Some(action)
    }

    pub(super) fn can_edit_queued(&self) -> bool {
        self.pane.is_root()
            && self.queue.len() > 0
            && self.can_edit_draft()
            && self.composer.is_empty()
            && self.edit.is_none()
    }

    pub(super) fn edit_newest_queued(&mut self) {
        if !self.can_edit_queued() {
            return;
        }
        let item = self.queue.pop_back().expect("nonempty queue");
        self.composer.restore(item.draft);
        self.interaction.enter_insert();
        self.interaction.clear_chords();
        self.view.set_composer_scroll(0);
        self.view.invalidate_rendered_geometry();
    }

    pub(super) fn can_clear_queue(&self) -> bool {
        let owner = self.surface().id.kind;
        self.pane.is_root()
            && !self.model.session.is_busy()
            && self.queue.len() > 0
            && matches!(
                owner,
                SurfaceKind::Transcript
                    | SurfaceKind::Selection
                    | SurfaceKind::Composer
                    | SurfaceKind::Completion
            )
            && !(matches!(owner, SurfaceKind::Composer | SurfaceKind::Completion)
                && !self.composer.is_empty())
    }

    pub(super) fn stage_draft(&mut self) {
        self.drafts.stage(&mut self.composer);
        self.close_composer_edit_group();
        self.interaction.enter_normal();
    }

    pub(super) fn restore_rejected_draft(&mut self) {
        self.drafts.reject(&mut self.composer);
    }

    pub(crate) fn clipboard_completed(
        &mut self,
        generation: u64,
        cursor: usize,
        result: ClipboardResult,
    ) {
        if self.composer.cursor() != cursor || !self.composer.finish_paste(generation) {
            return;
        }
        self.view.invalidate_rendered_geometry();
        match result {
            ClipboardResult::Image(image) => {
                if let Err(error) = self.composer.attach_image(image) {
                    self.push_error(error.to_string());
                }
            }
            ClipboardResult::ResizedImage(image, preparation) => {
                if let Err(error) = self.composer.attach_image(image) {
                    self.push_error(error.to_string());
                } else {
                    let (ow, oh) = preparation.original_dimensions;
                    let (w, h) = preparation.output_dimensions;
                    self.push_error(format!("Clipboard image resized: {ow}×{oh} → {w}×{h} ({} bytes). Original clipboard content unchanged.", preparation.output_bytes));
                }
            }
            #[cfg(any(windows, test))]
            ClipboardResult::FileImages(batch) => {
                let (images, preparations): (Vec<_>, Vec<_>) = batch
                    .into_iter()
                    .map(|item| (item.image, item.preparation))
                    .unzip();
                match self.composer.attach_images(images) {
                    Err(error) => {
                        self.push_error(format!("Clipboard file {}: {}", error.index, error.reason))
                    }
                    Ok(()) => {
                        for (index, preparation) in preparations.into_iter().enumerate() {
                            if let Some(preparation) = preparation {
                                let (ow, oh) = preparation.original_dimensions;
                                let (w, h) = preparation.output_dimensions;
                                self.push_error(format!(
                                    "Clipboard file {} prepared: {ow}×{oh} → {w}×{h} ({} bytes). Source file unchanged.",
                                    index + 1,
                                    preparation.output_bytes
                                ));
                            }
                        }
                    }
                }
            }
            ClipboardResult::Text(text) => self.composer.insert_text(&text),
            ClipboardResult::Empty => {
                self.push_error("Clipboard has no usable image or text.".into())
            }
            ClipboardResult::Error(error) => self.push_error(error),
        }
    }

    pub(super) fn begin_transcript_edit(
        &mut self,
        replacement: TranscriptEditReplacement,
    ) -> Option<UiAction> {
        let (target, target_index) = self.edit.recalled_target()?;
        let TurnCommand::EditTranscript(edit) = self.model.edit_transcript(
            TranscriptEdit {
                target,
                replacement,
            },
            target_index,
        )?
        else {
            unreachable!("edit admission")
        };
        self.after_admission();
        self.edit
            .stage_submission()
            .expect("validated recall must stage exactly once");
        self.stage_draft();
        Some(UiAction::Session(zevria_session_api::SessionCommand::Turn(
            TurnCommand::EditTranscript(edit),
        )))
    }

    pub(super) fn implement_submitted_plan(&mut self, decision: PlanDecision) -> Option<UiAction> {
        // A typed /implement can ask the engine for a diagnostic even if the
        // reserved Build is no longer eligible for the retry shortcut.
        let Some(expected) = self.model.workflow.snapshot().version() else {
            self.push_error("No submitted plan is available to implement.".to_string());
            return None;
        };
        let action = self.begin_plan_decision(expected, decision)?;
        self.composer.clear();
        Some(action)
    }

    pub(super) fn begin_plan_decision(
        &mut self,
        expected: PlanVersion,
        decision: PlanDecision,
    ) -> Option<UiAction> {
        if !self.pane.is_root() {
            return None;
        }
        if decision == PlanDecision::Implement && self.queue.len() > 0 {
            self.push_error(
                "Clear or send queued follow-ups before implementing in a fresh session.".into(),
            );
            return None;
        }
        let TurnCommand::ResolvePlan { expected, decision } =
            self.model.resolve_plan(expected, decision)?
        else {
            unreachable!("plan admission")
        };
        self.after_admission();
        if decision == PlanDecision::Implement {
            self.composer.clear();
        }
        self.interaction.clear_selection();
        self.interaction.clear_chords();
        Some(UiAction::Session(zevria_session_api::SessionCommand::Turn(
            TurnCommand::ResolvePlan { expected, decision },
        )))
    }

    pub(super) fn apply_plan_snapshot(&mut self, state: zevria_workflow::PlanWorkflowState) {
        if self.model.apply_plan_snapshot(state) {
            self.composer.close_edit_group();
            self.interaction.clear_selection();
            self.interaction.clear_chords();
        }
    }

    pub(super) fn leave_insert_if_composer_locked(&mut self) {
        if !self.composer_editable() {
            self.composer.close_edit_group();
        }
        if !self.pane.can_compose()
            && self.model.session.operation_kind() != Some(OperationKind::ModeManagement)
            && self.interaction.is_insert()
        {
            self.interaction.enter_normal();
            self.interaction.clear_chords();
        }
    }

    fn after_admission(&mut self) {
        self.view.jump_bottom();
        self.interaction.clear_chords();
        self.leave_insert_if_composer_locked();
    }
}
