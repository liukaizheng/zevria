//! The Side Chat rail reuses native transcript cards and keeps a separate draft.
use super::{
    button::ButtonRole,
    composer::{
        ACTIVITY_GAP, QueueTrayItem, SIDE_QUEUE_TRAY_IDS, action_button, attachments,
        render_queue_tray, stop_turn_button,
    },
    images,
    selection::SelectionPane,
    style,
    theme::{palette, tones},
    transcript::TranscriptView,
    window::{DesktopWindow, textarea_is_composing},
};
use crate::{
    actions::{self, Shortcut},
    controller::{FileQuoteTarget, ImageAttachmentTarget, Phase, SlotId},
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::{ElementExt as _, GlobalState, InteractiveElementExt as _};
use gpui_kit::component::{
    Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    input::{InputEvent, Textarea, TextareaState},
    menu::{ContextMenuExt, PopupMenuItem},
    resizable::{HandleEdge, resize_handle},
};
use gpui_kit::{prelude::*, *};
use zevria_foundation::{
    SIDE_CHAT_EXCERPT_BYTES, SideChatId, SideChatStatus, bound_side_chat_text,
};
use zevria_presentation::queue::VISIBLE_ROWS;

const SIDE_DRAFT_MAX_LINES: usize = 6;
// Only trim the tab and banner; the stored title and quote stay intact.
const TAB_TITLE_BYTES: usize = 36;
const QUOTE_PREVIEW_BYTES: usize = 360;
const SIDE_CHAT_MIN_WIDTH: f32 = 360.;
const SIDE_CHAT_DEFAULT_RATIO: f32 = 0.40;
const SIDE_CHAT_DEFAULT_MIN: f32 = 420.;
const SIDE_CHAT_DEFAULT_MAX: f32 = 600.;
const SIDE_CHAT_MIN_MAIN_DOCKED: f32 = 440.;
const SIDE_CHAT_EXPANDED_RATIO: f32 = 0.88;
const SIDE_CHAT_EXPANDED_MAX: f32 = 880.;
const SIDE_CHAT_EXPAND_MIN_DELTA: f32 = 16.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct SideChatLayout {
    pub width: f32,
    pub overlay: bool,
    pub min_drag: f32,
    pub max_drag: f32,
    pub expanded_width: f32,
    pub expanded_max_drag: f32,
}

impl SideChatLayout {
    pub(super) fn can_expand(self, expanded: bool) -> bool {
        // A docked panel can free the main pane even without getting wider.
        expanded || !self.overlay || self.expanded_width - self.width >= SIDE_CHAT_EXPAND_MIN_DELTA
    }
}

pub(super) fn compute_side_chat_layout(
    main_width: f32,
    custom_width: Option<f32>,
    expanded_custom_width: Option<f32>,
    expanded: bool,
) -> SideChatLayout {
    let main_width = main_width.max(0.);
    let min_width = SIDE_CHAT_MIN_WIDTH;
    let max_width = SIDE_CHAT_EXPANDED_MAX;
    let expanded_ratio = SIDE_CHAT_EXPANDED_RATIO;
    let min_drag = min_width.min(main_width);
    let can_dock = main_width >= min_width + SIDE_CHAT_MIN_MAIN_DOCKED;
    // Keep the normal mode fixed throughout a drag: if it fits docked, leave
    // the main pane its minimum width. Otherwise resize the overlay in place.
    let normal_max_drag = if can_dock {
        main_width - SIDE_CHAT_MIN_MAIN_DOCKED
    } else {
        main_width
    }
    .min(max_width);
    let expanded_max_drag = main_width;
    let default_width =
        (main_width * SIDE_CHAT_DEFAULT_RATIO).clamp(SIDE_CHAT_DEFAULT_MIN, SIDE_CHAT_DEFAULT_MAX);
    let normal_width = custom_width
        .unwrap_or(default_width)
        .clamp(min_drag, normal_max_drag);
    let default_expanded_width = (main_width * expanded_ratio)
        .max(normal_width)
        .min(max_width)
        .min(main_width);
    let expanded_width = if expanded {
        expanded_custom_width
            .unwrap_or(default_expanded_width)
            .clamp(min_drag, expanded_max_drag)
    } else {
        // Offer the default if the saved width wouldn't actually expand the panel.
        expanded_custom_width
            .map(|width| width.clamp(min_drag, expanded_max_drag))
            .filter(|&width| width - normal_width >= SIDE_CHAT_EXPAND_MIN_DELTA)
            .unwrap_or(default_expanded_width)
    };
    let (width, max_drag) = if expanded {
        (expanded_width, expanded_max_drag)
    } else {
        (normal_width, normal_max_drag)
    };
    // Keep the main session at full width throughout expanded drags.
    let overlay = expanded || main_width - width < SIDE_CHAT_MIN_MAIN_DOCKED;

    SideChatLayout {
        width,
        overlay,
        min_drag,
        max_drag,
        expanded_width,
        expanded_max_drag,
    }
}

impl SideChatPanelView {
    pub(super) fn transcript(&self) -> Option<Entity<TranscriptView>> {
        self.selected
            .and_then(|key| self.transcripts.get(&key))
            .cloned()
    }
}

pub(super) struct SideChatResize;

impl Render for SideChatResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

// Captured before a popup moves focus. Never follow the active tab on delivery.
#[derive(Clone)]
pub(super) struct SideQuote {
    source: FileQuoteTarget,
    draft: ImageAttachmentTarget,
    text: String,
}

#[derive(Default)]
pub(super) struct SideChatPanelView {
    selected: Option<(SlotId, SideChatId)>,
    source: Option<FileQuoteTarget>,
    conversation_focus: Option<FocusHandle>,
    quote_error: Option<String>,
    tabs: ScrollHandle,
    was_open: bool,
    pub(super) input: Option<Entity<TextareaState>>,
    last_synced_draft: String,
    last_draft_focus_generation: u64,
    pub(super) queue_expanded: bool,
    pub(super) focus: Option<FocusHandle>,
    transcripts: std::collections::HashMap<(SlotId, SideChatId), Entity<TranscriptView>>,
    input_subscription: Option<Subscription>,
    pub(super) custom_width: Option<f32>,
    pub(super) expanded_custom_width: Option<f32>,
    pub(super) expanded: bool,
    pub(super) layout: SideChatLayout,
    drag_grab_offset: Pixels,
}

impl DesktopWindow {
    pub(super) fn focus_side_composer(
        &self,
        id: SideChatId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.side_ui.selected
            == self
                .controller
                .read(cx)
                .active_slot_id()
                .map(|slot| (slot, id))
            && let Some(input) = &self.side_ui.input
        {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    pub(super) fn sync_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        let selected = controller
            .active()
            .filter(|slot| slot.phase == Phase::Live && slot.model.controls.side_chat_open)
            .and_then(|slot| {
                slot.model
                    .controls
                    .selected_side_chat
                    .map(|side| (slot.id, side))
            });
        let source = selected.and_then(|(_, id)| controller.file_quote_target(Some(id)));
        if source != self.side_ui.source {
            if let Some((_, id)) = selected
                && let Some(index) = controller
                    .model()
                    .side_chats
                    .iter()
                    .rev()
                    .position(|pane| pane.descriptor.id == id)
            {
                self.side_ui.tabs.scroll_to_item(index);
            }
            self.side_ui.source = source;
            self.side_ui.quote_error = None;
            self.selection.side_changed(window, cx);
        }
        let controller = self.controller.read(cx);
        let open = controller.model().controls.side_chat_open;
        let opening = open && !self.side_ui.was_open;
        self.side_ui.was_open = open;
        if open {
            self.side_ui.focus.get_or_insert_with(|| cx.focus_handle());
            let conversation = self
                .side_ui
                .conversation_focus
                .get_or_insert_with(|| cx.focus_handle())
                .clone();
            if opening && selected.is_none() && self.panels(cx).active(super::layout::Pane::Side) {
                window.focus(&conversation, cx);
            }
        } else {
            self.side_ui.expanded = false;
        }
        let controller = self.controller.read(cx);
        self.side_ui
            .transcripts
            .retain(|&(slot, id), _| controller.has_side_chat(slot, id));
        let focus_requested =
            self.side_ui.last_draft_focus_generation != controller.side_draft_focus_generation;
        self.side_ui.last_draft_focus_generation = controller.side_draft_focus_generation;
        if selected == self.side_ui.selected {
            if let (Some((_, id)), Some(input)) = (selected, self.side_ui.input.as_ref())
                && let Some(pane) = controller
                    .model()
                    .side_chats
                    .iter()
                    .find(|pane| pane.descriptor.id == id)
            {
                if pane.queue.len() <= VISIBLE_ROWS {
                    self.side_ui.queue_expanded = false;
                }
                let draft = pane.draft.clone();
                if focus_requested || input.read(cx).value().as_ref() != draft {
                    if !focus_requested
                        && self.side_ui.last_synced_draft == draft
                        && textarea_is_composing(input, window, cx)
                    {
                        return;
                    }
                    let end = draft.len();
                    self.side_ui.last_synced_draft.clone_from(&draft);
                    let focus_input =
                        focus_requested && self.panels(cx).active(super::layout::Pane::Side);
                    input.update(cx, |input, cx| {
                        input.set_value(draft, window, cx);
                        if focus_requested {
                            input.set_selected_range(end..end, cx);
                            if focus_input {
                                input.focus(window, cx);
                            }
                        }
                    });
                } else {
                    self.side_ui.last_synced_draft.clone_from(&draft);
                }
            }
            return;
        }
        self.side_ui.selected = selected;
        self.side_ui.queue_expanded = false;
        let Some((slot, id)) = selected else {
            let focused = self
                .side_ui
                .focus
                .as_ref()
                .is_some_and(|focus| focus.contains_focused(window, cx))
                || self
                    .side_ui
                    .input
                    .as_ref()
                    .is_some_and(|input| input.focus_handle(cx).contains_focused(window, cx));
            self.side_ui.input = None;
            self.side_ui.last_synced_draft.clear();
            self.side_ui.input_subscription = None;
            if focused
                && *controller.phase() == Phase::Live
                && controller.model().controls.selected_child.is_none()
                && !controller.capturing_dialog()
            {
                self.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            }
            return;
        };
        let draft = controller
            .model()
            .side_chats
            .iter()
            .find(|pane| pane.descriptor.id == id)
            .map(|pane| pane.draft.clone())
            .unwrap_or_default();
        self.side_ui.last_synced_draft.clone_from(&draft);
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, SIDE_DRAFT_MAX_LINES)
                .placeholder("Ask a follow-up")
                .submit_on_enter(true)
        });
        input.update(cx, |input, cx| {
            input.set_value(draft, window, cx);
            if self.panels(cx).active(super::layout::Pane::Side) {
                input.focus(window, cx);
            }
        });
        let watch = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if this.side_ui.selected != Some((slot, id))
                    || this.controller.read(cx).active_slot_id() != Some(slot)
                {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        let draft = input.read(cx).value().to_string();
                        this.controller.update(cx, |controller, cx| {
                            controller.update_side_draft(id, draft, cx);
                            if let Some(pane) = controller
                                .model()
                                .side_chats
                                .iter()
                                .find(|pane| pane.descriptor.id == id)
                            {
                                this.side_ui.last_synced_draft.clone_from(&pane.draft);
                            }
                        });
                    }
                    InputEvent::PressEnter {
                        shift: false,
                        secondary: false,
                    } => {
                        if textarea_is_composing(input, window, cx) {
                            return;
                        }
                        this.send_side_draft(id, window, cx);
                    }
                    _ => {}
                }
            },
        );
        let controller = self.controller.clone();
        let focus = self.side_ui.conversation_focus.clone().unwrap();
        self.side_ui
            .transcripts
            .entry((slot, id))
            .or_insert_with(|| {
                let transcript = cx
                    .new(|cx| TranscriptView::new_side(controller, focus, (slot, id), window, cx));
                cx.observe(&transcript, |_, _, cx| cx.notify()).detach();
                transcript
            });
        self.side_ui.input = Some(input);
        self.side_ui.input_subscription = Some(watch);
    }

    fn send_side_draft(&mut self, id: SideChatId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panels(cx).active(super::layout::Pane::Side)
            || self.controller.read(cx).model().controls.selected_side_chat != Some(id)
        {
            return;
        }
        let draft = self
            .side_ui
            .input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        let controller = self.controller.read(cx);
        let Some(pane) = controller
            .model()
            .side_chats
            .iter()
            .find(|pane| pane.descriptor.id == id)
        else {
            return;
        };
        if pane.edit.is_awaiting_acceptance() {
            return;
        }
        let prev_queue_len = pane.queue.len();
        if pane.edit.is_none()
            && let Some(path) = zevria_presentation::file_view::open_command(&draft)
        {
            if self.open_workspace_file(Some(id), path.map(str::to_owned), window, cx) {
                self.controller
                    .update(cx, |c, cx| c.update_side_draft(id, String::new(), cx));
            }
            return;
        }
        self.controller.update(cx, |c, cx| {
            if c.model()
                .side_chats
                .iter()
                .any(|pane| pane.descriptor.id == id && pane.draft != draft)
            {
                c.update_side_draft(id, draft, cx);
            }
            c.submit_side_chat(id, cx);
        });
        self.sync_side_chat(window, cx);
        let enqueued = self
            .controller
            .read(cx)
            .model()
            .side_chats
            .iter()
            .find(|pane| pane.descriptor.id == id)
            .is_some_and(|pane| pane.queue.len() > prev_queue_len);
        if enqueued && let Some(input) = self.side_ui.input.as_ref() {
            input.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    pub(super) fn side_quote(&self, window: &mut Window, cx: &mut App) -> Option<SideQuote> {
        if self.selection.active() != SelectionPane::SideChat
            || !self.panels(cx).active(super::layout::Pane::Side)
            || self
                .side_ui
                .input
                .as_ref()
                .is_some_and(|input| input.focus_handle(cx).contains_focused(window, cx))
        {
            return None;
        }
        let source = self.side_ui.source.clone()?;
        let controller = self.controller.read(cx);
        if !source.current(controller) {
            return None;
        }
        let draft = controller.image_attachment_target(source.side)?;
        let text = self
            .side_ui
            .transcript()?
            .update(cx, |this, cx| this.side_selection(window, cx))?;
        Some(SideQuote {
            source,
            draft,
            text,
        })
    }

    pub(super) fn add_side_quote(
        &mut self,
        quote: SideQuote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = quote.source.side else {
            return;
        };
        let controller = self.controller.read(cx);
        if !self.panels(cx).active(super::layout::Pane::Side)
            || !quote.source.current(controller)
            || controller.image_attachment_target(Some(id)) != Some(quote.draft)
        {
            return;
        }
        let result = self.controller.update(cx, |c, cx| {
            c.change_quote(
                &quote.source,
                |selections| {
                    selections
                        .push_conversation(zevria_foundation::ConversationSelection {
                            excerpt: quote.text,
                        })
                        .map_err(|err| err.to_string())
                },
                cx,
            )
        });
        self.side_ui.quote_error = result.err();
        if self.side_ui.quote_error.is_none() {
            self.focus_side_composer(id, window, cx);
        }
        cx.notify();
    }

    pub(super) fn active_transcript_selection(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if matches!(
            self.selection.active(),
            SelectionPane::SideChat | SelectionPane::FilePreview
        ) || self.composer.focus_handle(cx).contains_focused(window, cx)
            || self
                .side_ui
                .input
                .as_ref()
                .is_some_and(|input| input.focus_handle(cx).contains_focused(window, cx))
        {
            return None;
        }
        let text = self
            .transcript
            .read(cx)
            .selected_diff(window, cx)
            .unwrap_or_else(|| gpui_kit::base::TextSelection::selected_text(window, cx));
        let text = bound_side_chat_text(&text, SIDE_CHAT_EXCERPT_BYTES);
        (!text.is_empty()).then(|| text.to_owned())
    }

    pub(super) fn side_action_allowed(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let controller = self.controller.read(cx);
        if self.panels(cx).top != super::layout::Layer::Body
            || *controller.phase() != Phase::Live
            || controller.model().root.workflow.dialog().is_some()
            || self
                .files
                .viewer
                .as_ref()
                .is_some_and(|v| v.find_focused(window, cx))
        {
            return false;
        }
        !std::iter::once(&self.composer)
            .chain(self.side_ui.input.iter())
            .any(|input| {
                input.focus_handle(cx).contains_focused(window, cx)
                    && textarea_is_composing(input, window, cx)
            })
    }

    pub(super) fn focus_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.side_action_allowed(window, cx) {
            return;
        }
        if self.git_diff_open() {
            self.close_git_diff(window, cx);
        }
        if let Some(viewer) = &self.files.viewer {
            if viewer.owner.side.is_none() {
                self.close_file(window, cx);
            } else {
                self.files.expanded = false;
            }
        }
        let model = self.controller.read(cx).model();
        if !model.controls.side_chat_open || model.side_chats.is_empty() {
            self.controller
                .update(cx, |c, cx| c.ensure_side_chat_open(cx));
        } else if let Some((_, id)) = self.side_ui.selected {
            if self
                .side_ui
                .input
                .as_ref()
                .is_some_and(|i| i.focus_handle(cx).contains_focused(window, cx))
            {
                if let Some(focus) = &self.side_ui.conversation_focus {
                    window.focus(focus, cx);
                }
            } else {
                self.focus_side_composer(id, window, cx);
            }
        } else if let Some(focus) = &self.side_ui.conversation_focus {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    pub(super) fn new_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.side_action_allowed(window, cx) {
            return;
        }
        if self.git_diff_open() {
            self.close_git_diff(window, cx);
        }
        if self.files.viewer.is_some() {
            self.close_file(window, cx);
        }
        self.controller
            .update(cx, |c, cx| c.create_side_chat(None, None, cx));
    }

    fn select_side_tab(&mut self, id: SideChatId, window: &mut Window, cx: &mut Context<Self>) {
        if self.controller.read(cx).model().controls.selected_side_chat == Some(id) {
            return;
        }
        if self.files.viewer.is_some() {
            self.close_file(window, cx);
        }
        self.controller
            .update(cx, |c, cx| c.select_side_chat(id, cx));
    }

    fn navigate_side_tabs(
        &mut self,
        position: Option<usize>,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.side_keys_active(window, cx) {
            return;
        }
        let model = self.controller.read(cx).model();
        let count = model.side_chats.len();
        if count < 2 {
            return;
        }
        let mut tabs = model.side_chats.iter().rev();
        let index = position.unwrap_or_else(|| {
            let current = tabs
                .clone()
                .position(|p| Some(p.descriptor.id) == model.controls.selected_side_chat)
                .unwrap_or_default();
            if forward {
                (current + 1) % count
            } else {
                (current + count - 1) % count
            }
        });
        if let Some(pane) = tabs.nth(index) {
            self.select_side_tab(pane.descriptor.id, window, cx);
        }
    }

    fn side_keys_active(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.focused_pane(window, cx) == Some(super::layout::Pane::Side)
            && self.side_action_allowed(window, cx)
    }

    fn close_side_chat(&mut self, cx: &mut Context<Self>) {
        self.controller
            .update(cx, |controller, cx| controller.close_side_chat_panel(cx));
    }

    pub(super) fn toggle_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files.viewer.is_some() {
            let parked = !self.panels(cx).shows(super::layout::Pane::Side)
                && self.controller.read(cx).model().controls.side_chat_open;
            self.close_file(window, cx);
            if parked {
                if let Some(input) = &self.side_ui.input {
                    input.update(cx, |s, cx| s.focus(window, cx));
                }
                return;
            }
        }
        let excerpt = self.active_transcript_selection(window, cx);
        self.controller.update(cx, |controller, cx| {
            if let Some(excerpt) = excerpt {
                controller.create_side_chat(None, Some(excerpt), cx);
            } else {
                controller.toggle_side_chat(cx);
            }
        });
    }

    pub(super) fn restore_expanded_side_chat(&mut self, cx: &mut Context<Self>) -> bool {
        if self.files.side_only {
            self.files.side_only = false;
            cx.notify();
            true
        } else if self.side_ui.expanded {
            self.side_ui.expanded = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(super) fn toggle_expanded_side_chat(&mut self, cx: &mut Context<Self>) {
        if self.files.viewer.is_some() {
            self.files.side_only = !self.files.side_only;
            cx.notify();
            return;
        }
        if self.restore_expanded_side_chat(cx) {
            return;
        }
        let layout = self.side_ui.layout;
        if !layout.can_expand(false) {
            return;
        }
        if self.side_ui.expanded_custom_width.is_some_and(|saved| {
            saved.clamp(layout.min_drag, layout.expanded_max_drag) - layout.width
                < SIDE_CHAT_EXPAND_MIN_DELTA
        }) {
            self.side_ui.expanded_custom_width = None;
        }
        self.side_ui.expanded = true;
        cx.notify();
    }

    pub(super) fn resize_side_chat(&mut self, pointer_from_right: Pixels, cx: &mut Context<Self>) {
        let layout = self.side_ui.layout;
        let desired = f32::from(pointer_from_right + self.side_ui.drag_grab_offset);
        let width = desired.clamp(layout.min_drag, layout.max_drag);
        let target = if self.side_ui.expanded {
            &mut self.side_ui.expanded_custom_width
        } else {
            &mut self.side_ui.custom_width
        };
        if *target != Some(width) {
            *target = Some(width);
            cx.notify();
        }
    }

    fn reset_side_chat_width(&mut self, cx: &mut Context<Self>) {
        let target = if self.side_ui.expanded {
            &mut self.side_ui.expanded_custom_width
        } else {
            &mut self.side_ui.custom_width
        };
        if target.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn cancel_focused_side_recall(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((slot, id)) = self.side_ui.selected else {
            return false;
        };
        if !self
            .side_ui
            .focus
            .as_ref()
            .is_some_and(|focus| focus.contains_focused(window, cx))
        {
            return false;
        }
        self.controller
            .update(cx, |c, cx| c.cancel_side_recall(slot, id, cx))
    }

    pub(super) fn stop_side_if_focused(
        &mut self,
        close_if_idle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((slot, id)) = self.side_ui.selected else {
            return false;
        };
        if self.controller.read(cx).active_slot_id() == Some(slot)
            && self
                .side_ui
                .focus
                .as_ref()
                .is_some_and(|focus| focus.contains_focused(window, cx))
        {
            let running = self
                .controller
                .read(cx)
                .model()
                .side_chats
                .iter()
                .any(|pane| pane.descriptor.id == id && pane.is_running());
            if running {
                self.controller
                    .update(cx, |controller, cx| controller.cancel_side_chat(id, cx));
                true
            } else if close_if_idle {
                if !self.restore_expanded_side_chat(cx) {
                    self.controller
                        .update(cx, |controller, cx| controller.close_side_chat_panel(cx));
                }
                true
            } else {
                false
            }
        } else {
            false
        }
    }

    pub(super) fn side_chat_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = palette(cx);
        let tone = tones(cx);
        let controller = self.controller.read(cx);
        let capturing = controller.capturing_dialog();
        let m = controller.model();
        if !m.controls.side_chat_open {
            return None;
        }
        let selected = m.controls.selected_side_chat;
        let running_ink = super::status::accent(&m.root, cx);
        let tabs = m
            .side_chats
            .iter()
            .rev()
            .map(|pane| {
                let status = if pane.is_running() || pane.queue.is_running_nonempty() {
                    SideChatStatus::Running
                } else {
                    pane.descriptor.status
                };
                let mut tooltip =
                    format!("{} ({})", pane.descriptor.title, pane.descriptor.short_id);
                if !pane.queue.is_empty() {
                    let paused = if pane.queue.is_paused() {
                        " (paused)"
                    } else {
                        ""
                    };
                    tooltip.push_str(&format!(" · {} queued{paused}", pane.queue.len()));
                }
                (
                    pane.descriptor.id,
                    status,
                    bound_side_chat_text(&pane.descriptor.title, TAB_TITLE_BYTES).to_owned(),
                    tooltip,
                )
            })
            .collect::<Vec<_>>();
        let current = m
            .side_chats
            .iter()
            .find(|pane| Some(pane.descriptor.id) == selected);
        let running = current.is_some_and(|pane| pane.is_running());
        let cancelling = current.is_some_and(|pane| pane.cancelling);
        let queue_mode = current.is_some_and(|pane| pane.is_queue_mode());
        let can_send_queued =
            current.is_some_and(|pane| pane.selections.is_empty() && pane.can_send_queued_now());
        let can_edit_queued = current.is_some_and(|pane| pane.can_edit_queued());
        let editing = current.is_some_and(|pane| pane.edit.is_active());
        let awaiting = current.is_some_and(|pane| pane.edit.is_awaiting_acceptance());
        let recovery =
            !editing && current.is_some_and(|pane| !pane.draft_slot.recovery().is_empty());
        let draft_empty = current.is_none_or(|pane| pane.draft_is_empty());
        let editable = current.is_some() && !capturing && !awaiting;
        let empty =
            current.is_none_or(|pane| pane.draft.trim().is_empty() && pane.draft_images.is_empty());
        let queue_paused = current.and_then(|pane| pane.queue.paused());
        let queue_items: Vec<QueueTrayItem> = current
            .map(|pane| {
                pane.queue
                    .items()
                    .iter()
                    .map(|item| QueueTrayItem {
                        mode: item.mode,
                        preview: item.preview.clone(),
                        file_quote_count: item.draft.selections.len(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let draft_images = current
            .map(|pane| pane.draft_images.clone())
            .unwrap_or_default();
        let banner = current.map(|pane| (pane.descriptor.title.clone(), pane.banner()));
        let excerpt = current
            .and_then(|pane| pane.quoted_excerpt.as_ref())
            .map(|text| bound_side_chat_text(text, QUOTE_PREVIEW_BYTES).to_owned());
        let error = self
            .side_ui
            .quote_error
            .clone()
            .or_else(|| current.and_then(|pane| pane.error.clone()));
        let live_activity = current
            .filter(|pane| pane.model.session.has_turn_work())
            .map(|pane| super::status::working_activity(&pane.model, cancelling));
        let layout = self.side_ui.layout;
        let expanded = if self.files.viewer.is_some() {
            self.files.side_only
        } else {
            self.side_ui.expanded
        };
        let can_expand = self.files.viewer.is_some() || layout.can_expand(expanded);
        let (expand_icon, expand_label) = if expanded {
            (Lucide::Minimize2, "Restore Side Chat width")
        } else {
            (Lucide::Maximize2, "Expand Side Chat")
        };
        let header = div()
            .h(px(46.))
            .flex_shrink_0()
            .px(px(14.))
            .gap(px(style::SPACE_M))
            .flex()
            .items_center()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Side Chat"))
            .child(
                style::meta()
                    .rounded(px(style::RADIUS_S))
                    .bg(t.surfaces.panel)
                    .text_color(t.text.secondary)
                    .px(px(5.))
                    .child("Read-only"),
            )
            .child(div().flex_1())
            .child(
                Button::new("side-chat-new")
                    .ghost()
                    .small()
                    .label("+ New")
                    .tooltip(format!(
                        "New Side Chat ({})",
                        Shortcut::NEW_SIDE_CHAT.label()
                    ))
                    .on_click(cx.listener(|this, _, window, cx| this.new_side_chat(window, cx))),
            )
            .child(
                style::icon_button("side-chat-expand", expand_icon, expand_label)
                    .tooltip(format!(
                        "{expand_label} ({})",
                        Shortcut::EXPAND_SIDE_CHAT.label()
                    ))
                    .disabled(!can_expand)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_expanded_side_chat(cx))),
            )
            .child(
                Button::new("side-chat-close")
                    .ghost()
                    .small()
                    .label("Close")
                    .tooltip(format!(
                        "Close Side Chat ({})",
                        Shortcut::CLOSE_SIDE_CHAT.label()
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.close_side_chat(cx))),
            );
        let mut panel = div()
            .id("side-chat-panel")
            .key_context("ZevriaSideChat")
            .on_action(cx.listener(|this, _: &actions::NextSideChat, window, cx| {
                this.navigate_side_tabs(None, true, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &actions::PreviousSideChat, window, cx| {
                    this.navigate_side_tabs(None, false, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, tab: &actions::SelectSideChat, window, cx| {
                    this.navigate_side_tabs(Some(tab.0), true, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::ExpandSideChat, window, cx| {
                    if this.side_keys_active(window, cx) {
                        this.toggle_expanded_side_chat(cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &actions::CloseSideChat, window, cx| {
                if this.side_keys_active(window, cx) {
                    this.close_side_chat(cx);
                }
            }))
            .test_support()
            .relative()
            .w(px(layout.width))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(t.surfaces.canvas)
            .when(!self.panels(cx).shows(super::layout::Pane::File), |d| {
                d.border_l_1()
            })
            .border_color(t.surfaces.border)
            .when_some(self.side_ui.focus.clone(), |d, focus| d.track_focus(&focus))
            .when(layout.overlay, |d| {
                d.absolute().right_0().top_0().occlude().shadow_lg()
            })
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.selection
                    .on_pane_mouse_move(SelectionPane::SideChat, event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if !window.default_prevented()
                        && this.panels(cx).active(super::layout::Pane::Side)
                        && let Some(focus) = &this.side_ui.focus
                        && !focus.contains_focused(window, cx)
                    {
                        window.focus(focus, cx);
                    }
                    this.selection
                        .on_pane_mouse_down(SelectionPane::SideChat, event, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<SideChatResize>, _, cx| {
                    this.resize_side_chat(event.bounds.right() - event.event.position.x, cx);
                }),
            )
            .child(header);
        let mut thread_list = div()
            .id("side-chat-threads")
            .track_scroll(&self.side_ui.tabs)
            .flex()
            .gap(px(style::SPACE_XS))
            .overflow_x_scroll()
            .flex_shrink_0()
            .px(px(style::SIDE_COLUMN_INSET))
            .pt(px(style::SPACE_XXS))
            .pb(px(style::SPACE_M));
        for (index, (id, state, short_title, tooltip)) in tabs.into_iter().enumerate() {
            let key_hint = Shortcut::SIDE_TABS
                .get(index)
                .map(|key| format!(" · {}", key.label()))
                .unwrap_or_default();
            let active = Some(id) == selected;
            let (ink, state_label) = match state {
                SideChatStatus::Running => (running_ink, "running"),
                SideChatStatus::Failed => (t.feedback.error, "failed"),
                SideChatStatus::Idle => (t.text.muted, "idle"),
            };
            let icon = match state {
                SideChatStatus::Running => style::active_dot(px(style::ICON_SMALL), ink)
                    .id("side-tab-active")
                    .test_support()
                    .into_any_element(),
                SideChatStatus::Failed => Icon::new(Lucide::CircleX)
                    .size(px(style::ICON_SMALL))
                    .text_color(ink)
                    .into_any_element(),
                SideChatStatus::Idle => Icon::new(Lucide::Circle)
                    .size(px(9.))
                    .text_color(ink)
                    .into_any_element(),
            };
            let button = Button::new(SharedString::from(format!("side-tab-{id}")))
                .ghost()
                .small()
                .h(px(26.))
                .px(px(style::SPACE_M))
                .gap(px(5.))
                .flex_shrink_0()
                .accessibility_label(format!(
                    "{tooltip}, {state_label}{}",
                    if active { ", selected" } else { "" }
                ))
                .tooltip(format!("{tooltip} · {state_label}{key_hint}"))
                .when(active, |b| {
                    b.bg(tone.list_selected)
                        .border_1()
                        .border_color(t.surfaces.border)
                })
                .child(icon)
                .child(
                    style::LABEL
                        .apply(div())
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(style::observed_text(short_title)),
                );
            thread_list = thread_list.child(button.on_click(
                cx.listener(move |this, _, window, cx| this.select_side_tab(id, window, cx)),
            ));
        }
        panel = panel.child(thread_list);
        if let Some((title, banner)) = banner {
            panel = panel.child(
                div()
                    .px(px(style::SPACE_XL))
                    .py(px(style::SPACE_M))
                    .flex_shrink_0()
                    .bg(t.surfaces.panel)
                    .border_t_1()
                    .border_b_1()
                    .border_color(t.surfaces.border)
                    .child(
                        style::SECONDARY
                            .apply(div())
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title),
                    )
                    .child(
                        style::META
                            .apply(div())
                            .text_color(t.text.muted)
                            .child(banner),
                    ),
            );
        }
        if let Some(excerpt) = excerpt {
            panel = panel.child(
                style::SECONDARY
                    .apply(div())
                    .mx(px(style::SPACE_XL))
                    .mt(px(style::SPACE_L))
                    .pl(px(10.))
                    .border_l_1()
                    .border_color(tone.thread)
                    .text_color(t.text.secondary)
                    .child(excerpt),
            );
        }
        let transcript = self.side_ui.transcript();
        let menu_source = self.side_ui.source.clone();
        let owner = cx.entity().downgrade();
        panel = panel.child(
            div()
                .id("side-conversation")
                .test_support()
                .key_context("ZevriaSideConversation")
                .on_action(
                    cx.listener(|this, _: &actions::QuoteSideSelection, window, cx| {
                        if this.side_keys_active(window, cx)
                            && let Some(quote) = this.side_quote(window, cx)
                        {
                            this.add_side_quote(quote, window, cx);
                        }
                    }),
                )
                .when_some(self.side_ui.conversation_focus.clone(), |d, f| {
                    d.track_focus(&f)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.side_ui.quote_error = None;
                        if !window.default_prevented()
                            && let Some(focus) = &this.side_ui.conversation_focus
                            && !focus.contains_focused(window, cx)
                        {
                            window.focus(focus, cx);
                        }
                    }),
                )
                .flex_1()
                .min_h_0()
                .when_some(transcript, |div, view| div.child(view))
                .when(selected.is_none(), |d| {
                    style::CHROME
                        .apply(d.p(px(20.)))
                        .text_color(t.text.muted)
                        .child("Start a side chat without interrupting the main conversation.")
                })
                .context_menu(move |menu, window, cx| {
                    let Some(owner) = owner.upgrade() else {
                        return menu;
                    };
                    // The menu builder itself may run after a tab switch.
                    if menu_source != owner.read(cx).side_ui.source {
                        return menu;
                    }
                    let quote = owner.update(cx, |this, cx| this.side_quote(window, cx));
                    let copy = quote.as_ref().map(|q| q.text.clone());
                    menu.item(
                        PopupMenuItem::new("Copy")
                            .disabled(copy.is_none())
                            .on_click(move |_, _, cx| {
                                if let Some(text) = &copy {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                }
                            }),
                    )
                    .item(
                        PopupMenuItem::new(format!(
                            "Quote selection    {}",
                            Shortcut::QUOTE_FILE.label()
                        ))
                        .disabled(quote.is_none())
                        .on_click(move |_, window, cx| {
                            if let Some(quote) = quote.clone() {
                                owner.update(cx, |this, cx| this.add_side_quote(quote, window, cx));
                            }
                        }),
                    )
                }),
        );
        if let Some(activity) = live_activity {
            panel = panel.child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .bg(t.surfaces.canvas)
                    .px(px(style::SIDE_COLUMN_INSET))
                    .pt(px(style::SPACE_S))
                    .pb(px(ACTIVITY_GAP))
                    .child(
                        style::Measure::column().child(super::status::live_activity_row(
                            "side-turn-live-activity",
                            activity,
                            running_ink,
                            !capturing,
                            cx,
                        )),
                    ),
            );
        }
        if let Some(error) = error {
            panel = panel.child(
                style::SECONDARY
                    .apply(div())
                    .px(px(14.))
                    .text_color(t.feedback.error)
                    .child(error),
            );
        }
        if let (Some(id), Some(input)) = (selected, self.side_ui.input.clone()) {
            let queue_tray = (!queue_items.is_empty()).then(|| {
                render_queue_tray(
                    SIDE_QUEUE_TRAY_IDS,
                    &queue_items,
                    queue_paused,
                    self.side_ui.queue_expanded,
                    false,
                    can_send_queued,
                    can_edit_queued,
                    capturing || editing,
                    move |this, _, cx| {
                        this.controller.update(cx, |c, cx| {
                            c.send_side_queued_now(id, cx);
                        });
                    },
                    move |this, _, cx| {
                        this.side_ui.queue_expanded = false;
                        this.controller.update(cx, |c, cx| {
                            c.clear_side_queue(id, cx);
                        });
                    },
                    move |this, index, _, cx| {
                        this.controller.update(cx, |c, cx| {
                            c.edit_side_queued(id, index, cx);
                        });
                    },
                    move |this, index, _, cx| {
                        this.controller.update(cx, |c, cx| {
                            c.remove_side_queued(id, index, cx);
                        });
                    },
                    |this, _, cx| {
                        this.side_ui.queue_expanded = !this.side_ui.queue_expanded;
                        cx.notify();
                    },
                    cx,
                )
            });
            if let Some(tray) = queue_tray {
                panel = panel.child(
                    div()
                        .mx(px(style::SIDE_COLUMN_INSET))
                        .mb(px(style::SPACE_S))
                        .flex_shrink_0()
                        .child(tray),
                );
            }
            let send_label = if editing {
                "Resend"
            } else if empty && can_send_queued {
                "Send queued"
            } else if queue_mode {
                "Queue"
            } else {
                "Send"
            };
            let send_disabled = !editable || (empty && !can_send_queued);
            let send_role = if !empty || can_send_queued {
                ButtonRole::NeutralPrimary
            } else {
                ButtonRole::Quiet
            };
            let send = action_button("side-send", send_role)
                .label(send_label)
                .tooltip(format!(
                    "{send_label} {}\nNew line {}",
                    Shortcut::ENTER.label(),
                    Shortcut::SHIFT_ENTER.label()
                ))
                .disabled(send_disabled)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.send_side_draft(id, window, cx);
                }));
            let mut trailing = div().flex().items_center().gap(px(style::SPACE_S));
            if editing
                && !awaiting
                && let Some((slot, id)) = self.side_ui.selected
            {
                trailing = trailing.child(
                    Button::new("side-cancel-edit")
                        .ghost()
                        .small()
                        .label("Cancel")
                        .tooltip("Cancel edit (Esc)")
                        .disabled(!editable)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.controller.update(cx, |c, cx| {
                                c.cancel_side_recall(slot, id, cx);
                            });
                        })),
                );
            }
            if recovery {
                trailing = trailing.child(
                    Button::new("side-recover-draft")
                        .ghost()
                        .small()
                        .label("Recover draft")
                        .disabled(!editable || !draft_empty)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.controller.update(cx, |c, cx| {
                                c.recover_side_draft(id, cx);
                            });
                        })),
                );
            }
            if running {
                trailing = trailing.child(
                    stop_turn_button("side-stop", true, cancelling, cx)
                        .tooltip(format!("Stop Side Chat turn ({})", Shortcut::STOP.label()))
                        .disabled(capturing || cancelling)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.controller
                                .update(cx, |c, cx| c.cancel_side_chat(id, cx));
                        })),
                );
            }
            trailing = trailing.child(send);
            let can_recall_queued = can_edit_queued
                && editable
                && !self.shortcuts_open()
                && !textarea_is_composing(&input, window, cx);
            let drop_target = self.controller.clone();
            let paste_target = self.controller.clone();
            // Kit adds its own xsmall editor inset. Align the attachments and
            // footer with each other rather than with the editor text.
            const PANEL_INSET: f32 = 9.;
            const FOOTER_INSET: f32 = 10.;
            const FOOTER_MARGIN: f32 = FOOTER_INSET - PANEL_INSET;
            const EDITOR_MIN_HEIGHT: f32 = 29.;
            let recall_input = input.clone();
            panel = panel.child(
                div()
                    .id("side-composer-panel")
                    .test_support()
                    .when(editable, |d| {
                        d.on_drop(move |paths: &ExternalPaths, _, cx| {
                            images::drop_paths(&drop_target, Some(id), paths.0.to_vec(), cx)
                        })
                    })
                    .mx(px(style::SIDE_COLUMN_INSET))
                    .mb(px(style::SPACE_L))
                    .px(px(PANEL_INSET))
                    .py(px(style::SPACE_M))
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(style::SPACE_XS))
                    .bg(t.surfaces.panel)
                    .rounded(px(style::RADIUS_L))
                    .border_1()
                    .border_color(t.surfaces.border)
                    .children(self.draft_quotes(Some(id), editable, cx))
                    .when(!draft_images.is_empty(), |d| {
                        d.child(div().mx(px(FOOTER_MARGIN)).child(attachments(
                            &self.controller,
                            Some(id),
                            &draft_images,
                            editable,
                            cx,
                        )))
                    })
                    .child(
                        div()
                            .id("side-composer-editor")
                            .test_support()
                            .min_h(px(EDITOR_MIN_HEIGHT))
                            .py(px(3.))
                            .when(can_recall_queued, |d| {
                                d.key_context("ZevriaQueueRecall").on_action(cx.listener(
                                    move |this, _: &actions::EditQueued, window, cx| {
                                        if !textarea_is_composing(&recall_input, window, cx) {
                                            this.controller.update(cx, |c, cx| {
                                                c.edit_newest_side_queued(id, cx);
                                            });
                                        }
                                    },
                                ))
                            })
                            .child(
                                style::LABEL
                                    .apply(Textarea::new(&input).xsmall().appearance(false))
                                    .disabled(!editable)
                                    .aria_label("Side Chat message")
                                    .on_paste(move |clip, _, cx| {
                                        editable && images::paste(&paste_target, Some(id), clip, cx)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .mx(px(FOOTER_MARGIN))
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                images::attach_button("side-attach-image", editable, cx).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        images::choose(this.controller.clone(), Some(id), cx);
                                    }),
                                ),
                            )
                            .child(trailing),
                    ),
            );
        }
        if self.files.viewer.is_none() {
            panel = panel.child(self.inspector_resize_handle(cx));
        }
        Some(
            panel
                .text_selection_scope(self.selection.scope_for(SelectionPane::SideChat))
                .into_any_element(),
        )
    }
    pub(super) fn inspector_resize_handle(&self, cx: &mut Context<Self>) -> AnyElement {
        let layout = self.side_ui.layout;
        let view = cx.entity().downgrade();
        // The panel is flush with the viewport's right edge. If it moves inward,
        // use its actual right edge for press and drag start, as on_drag_move does.
        resize_handle("side-chat-resize", Axis::Horizontal)
            .inside(HandleEdge::Leading)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    GlobalState::suppress_text_selection(cx);
                    // GPUI's on_drag offset is sampled only after the drag threshold.
                    let left = window.viewport_size().width - px(layout.width);
                    this.side_ui.drag_grab_offset = event.position.x - left;
                }),
            )
            .on_drag(SideChatResize, move |_, _, window, cx| {
                // This first move starts the drag; on_drag_move sees later moves.
                let pointer_from_right = window.viewport_size().width - window.mouse_position().x;
                let _ = view.update(cx, |this, cx| this.resize_side_chat(pointer_from_right, cx));
                cx.new(|_| SideChatResize)
            })
            .on_double_click(cx.listener(|this, _, _, cx| this.reset_side_chat_width(cx)))
            .into_any_element()
    }
}
