//! Frontend-neutral workspace ownership, event routing, and command admission.
use crate::blocks::PresentationBlockId;
use crate::command::{ClassifiedInput, CommandRegistry, SlashCommand};
use crate::question::QuestionForm;
use crate::subtasks::{SubtaskPane, SubtaskState, SubtaskWorkspace, restored_launches};
use crate::{PaneScope, Reduction, RestorationInput, SessionModel};
use std::{collections::VecDeque, path::PathBuf, sync::Arc, time::Instant};
use zevria_content::UserPrompt;
use zevria_foundation::{
    ModelRole, QuestionRequest, QuestionRequestId, RequestBehavior, SessionMode, SideChatId,
    SubtaskId, SubtaskLaunchMetadata, TurnId,
};
use zevria_session_api::{
    JobEvent, ManagementEvent, PlanEvent, QuestionEvent, SubtaskEvent, TurnEvent,
};
use zevria_session_api::{
    SessionCommand, SessionEvent, SessionUpdate, TranscriptEdit, TranscriptEditReplacement,
    TranscriptEditTarget,
};
use zevria_workflow::{PlanHandoff, PlanWorkflowState};

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;

pub struct ChildPane {
    pub state: SubtaskState,
    pub model: SessionModel,
}

impl SubtaskPane for ChildPane {
    fn state_mut(&mut self) -> &mut SubtaskState {
        &mut self.state
    }

    fn refresh(&mut self) {
        self.model.set_scope(PaneScope::Inspect {
            role: Some(self.state.kind.model_role()),
        });
    }

    fn restore_history(&mut self, items: Vec<zevria_transcript::TranscriptItem>) {
        self.model.conversation.restore(items);
    }

    fn interrupt(&mut self) {
        self.model.interrupt_turn();
    }
}

/// One root and its inspect panes, with frontend-specific pane and input
/// adapters. Rendering, focus, and widget state belong to those adapters.
pub struct WorkspaceModel<R = SessionModel, S = ChildPane, A = (), O = WorkspaceControls> {
    pub root: R,
    pub children: Vec<S>,
    pub side_chats: Vec<crate::side_chats::SideChatPane>,
    pub agents: Vec<A>,
    pub controls: O,
    pub session_id: String,
    pub transcript_path: PathBuf,
}

impl<R, S, A, O> WorkspaceModel<R, S, A, O> {
    pub fn new(root: R, controls: O) -> Self {
        Self {
            root,
            children: Vec::new(),
            side_chats: Vec::new(),
            agents: Vec::new(),
            controls,
            session_id: String::new(),
            transcript_path: PathBuf::new(),
        }
    }
}

#[derive(Default)]
pub struct WorkspaceControls {
    pub question_requests: QuestionRequests,
    pub question: Option<QuestionForm>,
    pub models: crate::models::ModelPicker,
    pub mcp: crate::mcp::McpInspector,
    pub skills: crate::skills::SkillInspector,
    pub subtasks_open: bool,
    pub registry: CommandRegistry,
    pub selected_child: Option<SubtaskId>,
    pub selected_side_chat: Option<SideChatId>,
    pub side_chat_open: bool,
    /// Distinguish A → B → A even if a frontend coalesces the two updates.
    pub side_chat_generation: u64,
    pub discarded_side_chats: VecDeque<SideChatId>,
}

pub struct WorkspaceRestoration {
    pub session_id: String,
    pub transcript_path: PathBuf,
    pub session: RestorationInput,
    pub skills: Vec<zevria_instructions::skill::SkillMeta>,
    pub mcp_prompts: Vec<(
        zevria_foundation::McpServerName,
        zevria_foundation::McpPromptInfo,
    )>,
    pub notices: Vec<String>,
    pub subtasks: Vec<RestoredChild>,
}

pub struct RestoredChild {
    pub id: SubtaskId,
    pub launch: Option<SubtaskLaunchMetadata>,
    pub items: Vec<zevria_transcript::TranscriptItem>,
}

#[derive(Default)]
pub struct WorkspaceReduction {
    pub root: Option<Reduction>,
    pub fresh: Option<PlanHandoff>,
    pub review_request: Option<zevria_session_api::ImplementationReviewRequest>,
    pub fix_request: Option<zevria_session_api::ImplementationFixRequest>,
}
pub enum InputRoute {
    /// Authored turn input, eligible for draft recovery before acceptance.
    Prompt(Box<SessionCommand>),
    /// A slash control command, not a recoverable prompt.
    Control(Box<SessionCommand>),
    /// A replacement for an existing transcript item.
    Edit(Box<SessionCommand>),
    New,
    Resume,
    Models(zevria_model::models::ModelSelectionScope),
    Jobs,
    Mcp,
    Subtasks,
    Shortcuts,
    SideChat(Option<UserPrompt>),
    Notice(String),
    Retained,
}
/// Admission shared by native composers. Editors decide when to stage/recover
/// a draft and queues decide when to dispatch; neither reimplements these commands.
pub fn admit_work(
    root: &mut SessionModel,
    input: ClassifiedInput,
    behavior: RequestBehavior,
    mcp_mode: SessionMode,
) -> InputRoute {
    use zevria_session_api::TurnCommand;
    if root.ready_revision_target().is_some()
        && matches!(
            &input,
            ClassifiedInput::Orchestrate(_) | ClassifiedInput::Ensemble { .. }
        )
    {
        return InputRoute::Notice("This plan is awaiting review; send ordinary feedback to revise it, or reopen the review with p.".into());
    }
    let command = match input {
        ClassifiedInput::Message(text) => root.submit(text, behavior),
        ClassifiedInput::SideChat(prompt) => return InputRoute::SideChat(prompt),
        ClassifiedInput::Orchestrate(_) if root.next_mode() != SessionMode::Build => {
            return InputRoute::Notice(
                "Orchestration is available only in Build mode; the draft was retained.".into(),
            );
        }
        ClassifiedInput::Orchestrate(text) => root.submit(text, RequestBehavior::Orchestrate),
        ClassifiedInput::Skill { name, args } => root.invoke_skill(name, args),
        ClassifiedInput::Ensemble { workflow, prompt } => root.run_ensemble(workflow, prompt),
        ClassifiedInput::Builtin(SlashCommand::ReviewImplementation) => {
            if root.next_mode() != SessionMode::Build || !root.is_linked_build() {
                return InputRoute::Notice(
                    "Run /review-implementation from the linked Build session in Build mode."
                        .into(),
                );
            }
            if !root.admits_work() {
                return InputRoute::Notice("Finish the current turn or decide the Ready Plan before reviewing an implementation.".into());
            }
            return root
                .request_implementation_review()
                .map_or(InputRoute::Retained, |command| {
                    InputRoute::Control(Box::new(SessionCommand::Turn(command)))
                });
        }
        ClassifiedInput::Builtin(SlashCommand::FixImplementation) => {
            if root.next_mode() != SessionMode::Plan {
                return InputRoute::Notice(
                    "Return to the original Plan session in Plan mode to run /fix-implementation."
                        .into(),
                );
            }
            if !root.admits_work() {
                return InputRoute::Notice("Finish the current turn or decide the Ready Plan before fixing an implementation.".into());
            }
            return root
                .request_implementation_fix()
                .map_or(InputRoute::Retained, |command| {
                    InputRoute::Control(Box::new(SessionCommand::Turn(command)))
                });
        }
        ClassifiedInput::Builtin(SlashCommand::Compact) => {
            return root.compact().map_or(InputRoute::Retained, |command| {
                InputRoute::Control(Box::new(SessionCommand::Turn(command)))
            });
        }
        ClassifiedInput::McpPrompt {
            server,
            prompt,
            arguments,
        } => {
            if !root.begin_mcp_prompt(mcp_mode) {
                return InputRoute::Notice(
                    "Finish reviewing the current Plan before running an MCP prompt.".into(),
                );
            }
            Some(TurnCommand::InvokeMcpPrompt {
                server,
                prompt,
                arguments,
                mode: mcp_mode,
            })
        }
        ClassifiedInput::Builtin(_) => return InputRoute::Retained,
    };
    command.map_or(InputRoute::Retained, |command| {
        InputRoute::Prompt(Box::new(SessionCommand::Turn(command)))
    })
}

/// Root question lifecycle dispatch without owning frontend focus or editors.
pub enum QuestionRoute {
    Open {
        turn_id: TurnId,
        request: QuestionRequest,
    },
    Close,
    Ignore,
}

/// Request IDs are single use within a turn, including after Closed. Keep this
/// ledger local to the session, never in replayed conversation data.
#[derive(Default, Debug)]
pub struct QuestionRequests {
    turn: Option<TurnId>,
    seen: Vec<QuestionRequestId>,
}

impl QuestionRequests {
    fn first(&mut self, turn: TurnId, id: &QuestionRequestId) -> bool {
        if self.turn != Some(turn) {
            self.turn = Some(turn);
            self.seen.clear();
        }
        if self.seen.contains(id) {
            return false;
        }
        self.seen.push(id.clone());
        true
    }
}

pub fn route_question(
    requests: &mut QuestionRequests,
    event: QuestionEvent,
    active: Option<(TurnId, &QuestionRequestId)>,
    accepts_progress: impl FnOnce(TurnId) -> bool,
) -> QuestionRoute {
    match event {
        QuestionEvent::Asked { turn_id, request }
            if accepts_progress(turn_id)
                && !request.questions.is_empty()
                && requests.first(turn_id, &request.id) =>
        {
            QuestionRoute::Open { turn_id, request }
        }
        QuestionEvent::Closed {
            turn_id,
            request_id,
        } if active == Some((turn_id, &request_id)) => QuestionRoute::Close,
        _ => QuestionRoute::Ignore,
    }
}

pub fn accepted_terminal_turn(
    event: &SessionEvent,
    accepts_terminal: impl FnOnce(TurnId) -> bool,
) -> Option<TurnId> {
    match event {
        SessionEvent::Turn(
            TurnEvent::Completed { turn_id, .. }
            | TurnEvent::Recovered { turn_id }
            | TurnEvent::Failed { turn_id, .. }
            | TurnEvent::Rejected { turn_id, .. }
            | TurnEvent::Cancelled { turn_id },
        ) => Some(*turn_id),
        _ => None,
    }
    .filter(|id| accepts_terminal(*id))
}

pub fn model_picker_gate(
    root_focused: bool,
    picker_open: bool,
    question_open: bool,
) -> Result<(), &'static str> {
    if !root_focused {
        Err("Return to the root conversation to change models.")
    } else if picker_open {
        Err("Model selection is already open.")
    } else if question_open {
        Err("Answer the current question before changing models.")
    } else {
        Ok(())
    }
}

impl Default for WorkspaceModel {
    fn default() -> Self {
        Self::new(SessionModel::default(), WorkspaceControls::default())
    }
}

impl WorkspaceModel {
    pub fn restore(restored: WorkspaceRestoration) -> Self {
        let mut workspace = Self {
            session_id: restored.session_id,
            transcript_path: restored.transcript_path,
            ..Self::default()
        };
        workspace.controls.registry = CommandRegistry::new(restored.skills);
        workspace.controls.mcp.prompts = restored.mcp_prompts;
        workspace
            .controls
            .registry
            .set_mcp_prompts(&workspace.controls.mcp.prompts);
        let launches = restored_launches(&restored.session.items);
        workspace.root.restore(restored.session);
        workspace
            .controls
            .registry
            .set_context(workspace.root.command_context());
        for notice in restored.notices {
            workspace.root.conversation.push_error(notice);
        }
        workspace.restore_subtasks(launches, restored.subtasks);
        // Live ACP worker review/abandonment routing is intentionally not copied
        // from SessionViews. Root ensemble rows remain fully inspectable.
        workspace
    }
}

impl SubtaskWorkspace for WorkspaceModel {
    type Pane = ChildPane;

    fn subtask_parts(
        &mut self,
    ) -> (
        &mut crate::conversation::ConversationState,
        &mut [ChildPane],
    ) {
        (&mut self.root.conversation, &mut self.children)
    }

    fn child_mut(&mut self, id: &SubtaskId) -> &mut ChildPane {
        if let Some(index) = self.children.iter().position(|child| &child.state.id == id) {
            return &mut self.children[index];
        }
        let mut model = SessionModel::default();
        model.model_profiles = Arc::clone(&self.root.model_profiles);
        for role in [ModelRole::Review, ModelRole::Explore, ModelRole::Builder] {
            if let Some(level) = self.root.session.reasoning(role) {
                model.install_reasoning(role, level);
            }
            model
                .session
                .install_service_tier(role, self.root.session.service_tier(role));
        }
        model.set_scope(PaneScope::Inspect {
            role: Some(ModelRole::Explore),
        });
        self.children.push(ChildPane {
            state: SubtaskState::placeholder(id),
            model,
        });
        self.children.last_mut().unwrap()
    }
}

impl WorkspaceModel {
    pub fn apply(&mut self, update: SessionUpdate) -> WorkspaceReduction {
        match update {
            SessionUpdate::Streams(batch) => {
                let root = batch.root.map(|stream| self.root.apply_stream(stream));
                for (id, stream) in batch.subtasks {
                    self.child_mut(&id).model.apply_stream(stream);
                }
                for (id, stream) in batch.side_chats {
                    if let Some(side) = self
                        .side_chats
                        .iter_mut()
                        .find(|side| side.descriptor.id == id)
                    {
                        side.model.apply_stream(stream);
                    }
                }
                WorkspaceReduction {
                    root,
                    ..WorkspaceReduction::default()
                }
            }
            SessionUpdate::Lifecycle(SessionEvent::SideChat(event)) => {
                match &event {
                    zevria_session_api::SideChatEvent::Created {
                        descriptor,
                        awaiting_initial_turn,
                        ..
                    } => {
                        // A fresh Plan decision or capturing dialog takes precedence over a fork that finished opening.
                        let opened = self.root.workflow.dialog().is_none()
                            && self.open_side_chat(Some(descriptor.id));
                        if !opened && !awaiting_initial_turn {
                            self.controls.discarded_side_chats.push_back(descriptor.id);
                            return WorkspaceReduction::default();
                        }
                    }
                    zevria_session_api::SideChatEvent::CreateFailed { error, .. } => {
                        self.root
                            .conversation
                            .push_error(format!("Side Chat could not open: {error}"));
                    }
                    _ => {}
                }
                crate::side_chats::apply_side_chat_event(&mut self.side_chats, event);
                WorkspaceReduction::default()
            }
            SessionUpdate::Lifecycle(SessionEvent::Subtask(SubtaskEvent::Session {
                id,
                event,
            })) => {
                let model = &mut self.child_mut(&id).model;
                model.retain_unsaved_partial(&event);
                model.reduce(*event);
                WorkspaceReduction::default()
            }
            SessionUpdate::Lifecycle(SessionEvent::Question(event)) => {
                let active = self
                    .controls
                    .question
                    .as_ref()
                    .map(|q| (q.turn_id, &q.request.id));
                match route_question(&mut self.controls.question_requests, event, active, |id| {
                    self.root.accepts_progress(id)
                }) {
                    QuestionRoute::Open { turn_id, request } => {
                        self.controls.question = Some(QuestionForm::new(turn_id, request));
                    }
                    QuestionRoute::Close => self.controls.question = None,
                    QuestionRoute::Ignore => {}
                }
                WorkspaceReduction::default()
            }
            SessionUpdate::Lifecycle(mut event) => {
                if let Some(crate::skills::SkillChange::Completions(entries)) =
                    self.controls.skills.event(&event, 0)
                {
                    self.controls.registry.set_skills(entries);
                }
                if matches!(
                    &event,
                    SessionEvent::Manage(
                        ManagementEvent::SkillsChanged { .. }
                            | ManagementEvent::SkillsResult { .. }
                    )
                ) {
                    return WorkspaceReduction::default();
                }
                if self.controls.mcp.event(&event) {
                    self.controls
                        .registry
                        .set_mcp_prompts(&self.controls.mcp.prompts);
                    if let SessionEvent::Manage(ManagementEvent::McpChanged {
                        diagnostics, ..
                    }) = event
                    {
                        for notice in diagnostics {
                            self.root.conversation.push_error(notice);
                        }
                    }
                    return WorkspaceReduction::default();
                }
                if let SessionEvent::Manage(ManagementEvent::ModelsResult { request_id, result }) =
                    &event
                {
                    if self.controls.models.accept(request_id, result) {
                        self.root.install_validated_model_result(result);
                        if let Some(notice) = self.controls.models.take_settlement_notice() {
                            self.root.conversation.push_error(notice);
                        }
                        self.finish_model_picker_if_settled();
                    }
                    return WorkspaceReduction::default();
                }
                if matches!(
                    event,
                    SessionEvent::Job(JobEvent::Updated { .. } | JobEvent::ControlResult { .. })
                ) {
                    let root = self.root.reduce(event);
                    self.select_default_job();
                    return WorkspaceReduction {
                        root: Some(root),
                        ..WorkspaceReduction::default()
                    };
                }
                let mut reduction = WorkspaceReduction::default();
                self.project_subtasks(&mut event);
                match &event {
                    SessionEvent::Plan(PlanEvent::FreshHandoffRequested { handoff }) => {
                        reduction.fresh = Some(handoff.as_ref().clone());
                    }
                    SessionEvent::Plan(PlanEvent::ImplementationReviewRequested { request }) => {
                        reduction.review_request = Some(request.as_ref().clone());
                    }
                    SessionEvent::Plan(PlanEvent::ImplementationFixRequested { request }) => {
                        reduction.fix_request = Some(request.as_ref().clone());
                    }
                    _ => {}
                }
                let terminal = accepted_terminal_turn(&event, |id| self.root.accepts_terminal(id));
                if terminal.is_some_and(|id| {
                    self.controls
                        .question
                        .as_ref()
                        .is_some_and(|q| q.turn_id == id)
                }) {
                    self.controls.question = None;
                }
                self.root.retain_unsaved_partial(&event);
                let root = self.root.reduce(event);
                self.controls
                    .registry
                    .set_context(self.root.command_context());
                if terminal.is_some() {
                    self.settle_subtasks();
                }
                if root.plan_ready || self.root.workflow.dialog().is_some() {
                    self.close_side_chat();
                }
                reduction.root = Some(root);
                reduction
            }
        }
    }
    pub fn visible(&self) -> &SessionModel {
        self.controls
            .selected_child
            .as_ref()
            .and_then(|id| self.children.iter().find(|c| &c.state.id == id))
            .map_or(&self.root, |c| &c.model)
    }
    pub fn observe_clock(&mut self, now: Instant) {
        self.root.observe_clock(now);
        for child in &mut self.children {
            child.model.observe_clock(now);
        }
        for side in &mut self.side_chats {
            side.model.observe_clock(now);
        }
    }
    pub fn jobs_panel_visible(&self) -> bool {
        self.root.jobs_inspector().is_open()
            && self.controls.selected_child.is_none()
            && self.root.workflow.dialog().is_none()
    }
    pub fn subtasks_panel_visible(&self) -> bool {
        self.controls.subtasks_open
            && !self.children.is_empty()
            && self.root.workflow.dialog().is_none()
    }
    pub fn select_default_job(&mut self) {
        if let Some(id) = self.root.jobs_inspector().default_selection() {
            self.root.jobs_inspector_mut().inspect(id);
        }
    }
    pub fn open_side_chat(&mut self, id: Option<SideChatId>) -> bool {
        if self.controls.models.is_open() || self.controls.question.is_some() {
            return false;
        }
        self.root.workflow.hide();
        self.root.jobs_inspector_mut().close();
        self.controls.subtasks_open = false;
        self.controls.selected_child = None;
        self.controls.mcp.close();
        if !self.controls.side_chat_open || (id.is_some() && id != self.controls.selected_side_chat)
        {
            self.controls.side_chat_generation = self.controls.side_chat_generation.wrapping_add(1);
        }
        self.controls.side_chat_open = true;
        if let Some(id) = id {
            self.controls.selected_side_chat = Some(id);
        }
        true
    }

    /// Remove `id` if it is an untouched empty Side Chat. Updates selection if
    /// `id` was selected and returns whether it was discarded.
    pub fn discard_unused_side_chat(&mut self, id: SideChatId) -> bool {
        let Some(index) = self
            .side_chats
            .iter()
            .position(|pane| pane.descriptor.id == id)
        else {
            return false;
        };
        if !self.side_chats[index].is_unused_empty() {
            return false;
        }
        self.side_chats.remove(index);
        if self.controls.selected_side_chat == Some(id) {
            self.controls.side_chat_generation = self.controls.side_chat_generation.wrapping_add(1);
            self.controls.selected_side_chat =
                self.side_chats.last().map(|pane| pane.descriptor.id);
        }
        true
    }

    /// Close the Side Chat panel and discard the active thread if it was never used.
    pub fn close_side_chat(&mut self) -> Option<SideChatId> {
        let was_open = std::mem::replace(&mut self.controls.side_chat_open, false);
        if !was_open {
            return None;
        }
        let id = self.controls.selected_side_chat?;
        if self.discard_unused_side_chat(id) {
            self.controls.discarded_side_chats.push_back(id);
            Some(id)
        } else {
            None
        }
    }

    pub fn disconnected(&mut self) -> Reduction {
        for pane in &mut self.side_chats {
            if pane.is_running() {
                pane.stopped(
                    "The session disconnected. Reopen it to continue this Side Chat.".into(),
                );
            }
        }
        let reduction = self.root.disconnected();
        self.settle_subtasks();
        self.controls.question = None;
        self.controls.models.reset();
        self.controls.mcp = Default::default();
        self.controls.skills = Default::default();
        self.controls.subtasks_open = false;
        reduction
    }
    pub fn model_selection_available(&self) -> Result<(), &'static str> {
        model_picker_gate(
            self.controls.selected_child.is_none(),
            self.controls.models.is_open(),
            self.controls.question.is_some(),
        )?;
        if self.controls.models.is_settled() {
            self.root.model_selection_available()?;
        }
        Ok(())
    }
    pub fn finish_model_picker_if_settled(&mut self) {
        if self.controls.models.is_settled() {
            self.root.session.finish_model_management();
        }
    }
    pub fn open_model_picker(&mut self, scope: zevria_model::models::ModelSelectionScope) -> bool {
        if self.model_selection_available().is_err() {
            return false;
        }
        self.close_side_chat();
        if self.controls.models.reopen() {
            return true;
        }
        let turn = self.root.session.model_change_turn().map(|(turn, _)| turn);
        let Some(mode) = self.root.begin_model_management() else {
            return false;
        };
        self.controls.models.show_at(mode, scope, turn)
    }
    pub fn can_edit_transcript(&self) -> bool {
        self.controls.selected_child.is_none()
            && !self.root.is_busy()
            && !self.root.conversation.has_executing_tool_calls()
            && !matches!(
                self.root.workflow.snapshot(),
                PlanWorkflowState::Ready { .. }
            )
            && self.root.workflow.dialog().is_none()
            && self.controls.question.is_none()
            && !self.controls.models.is_open()
    }

    /// Resolve a card's stable block identity to a root user prompt. Ensemble
    /// invocations are not editable from the native workspace.
    pub fn recallable_prompt(
        &self,
        history_index: usize,
        block_id: PresentationBlockId,
    ) -> Option<(UserPrompt, TranscriptEditTarget, usize)> {
        let conversation = &self.root.conversation;
        let selection = conversation.selection_for_identity(history_index, block_id)?;
        let (prompt, target) = conversation.recallable_selection(selection)?;
        (matches!(target, TranscriptEditTarget::PromptOrdinal(_)) && !prompt.is_blank())
            .then_some((prompt, target, selection.history_index))
    }

    pub fn route_edit_input(
        &mut self,
        prompt: &UserPrompt,
        target: TranscriptEditTarget,
        target_index: usize,
    ) -> InputRoute {
        if !self.can_edit_transcript() || prompt.is_blank() {
            return InputRoute::Retained;
        }
        let mode = self.root.next_mode();
        let replacement = match self.controls.registry.classify_prompt(prompt) {
            Ok(ClassifiedInput::Message(text)) => TranscriptEditReplacement::Message {
                references: crate::side_chats::extract_side_chat_references(
                    &text,
                    &self.side_chats,
                ),
                text,
                mode,
                behavior: RequestBehavior::Standard,
            },
            Ok(ClassifiedInput::Orchestrate(_)) if mode != SessionMode::Build => {
                return InputRoute::Notice(
                    "Orchestration is available only in Build mode; the draft was retained.".into(),
                );
            }
            Ok(ClassifiedInput::Orchestrate(text)) => TranscriptEditReplacement::Message {
                references: crate::side_chats::extract_side_chat_references(
                    &text,
                    &self.side_chats,
                ),
                text,
                mode,
                behavior: RequestBehavior::Orchestrate,
            },
            Ok(ClassifiedInput::Skill { name, args }) => {
                TranscriptEditReplacement::Skill { name, args, mode }
            }
            Ok(ClassifiedInput::Ensemble { .. }) => {
                return InputRoute::Notice(
                    "This command is not available in this frontend; the draft was retained."
                        .into(),
                );
            }
            Ok(
                ClassifiedInput::Builtin(_)
                | ClassifiedInput::SideChat(_)
                | ClassifiedInput::McpPrompt { .. },
            ) => {
                return InputRoute::Notice(
                    "Built-in commands cannot replace transcript items; cancel the recall to run the command.".into(),
                );
            }
            Err(error) => return InputRoute::Notice(error.to_string()),
        };
        self.root
            .edit_transcript(
                TranscriptEdit {
                    target,
                    replacement,
                },
                target_index,
            )
            .map_or(InputRoute::Retained, |command| {
                InputRoute::Edit(Box::new(SessionCommand::Turn(command)))
            })
    }

    pub fn route_input(&mut self, input: &str, orchestrate: bool) -> InputRoute {
        self.route_prompt(&UserPrompt::from_text(input), orchestrate)
    }

    pub fn admit_queued_work(
        &mut self,
        work: &crate::queue::QueuedWork,
        mode: SessionMode,
    ) -> Option<SessionCommand> {
        let mut command = match work {
            crate::queue::QueuedWork::Message { text, behavior } => {
                self.root.submit_in_mode(text.clone(), *behavior, mode)?
            }
            crate::queue::QueuedWork::Skill { name, args } => {
                self.root
                    .invoke_skill_in_mode(name.clone(), args.clone(), mode)?
            }
        };
        if let zevria_session_api::TurnCommand::Submit {
            text, references, ..
        } = &mut command
        {
            *references = crate::side_chats::extract_side_chat_references(text, &self.side_chats);
            self.root.set_pending_prompt_references(references);
        }
        Some(SessionCommand::Turn(command))
    }

    pub fn route_prompt(&mut self, prompt: &UserPrompt, orchestrate: bool) -> InputRoute {
        let classified = self.controls.registry.classify_prompt(prompt);
        match classified {
            Ok(ClassifiedInput::SideChat(prompt)) => return InputRoute::SideChat(prompt),
            Ok(ClassifiedInput::Builtin(SlashCommand::Jobs)) => return InputRoute::Jobs,
            Ok(ClassifiedInput::Builtin(SlashCommand::Mcp)) => return InputRoute::Mcp,
            Ok(ClassifiedInput::Builtin(SlashCommand::Subtasks)) => return InputRoute::Subtasks,
            Ok(ClassifiedInput::Builtin(SlashCommand::Shortcuts)) => return InputRoute::Shortcuts,
            Ok(ClassifiedInput::Builtin(SlashCommand::New)) => return InputRoute::New,
            Ok(ClassifiedInput::Builtin(SlashCommand::Resume)) => return InputRoute::Resume,
            Ok(ClassifiedInput::Builtin(
                command @ (SlashCommand::Model | SlashCommand::ModelSession),
            )) => {
                use zevria_model::models::ModelSelectionScope;
                return InputRoute::Models(if command == SlashCommand::Model {
                    ModelSelectionScope::SessionAndDefault
                } else {
                    ModelSelectionScope::SessionOnly
                });
            }
            _ => {}
        }
        if self.root.is_busy() {
            return InputRoute::Retained;
        }
        let classified = match classified {
            Ok(value) => value,
            Err(error) => return InputRoute::Notice(error.to_string()),
        };
        let command = match classified {
            work @ (ClassifiedInput::Message(_)
            | ClassifiedInput::Orchestrate(_)
            | ClassifiedInput::Skill { .. }
            | ClassifiedInput::McpPrompt { .. }
            | ClassifiedInput::Builtin(
                SlashCommand::Compact
                | SlashCommand::ReviewImplementation
                | SlashCommand::FixImplementation,
            )) => {
                let mode = self.root.next_mode();
                let behavior = if orchestrate && mode == SessionMode::Build {
                    RequestBehavior::Orchestrate
                } else {
                    RequestBehavior::Standard
                };
                let mut route = admit_work(&mut self.root, work, behavior, mode);
                if let InputRoute::Prompt(command) = &mut route
                    && let SessionCommand::Turn(zevria_session_api::TurnCommand::Submit {
                        text,
                        references,
                        ..
                    }) = command.as_mut()
                {
                    *references =
                        crate::side_chats::extract_side_chat_references(text, &self.side_chats);
                    self.root.set_pending_prompt_references(references);
                }
                return route;
            }
            ClassifiedInput::Builtin(SlashCommand::Build) => self
                .root
                .select_mode(SessionMode::Build)
                .map(SessionCommand::Manage),
            ClassifiedInput::Builtin(SlashCommand::Plan) => self
                .root
                .select_mode(SessionMode::Plan)
                .map(SessionCommand::Manage),
            ClassifiedInput::Builtin(SlashCommand::Implement) => {
                // Explicit retries reach the engine even when the advisory
                // shortcut is hidden, so it can identify a linked/busy Build.
                let Some(version) = self.root.workflow.snapshot().version() else {
                    return InputRoute::Notice(
                        "No submitted Plan is awaiting implementation.".into(),
                    );
                };
                self.root
                    .resolve_plan(version, zevria_workflow::PlanDecision::Implement)
                    .map(SessionCommand::Turn)
            }
            ClassifiedInput::SideChat(_) => unreachable!("handled before admission"),
            ClassifiedInput::Builtin(_) | ClassifiedInput::Ensemble { .. } => {
                return InputRoute::Notice(
                    "This command is not available in this frontend; the draft was retained."
                        .into(),
                );
            }
        };
        command.map_or(InputRoute::Retained, |command| {
            InputRoute::Control(Box::new(command))
        })
    }
}

#[cfg(test)]
mod mcp_tests {
    use super::*;

    #[test]
    fn routes_management_without_turn_and_explicit_prompt_as_turn() {
        let mut workspace = WorkspaceModel::default();
        assert!(matches!(
            workspace.route_input("/mcp", false),
            InputRoute::Mcp
        ));
        assert!(!workspace.root.is_busy());
        let InputRoute::Prompt(command) =
            workspace.route_input("/prompt docs:summary topic=release", false)
        else {
            panic!("MCP prompt route");
        };
        assert!(
            matches!(*command, SessionCommand::Turn(zevria_session_api::TurnCommand::InvokeMcpPrompt { server, prompt, arguments, mode: SessionMode::Build })
            if server.as_str() == "docs" && prompt == "summary" && arguments["topic"] == "release")
        );
        assert!(matches!(
            workspace.route_input("/mcp", false),
            InputRoute::Mcp
        ));
    }
}
