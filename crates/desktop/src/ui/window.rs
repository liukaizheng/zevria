use super::{
    git_diff::GitWorkspaceTab,
    layout::{self, Layer, Pane, Workspace},
    selection::{PaneSelection, SelectionPane},
    sidebar::{LeftSidebarTab, SidebarResize},
    style,
    theme::{palette, tones},
    transcript::{LocalFold, TranscriptView},
};
use crate::{
    actions::{self, Shortcut},
    controller::{Phase, SessionController, SessionRequest, SlotId},
};
use gpui_kit::base::{ElementExt, TextSelection};
use gpui_kit::component::{
    Disableable, Icon, IconName, Selectable, Sizable, TitleBar,
    button::{Button, ButtonVariants},
    input::{InputEvent, TextareaState},
    text::TextViewState,
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};
use std::path::PathBuf;
use zevria_host::SessionStart;
use zevria_presentation::fold::TurnFold;

pub(super) fn textarea_is_composing(
    input: &Entity<TextareaState>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    input.update(cx, |input, cx| {
        use gpui_kit::EntityInputHandler as _;
        input.marked_text_range(window, cx).is_some()
    })
}

pub struct DesktopWindow {
    pub controller: Entity<SessionController>,
    pub(super) composer: Entity<TextareaState>,
    pub(super) files: super::quick_open::Files,
    pub(super) git_diff: super::git_diff::GitDiffView,
    pub(super) git_graph: super::git_graph::GitGraphView,
    _open_snapshot: Subscription,
    _chat_link: Subscription,
    pub(super) side_ui: super::side_chat::SideChatPanelView,
    pub(super) selection: PaneSelection,
    composer_mode: zevria_foundation::SessionMode,
    last_active_slot: Option<SlotId>,
    last_switch_generation: u64,
    last_recall_generation: u64,
    last_queue_edit_generation: u64,
    pub(super) queue_expanded: bool,
    last_synced_draft: String,
    last_main_draft_focus: u64,
    last_rejected_edit_generation: u64,
    last_resume_reveal_generation: u64,
    last_shortcuts_reveal_generation: u64,
    pub(super) transcript: Entity<TranscriptView>,
    pub(super) plan: Option<(SlotId, zevria_workflow::PlanVersion, Entity<TextViewState>)>,
    pub(super) plan_copy_feedback: style::CopyFeedback,
    pub(super) screen_error: Option<(String, Entity<TextViewState>)>,
    pub(super) question_ui: super::question::QuestionView,
    pub(super) quit_focus: FocusHandle,
    quit_return_focus: Option<WeakFocusHandle>,
    quit_was_open: bool,
    pub(super) completion_dismissed: Option<(String, usize)>,
    pub(super) completion_selected: usize,
    pub(super) sidebar_override: Option<bool>,
    pub(super) sidebar_tab: LeftSidebarTab,
    pub(super) sidebar_custom_width: Option<f32>,
    pub(super) sidebar_drag_offset: Pixels,
    pub(super) file_explorer: super::file_explorer::FileExplorerView,
    pub(super) sidebar_focus: Vec<FocusHandle>,
    pub(super) compact: bool,
    pub(super) plan_width: f32,
    pub(super) plan_overlay: bool,
    pub(super) mcp_ui: super::mcp::McpPanelView,
    pub(super) jobs_ui: super::jobs::JobsPanelView,
    pub(super) subtasks_ui: super::subtasks::SubtasksPanelView,
    pub(super) question_focus: FocusHandle,
    pub(super) model_ui: Option<super::models::ModelPickerView>,
    pub(super) shortcuts_ui: Option<super::shortcuts::ShortcutsView>,
    pub(super) window_focus: FocusHandle,
    #[cfg(windows)]
    menu_bar: Entity<gpui_kit::component::menu::AppMenuBar>,
    picker: Option<Task<()>>,
    last_window_title: Option<String>,
    window_was_active: bool,
    was_live: bool,
    _input: Subscription,
    _controller: Subscription,
    _appearance: Subscription,
    _activation: Subscription,
    _transcript: Subscription,
}
impl DesktopWindow {
    pub fn new(
        controller: Entity<SessionController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        super::theme::follow_appearance(window, cx);
        let appearance = cx.observe_window_appearance(window, |_, window, cx| {
            super::theme::follow_appearance(window, cx);
            cx.notify();
        });
        let window_was_active = window.is_window_active();
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            this.handle_window_activation(window, cx);
        });
        const DRAFT_MAX_LINES: usize = 10;
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, DRAFT_MAX_LINES)
                .placeholder("Ask Zevria to make a change")
                .submit_on_enter(true)
        });
        let input = cx.subscribe_in(
            &composer,
            window,
            |this, input, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => {
                        let draft = input.read(cx).value().to_string();
                        this.controller.update(cx, |controller, cx| {
                            controller.edit_composer_draft(draft, cx);
                        });
                        this.remember_committed_draft(cx);
                        this.completion_selected = 0;
                        this.completion_dismissed = None;
                    }
                    InputEvent::PressEnter {
                        shift: false,
                        secondary: false,
                    } => {
                        if !this.panels(cx).active(Pane::Main)
                            || textarea_is_composing(input, window, cx)
                        {
                            return;
                        }
                        if this.active_completions(window, cx).is_empty() {
                            this.submit(window, cx);
                        } else {
                            this.accept_completion(window, cx);
                            let draft = this.composer.read(cx).value().to_string();
                            let prompt = zevria_content::UserPrompt::from_text(draft.clone());
                            let controller = this.controller.read(cx);
                            if controller.active().is_some_and(|slot| {
                                slot.edit.is_none() && slot.draft_images.is_empty()
                            }) && (matches!(
                                controller
                                    .model()
                                    .controls
                                    .registry
                                    .classify_prompt(&prompt),
                                Ok(zevria_presentation::command::ClassifiedInput::Builtin(_))
                            ) || zevria_presentation::git_diff::diff_command(&draft)
                                .is_some()
                                || zevria_presentation::git_graph::graph_command(&draft).is_some())
                            {
                                this.submit(window, cx);
                            }
                        }
                    }
                    _ => {}
                }
                cx.notify();
            },
        );
        let watch = cx.observe_in(&controller, window, |this, _, window, cx| {
            this.sync(window, cx);
            cx.notify();
        });
        let window_focus = cx.focus_handle();
        let owner = cx.weak_entity();
        let transcript = cx.new(|cx| {
            TranscriptView::new(controller.clone(), owner, window_focus.clone(), window, cx)
        });
        let transcript_watch = cx.observe(&transcript, |_, _, cx| cx.notify());
        let weak = controller.downgrade();
        // Kit's Windows caption button posts WM_CLOSE, so both it and OS close
        // requests enter the same ordered shutdown as the Quit action.
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak.update(cx, |this, cx| this.request_quit(cx));
            false
        });
        let git_diff = super::git_diff::GitDiffView::new(window, cx);
        let git_graph = super::git_graph::GitGraphView::new(window, cx);
        let file_explorer = super::file_explorer::FileExplorerView::new(window, cx);
        let mut this = Self {
            files: Default::default(),
            git_diff,
            git_graph,
            _chat_link: cx.subscribe_in(
                &controller,
                window,
                |this, _, evt: &super::quick_open::ChatLink, window, cx| {
                    this.open_chat_link(evt, window, cx)
                },
            ),
            _open_snapshot: cx.subscribe_in(
                &controller,
                window,
                |this, _, evt: &super::quick_open::OpenSnapshot, window, cx| {
                    this.open_snapshot(evt, window, cx)
                },
            ),
            controller,
            composer,
            side_ui: Default::default(),
            selection: PaneSelection::new(),
            composer_mode: zevria_foundation::SessionMode::Build,
            last_active_slot: None,
            last_switch_generation: 0,
            last_recall_generation: 0,
            last_queue_edit_generation: 0,
            queue_expanded: false,
            last_synced_draft: String::new(),
            last_main_draft_focus: 0,
            last_rejected_edit_generation: 0,
            last_resume_reveal_generation: 0,
            last_shortcuts_reveal_generation: 0,
            transcript,
            plan: None,
            plan_copy_feedback: style::CopyFeedback::default(),
            screen_error: None,
            question_ui: Default::default(),
            quit_focus: cx.focus_handle(),
            quit_return_focus: None,
            quit_was_open: false,
            completion_dismissed: None,
            completion_selected: 0,
            sidebar_override: None,
            sidebar_tab: LeftSidebarTab::Sessions,
            sidebar_custom_width: None,
            sidebar_drag_offset: Pixels::ZERO,
            file_explorer,
            sidebar_focus: Vec::new(),
            compact: false,
            plan_width: layout::INSPECTOR_MIN_WIDTH,
            plan_overlay: false,
            mcp_ui: super::mcp::McpPanelView::new(cx),
            jobs_ui: super::jobs::JobsPanelView::new(cx),
            subtasks_ui: super::subtasks::SubtasksPanelView::new(cx),
            question_focus: cx.focus_handle(),
            model_ui: None,
            shortcuts_ui: None,
            window_focus,
            #[cfg(windows)]
            menu_bar: gpui_kit::component::menu::AppMenuBar::new(cx),
            picker: None,
            last_window_title: None,
            window_was_active,
            was_live: false,
            _input: input,
            _controller: watch,
            _appearance: appearance,
            _activation: activation,
            _transcript: transcript_watch,
        };
        this.sync(window, cx);
        this
    }
    pub(super) fn handle_window_activation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_window_activation_change(window.is_window_active(), window, cx);
    }
    pub(super) fn handle_window_activation_change(
        &mut self,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let became_active = active && !self.window_was_active;
        self.window_was_active = active;
        if !became_active || !self.git_diff.open {
            return;
        }
        match self.git_diff.tab {
            GitWorkspaceTab::Changes => self.request_auto_git_diff_refresh(cx),
            GitWorkspaceTab::Graph => self.request_auto_git_graph_refresh(window, cx),
        }
    }
    fn sync_window_title(&mut self, window: &mut Window, cx: &App) {
        let title = zevria_presentation::paths::window_title(self.controller.read(cx).workspace());
        if self.last_window_title.as_deref() != Some(title.as_str()) {
            window.set_window_title(&title);
            self.last_window_title = Some(title);
        }
    }
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        super::theme::follow_appearance(window, cx);
        self.sync_window_title(window, cx);
        let controller = self.controller.read(cx);
        let active_slot = controller.active_slot_id();
        let slot_changed = self.last_active_slot != active_slot
            || self.last_switch_generation != controller.active_switch_generation;
        self.last_active_slot = active_slot;
        self.last_switch_generation = controller.active_switch_generation;
        if slot_changed {
            self.files = Default::default();
            TextSelection::clear(window, cx);
            self.selection.cancel_pending();
            self.completion_dismissed = None;
            self.completion_selected = 0;
            self.queue_expanded = false;
            self.plan = None;
            self.plan_copy_feedback.clear();
            self.mcp_ui.reset_editors();
            self.subtasks_ui.row_focus.clear();
            self.subtasks_ui.list_scroll = ScrollHandle::new();
        }
        let controller = self.controller.read(cx);
        self.files.reconcile(controller);
        self.sync_git_diff(window, cx);
        self.sync_file_explorer(window, cx);
        let controller = self.controller.read(cx);
        let recall_changed = self.last_recall_generation != controller.recall_generation;
        self.last_recall_generation = controller.recall_generation;
        let queue_edit_changed =
            self.last_queue_edit_generation != controller.queue_edit_generation;
        self.last_queue_edit_generation = controller.queue_edit_generation;
        if controller
            .active()
            .is_none_or(|slot| slot.queue.len() <= zevria_presentation::queue::VISIBLE_ROWS)
        {
            self.queue_expanded = false;
        }
        let rejected_edit_generation = controller
            .active()
            .map_or(0, |slot| slot.rejected_edit_generation);
        let edit_rejected =
            !slot_changed && self.last_rejected_edit_generation != rejected_edit_generation;
        self.last_rejected_edit_generation = rejected_edit_generation;
        if self.last_resume_reveal_generation != controller.resume_reveal_generation {
            self.last_resume_reveal_generation = controller.resume_reveal_generation;
            self.sidebar_tab = LeftSidebarTab::Sessions;
            self.file_explorer.overlay_open = false;
            if !self.sidebar_visible(f32::from(window.viewport_size().width)) {
                self.sidebar_override = Some(true);
            }
        }
        let reveal_shortcuts =
            self.last_shortcuts_reveal_generation != controller.shortcuts_reveal_generation;
        self.last_shortcuts_reveal_generation = controller.shortcuts_reveal_generation;
        let mode = controller.model().root.next_mode();
        let live = *controller.phase() == Phase::Live;
        let inspecting = controller.model().controls.selected_child.is_some();
        let panels = self.panels(cx);
        let jobs_visible = panels.shows(Pane::Jobs);
        self.jobs_ui.prune(controller);
        self.jobs_ui.sync_selection(
            active_slot
                .filter(|_| jobs_visible)
                .map(|id| (id, controller.model().root.jobs_inspector())),
        );
        let subtasks_visible = panels.shows(Pane::Subtasks);
        let plan_artifact = controller.model().root.workflow.dialog_artifact();
        let plan = plan_artifact
            .filter(|a| {
                self.plan.as_ref().is_none_or(|(slot, current, _)| {
                    Some(*slot) != active_slot || *current != a.version
                })
            })
            .map(|a| (a.version, a.markdown.clone()));
        if !live || plan_artifact.is_none() || plan.is_some() {
            self.plan_copy_feedback.clear();
        }
        let screen_error = controller
            .config_error
            .clone()
            .or_else(|| match controller.phase() {
                Phase::Failed(error) => Some(error.clone()),
                _ => None,
            });
        if self.composer_mode != mode {
            self.composer_mode = mode;
            self.composer.update(cx, |input, cx| {
                input.set_placeholder(
                    if mode == zevria_foundation::SessionMode::Build {
                        "Ask Zevria to make a change"
                    } else {
                        "Describe what Zevria should plan"
                    },
                    window,
                    cx,
                )
            });
        }
        self.sync_composer_draft_for(
            slot_changed,
            recall_changed || queue_edit_changed,
            window,
            cx,
        );
        if panels.active(Pane::Main)
            || (panels.workspace == Workspace::Screen && panels.top == Layer::Body)
        {
            if live
                && !inspecting
                && (slot_changed
                    || !self.was_live
                    || recall_changed
                    || queue_edit_changed
                    || edit_rejected)
            {
                self.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            } else if (!live && (slot_changed || self.was_live || window.focused(cx).is_none()))
                || (inspecting && self.composer.focus_handle(cx).contains_focused(window, cx))
            {
                window.focus(&self.window_focus, cx);
            }
        }
        self.was_live = live;
        if jobs_visible != self.jobs_ui.visible || (slot_changed && jobs_visible) {
            self.jobs_ui.visible = jobs_visible;
            if panels.top == Layer::Body && panels.workspace == Workspace::Session {
                if jobs_visible {
                    window.focus(&self.jobs_ui.list_focus, cx);
                } else if self.jobs_ui.focus.contains_focused(window, cx) {
                    window.focus(&self.window_focus, cx);
                }
            }
        }
        if subtasks_visible != self.subtasks_ui.visible || (slot_changed && subtasks_visible) {
            self.subtasks_ui.visible = subtasks_visible;
            if subtasks_visible {
                let model = self.controller.read(cx).model();
                let index = model
                    .children
                    .iter()
                    .position(|child| {
                        model.controls.selected_child.as_ref() == Some(&child.state.id)
                    })
                    .map_or(0, |index| index + 1);
                self.subtasks_ui.list_scroll.scroll_to_item(index);
                if panels.top == Layer::Body {
                    window.focus(&self.subtasks_ui.list_focus, cx);
                }
            } else if !self.shortcuts_open() && self.subtasks_ui.focus.contains_focused(window, cx)
            {
                window.focus(&self.window_focus, cx);
            }
        }
        if let Some(id) = active_slot
            && let Some((version, markdown)) = plan
        {
            self.plan = Some((
                id,
                version,
                cx.new(|cx| TextViewState::markdown(&markdown, cx)),
            ));
        }
        if let Some(error) = screen_error {
            if self
                .screen_error
                .as_ref()
                .is_none_or(|(current, _)| current != &error)
            {
                let html = format!(
                    "<p>{}</p>",
                    error
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;")
                        .replace('\n', "<br>")
                );
                self.screen_error = Some((error, cx.new(|cx| TextViewState::html(&html, cx))));
            }
        } else {
            self.screen_error = None;
        }
        self.sync_mcp_panel(slot_changed, window, cx);
        self.sync_question(window, cx);
        self.sync_model_picker(window, cx);
        self.sync_side_chat(window, cx);
        let focus = self.controller.read(cx).main_draft_focus_generation;
        if self.last_main_draft_focus != focus {
            self.last_main_draft_focus = focus;
            if panels.active(Pane::Main) {
                self.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            }
        }
        if reveal_shortcuts {
            self.open_shortcuts(window, cx);
        }
        self.sync_pane_selection(window, cx);
        let pending_quit = self.controller.read(cx).pending_quit();
        if pending_quit {
            if !self.quit_was_open {
                self.quit_return_focus = window.focused(cx).map(|focus| focus.downgrade());
            }
            if !self.quit_focus.contains_focused(window, cx) {
                window.focus(&self.quit_focus, cx);
            }
        } else if self.quit_was_open
            && !self.controller.read(cx).is_quitting()
            && let Some(focus) = self
                .quit_return_focus
                .take()
                .and_then(|focus| focus.upgrade())
        {
            window.focus(&focus, cx);
        }
        self.quit_was_open = pending_quit;
        if pending_quit || self.model_ui.is_some() || self.shortcuts_open() {
            self.selection.cancel_pending();
        }
    }
    fn committed_draft<'a>(&self, cx: &'a App) -> &'a str {
        self.controller
            .read(cx)
            .active()
            .map_or("", |slot| slot.draft.as_str())
    }

    pub(super) fn remember_committed_draft(&mut self, cx: &App) {
        self.committed_draft(cx)
            .clone_into(&mut self.last_synced_draft);
    }

    pub(super) fn sync_composer_draft(
        &mut self,
        recall_changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_composer_draft_for(false, recall_changed, window, cx);
    }

    fn sync_composer_draft_for(
        &mut self,
        slot_changed: bool,
        recall_changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !slot_changed && !recall_changed {
            let draft = self.committed_draft(cx);
            if self.composer.read(cx).value().as_ref() == draft {
                draft.clone_into(&mut self.last_synced_draft);
                return;
            }
            // Marked text is visible in the editor but doesn't emit InputEvent::Change.
            if self.last_synced_draft == draft && textarea_is_composing(&self.composer, window, cx)
            {
                return;
            }
        }
        let draft = self.committed_draft(cx).to_owned();
        self.last_synced_draft.clone_from(&draft);
        let end = draft.len();
        if draft.is_empty() {
            self.completion_selected = 0;
            self.completion_dismissed = None;
        } else if recall_changed {
            self.completion_selected = 0;
            self.completion_dismissed = Some((draft.clone(), end));
        }
        self.composer.update(cx, |input, cx| {
            input.set_value(draft, window, cx);
            input.set_selected_range(end..end, cx);
        });
    }

    pub(super) fn resume_session(
        &mut self,
        workspace: PathBuf,
        path: PathBuf,
        title: String,
        cx: &mut Context<Self>,
    ) {
        self.controller.update(cx, |controller, cx| {
            controller.open_session(
                SessionRequest {
                    workspace,
                    start: SessionStart::Resume(path),
                },
                Some(title),
                true,
                cx,
            );
        });
    }
    pub(super) fn open_workspace(&mut self, cx: &mut Context<Self>) {
        if self.controller.read(cx).model().controls.models.is_open()
            || self.controller.read(cx).capturing_dialog()
        {
            return;
        }
        self.controller
            .update(cx, |this, cx| this.set_capturing_dialog(true, cx));
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open workspace".into()),
        });
        self.picker = Some(cx.spawn(async move |owner, cx| {
            let result = prompt.await;
            let _ = owner.update(cx, |this, cx| {
                this.controller
                    .update(cx, |this, cx| this.set_capturing_dialog(false, cx))
            });
            match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        let _ = owner.update(cx, |this, cx| {
                            this.controller
                                .update(cx, |controller, cx| controller.open_workspace(path, cx));
                        });
                    }
                }
                Ok(Ok(None)) => {}
                error => {
                    let error = match error {
                        Ok(Err(error)) => format!("{error:#}"),
                        Err(error) => error.to_string(),
                        Ok(Ok(_)) => return,
                    };
                    let _ = owner.update(cx, |this, cx| {
                        this.controller.update(cx, |controller, cx| {
                            if let Some(slot) = controller.active_mut() {
                                slot.model.root.conversation.push_error(format!(
                                    "Couldn't open the folder picker: {error}"
                                ));
                            }
                            cx.notify();
                        });
                    });
                }
            }
        }));
    }
    pub(super) fn sync_pane_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panels = self.panels(cx);
        let preview = panels.shows(Pane::File)
            && self.files.viewer.as_ref().is_some_and(|v| v.preview_open());
        self.selection.reconcile(
            panels.shows(Pane::Main),
            panels.shows(Pane::Side),
            panels.shows(Pane::Plan),
            preview,
            window,
            cx,
        );
    }
    pub(super) fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panels = self.panels(cx);
        if panels.top == Layer::Quit {
            self.controller
                .update(cx, |controller, cx| controller.cancel_quit(cx));
            return;
        }
        if panels.top == Layer::Native {
            return;
        }
        if panels.top == Layer::Shortcuts {
            self.close_shortcuts(window, cx);
            return;
        }
        if let Some(question) = &self.controller.read(cx).model().controls.question {
            if question.pending || self.question_composing(window, cx) {
                return;
            }
            if self.back_from_question_editor(window, cx) {
                return;
            }
            if !self
                .controller
                .read(cx)
                .model()
                .controls
                .question
                .as_ref()
                .is_some_and(|q| q.request.dismissible)
            {
                return;
            }
            self.controller
                .update(cx, |this, cx| this.answer_question(true, cx));
            return;
        }
        if panels.top == Layer::Models {
            self.controller
                .update(cx, |this, cx| this.close_model_picker(cx));
            return;
        }
        if panels.top == Layer::Picker {
            self.cancel_picker(window, cx);
            return;
        }
        if panels.workspace != Workspace::Session {
            if panels.workspace == Workspace::Git {
                self.cancel_git_diff(window, cx);
            }
            return;
        }
        if textarea_is_composing(&self.composer, window, cx)
            || textarea_is_composing(&self.file_explorer.filter, window, cx)
            || self
                .side_ui
                .input
                .as_ref()
                .is_some_and(|input| textarea_is_composing(input, window, cx))
        {
            return;
        }
        if self.panels(cx).active(Pane::Main) && !self.active_completions(window, cx).is_empty() {
            self.completion_dismissed = Some((
                self.composer.read(cx).value().to_string(),
                self.composer.read(cx).cursor(),
            ));
            cx.notify();
            return;
        }
        if self.cancel_file_explorer(window, cx) {
            return;
        }
        if self.cancel_file(window, cx) {
            return;
        }
        if self.cancel_focused_side_recall(window, cx) || self.restore_expanded_side_chat(cx) {
            return;
        }
        if self.stop_side_if_focused(true, window, cx) {
            return;
        }
        let controller = self.controller.read(cx);
        if controller.model().root.workflow.dialog().is_some() {
            self.controller.update(cx, |this, cx| {
                if let Some(slot) = this.active_mut() {
                    slot.model.root.workflow.hide();
                }
                cx.notify();
            });
            return;
        }
        if controller.model().subtasks_panel_visible() {
            self.controller
                .update(cx, |this, cx| this.toggle_subtasks(cx));
            return;
        }
        if controller.model().controls.selected_child.is_none()
            && controller
                .active()
                .is_some_and(|slot| slot.edit.is_recalling())
        {
            self.controller.update(cx, |this, cx| {
                this.cancel_recall(cx);
            });
            return;
        }
        if controller.model().controls.side_chat_open
            && controller
                .active()
                .is_some_and(|slot| !slot.edit.is_awaiting_acceptance())
        {
            if !self.restore_expanded_side_chat(cx) {
                self.controller
                    .update(cx, |this, cx| this.close_side_chat_panel(cx));
            }
            return;
        }
        self.controller.update(cx, |this, cx| this.cancel(cx));
    }
}
/// Marks a button inside `TitleBar` as a non-draggable control on Windows.
/// `.occlude()` (`HitboxBehavior::BlockMouse`) excludes the underlying
/// `WindowControlArea::Drag` hitbox from `WM_NCHITTEST` (`HTCAPTION`), so
/// clicks use client-area `WM_LBUTTONDOWN`/`WM_LBUTTONUP` (with pointer
/// capture) and never trigger caption drag, double-click maximize, or the
/// system title-bar context menu. Stopping mouse-down propagation also guards
/// clicks that arrive before a preceding mouse-move refreshes GPUI's cached
/// hit test.
pub(super) fn title_bar_button(button: Button) -> Button {
    button
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
}

impl DesktopWindow {
    fn reveal_inspector(
        &mut self,
        pane: Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.files.viewer.is_none() || self.git_diff_open() {
            return false;
        }
        let parked = super::layout::inspector(self.controller.read(cx)) == Some(pane);
        self.close_file(window, cx);
        parked
    }
    fn focused_transcript(&self, window: &Window, cx: &App) -> Option<Entity<TranscriptView>> {
        match self.focused_pane(window, cx)? {
            Pane::Side => self.side_ui.transcript(),
            Pane::Main => Some(self.transcript.clone()),
            _ => None,
        }
    }
    fn with_transcript(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut TranscriptView, &mut Window, &mut Context<TranscriptView>),
    ) {
        let controller = self.controller.read(cx);
        let model = controller.model();
        if controller.pending_quit()
            || model.controls.models.is_open()
            || model.controls.question.is_some()
            || self.git_diff_open()
            || *controller.phase() != Phase::Live
        {
            return;
        }
        if let Some(transcript) = self.focused_transcript(window, cx) {
            transcript.update(cx, |view, cx| f(view, window, cx));
        }
    }
    fn confirm_decision(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        if controller.pending_quit() || controller.capturing_dialog() {
            return;
        }
        let model = controller.model();
        if model.controls.question.is_some() {
            if self.question_composing(window, cx) {
                return;
            }
            self.controller
                .update(cx, |controller, cx| controller.answer_question(false, cx));
        } else if !model.controls.models.is_open() && model.root.workflow.dialog().is_some() {
            self.controller.update(cx, |controller, cx| {
                controller.plan_decision(zevria_workflow::PlanDecision::Implement, cx)
            });
        }
    }
    pub(super) fn sidebar_visible(&self, width: f32) -> bool {
        if self.git_diff.changes_active()
            && let Some(visible) = self.git_diff.changes_sidebar_override
        {
            return visible;
        }
        self.sidebar_override
            .unwrap_or(width >= layout::SIDEBAR_AUTO_SHOW_WIDTH)
    }
    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_graph_file_diff_active() {
            self.toggle_git_graph_diff_branches(window, cx);
        } else {
            let visible = !self.sidebar_visible(f32::from(window.viewport_size().width));
            if self.git_diff.changes_active() {
                self.git_diff.changes_sidebar_override = Some(visible);
            } else {
                self.sidebar_override = Some(visible);
                if !visible {
                    self.file_explorer.overlay_open = false;
                }
            }
            cx.notify();
        }
    }

    fn title_strip(
        &self,
        width: f32,
        visible: bool,
        sidebar_width: f32,
        explorer_active: bool,
        graph_file_diff: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let path = self.workspace_display(cx).unwrap_or_default();
        // The caption spans the inspector as well as the transcript. Leave
        // room for the breadcrumb and (on Windows) the menu and caption buttons.
        const COLLAPSED_LEADING_BUDGET: f32 = 176.;
        const DETAIL_LABEL_MIN_ROOM: f32 = 600.;
        const DIFF_BRANCH_MIN_WIDTH: f32 = 900.;
        const DIFF_SUMMARY_MIN_WIDTH: f32 = 1080.;
        const DIFF_BRANCH_BADGE_MAX: f32 = 168.;
        const MAC_TRAFFIC_LIGHTS_WIDTH: f32 = 80.;
        const MAC_LEADING_MIN_WIDTH: f32 = 120.;
        let leading = if visible {
            sidebar_width
        } else {
            COLLAPSED_LEADING_BUDGET
        };
        let show_detail_label = width - leading >= DETAIL_LABEL_MIN_ROOM;
        let wide_diff_title = graph_file_diff && width >= DIFF_BRANCH_MIN_WIDTH;
        let mut main = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(style::SPACE_M))
            .px(px(style::COLUMN_INSET))
            .when(
                graph_file_diff && self.git_graph.diff_navigation_open(),
                |d| {
                    d.on_any_mouse_down(cx.listener(|this, _, window, cx| {
                        if this.dismiss_git_graph_diff_navigation(window, cx) {
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                    }))
                },
            );
        let transcript_shown = *self.controller.read(cx).phase() == Phase::Live;
        let controller = self.controller.read(cx);
        let model = controller.model();
        let can_git_diff = controller.config_error.is_none()
            && !controller.is_quitting()
            && controller.workspace().is_some();
        let git_diff_open = can_git_diff && self.git_diff_open();
        let git_tab = self.git_workspace_tab();
        if git_diff_open {
            let mode_name = match git_tab {
                GitWorkspaceTab::Changes => "Git diff",
                GitWorkspaceTab::Graph => "Git graph",
            };
            let title = if visible {
                mode_name.to_owned()
            } else {
                format!(
                    "{} › {mode_name}",
                    super::sidebar::workspace_name(controller)
                )
            };
            if !visible {
                main = main.child(title_bar_button(
                    Button::new("git-title-back-to-sessions")
                        .ghost()
                        .xsmall()
                        .flex_shrink_0()
                        .icon(Icon::new(gpui_kit::assets::IconName::ArrowLeft).size(px(13.)))
                        .label("Sessions")
                        .tooltip("Back to sessions")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_git_diff(window, cx);
                        })),
                ));
            }
            if wide_diff_title {
                main = main.child(title_bar_button(
                    Button::new("git-title-changes")
                        .ghost()
                        .xsmall()
                        .flex_shrink_0()
                        .icon(Icon::new(gpui_kit::assets::IconName::FileDiff).size(px(13.)))
                        .label(self.git_changes_label())
                        .tooltip(format!(
                            "Working-tree changes {}",
                            Shortcut::TOGGLE_GIT_DIFF.label()
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.switch_git_tab(GitWorkspaceTab::Changes, window, cx);
                        })),
                ));
            }
            main = main.child(
                style::CHROME
                    .apply(div())
                    .id("workspace-title")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!path.is_empty(), |title| {
                        title.tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx))
                    })
                    .child(style::observed_text(title)),
            );
            let meta = match git_tab {
                GitWorkspaceTab::Changes => self.git_diff_title_meta().map(|(branch, count)| {
                    let summary = if count == 1 {
                        "1 file".to_owned()
                    } else {
                        format!("{count} files")
                    };
                    (branch, summary)
                }),
                GitWorkspaceTab::Graph => self.git_graph_title_meta(),
            };
            if let Some((branch, summary)) = meta
                && (!graph_file_diff || wide_diff_title)
            {
                let branch_tooltip = branch.clone();
                main = main
                    .child(
                        style::meta()
                            .id("git-title-branch")
                            .test_support()
                            .flex()
                            .min_w_0()
                            .when(graph_file_diff, |badge| {
                                badge.max_w(px(DIFF_BRANCH_BADGE_MAX))
                            })
                            .items_center()
                            .gap(px(style::SPACE_XS))
                            .px(px(style::SPACE_S))
                            .py(px(style::SPACE_XXS))
                            .rounded(px(style::RADIUS_S))
                            .bg(t.surfaces.canvas)
                            .border_1()
                            .border_color(tone.hairline)
                            .text_color(t.text.secondary)
                            .tooltip(move |w, cx| Tooltip::new(branch_tooltip.clone()).build(w, cx))
                            .child(
                                Icon::new(gpui_kit::assets::IconName::GitBranch)
                                    .size(px(11.))
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(style::observed_text(branch)),
                            ),
                    )
                    .when(!graph_file_diff || width >= DIFF_SUMMARY_MIN_WIDTH, |row| {
                        row.child(
                            style::meta()
                                .truncate()
                                .text_color(t.text.muted)
                                .child(style::observed_text(summary)),
                        )
                    });
            }
        } else if transcript_shown
            && let Some(child) = model
                .controls
                .selected_child
                .as_ref()
                .and_then(|id| model.children.iter().find(|c| &c.state.id == id))
        {
            main = main
                .child(title_bar_button(
                    Button::new("back-to-root")
                        .ghost()
                        .small()
                        .label("Conversation")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller
                                .update(cx, |this, cx| this.select_pane(None, cx))
                        })),
                ))
                .child(style::label().text_color(t.text.muted).child("›"))
                .child(
                    style::CHROME
                        .apply(div())
                        .min_w_0()
                        .truncate()
                        .child(format!(
                            "{}: {}",
                            style::kind_label(child.state.kind),
                            child.state.title
                        )),
                )
                .child(style::tag("Read-only", t.text.secondary, cx));
        } else {
            let title = self.session_title(cx);
            let title = if visible {
                title
            } else {
                format!("{} › {title}", super::sidebar::workspace_name(controller))
            };
            main = main.child(
                style::CHROME
                    .apply(div())
                    .id("workspace-title")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!path.is_empty(), |title| {
                        title.tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx))
                    })
                    .child(style::observed_text(title)),
            );
        }
        main = main.child(div().flex_1());
        if can_git_diff {
            let changes_active = git_diff_open && git_tab == GitWorkspaceTab::Changes;
            let graph_active = git_diff_open && git_tab == GitWorkspaceTab::Graph;
            main = main
                .child(title_bar_button(
                    style::icon_button(
                        "toggle-file-explorer",
                        gpui_kit::assets::IconName::FolderTree,
                        format!("File explorer {}", Shortcut::TOGGLE_FILE_EXPLORER.label()),
                    )
                    .selected(explorer_active)
                    .when(explorer_active, |b| b.bg(tone.list_selected))
                    .aria_expanded(explorer_active)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_file_explorer(window, cx);
                    })),
                ))
                .when(!wide_diff_title, |row| {
                    row.child(title_bar_button(
                        style::icon_button(
                            "toggle-git-diff",
                            gpui_kit::assets::IconName::FileDiff,
                            format!("Git diff {}", Shortcut::TOGGLE_GIT_DIFF.label()),
                        )
                        .selected(changes_active)
                        .when(changes_active, |b| b.bg(tone.list_selected))
                        .aria_expanded(changes_active)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_git_diff(window, cx)),
                        ),
                    ))
                })
                .child(title_bar_button(
                    style::icon_button(
                        "toggle-git-graph",
                        gpui_kit::assets::IconName::GitGraph,
                        format!("Git graph {}", Shortcut::TOGGLE_GIT_GRAPH.label()),
                    )
                    .selected(graph_active)
                    .when(graph_active, |b| b.bg(tone.list_selected))
                    .aria_expanded(graph_active)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_git_graph(window, cx))),
                ));
        }
        if transcript_shown && !git_diff_open {
            main = main.child(
                div()
                    .child(title_bar_button(
                        style::icon_button(
                            "open-side-chat",
                            gpui_kit::assets::IconName::MessageSquare,
                            format!("Side Chat {}", Shortcut::TOGGLE_SIDE_CHAT.label()),
                        )
                        .tab_stop(false)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_side_chat(window, cx)),
                        ),
                    ))
                    // Paint after the occluded button so `KeepTextSelection` stays above its BlockMouse hitbox.
                    .keep_text_selection("preserve-title-selection"),
            );
        }
        if self.panels(cx).shows(Pane::Main) {
            let folded = self
                .focused_transcript(window, cx)
                .is_some_and(|view| view.read(cx).has_turn_folds());
            let (label, shortcut, help) = if folded {
                (
                    "Unfold all",
                    Shortcut::UNFOLD_ALL,
                    "Restore this pane’s default view. TUI zR expands everything.",
                )
            } else {
                (
                    "Fold earlier content",
                    Shortcut::FOLD_EARLIER,
                    "Keep each turn’s final output and summarize activity.",
                )
            };
            main = main.child(title_bar_button(
                Button::new("toggle-details")
                    .ghost()
                    .small()
                    .tab_stop(false)
                    .icon(gpui_kit::assets::IconName::ChevronsUpDown)
                    .when(show_detail_label, |button| button.label(label))
                    .accessibility_label(label)
                    .tooltip(format!("{label} {} — {help}", shortcut.label()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.with_transcript(window, cx, |view, window, cx| {
                            if view.has_turn_folds() {
                                view.unfold_all(window, cx);
                            } else {
                                view.fold_turns(TurnFold::AllFinals, window, cx);
                            }
                        });
                    })),
            ));
        }
        if transcript_shown
            && !git_diff_open
            && self.panels(cx).shows(Pane::Main)
            && model.root.workflow.submitted_artifact().is_some()
            && model.root.workflow.dialog().is_none()
        {
            main = main.child(title_bar_button(
                Button::new("review-plan")
                    .ghost()
                    .small()
                    .child(
                        div()
                            .size(px(5.))
                            .rounded(px(style::RADIUS_S))
                            .bg(t.workflow.plan),
                    )
                    .label("Review plan")
                    .disabled(
                        controller
                            .active()
                            .is_some_and(|slot| slot.edit.is_active()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller
                            .update(cx, |this, cx| this.open_plan_review(cx))
                    })),
            ));
        }
        main = main.child(title_bar_button(
            style::icon_button(
                "open-shortcuts",
                gpui_kit::assets::IconName::Keyboard,
                format!("Keyboard shortcuts {}", Shortcut::TOGGLE_SHORTCUTS.label()),
            )
            .flex_shrink_0()
            .aria_expanded(self.shortcuts_open())
            .on_click(cx.listener(|this, _, window, cx| this.toggle_shortcuts(window, cx))),
        ));
        let background = if visible {
            0
        } else {
            controller.background_activity_count()
        };
        let branches_open = graph_file_diff && self.git_graph.diff_branches_open();
        let sidebar_tooltip = if graph_file_diff {
            let verb = if branches_open { "Hide" } else { "Show" };
            format!("{verb} branches {}", Shortcut::TOGGLE_SIDEBAR.label())
        } else if visible {
            format!("Hide sidebar {}", Shortcut::TOGGLE_SIDEBAR.label())
        } else if background != 0 {
            format!(
                "Show sidebar {} · {background} background {}",
                Shortcut::TOGGLE_SIDEBAR.label(),
                if background == 1 {
                    "session"
                } else {
                    "sessions"
                }
            )
        } else {
            format!("Show sidebar {}", Shortcut::TOGGLE_SIDEBAR.label())
        };
        let left = div()
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .when(visible, |d| {
                d.w(px(sidebar_width))
                    .bg(t.surfaces.panel)
                    .border_r_1()
                    .border_color(tone.hairline)
            })
            .when(cfg!(target_os = "macos"), |d| {
                // Preserve room for the traffic lights, but let the Branches
                // label and caret size the rest of the leading group.
                d.child(div().w(px(MAC_TRAFFIC_LIGHTS_WIDTH)).flex_shrink_0())
                    .when(!visible, |d| d.min_w(px(MAC_LEADING_MIN_WIDTH)))
            })
            .when(cfg!(windows), |d| {
                d.pl(px(style::SPACE_M)).gap(px(style::SPACE_XS))
            })
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(title_bar_button(
                        style::icon_button("toggle-sidebar", IconName::PanelLeft, sidebar_tooltip)
                            .when(graph_file_diff, |b| {
                                b.aria_expanded(branches_open)
                                    .selected(branches_open)
                                    .when(branches_open, |b| b.bg(tone.list_selected))
                                    .when(wide_diff_title, |b| b.label("Branches"))
                                    .dropdown_caret(true)
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)),
                            ),
                    ))
                    .when(background != 0, |d| {
                        d.child(
                            style::active_dot(px(7.), t.feedback.info)
                                .id("background-sessions-indicator")
                                .test_support()
                                .absolute()
                                .top(px(2.))
                                .right(px(2.)),
                        )
                    }),
            );
        #[cfg(windows)]
        let left = left.child(
            div()
                .h_full()
                .when(visible, |d| d.flex_1().min_w_0())
                .child(self.menu_bar.clone()),
        );
        TitleBar::new()
            .h(px(style::TITLE_BAR))
            .pl_0()
            .border_b_1()
            .border_color(t.surfaces.border)
            .bg(t.surfaces.panel)
            .child(left)
            .child(main)
            .into_any_element()
    }
}

// Explicit actions (including native menu clicks) can bypass key contexts.
// Suspend the window behind the shortcuts sheet even before the next frame.
fn background_action<A: Action>(
    cx: &Context<DesktopWindow>,
    listener: impl Fn(&mut DesktopWindow, &A, &mut Window, &mut Context<DesktopWindow>) + 'static,
) -> impl Fn(&A, &mut Window, &mut App) + 'static {
    cx.listener(move |this, action, window, cx| {
        if this.panels(cx).top == Layer::Body {
            listener(this, action, window, cx);
        }
    })
}

impl DesktopWindow {
    fn main_panel(
        &mut self,
        transcript_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let question = self.question_dialog(window, cx);
        let show_composer = question.is_none()
            && self
                .controller
                .read(cx)
                .model()
                .controls
                .selected_child
                .is_none();
        let live_strip = self.live_activity_strip(question.is_some() || show_composer, cx);
        let has_live_strip = live_strip.is_some();
        let mut center = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(self.transcript.clone()))
            .children(live_strip);
        if let Some(question) = question {
            center = center.child(question);
        } else if show_composer {
            center = center.child(self.composer_view(has_live_strip, window, cx));
        }
        let center = center
            .child(self.status_bar(transcript_width, window, cx))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.selection
                    .on_pane_mouse_move(SelectionPane::Main, event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if !window.default_prevented()
                        && this.panels(cx).active(Pane::Main)
                        && matches!(this.focused_pane(window, cx), Some(Pane::Side | Pane::File))
                    {
                        window.focus(&this.window_focus, cx);
                    }
                    this.selection
                        .on_pane_mouse_down(SelectionPane::Main, event, cx);
                }),
            )
            .text_selection_scope(self.selection.scope_for(SelectionPane::Main));
        center.into_any_element()
    }
}

impl Render for DesktopWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = palette(cx);
        let width = f32::from(window.viewport_size().width);
        let panels = self.panels(cx);
        let graph_file_diff =
            panels.workspace == Workspace::Git && self.git_graph_file_diff_active();
        if panels.workspace == Workspace::Git && self.git_workspace_tab() == GitWorkspaceTab::Graph
        {
            self.sync_git_graph_file_diff(window, cx);
        }
        let geometry = self.geometry(window, cx);
        let visible = geometry.sidebar;
        let sidebar_width = geometry.sidebar_width;
        let explorer_active = !self.git_diff_open()
            && self.sidebar_tab == LeftSidebarTab::Files
            && (geometry.sidebar || geometry.sidebar_overlay);
        self.side_ui.layout = geometry.side;
        self.plan_width = geometry.inspector;
        self.plan_overlay = geometry.overlay;
        if panels.shows(Pane::File) {
            self.constrain_file_split_width(geometry, window, cx);
            self.sync_file_appearance(window, cx);
        }
        self.compact = geometry.compact_transcript();
        let mut root = div()
            .id("zevria-desktop")
            .test_support()
            .track_focus(&self.window_focus)
            .key_context(
                if !panels.active(Pane::Main) || self.active_completions(window, cx).is_empty() {
                    "ZevriaDesktop"
                } else {
                    "ZevriaDesktop ZevriaCompletion"
                },
            )
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(t.surfaces.canvas)
            .font(style::ui_font())
            .text_color(t.text.primary)
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<SidebarResize>, window, cx| {
                    this.resize_sidebar(event.event.position.x, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &actions::Quit, _, cx| {
                this.controller.update(cx, |this, cx| this.request_quit(cx))
            }))
            .on_action(
                cx.listener(|this, _: &actions::ToggleShortcuts, window, cx| {
                    if this.files.picker.is_some() {
                        return;
                    }
                    this.toggle_shortcuts(window, cx);
                }),
            )
            .on_action(background_action(
                cx,
                |this, _: &actions::QuickOpen, window, cx| {
                    this.quick_open(window, cx);
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleMarkdownPreview, window, cx| {
                    this.toggle_markdown_preview(window, cx)
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleMarkdownSplit, window, cx| {
                    this.toggle_markdown_split(window, cx)
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleFileOutline, _, cx| this.toggle_file_outline(cx),
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::FindInFile, window, cx| this.find_in_file(window, cx),
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::FindNext, _, cx| this.step_file_find(1, cx),
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::FindPrevious, _, cx| this.step_file_find(-1, cx),
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::OpenWorkspace, _, cx| {
                    this.open_workspace(cx);
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::NewSession, window, cx| {
                    if this.git_diff_open() {
                        this.close_git_diff(window, cx);
                    }
                    this.controller
                        .update(cx, |controller, cx| controller.new_session(cx));
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleSidebar, window, cx| this.toggle_sidebar(window, cx),
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleFileExplorer, window, cx| {
                    this.toggle_file_explorer(window, cx);
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleGitDiff, window, cx| {
                    this.toggle_git_diff(window, cx);
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleGitGraph, window, cx| {
                    this.toggle_git_graph(window, cx);
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleJobs, window, cx| {
                    if this.reveal_inspector(Pane::Jobs, window, cx) {
                        return;
                    }
                    if this.git_diff_open() {
                        this.close_git_diff(window, cx);
                    }
                    this.controller
                        .update(cx, |controller, cx| controller.toggle_jobs(cx));
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleSubtasks, window, cx| {
                    if this.reveal_inspector(Pane::Subtasks, window, cx) {
                        return;
                    }
                    if this.git_diff_open() {
                        this.close_git_diff(window, cx);
                    }
                    this.controller
                        .update(cx, |controller, cx| controller.toggle_subtasks(cx));
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleSideChat, window, cx| {
                    if this.git_diff_open() {
                        this.close_git_diff(window, cx);
                    }
                    this.toggle_side_chat(window, cx);
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::NewSideChat, window, cx| {
                    if this.git_diff_open() {
                        this.close_git_diff(window, cx);
                    }
                    if this.files.viewer.is_some() {
                        this.close_file(window, cx);
                    }
                    this.controller.update(cx, |controller, cx| {
                        controller.create_side_chat(None, None, cx)
                    });
                },
            ))
            .on_action(cx.listener(|this, _: &actions::Cancel, window, cx| {
                this.cancel(window, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::Stop, window, cx| {
                if this.panels(cx).top == Layer::Question {
                    this.controller
                        .update(cx, |controller, cx| controller.cancel(cx));
                    return;
                }
                match this.focused_pane(window, cx) {
                    Some(Pane::Side) => {
                        this.stop_side_if_focused(false, window, cx);
                    }
                    Some(Pane::Main) => this
                        .controller
                        .update(cx, |controller, cx| controller.cancel(cx)),
                    _ => {}
                }
            }))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleFold, window, cx| {
                    this.with_transcript(window, cx, |view, window, cx| {
                        view.fold_local(LocalFold::Toggle, window, cx)
                    });
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::Fold, window, cx| {
                    this.with_transcript(window, cx, |view, window, cx| {
                        view.fold_local(LocalFold::Close, window, cx)
                    });
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::Unfold, window, cx| {
                    this.with_transcript(window, cx, |view, window, cx| {
                        view.fold_local(LocalFold::Open, window, cx)
                    });
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ExpandAllThinking, window, cx| {
                    this.with_transcript(window, cx, |view, window, cx| {
                        view.set_all_thinking(true, window, cx)
                    });
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::CollapseAllThinking, window, cx| {
                    this.with_transcript(window, cx, |view, window, cx| {
                        view.set_all_thinking(false, window, cx)
                    });
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::FoldEarlier, window, cx| {
                    this.with_transcript(window, cx, |view, window, cx| {
                        view.fold_turns(TurnFold::AllFinals, window, cx)
                    });
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::FoldOlder, window, cx| {
                    this.with_transcript(window, cx, |view, window, cx| {
                        view.fold_turns(TurnFold::LastFinal, window, cx)
                    });
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::UnfoldAll, window, cx| {
                    this.with_transcript(window, cx, TranscriptView::unfold_all);
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::PreviousTurn, _, cx| {
                    if !this.panels(cx).active(Pane::Main) {
                        return;
                    }
                    this.transcript.update(cx, |view, cx| {
                        view.jump_turn(crate::turns::TurnDirection::Previous, cx);
                    });
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::NextTurn, _, cx| {
                    if !this.panels(cx).active(Pane::Main) {
                        return;
                    }
                    this.transcript.update(cx, |view, cx| {
                        view.jump_turn(crate::turns::TurnDirection::Next, cx);
                    });
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::JumpToBeginning, _, cx| {
                    if !this.panels(cx).active(Pane::Main) {
                        return;
                    }
                    this.transcript
                        .update(cx, |view, cx| view.jump_to_beginning(cx));
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::JumpToLatest, _, cx| {
                    if !this.panels(cx).active(Pane::Main) {
                        return;
                    }
                    this.transcript
                        .update(cx, |view, cx| view.jump_to_latest(cx))
                },
            ))
            .on_action(
                cx.listener(|this, _: &actions::ConfirmDecision, window, cx| {
                    if matches!(this.panels(cx).top, Layer::Question | Layer::Body) {
                        this.confirm_decision(window, cx);
                    }
                }),
            )
            .on_action(background_action(
                cx,
                |this, _: &actions::OpenModels, _, cx| this.open_models(cx),
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::ToggleMode, _, cx| {
                    if !this.panels(cx).active(Pane::Main) {
                        return;
                    }
                    let mode = if this.controller.read(cx).model().root.next_mode()
                        == zevria_foundation::SessionMode::Build
                    {
                        zevria_foundation::SessionMode::Plan
                    } else {
                        zevria_foundation::SessionMode::Build
                    };
                    this.controller
                        .update(cx, |controller, cx| controller.select_mode(mode, cx));
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::Submit, window, cx| {
                    if this.focused_pane(window, cx) == Some(Pane::Main)
                        && !textarea_is_composing(&this.composer, window, cx)
                    {
                        this.submit(window, cx);
                    }
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::Complete, window, cx| {
                    if this.panels(cx).active(Pane::Main) {
                        this.accept_completion(window, cx)
                    }
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::CompletionUp, window, cx| {
                    if !this.active_completions(window, cx).is_empty() {
                        this.completion_selected = this.completion_selected.saturating_sub(1);
                        cx.notify();
                    }
                },
            ))
            .on_action(background_action(
                cx,
                |this, _: &actions::CompletionDown, window, cx| {
                    let matches = this.active_completions(window, cx);
                    if !matches.is_empty() {
                        this.completion_selected =
                            (this.completion_selected + 1).min(matches.len() - 1);
                        cx.notify();
                    }
                },
            ));
        root = root.child(self.title_strip(
            width,
            visible,
            sidebar_width,
            explorer_active,
            graph_file_diff,
            window,
            cx,
        ));
        if panels.workspace == Workspace::Git {
            let mut body = div().flex_1().min_h_0().flex().relative();
            if visible {
                body = body.child(self.sidebar(sidebar_width, false, window, cx));
            }
            body = body.child(self.git_diff_workspace(window, cx));
            root = root.child(body);
        } else if let Some(screen) = self.screen(cx) {
            let mut body = div().flex_1().min_h_0().flex();
            if visible {
                body = body.child(self.sidebar(sidebar_width, false, window, cx));
            }
            root = root.child(body.child(div().flex_1().min_w_0().child(screen)));
        } else {
            let mut body = div().flex_1().min_h_0().flex().relative();
            if visible {
                body = body.child(self.sidebar(sidebar_width, false, window, cx));
            }
            for pane in [panels.left, panels.right].into_iter().flatten() {
                let content = match pane {
                    Pane::Main => Some(self.main_panel(geometry.main, window, cx)),
                    Pane::Side => self.side_chat_panel(window, cx),
                    Pane::File => self.file_panel(window, cx),
                    Pane::Plan => self.plan_panel(cx),
                    Pane::Mcp => self.mcp_panel(window, cx),
                    Pane::Jobs => self.jobs_panel(window, cx),
                    Pane::Subtasks => self.subtasks_panel(window, cx),
                };
                body = body.children(content);
            }
            if geometry.sidebar_overlay {
                body = body
                    .child(
                        div()
                            .id("file-explorer-overlay-backdrop")
                            .test_support()
                            .absolute()
                            .inset_0()
                            .bg(tones(cx).scrim)
                            .occlude()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_file_explorer(window, cx);
                                }),
                            ),
                    )
                    .child(self.sidebar(sidebar_width, true, window, cx));
            }
            root = root.child(body.child(self.selection.tracker(cx.weak_entity())));
        }
        if let Some(picker) = self.file_picker(window, cx) {
            root = root.child(picker);
        }
        if let Some(models) = self.model_picker(window, cx) {
            root = root.child(models);
        }
        if let Some(shortcuts) = self.shortcuts_sheet(window, cx) {
            root = root.child(shortcuts);
        }
        if self.controller.read(cx).pending_quit() {
            root = root.child(self.confirm_quit(cx));
        }
        root
    }
}
