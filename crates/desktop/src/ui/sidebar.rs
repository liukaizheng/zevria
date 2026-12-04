use super::{
    style,
    theme::{palette, tones},
    window::{DesktopWindow, Replacement},
};
use crate::actions::Shortcut;
use gpui_kit::component::{
    Disableable, IconName, Sizable,
    button::{Button, ButtonVariants},
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};
use std::time::SystemTime;
use zevria_host::sessions::SessionSummary;
use zevria_presentation::{
    blocks::{PresentationBlockKind, PresentationRole},
    conversation::HistoryEntry,
    paths::display_path,
};
pub(super) fn workspace_name(controller: &crate::controller::SessionController) -> String {
    controller
        .workspace
        .as_deref()
        .and_then(|p| p.file_name())
        .map_or_else(|| "Zevria".into(), |n| n.to_string_lossy().into_owned())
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
        let path = self.controller.read(cx).workspace.as_deref()?;
        let home = zevria_foundation::runtime_paths::home_dir().ok();
        Some(display_path(path, home.as_deref()))
    }

    pub(super) fn session_title(&self, cx: &App) -> String {
        self.controller
            .read(cx)
            .model
            .root
            .conversation
            .history()
            .iter()
            .find_map(|entry| {
                let HistoryEntry::Conversation(entry) = entry else {
                    return None;
                };
                entry.blocks.iter().find_map(|block| match &block.kind {
                    PresentationBlockKind::Text { text, .. }
                        if block.role == Some(PresentationRole::User) =>
                    {
                        text.lines()
                            .find(|line| !line.trim().is_empty())
                            .map(|line| line.trim().to_owned())
                    }
                    _ => None,
                })
            })
            .unwrap_or_else(|| "New session".into())
    }

    pub(super) fn sidebar(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let count = 1 + self.controller.read(cx).sessions.len();
        self.sidebar_focus.resize_with(count, || cx.focus_handle());
        let controller = self.controller.read(cx);
        let t = palette(cx);
        let tone = tones(cx);
        let model_management = controller.model.controls.models.is_open();
        let transitioning = model_management
            || matches!(
                controller.phase,
                crate::controller::Phase::Starting | crate::controller::Phase::Stopping
            );
        let workspace = self
            .workspace_display(cx)
            .unwrap_or_else(|| "No workspace".into());
        let full_path = workspace.clone();
        let side = div()
            .id("sidebar")
            .test_support()
            .w(px(style::SIDEBAR))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(12.))
            .bg(t.surfaces.panel)
            .border_r_1()
            .border_color(t.surfaces.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(12.))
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
                                    .child(middle_path(&workspace, 34)),
                            ),
                    )
                    .child(
                        style::icon_button(
                            "open-workspace",
                            IconName::FolderOpen,
                            format!("Open workspace… {}", Shortcut::OPEN_WORKSPACE.label()),
                        )
                        .disabled(transitioning)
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
                    .disabled(transitioning)
                    .icon(IconName::Plus)
                    .label("New session")
                    .child(div().flex_1())
                    .child(style::key_hint(Shortcut::NEW_SESSION, "", cx))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.request_replace(Replacement::New, cx)),
                    ),
            );
        let title = self.session_title(cx);
        let selected = controller.model.controls.selected_child.is_none();
        let mode_ink = super::status::accent(&controller.model.root, cx);
        let mut listing = div()
            .id("session-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .pb(px(4.))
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
            .child(style::group_label("This session", cx))
            .child(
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
                            .disabled(model_management)
                            .accessibility_label(format!("This session: {title}"))
                            .when(selected, |b| b.bg(t.surfaces.overlay))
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
                            .when(controller.root_actively_working(), |b| {
                                b.child(
                                    style::active_dot(px(10.), mode_ink)
                                        .id("root-pane-active")
                                        .test_support(),
                                )
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controller
                                    .update(cx, |controller, cx| controller.select_pane(None, cx))
                            })),
                    )
                    .when(selected, |row| {
                        row.child(style::selection_marker("root-pane-marker", mode_ink))
                    }),
            );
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
                    .px(px(8.))
                    .text_color(t.text.muted)
                    .child("Earlier sessions in this workspace appear here."),
            );
        }
        for (index, session) in controller.sessions.iter().enumerate() {
            let path = session.path.clone();
            let title = session_preview(session).to_owned();
            listing = listing.child(
                Button::new(("resume", index))
                    .ghost()
                    .w_full()
                    .h(px(32.))
                    .justify_start()
                    .px(px(10.))
                    .track_focus(&self.sidebar_focus[1 + index])
                    .disabled(transitioning)
                    .tooltip(session.id.clone())
                    .accessibility_label(format!("Resume {title}"))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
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
                        this.request_replace(Replacement::Resume(path.clone()), cx)
                    })),
            );
        }
        side.child(listing).into_any_element()
    }
}
pub(super) fn middle_path(path: &str, limit: usize) -> String {
    let chars = path.chars().collect::<Vec<_>>();
    if chars.len() <= limit {
        return path.into();
    }
    let start = limit / 3;
    format!(
        "{}…{}",
        chars[..start].iter().collect::<String>(),
        chars[chars.len() - (limit - start - 1)..]
            .iter()
            .collect::<String>()
    )
}
