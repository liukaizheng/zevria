//! Derive visible panes from the controllers. A file borrows a slot, not
//! the underlying session, input, inspector or its width preference.
use super::{
    side_chat::{SideChatLayout, compute_side_chat_layout},
    style,
    window::DesktopWindow,
};
use crate::controller::{FileQuoteTarget, Phase, SessionController};
use gpui_kit::{App, FocusHandle, Focusable, WeakFocusHandle, Window};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Workspace {
    Screen,
    Session,
    Git,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pane {
    Main,
    Side,
    File,
    Plan,
    Mcp,
    Jobs,
    Subtasks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layer {
    Quit,
    Native,
    Shortcuts,
    Models,
    Question,
    Picker,
    Body,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Panels {
    pub workspace: Workspace,
    pub top: Layer,
    pub left: Option<Pane>,
    pub right: Option<Pane>,
}

impl Panels {
    fn resolve(
        workspace: Workspace,
        top: Layer,
        inspector: Option<Pane>,
        source: Option<Pane>,
        file_only: bool,
        side_only: bool,
    ) -> Self {
        let (left, right) = match (workspace, source) {
            (Workspace::Session, Some(_)) if file_only => (Some(Pane::File), None),
            (Workspace::Session, Some(Pane::Side)) if side_only => (Some(Pane::Side), None),
            (Workspace::Session, Some(Pane::Side)) => (Some(Pane::File), Some(Pane::Side)),
            (Workspace::Session, Some(Pane::Main)) => (Some(Pane::Main), Some(Pane::File)),
            (Workspace::Session, _) => (Some(Pane::Main), inspector),
            _ => (None, None),
        };
        Self {
            workspace,
            top,
            left,
            right,
        }
    }
    pub fn shows(self, pane: Pane) -> bool {
        self.left == Some(pane) || self.right == Some(pane)
    }
    pub fn active(self, pane: Pane) -> bool {
        self.top == Layer::Body && self.shows(pane)
    }
}

pub(super) const MIN_PANE: f32 = 360.;
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Geometry {
    pub sidebar: bool,
    pub main: f32,
    pub side: SideChatLayout,
    pub inspector: f32,
    pub overlay: bool,
    pub file: f32,
    pub file_max: f32,
}

#[derive(Default)]
struct Widths {
    side: Option<f32>,
    expanded_side: Option<f32>,
    side_expanded: bool,
    file: Option<f32>,
}

impl Geometry {
    pub fn file_content(self) -> f32 {
        (self.file - 1.).max(0.)
    }
}

impl Panels {
    fn geometry(self, width: f32, sidebar: bool, widths: Widths) -> Geometry {
        let pair = self.right.is_some();
        let sidebar = sidebar && (!pair || width >= style::SIDEBAR + 2. * MIN_PANE);
        let available = (width - if sidebar { style::SIDEBAR } else { 0. }).max(0.);
        let mut side = compute_side_chat_layout(
            available,
            widths.side,
            widths.expanded_side,
            widths.side_expanded && !self.shows(Pane::File),
        );
        if self.left == Some(Pane::Side) {
            side.width = available;
            side.overlay = false;
        }
        let mut result = Geometry {
            sidebar,
            main: available,
            side,
            ..Default::default()
        };
        if self.shows(Pane::File) {
            let min = MIN_PANE.min(available / 2.);
            let max = available - min;
            // At 1240 - 256 the two natural reading widths are 564 and 420.
            let file = if pair {
                let conversation = if self.shows(Pane::Side) {
                    side.width
                } else {
                    compute_side_chat_layout(available, None, None, false).width
                };
                widths
                    .file
                    .unwrap_or(available - conversation)
                    .clamp(min, max)
            } else {
                available
            };
            result.file = file;
            result.file_max = max;
            result.main = available - file;
            if self.shows(Pane::Side) {
                result.side.width = result.main;
                result.side.overlay = false;
            }
        } else if self.right == Some(Pane::Side) {
            if !side.overlay {
                result.main -= side.width;
            }
        } else if pair {
            result.inspector = if self.right == Some(Pane::Mcp) {
                375.
            } else {
                (width * 0.36).clamp(400., 560.)
            }
            .min(available);
            result.overlay = self.right != Some(Pane::Mcp) && available - result.inspector < 560.;
            if !result.overlay {
                result.main -= result.inspector;
            }
        }
        result
    }
}

pub(super) fn inspector(c: &SessionController) -> Option<Pane> {
    let m = c.model();
    if m.controls.side_chat_open {
        Some(Pane::Side)
    } else if m.root.workflow.dialog().is_some() {
        Some(Pane::Plan)
    } else if m.controls.mcp.open {
        Some(Pane::Mcp)
    } else if m.jobs_panel_visible() {
        Some(Pane::Jobs)
    } else if m.subtasks_panel_visible() {
        Some(Pane::Subtasks)
    } else {
        None
    }
}

pub(super) fn files_available(c: &SessionController) -> bool {
    let m = c.model();
    *c.phase() == Phase::Live
        && !c.is_quitting()
        && c.config_error.is_none()
        && c.workspace().is_some()
        && m.controls.selected_child.is_none()
        && m.root.workflow.dialog().is_none()
        && !(m.controls.mcp.open && m.controls.mcp.draft.is_some())
}

// A hidden pane is absent from GPUI's focus tree. A weak handle alone is
// insufficient: a retained input can outlive a workspace or branch switch.
pub(super) struct ReturnFocus {
    handle: WeakFocusHandle,
    pane: Pane,
    origin: FileQuoteTarget,
}

impl ReturnFocus {
    pub fn resolve(self, view: &DesktopWindow, cx: &App) -> Option<FocusHandle> {
        if !view.panels(cx).active(self.pane) || !self.origin.current(view.controller.read(cx)) {
            return None;
        }
        if self.pane == Pane::File && view.files.viewer.as_ref()?.owner != self.origin {
            return None;
        }
        self.handle.upgrade().filter(|h| *h != view.window_focus)
    }
}

impl DesktopWindow {
    pub(super) fn remember_focus(&self, window: &Window, cx: &App) -> Option<ReturnFocus> {
        let pane = self.focused_pane(window, cx)?;
        let controller = self.controller.read(cx);
        let origin = match pane {
            Pane::File => self.files.viewer.as_ref()?.owner.clone(),
            Pane::Side => controller
                .file_quote_target(Some(controller.model().controls.selected_side_chat?))?,
            _ => controller.file_quote_target(None)?,
        };
        Some(ReturnFocus {
            pane,
            origin,
            handle: window.focused(cx)?.downgrade(),
        })
    }

    pub(super) fn panels(&self, cx: &App) -> Panels {
        let c = self.controller.read(cx);
        let m = c.model();
        let top = if c.pending_quit() {
            Layer::Quit
        } else if c.capturing_dialog() {
            Layer::Native
        } else if self.shortcuts_open() {
            Layer::Shortcuts
        } else if m.controls.question.is_some() {
            Layer::Question
        } else if m.controls.models.is_open() {
            Layer::Models
        } else if self.files.picker.is_some() {
            Layer::Picker
        } else {
            Layer::Body
        };
        let workspace = if c.config_error.is_some()
            || c.workspace().is_none()
            || c.is_quitting()
            || *c.phase() != Phase::Live
        {
            Workspace::Screen
        } else if self.git_diff_open() {
            Workspace::Git
        } else {
            Workspace::Session
        };
        let source = self
            .files
            .viewer
            .as_ref()
            .filter(|v| v.owner.current(c) && files_available(c) && m.controls.question.is_none())
            .map(|v| {
                if v.owner.side.is_some() {
                    Pane::Side
                } else {
                    Pane::Main
                }
            });
        Panels::resolve(
            workspace,
            top,
            inspector(c),
            source,
            self.files.expanded,
            self.files.side_only,
        )
    }

    pub(super) fn geometry(&self, window: &Window, cx: &App) -> Geometry {
        let panels = self.panels(cx);
        let width = f32::from(window.viewport_size().width);
        let c = self.controller.read(cx);
        let sidebar = c.config_error.is_none()
            && c.workspace().is_some()
            && !c.is_quitting()
            && !(panels.workspace == Workspace::Git && self.git_graph_file_diff_active())
            && self.sidebar_visible(width);
        panels.geometry(
            width,
            sidebar,
            Widths {
                side: self.side_ui.custom_width,
                expanded_side: self.side_ui.expanded_custom_width,
                side_expanded: self.side_ui.expanded,
                file: self.files.custom_width,
            },
        )
    }

    pub(super) fn focused_pane(&self, window: &Window, cx: &App) -> Option<Pane> {
        let panels = self.panels(cx);
        if panels.top != Layer::Body || panels.workspace != Workspace::Session {
            return None;
        }
        let pane = if self
            .files
            .viewer
            .as_ref()
            .is_some_and(|v| v.focus.contains_focused(window, cx) || v.focus.is_focused(window))
        {
            Pane::File
        } else if self
            .side_ui
            .focus
            .as_ref()
            .is_some_and(|f| f.contains_focused(window, cx))
            || self
                .side_ui
                .input
                .as_ref()
                .is_some_and(|i| i.focus_handle(cx).contains_focused(window, cx))
        {
            Pane::Side
        } else if self.jobs_ui.focus.contains_focused(window, cx) {
            Pane::Jobs
        } else if self.subtasks_ui.focus.contains_focused(window, cx) {
            Pane::Subtasks
        } else if self.mcp_ui.focus.contains_focused(window, cx) {
            Pane::Mcp
        } else {
            Pane::Main
        };
        panels.shows(pane).then_some(pane)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_stays_put_across_sidebar_and_split_thresholds() {
        for source in [Pane::Main, Pane::Side] {
            let panels = Panels::resolve(
                Workspace::Session,
                Layer::Body,
                Some(Pane::Side),
                Some(source),
                false,
                false,
            );
            assert_eq!(
                panels.left,
                Some(if source == Pane::Main {
                    Pane::Main
                } else {
                    Pane::File
                })
            );
            assert!(panels.active(source) && panels.active(Pane::File));
            for width in [720., 975., 976., 1240., 1920.] {
                let g = panels.geometry(width, true, Widths::default());
                assert_eq!(g.sidebar, width >= 976.);
                assert!(g.main >= 360. && g.file >= 360.);
                assert_eq!(g.file + g.main + if g.sidebar { 256. } else { 0. }, width);
                if width == 1240. {
                    assert_eq!((g.file, g.main), (564., 420.));
                }
                if width == 720. {
                    assert_eq!((g.file, g.main), (360., 360.));
                }
            }
            for file in [640., 641.] {
                let g = panels.geometry(
                    1920.,
                    true,
                    Widths {
                        file: Some(file),
                        ..Default::default()
                    },
                );
                assert_eq!(g.file_content() >= 640., file == 641.);
            }
        }
    }
    #[test]
    fn parked_inspectors_and_modal_layers_never_gain_background_actions() {
        for pane in [Pane::Jobs, Pane::Mcp, Pane::Subtasks, Pane::Side] {
            let inspect = |workspace, layer, source| {
                Panels::resolve(workspace, layer, Some(pane), source, false, false)
            };
            assert!(inspect(Workspace::Session, Layer::Body, None).active(pane));
            assert!(!inspect(Workspace::Session, Layer::Body, Some(Pane::Main)).shows(pane));
            assert!(
                !inspect(Workspace::Session, Layer::Picker, Some(Pane::Main)).active(Pane::Main)
            );
            for workspace in [Workspace::Screen, Workspace::Git] {
                let p = inspect(workspace, Layer::Body, Some(Pane::Main));
                assert_eq!((p.left, p.right), (None, None));
            }
        }
    }
}
