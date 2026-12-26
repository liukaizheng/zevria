use super::{
    layout, style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions::Shortcut,
    controller::{SessionActivityBadge, SessionSlot},
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::{GlobalState, InteractiveElementExt};
use gpui_kit::component::{
    Disableable, Icon, IconName, Selectable, Sizable,
    button::{Button, ButtonVariants},
    resizable::{HandleEdge, resize_handle},
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};
use std::time::SystemTime;
use zevria_host::sessions::SessionSummary;
use zevria_presentation::paths::{
    APP_TITLE, display_path, workspace_name as format_workspace_name,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LeftSidebarTab {
    #[default]
    Sessions,
    Files,
}

const WORKSPACE_PATH_CHARS: usize = 34;

pub(super) struct SidebarResize;

impl Render for SidebarResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
pub(super) fn workspace_name(controller: &crate::controller::SessionController) -> String {
    controller
        .workspace()
        .and_then(format_workspace_name)
        .unwrap_or_else(|| APP_TITLE.into())
}

pub(super) fn session_preview(session: &SessionSummary) -> &str {
    session
        .preview
        .as_deref()
        .filter(|title| !title.is_empty())
        .unwrap_or("Untitled session")
}

impl DesktopWindow {
    pub(super) fn workspace_display(&self, cx: &App) -> Option<String> {
        let path = self.controller.read(cx).workspace()?;
        let home = zevria_foundation::runtime_paths::home_dir().ok();
        Some(display_path(path, home.as_deref()))
    }

    pub(super) fn session_title(&self, cx: &App) -> String {
        self.controller
            .read(cx)
            .active()
            .map_or_else(|| "New session".into(), SessionSlot::title)
    }

    pub(super) fn git_sidebar_width(&self, viewport_width: f32) -> f32 {
        if !self.sidebar_visible(viewport_width) {
            return 0.;
        }
        let (_, width) =
            layout::clamp_sidebar_width(self.sidebar_custom_width, viewport_width, false);
        width
    }

    pub(super) fn resize_sidebar(
        &mut self,
        pointer_x: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = f32::from(window.viewport_size().width);
        let pair = self.panels(cx).right.is_some();
        let desired = f32::from(pointer_x + self.sidebar_drag_offset);
        let (_, width) = layout::clamp_sidebar_width(Some(desired), viewport, pair);
        self.sidebar_custom_width = Some(width);
        cx.notify();
    }

    pub(super) fn sidebar_resize_handle(
        &self,
        current_width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.weak_entity();
        resize_handle("sidebar-resize", Axis::Horizontal)
            .inside(HandleEdge::Trailing)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    GlobalState::suppress_text_selection(cx);
                    this.sidebar_drag_offset = px(current_width) - event.position.x;
                }),
            )
            .on_drag(SidebarResize, move |_, _, window, cx| {
                let mouse_x = window.mouse_position().x;
                let _ = view.update(cx, |this, cx| {
                    this.resize_sidebar(mouse_x, window, cx);
                });
                cx.new(|_| SidebarResize)
            })
            .on_double_click(cx.listener(|this, _, _, cx| {
                this.sidebar_custom_width = None;
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn left_sidebar_switcher(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let tab = self.sidebar_tab;
        let bg_activity = if tab == LeftSidebarTab::Files {
            self.controller.read(cx).background_activity_count()
        } else {
            0
        };
        div()
            .id("left-sidebar-switch")
            .test_support()
            .flex()
            .items_center()
            .gap(px(style::SPACE_XXS))
            .p(px(style::SPACE_XXS))
            .rounded(px(style::RADIUS_M))
            .bg(t.surfaces.canvas)
            .border_1()
            .border_color(tone.hairline)
            .child(
                Button::new("sidebar-tab-sessions")
                    .ghost()
                    .xsmall()
                    .flex_1()
                    .min_w_0()
                    .icon(Icon::new(Lucide::MessageSquare).size(px(style::ICON_SMALL)))
                    .label("Sessions")
                    .selected(tab == LeftSidebarTab::Sessions)
                    .when(tab == LeftSidebarTab::Sessions, |b| {
                        b.bg(tone.list_selected)
                    })
                    .when(bg_activity != 0, |b| {
                        b.child(style::active_dot(px(8.), t.feedback.info))
                    })
                    .tooltip("Sessions")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.switch_left_sidebar_tab(LeftSidebarTab::Sessions, window, cx);
                    })),
            )
            .child(
                Button::new("sidebar-tab-files")
                    .ghost()
                    .xsmall()
                    .flex_1()
                    .min_w_0()
                    .icon(Icon::new(Lucide::FolderTree).size(px(style::ICON_SMALL)))
                    .label("Files")
                    .selected(tab == LeftSidebarTab::Files)
                    .when(tab == LeftSidebarTab::Files, |b| b.bg(tone.list_selected))
                    .tooltip(format!(
                        "File explorer {}",
                        Shortcut::TOGGLE_FILE_EXPLORER.label()
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.switch_left_sidebar_tab(LeftSidebarTab::Files, window, cx);
                    })),
            )
            .into_any_element()
    }

    pub(super) fn sidebar(
        &mut self,
        sidebar_width: f32,
        overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.git_diff.open {
            return self.git_diff_sidebar(sidebar_width, window, cx);
        }
        if self.sidebar_tab == LeftSidebarTab::Files {
            return self.file_explorer_sidebar(sidebar_width, overlay, window, cx);
        }
        let switcher = self
            .file_explorer_available(cx)
            .then(|| self.left_sidebar_switcher(cx));
        let resize_handle = self.sidebar_resize_handle(sidebar_width, cx);
        let controller = self.controller.read(cx);
        self.sidebar_focus
            .resize_with(controller.slots().len() + controller.sessions.len(), || {
                cx.focus_handle()
            });
        let t = palette(cx);
        let tone = tones(cx);
        let disabled = controller.model().controls.models.is_open() || controller.is_quitting();
        let home = zevria_foundation::runtime_paths::home_dir().ok();
        let workspace = controller
            .workspace()
            .map(|path| display_path(path, home.as_deref()))
            .unwrap_or_else(|| "No workspace".into());
        let full_path = workspace.clone();
        let side = div()
            .id("sidebar")
            .test_support()
            .relative()
            .w(px(sidebar_width))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(style::SPACE_M))
            .px(px(style::SPACE_L))
            .py(px(style::SPACE_L))
            .bg(t.surfaces.panel)
            .border_r_1()
            .border_color(t.surfaces.border)
            .children(switcher)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(style::SPACE_M))
                    .px(px(style::SPACE_M))
                    .pt(px(style::SPACE_XS))
                    .pb(px(style::SPACE_L))
                    .border_b_1()
                    .border_color(tone.hairline)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                style::CHROME
                                    .apply(div())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(workspace_name(controller)),
                            )
                            .child(
                                style::meta()
                                    .id("workspace-path")
                                    .truncate()
                                    .text_color(t.text.muted)
                                    .tooltip(move |w, cx| {
                                        Tooltip::new(full_path.clone()).build(w, cx)
                                    })
                                    .child(middle_path(&workspace, WORKSPACE_PATH_CHARS)),
                            ),
                    )
                    .child(
                        style::icon_button(
                            "open-workspace",
                            IconName::FolderOpen,
                            format!("Open workspace… {}", Shortcut::OPEN_WORKSPACE.label()),
                        )
                        .disabled(disabled)
                        .on_click(cx.listener(|this, _, _, cx| this.open_workspace(cx))),
                    ),
            )
            .child(
                Button::new("new-session")
                    .ghost()
                    .small()
                    .w_full()
                    .h(px(40.))
                    .px(px(10.))
                    .justify_start()
                    .disabled(disabled)
                    .icon(IconName::Plus)
                    .label("New session")
                    .child(div().flex_1())
                    .child(style::key_hint(Shortcut::NEW_SESSION, "", cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller
                            .update(cx, |controller, cx| controller.new_session(cx));
                    })),
            );
        let mut listing = div()
            .id("session-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(style::SPACE_XXS))
            .pb(px(style::SPACE_XS))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let step = if Shortcut::UP.is_pressed(&event.keystroke) {
                    -1isize
                } else if Shortcut::DOWN.is_pressed(&event.keystroke) {
                    1
                } else {
                    return;
                };
                let current = this
                    .sidebar_focus
                    .iter()
                    .position(|f| f.is_focused(window))
                    .unwrap_or(0);
                let next = (current as isize + step)
                    .clamp(0, this.sidebar_focus.len().saturating_sub(1) as isize)
                    as usize;
                if let Some(focus) = this.sidebar_focus.get(next) {
                    window.focus(focus, cx);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .when(!controller.slots().is_empty(), |listing| {
                listing.child(
                    style::group_label("Active sessions", cx)
                        .id("active-sessions-heading")
                        .test_support(),
                )
            });
        let current = controller.active();
        let active_id = controller.active_slot_id();
        if let Some(slot) = current {
            let title = slot.title();
            let selected = slot.model.controls.selected_child.is_none();
            let mode_ink = super::status::accent(&slot.model.root, cx);
            listing = listing.child(
                div()
                    .relative()
                    .child(
                        Button::new("root-pane")
                            .ghost()
                            .small()
                            .w_full()
                            .h(px(36.))
                            .px(px(10.))
                            .justify_start()
                            .track_focus(&self.sidebar_focus[0])
                            .disabled(disabled)
                            .accessibility_label(format!("This session: {title}"))
                            .when(selected, |button| button.bg(t.surfaces.overlay))
                            .child(
                                style::CHROME
                                    .apply(div())
                                    .id("root-pane-title")
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(title),
                            )
                            .when(slot.root_actively_working(), |b| {
                                b.child(
                                    style::active_dot(px(10.), mode_ink)
                                        .id("root-pane-active")
                                        .test_support(),
                                )
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controller
                                    .update(cx, |controller, cx| controller.select_pane(None, cx));
                            })),
                    )
                    .when(selected, |row| {
                        row.child(style::selection_marker("root-pane-marker", mode_ink))
                    }),
            );
        }
        let offset = usize::from(current.is_some());
        for (index, slot) in controller
            .slots()
            .iter()
            .filter(|slot| Some(slot.id) != active_id)
            .enumerate()
        {
            listing = listing.child(background_row(
                slot,
                controller.workspace() != Some(slot.workspace.as_path()),
                home.as_deref(),
                disabled,
                &self.sidebar_focus[offset + index],
                cx,
            ));
        }
        if controller.show_sessions || !controller.sessions.is_empty() {
            listing = listing.child(
                style::group_label(
                    if controller.show_sessions {
                        "Choose a session to resume"
                    } else {
                        "Earlier sessions"
                    },
                    cx,
                )
                .mt(px(10.))
                .id("earlier-sessions-heading")
                .test_support()
                .when(controller.show_sessions, |l| l.text_color(t.workflow.plan)),
            );
        }
        if controller.show_sessions && controller.sessions.is_empty() {
            listing = listing.child(
                style::meta()
                    .px(px(style::SPACE_M))
                    .text_color(t.text.muted)
                    .child("Earlier sessions in this workspace appear here."),
            );
        }
        for (index, session) in controller.sessions.iter().enumerate() {
            let path = session.path.clone();
            let title = session_preview(session).to_owned();
            let resume_title = title.clone();
            let Some(workspace) = controller.workspace().map(std::path::Path::to_owned) else {
                break;
            };
            listing = listing.child(
                Button::new(("resume", index))
                    .ghost()
                    .w_full()
                    .h(px(32.))
                    .justify_start()
                    .px(px(10.))
                    .track_focus(&self.sidebar_focus[controller.slots().len() + index])
                    .disabled(disabled)
                    .tooltip(session.id.clone())
                    .accessibility_label(format!("Resume {title}"))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(style::SPACE_M))
                            .child(
                                style::CHROME
                                    .apply(div())
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                style::meta()
                                    .flex_shrink_0()
                                    .text_color(t.text.muted)
                                    .child(super::time::relative(
                                        SystemTime::now(),
                                        session.modified,
                                    )),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.resume_session(
                            workspace.clone(),
                            path.clone(),
                            resume_title.clone(),
                            cx,
                        )
                    })),
            );
        }
        side.child(listing).child(resize_handle).into_any_element()
    }
}
fn background_row(
    slot: &SessionSlot,
    cross_workspace: bool,
    home: Option<&std::path::Path>,
    disabled: bool,
    focus: &FocusHandle,
    cx: &Context<DesktopWindow>,
) -> impl IntoElement + use<> {
    let id = slot.id;
    let title = slot.title();
    let t = palette(cx);
    let mode_ink = super::status::accent(&slot.model.root, cx);
    let badge = slot.badge();
    let (status, icon) = match badge {
        SessionActivityBadge::Starting => ("Starting", None),
        SessionActivityBadge::Stopping => ("Stopping", Some((Lucide::CircleMinus, t.text.muted))),
        SessionActivityBadge::NeedsInput => (
            "Question waiting",
            Some((Lucide::TriangleAlert, t.feedback.warning)),
        ),
        SessionActivityBadge::Running => ("Working", None),
        SessionActivityBadge::PlanReady => {
            ("Plan ready", Some((Lucide::ClipboardList, t.workflow.plan)))
        }
        SessionActivityBadge::Completed => {
            ("Completed", Some((Lucide::CircleCheck, t.feedback.success)))
        }
        SessionActivityBadge::Failed => ("Failed", Some((Lucide::CircleX, t.feedback.error))),
        SessionActivityBadge::Idle => ("Idle", None),
    };
    let can_dismiss = !slot.has_active_work();
    let subtitle = cross_workspace
        .then(|| format_workspace_name(&slot.workspace).unwrap_or_else(|| APP_TITLE.into()));
    let path = display_path(&slot.workspace, home);
    let identity = if slot.model.session_id.is_empty() {
        String::new()
    } else {
        format!("\n{}", slot.model.session_id)
    };
    let root_queued = slot.queue.len();
    let side_queued: usize = slot
        .model
        .side_chats
        .iter()
        .map(|pane| pane.queue.len())
        .sum();
    let mut queue_parts = Vec::new();
    if root_queued > 0 {
        let paused = if slot.queue.is_paused() {
            " (paused)"
        } else {
            ""
        };
        queue_parts.push(format!("{root_queued} queued{paused}"));
    }
    if side_queued > 0 {
        let paused = if slot
            .model
            .side_chats
            .iter()
            .any(|pane| pane.queue.is_paused())
        {
            " (paused)"
        } else {
            ""
        };
        queue_parts.push(format!("{side_queued} Side Chat queued{paused}"));
    }
    let queue_line = if queue_parts.is_empty() {
        String::new()
    } else {
        format!("\n{}", queue_parts.join(" · "))
    };
    div()
        .flex()
        .items_center()
        .gap(px(style::SPACE_XXS))
        .child(
            Button::new(("active-session", id.0))
                .ghost()
                .small()
                .flex_1()
                .min_w_0()
                .h(px(if cross_workspace { 42. } else { 36. }))
                .px(px(10.))
                .justify_start()
                .track_focus(focus)
                .disabled(disabled)
                .tooltip(format!("{title} — {status}{queue_line}\n{path}{identity}"))
                .accessibility_label(format!(
                    "{title}, {status}{}",
                    subtitle
                        .as_ref()
                        .map_or_else(String::new, |folder| format!(", {folder}"))
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(
                            style::CHROME
                                .apply(div())
                                .id(("active-session-title", id.0))
                                .test_support()
                                .w_full()
                                .truncate()
                                .child(style::observed_text(title)),
                        )
                        .children(subtitle.map(|folder| {
                            style::meta()
                                .id(("active-session-workspace", id.0))
                                .test_support()
                                .w_full()
                                .truncate()
                                .text_color(t.text.muted)
                                .child(style::observed_text(folder))
                        })),
                )
                .when(
                    matches!(
                        badge,
                        SessionActivityBadge::Starting | SessionActivityBadge::Running
                    ),
                    |button| {
                        button.child(
                            style::active_dot(px(12.), mode_ink)
                                .id(("active-session-active", id.0))
                                .test_support(),
                        )
                    },
                )
                .children(icon.map(|(icon, ink)| {
                    div()
                        .id(("active-session-status", id.0))
                        .test_support()
                        .flex_shrink_0()
                        .child(Icon::new(icon).size(px(13.)).text_color(ink))
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.controller
                        .update(cx, |controller, cx| controller.activate_slot(id, cx));
                })),
        )
        .when(can_dismiss, |row| {
            row.child(
                style::icon_button(("close-active-session", id.0), Lucide::X, "Dismiss session")
                    .disabled(disabled)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.controller.update(cx, |controller, cx| {
                            controller.close_background_slot(id, cx)
                        });
                    })),
            )
        })
}

pub(super) fn middle_path(path: &str, limit: usize) -> String {
    let chars = path.chars().collect::<Vec<_>>();
    if chars.len() <= limit {
        return path.into();
    }
    // Give the filename and nearest parents the last two thirds.
    let start = limit / 3;
    format!(
        "{}…{}",
        chars[..start].iter().collect::<String>(),
        chars[chars.len() - (limit - start - 1)..]
            .iter()
            .collect::<String>()
    )
}
