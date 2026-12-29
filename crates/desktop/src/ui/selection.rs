//! Keep the side-by-side documents out of each other's window selection.
use super::window::DesktopWindow;
use gpui_kit::base::{GlobalState, TextSelection, TextSelectionScopeId};
use gpui_kit::{prelude::*, *};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SelectionPane {
    Main,
    SideChat,
    Plan,
    FilePreview,
}

struct PendingSelectionStart {
    pane: SelectionPane,
    down: MouseDownEvent,
    latest_move: Option<MouseMoveEvent>,
    released: bool,
    replay_scheduled: bool,
}

pub(super) struct PaneSelection {
    active: SelectionPane,
    painted: Rc<Cell<SelectionPane>>,
    inactive_scope: TextSelectionScopeId,
    pending: Option<PendingSelectionStart>,
}

impl PaneSelection {
    pub(super) fn new() -> Self {
        Self {
            active: SelectionPane::Main,
            painted: Rc::new(Cell::new(SelectionPane::Main)),
            inactive_scope: TextSelectionScopeId::new(),
            pending: None,
        }
    }

    pub(super) fn active(&self) -> SelectionPane {
        self.active
    }

    pub(super) fn scope_for(&self, pane: SelectionPane) -> TextSelectionScopeId {
        // Kit's Root activates the default scope on every render. Move the
        // panes between scopes instead of changing the window's active scope.
        if self.active == pane {
            TextSelectionScopeId::default()
        } else {
            self.inactive_scope
        }
    }

    pub(super) fn side_changed(&mut self, window: &mut Window, cx: &mut App) {
        if self.active == SelectionPane::SideChat {
            self.cancel_pending();
            TextSelection::clear(window, cx);
        }
    }

    pub(super) fn cancel_pending(&mut self) {
        self.pending = None;
    }

    pub(super) fn reconcile(
        &mut self,
        main_visible: bool,
        side_open: bool,
        plan_open: bool,
        file_preview_open: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        // A pending start always belongs to the active pane.
        let mounted = match self.active {
            SelectionPane::Main => main_visible,
            SelectionPane::SideChat => side_open,
            SelectionPane::Plan => plan_open,
            SelectionPane::FilePreview => file_preview_open,
        };
        if !mounted {
            self.cancel_pending();
            let fallback = if main_visible {
                SelectionPane::Main
            } else if side_open {
                SelectionPane::SideChat
            } else if file_preview_open {
                SelectionPane::FilePreview
            } else {
                SelectionPane::Main
            };
            if self.active != fallback {
                self.active = fallback;
                TextSelection::clear(window, cx);
            }
        }
    }

    pub(super) fn on_pane_mouse_move(
        &mut self,
        pane: SelectionPane,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<DesktopWindow>,
    ) {
        if event.pressed_button != Some(MouseButton::Left)
            && self.pending.is_none()
            && self.active != pane
            && !TextSelection::has_selection(window, cx)
        {
            self.active = pane;
            cx.notify();
        }
    }

    pub(super) fn on_pane_mouse_down(
        &mut self,
        pane: SelectionPane,
        event: &MouseDownEvent,
        cx: &mut Context<DesktopWindow>,
    ) {
        if self.active == pane && self.painted.get() == pane {
            return;
        }
        self.active = pane;
        cx.notify();
        // Children bubble first. Don't replay a press already handled by a
        // control, and don't let Kit start a drag in the previously painted pane.
        if self.painted.get() != pane && !GlobalState::is_text_selection_suppressed(cx) {
            GlobalState::suppress_text_selection(cx);
            if event.click_count == 1 {
                let mut down = event.clone();
                down.modifiers.shift = false;
                self.pending = Some(PendingSelectionStart {
                    pane,
                    down,
                    latest_move: None,
                    released: false,
                    replay_scheduled: false,
                });
            }
        }
    }

    fn track_move(&mut self, event: &MouseMoveEvent, cx: &App) {
        if cx.has_active_drag() {
            self.cancel_pending();
        } else if event.pressed_button == Some(MouseButton::Left) {
            if let Some(pending) = &mut self.pending
                && !pending.released
            {
                pending.latest_move = Some(event.clone());
            }
        } else {
            self.track_release();
        }
    }

    fn track_release(&mut self) {
        if let Some(pending) = &mut self.pending {
            if pending.latest_move.is_some() {
                pending.released = true;
            } else {
                // Don't redispatch a plain click.
                self.cancel_pending();
            }
        }
    }

    fn mark_replay_ready(&mut self) -> bool {
        if let Some(pending) = &mut self.pending
            && pending.pane == self.painted.get()
            && pending.latest_move.is_some()
            && !pending.replay_scheduled
        {
            pending.replay_scheduled = true;
            true
        } else {
            false
        }
    }

    fn take_ready_pending(&mut self) -> Option<PendingSelectionStart> {
        let pending = self.pending.as_mut()?;
        if pending.pane != self.painted.get() {
            pending.replay_scheduled = false;
            return None;
        }
        if pending.replay_scheduled {
            self.pending.take()
        } else {
            None
        }
    }

    pub(super) fn tracker(&self, view: WeakEntity<DesktopWindow>) -> AnyElement {
        let active = self.active;
        let painted = self.painted.clone();
        canvas(
            |_, _, _| (),
            move |_, (), window, cx| {
                // This paints after both documents have registered their scopes.
                painted.set(active);
                track_pending(&view, window, cx, |_, _| {});

                let down_view = view.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                    if phase.capture() && event.button == MouseButton::Left {
                        let _ = down_view.update(cx, |this, _| this.selection.cancel_pending());
                    }
                });
                let move_view = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase.capture() {
                        track_pending(&move_view, window, cx, |selection, cx| {
                            selection.track_move(event, cx);
                        });
                    }
                });
                let up_view = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase.capture() && event.button == MouseButton::Left {
                        track_pending(&up_view, window, cx, |selection, _| {
                            selection.track_release();
                        });
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                    if phase.capture() {
                        track_pending(&view, window, cx, |selection, _| {
                            selection.track_release();
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }
}

fn track_pending(
    view: &WeakEntity<DesktopWindow>,
    window: &mut Window,
    cx: &mut App,
    update: impl FnOnce(&mut PaneSelection, &App),
) {
    let ready = view
        .update(cx, |this, cx| {
            update(&mut this.selection, cx);
            this.selection.mark_replay_ready()
        })
        .unwrap_or(false);
    if !ready {
        return;
    }
    let view = view.clone();
    // Dispatch only after the new frame's hitboxes are installed and the
    // DesktopWindow entity is no longer on the update stack.
    window.defer(cx, move |window, cx| {
        let Ok(Some(pending)) = view.update(cx, |this, _| this.selection.take_ready_pending())
        else {
            return;
        };
        if let Some(latest_move) = pending.latest_move
            && !cx.has_active_drag()
        {
            window.dispatch_event(PlatformInput::MouseDown(pending.down), cx);
            window.dispatch_event(PlatformInput::MouseMove(latest_move), cx);
            if pending.released {
                TextSelection::end(window, cx);
            }
        }
    });
}
