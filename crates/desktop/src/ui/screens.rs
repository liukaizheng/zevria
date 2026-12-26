use super::{
    button::{ActionButton, ButtonRole, ButtonSize},
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{actions::Shortcut, controller::Phase};
use gpui_kit::base::text::TextView;
use gpui_kit::component::{
    Icon, IconName,
    button::{Button, ButtonVariants},
};
use gpui_kit::{prelude::*, *};

impl DesktopWindow {
    pub(super) fn screen(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        const SCREEN_MAX_WIDTH: f32 = 480.;
        const INDICATOR_SIZE: f32 = 24.;
        const ERROR_MAX_HEIGHT: f32 = 180.;
        let controller = self.controller.read(cx);
        let t = palette(cx);
        let mut block = div()
            .w_full()
            .max_w(px(SCREEN_MAX_WIDTH))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(style::SPACE_XL));
        let icon = |name: IconName| {
            Icon::new(name)
                .size(px(INDICATOR_SIZE))
                .text_color(t.text.secondary)
                .into_any_element()
        };
        let spinner =
            || style::running_spinner(px(INDICATOR_SIZE), t.text.secondary, cx).into_any_element();
        let (title, body, indicator) = if controller.is_quitting() {
            (
                "Stopping sessions",
                "Waiting for sessions and their tools to shut down.",
                spinner(),
            )
        } else if controller.config_error.is_some() {
            (
                "Finish setting up Zevria",
                "Zevria needs a model provider before it can start a session. Fill in the configuration files, then try again.",
                icon(IconName::Settings),
            )
        } else if controller.workspace().is_none() {
            (
                "Open a workspace",
                "Choose the project folder for your first session.",
                icon(IconName::FolderOpen),
            )
        } else {
            match controller.phase() {
                Phase::Starting => (
                    "Starting session",
                    "Restoring the transcript and connecting to the model.",
                    spinner(),
                ),
                Phase::Stopping => (
                    "Stopping session",
                    "Waiting for running tools to finish.",
                    spinner(),
                ),
                Phase::Failed(_) => (
                    "Session unavailable",
                    "Choose another session from the sidebar or start a new one.",
                    icon(IconName::CircleAlert),
                ),
                Phase::Idle => ("Ready to start", "", icon(IconName::Folder)),
                Phase::Live => return None,
            }
        };
        block = block.child(indicator).child(
            style::DISPLAY
                .apply(div())
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
        if !body.is_empty() {
            block = block.child(style::body().text_color(t.text.secondary).child(body));
        }
        if !controller.is_quitting()
            && let Some((_, text)) = &self.screen_error
        {
            block = block.child(
                div()
                    .w_full()
                    .max_h(px(ERROR_MAX_HEIGHT))
                    .p(px(style::SPACE_L))
                    .rounded(px(style::RADIUS_M))
                    .bg(t.surfaces.panel)
                    .child(
                        TextView::new(text)
                            .style(style::markdown(cx, false))
                            .font_family(style::MONO_FONT)
                            .map(|view| style::CODE.apply(view)),
                    ),
            );
        }
        let mut actions = div().flex().items_center().gap(px(style::SPACE_M));
        if controller.is_quitting() {
            // The close request stays with the controller until leases are released.
        } else if controller.config_error.is_some() {
            actions = actions
                .child(
                    ActionButton::new("reveal-config", ButtonRole::Primary)
                        .size(ButtonSize::Medium)
                        .label(if cfg!(windows) {
                            "Show config in File Explorer"
                        } else {
                            "Show config in Finder"
                        })
                        .on_click(|_, _, cx| {
                            if let Ok(path) = zevria_foundation::config::config_path() {
                                cx.reveal_path(&path);
                            }
                        }),
                )
                .child(
                    ActionButton::new("retry-config", ButtonRole::Secondary)
                        .size(ButtonSize::Medium)
                        .label("Try again")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller.update(cx, |this, cx| this.retry_config(cx))
                        })),
                );
        } else if controller.workspace().is_none() {
            actions = actions.child(
                ActionButton::new("choose-workspace", ButtonRole::Primary)
                    .size(ButtonSize::Medium)
                    .label("Open workspace…")
                    .child(style::button_key_hint(
                        Shortcut::OPEN_WORKSPACE,
                        tones(cx).buttons.build.fg,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.open_workspace(cx))),
            );
        } else {
            match controller.phase() {
                Phase::Failed(_) => {
                    actions = actions.child(
                        ActionButton::new("restart-session", ButtonRole::Primary)
                            .size(ButtonSize::Medium)
                            .label("Start new session")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controller.update(cx, |this, cx| this.new_session(cx));
                            })),
                    )
                }
                Phase::Idle => {
                    actions = actions.child(
                        ActionButton::new("start-session", ButtonRole::Primary)
                            .size(ButtonSize::Medium)
                            .label("Start session")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controller
                                    .update(cx, |this, cx| this.start_initial(false, cx))
                            })),
                    )
                }
                _ => {}
            }
        }
        Some(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(32.))
                .child(block.child(actions))
                .into_any_element(),
        )
    }
    pub(super) fn confirm_quit(&self, cx: &mut Context<Self>) -> AnyElement {
        const QUIT_SHEET_WIDTH: f32 = 420.;
        let work = self.controller.read(cx).active_work_summary();
        let summary = match (work.active_sessions, work.queued_sessions) {
            (0, 0) => "All sessions have finished. Zevria can now quit safely.".into(),
            (0, 1) => "1 session has unsent queued follow-ups.".into(),
            (0, n) => format!("{n} sessions have unsent queued follow-ups."),
            (1, _) => "Quitting stops active work in 1 session.".into(),
            (n, _) => format!("Quitting stops active work in {n} sessions."),
        };
        let mut details = Vec::new();
        match (work.side_chats_running, work.background_jobs_running) {
            (true, true) => details.push("Running Side Chats and background jobs will also stop."),
            (true, false) => details.push("Running Side Chats will also stop."),
            (false, true) => details.push("Running background jobs will also stop."),
            (false, false) => {}
        }
        if work.queued_sessions > 0 {
            details.push("Unsent queued follow-ups will be discarded.");
        }
        style::scrim(cx)
            .id("confirm-quit")
            .test_support()
            .track_focus(&self.quit_focus)
            .child(
                style::sheet(cx)
                    .w(px(QUIT_SHEET_WIDTH))
                    .child(
                        style::HEADINGS[0]
                            .apply(div())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Quit Zevria?"),
                    )
                    .child(
                        style::CHROME
                            .apply(div())
                            .text_color(palette(cx).text.secondary)
                            .child(style::observed_text(summary))
                            .children(
                                details
                                    .into_iter()
                                    .map(|text| div().mt(px(style::SPACE_XS)).child(text)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(style::SPACE_M))
                            .child(
                                Button::new("cancel-quit")
                                    .ghost()
                                    .label("Keep working")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.controller.update(cx, |controller, cx| {
                                            controller.cancel_quit(cx)
                                        });
                                    })),
                            )
                            .child(
                                ActionButton::new("confirm-quit-action", ButtonRole::Danger)
                                    .size(ButtonSize::Medium)
                                    .label("Stop and quit")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.controller.update(cx, |controller, cx| {
                                            controller.confirm_quit(cx)
                                        });
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}
