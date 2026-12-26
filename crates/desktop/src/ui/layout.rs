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

// Pane widths and viewport breakpoints are in GPUI logical pixels.
const MIN_PANE: f32 = 360.;
const DRAWER_REVEAL: f32 = 48.; // leave a strip of the underlying pane visible
pub(super) const SIDEBAR_AUTO_SHOW_WIDTH: f32 = 900.;
pub(super) const INSPECTOR_MIN_WIDTH: f32 = 400.;
pub(super) const FILE_BORDER: f32 = 1.;

/// The default sidebar docks at full width beside a pair. A dragged sidebar
/// may shrink to its minimum instead, but must still leave both panes usable.
pub(super) fn clamp_sidebar_width(custom: Option<f32>, width: f32, pair: bool) -> (bool, f32) {
    let pair_width = 2. * MIN_PANE;
    let Some(desired) = custom else {
        let can_dock = !pair || width >= style::SIDEBAR + pair_width;
        let dock_width = style::SIDEBAR.min((width - MIN_PANE).max(style::SIDEBAR_MIN));
        return (can_dock, dock_width);
    };
    let available = width - if pair { pair_width } else { MIN_PANE };
    let max_width = available.clamp(style::SIDEBAR_MIN, style::SIDEBAR_MAX);
    (
        !pair || available >= style::SIDEBAR_MIN,
        desired.clamp(style::SIDEBAR_MIN, max_width),
    )
}

fn inspector_layout(pane: Pane, viewport: f32, available: f32) -> (f32, bool) {
    const MCP_WIDTH: f32 = 375.;
    const INSPECTOR_RATIO: f32 = 0.36;
    const INSPECTOR_MAX_WIDTH: f32 = 560.;
    const MIN_MAIN_DOCKED: f32 = 560.;
    // MCP always docks. Other inspectors size against the whole window but
    // must leave enough reading room *after* subtracting a docked sidebar.
    if pane == Pane::Mcp {
        return (MCP_WIDTH.min(available), false);
    }
    let width = (viewport * INSPECTOR_RATIO)
        .clamp(INSPECTOR_MIN_WIDTH, INSPECTOR_MAX_WIDTH)
        .min(available);
    (width, available - width < MIN_MAIN_DOCKED)
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Geometry {
    pub sidebar: bool,
    pub sidebar_overlay: bool,
    pub sidebar_width: f32,
    pub main: f32,
    pub side: SideChatLayout,
    pub inspector: f32,
    pub overlay: bool,
    pub file: f32,
    file_min: f32,
    file_max: f32,
}

#[derive(Default)]
struct Widths {
    sidebar: Option<f32>,
    sidebar_overlay_allowed: bool,
    side: Option<f32>,
    expanded_side: Option<f32>,
    side_expanded: bool,
    file: Option<f32>,
}

impl Geometry {
    pub fn compact_transcript(self) -> bool {
        const FULL_TRANSCRIPT_WIDTH: f32 = 760.;
        self.main < FULL_TRANSCRIPT_WIDTH
    }

    pub fn docked_sidebar_width(self) -> f32 {
        if self.sidebar { self.sidebar_width } else { 0. }
    }

    pub fn clamp_file_width(self, desired: f32) -> f32 {
        desired.clamp(self.file_min, self.file_max)
    }

    pub fn file_content(self) -> f32 {
        (self.file - FILE_BORDER).max(0.)
    }
}

impl Panels {
    fn geometry(self, width: f32, sidebar_requested: bool, widths: Widths) -> Geometry {
        let pair = self.right.is_some();
        let (can_dock, dock_width) = clamp_sidebar_width(widths.sidebar, width, pair);
        let sidebar = sidebar_requested && can_dock;
        let sidebar_overlay = sidebar_requested && !can_dock && widths.sidebar_overlay_allowed;
        let desired_overlay = widths
            .sidebar
            .unwrap_or(style::SIDEBAR)
            .clamp(style::SIDEBAR_MIN, style::SIDEBAR_MAX);
        let sidebar_width = if sidebar {
            dock_width
        } else if sidebar_overlay {
            desired_overlay.min((width - DRAWER_REVEAL).max(style::SIDEBAR_MIN))
        } else {
            0.
        };
        let available = (width - if sidebar { sidebar_width } else { 0. }).max(0.);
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
            sidebar_overlay,
            sidebar_width,
            main: available,
            side,
            ..Default::default()
        };
        if self.shows(Pane::File) {
            result.file_min = MIN_PANE.min(available / 2.);
            result.file_max = available - result.file_min;
            // At 1240 - 256 the two natural reading widths are 564 and 420.
            let file = if pair {
                let conversation = if self.shows(Pane::Side) {
                    side.width
                } else {
                    compute_side_chat_layout(available, None, None, false).width
                };
                result.clamp_file_width(widths.file.unwrap_or(available - conversation))
            } else {
                available
            };
            result.file = file;
            result.main = available - file;
            if self.shows(Pane::Side) {
                result.side.width = result.main;
                result.side.overlay = false;
            }
        } else if self.right == Some(Pane::Side) {
            if !side.overlay {
                result.main -= side.width;
            }
        } else if let Some(pane) = self.right {
            (result.inspector, result.overlay) = inspector_layout(pane, width, available);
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
        let sidebar_overlay_allowed = panels.workspace == Workspace::Session
            && self.sidebar_tab == super::sidebar::LeftSidebarTab::Files
            && self.file_explorer.overlay_open;
        let sidebar_requested = c.config_error.is_none()
            && c.workspace().is_some()
            && !c.is_quitting()
            && !(panels.workspace == Workspace::Git && self.git_graph_file_diff_active())
            && (self.sidebar_visible(width) || sidebar_overlay_allowed);
        panels.geometry(
            width,
            sidebar_requested,
            Widths {
                sidebar: self.sidebar_custom_width,
                sidebar_overlay_allowed,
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
                assert_eq!(g.file_content(), file - 1.);
                assert_eq!(g.allows_file_split(), file == 641.);
            }
        }
    }
    #[test]
    fn inspector_docks_only_with_room_for_the_transcript_except_mcp() {
        let layout = |pane, width| {
            Panels::resolve(
                Workspace::Session,
                Layer::Body,
                Some(pane),
                None,
                false,
                false,
            )
            .geometry(width, false, Widths::default())
        };
        let narrow = layout(Pane::Plan, 959.);
        assert!(narrow.overlay);
        assert_eq!((narrow.inspector, narrow.main), (400., 959.));
        let docked = layout(Pane::Jobs, 960.);
        assert!(!docked.overlay);
        assert_eq!((docked.inspector, docked.main), (400., 560.));
        assert_eq!(layout(Pane::Subtasks, 1920.).inspector, 560.);
        let mcp = layout(Pane::Mcp, 720.);
        assert!(!mcp.overlay);
        assert_eq!((mcp.inspector, mcp.main), (375., 345.));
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

    #[test]
    fn custom_sidebar_width_and_narrow_overlay_drawer_preserve_pane_minimums() {
        let pair_panels = Panels::resolve(
            Workspace::Session,
            Layer::Body,
            None,
            Some(Pane::Main),
            false,
            false,
        );
        assert_eq!(clamp_sidebar_width(Some(340.), 939., true), (false, 220.));
        assert_eq!(clamp_sidebar_width(Some(340.), 940., true), (true, 220.));
        assert_eq!(clamp_sidebar_width(None, 940., true), (false, 256.));
        // Custom sidebar width docks cleanly when room permits and clamps on narrower windows.
        let wide = pair_panels.geometry(
            1240.,
            true,
            Widths {
                sidebar: Some(340.),
                ..Default::default()
            },
        );
        assert!(wide.sidebar && !wide.sidebar_overlay);
        assert_eq!(wide.sidebar_width, 340.);
        assert_eq!(wide.sidebar_width + wide.main + wide.file, 1240.);

        let clamped = pair_panels.geometry(
            976.,
            true,
            Widths {
                sidebar: Some(340.),
                ..Default::default()
            },
        );
        assert!(clamped.sidebar && !clamped.sidebar_overlay);
        assert_eq!(clamped.sidebar_width, 256.);
        assert!(clamped.main >= 360. && clamped.file >= 360.);

        // Narrow split pane cannot dock, so overlay-allowed mode opens as a left drawer.
        let overlay = pair_panels.geometry(
            720.,
            true,
            Widths {
                sidebar_overlay_allowed: true,
                ..Default::default()
            },
        );
        assert!(!overlay.sidebar && overlay.sidebar_overlay);
        assert_eq!(overlay.sidebar_width, style::SIDEBAR);
        assert_eq!((overlay.main, overlay.file), (360., 360.));
    }
}
