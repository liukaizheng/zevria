use super::{
    button::{ActionButton, ButtonRole, ButtonSize},
    images, style,
    theme::{palette, tones},
    window::{DesktopWindow, textarea_is_composing},
};
use crate::{
    actions::{self, Shortcut},
    controller::Phase,
};
use gpui_kit::component::{
    Disableable, Icon, Sizable, ThemeStyled,
    button::{Button, ButtonVariants, Toggle, ToggleGroup},
    input::Textarea,
    tooltip::Tooltip,
};
use gpui_kit::{assets::IconName as Lucide, prelude::*, *};
use zevria_foundation::SessionMode;
use zevria_presentation::queue::{QueuePause, VISIBLE_ROWS};

const COMPOSER_INSET: f32 = 12.;
// GPUI's xsmall Textarea has 4 px of editor padding horizontally and none
// vertically, even with appearance(false). Give the toolbar its own inset.
const EDITOR_INSET: f32 = 4.;
pub(super) const ACTIVITY_GAP: f32 = 8.;
pub(super) const ICON_ACTION_SIZE: f32 = 28.;

pub(super) fn action_button(id: &'static str, role: ButtonRole) -> ActionButton {
    ActionButton::new(id, role).size(ButtonSize::Action)
}

pub(super) struct QueueTrayItem {
    pub mode: SessionMode,
    pub preview: String,
    pub file_quote_count: usize,
}

#[derive(Clone, Copy)]
pub(super) struct QueueTrayIds {
    pub container: &'static str,
    pub send_next: &'static str,
    pub clear: &'static str,
    pub row: &'static str,
    pub edit: &'static str,
    pub remove: &'static str,
    pub toggle_expand: &'static str,
}

impl QueueTrayIds {
    fn preview(self, row: usize) -> (&'static str, usize) {
        // The text and its parent share a namespace; preserve distinct GPUI keys.
        const PREVIEW_OFFSET: usize = 1_000;
        (self.row, row + PREVIEW_OFFSET)
    }
}

pub(super) const ROOT_QUEUE_TRAY_IDS: QueueTrayIds = QueueTrayIds {
    container: "follow-up-queue",
    send_next: "queue-send-next",
    clear: "queue-clear",
    row: "queue-row",
    edit: "queue-edit",
    remove: "queue-remove",
    toggle_expand: "queue-toggle-expand",
};

pub(super) const SIDE_QUEUE_TRAY_IDS: QueueTrayIds = QueueTrayIds {
    container: "side-follow-up-queue",
    send_next: "side-queue-send-next",
    clear: "side-queue-clear",
    row: "side-queue-row",
    edit: "side-queue-edit",
    remove: "side-queue-remove",
    toggle_expand: "side-queue-toggle-expand",
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_queue_tray(
    ids: QueueTrayIds,
    items: &[QueueTrayItem],
    paused: Option<QueuePause>,
    expanded: bool,
    show_mode: bool,
    can_send_next: bool,
    can_edit: bool,
    disabled: bool,
    on_send_next: impl Fn(&mut DesktopWindow, &mut Window, &mut Context<DesktopWindow>) + 'static,
    on_clear: impl Fn(&mut DesktopWindow, &mut Window, &mut Context<DesktopWindow>) + 'static,
    on_edit: impl Fn(&mut DesktopWindow, usize, &mut Window, &mut Context<DesktopWindow>)
    + Copy
    + 'static,
    on_remove: impl Fn(&mut DesktopWindow, usize, &mut Window, &mut Context<DesktopWindow>)
    + Copy
    + 'static,
    on_toggle_expand: impl Fn(&mut DesktopWindow, &mut Window, &mut Context<DesktopWindow>) + 'static,
    cx: &mut Context<DesktopWindow>,
) -> AnyElement {
    let t = palette(cx);
    let tone = tones(cx);
    let total = items.len();
    const QUEUE_ICON: f32 = 13.;
    let hidden = total.saturating_sub(VISIBLE_ROWS);
    let visible = if expanded {
        total
    } else {
        total.min(VISIBLE_ROWS)
    };
    let mut header = div()
        .flex()
        .items_center()
        .gap(px(style::SPACE_S))
        .px(px(10.))
        .py(px(5.))
        .border_b_1()
        .border_color(tone.hairline);
    if let Some(reason) = paused {
        header = header
            .child(
                Icon::new(Lucide::TriangleAlert)
                    .size(px(QUEUE_ICON))
                    .text_color(t.feedback.warning),
            )
            .child(
                style::meta()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.feedback.warning)
                    .truncate()
                    .child(style::observed_text(format!(
                        "Queue paused · {}",
                        reason.label()
                    ))),
            )
            .child(
                style::meta()
                    .flex_shrink_0()
                    .text_color(t.text.muted)
                    .child(style::observed_text(format!("· {total} queued"))),
            );
    } else {
        header = header
            .child(
                Icon::new(Lucide::Clock)
                    .size(px(QUEUE_ICON))
                    .text_color(t.text.muted),
            )
            .child(
                style::meta()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text.secondary)
                    .child(style::observed_text(format!("{total} queued"))),
            );
    }
    header = header.child(div().flex_1().min_w_0());
    if can_send_next {
        header = header.child(
            Button::new(ids.send_next)
                .ghost()
                .xsmall()
                .label("Send next")
                .tooltip("Send the next queued message now")
                .disabled(disabled)
                .on_click(cx.listener(move |this, _, window, cx| on_send_next(this, window, cx))),
        );
    }
    header = header.child(
        Button::new(ids.clear)
            .ghost()
            .xsmall()
            .label("Clear")
            .tooltip("Clear all queued messages")
            .disabled(disabled)
            .on_click(cx.listener(move |this, _, window, cx| on_clear(this, window, cx))),
    );

    let mut rows = div().flex().flex_col();
    for (index, item) in items.iter().take(visible).enumerate() {
        let dot_color = if show_mode {
            match item.mode {
                SessionMode::Build => t.workflow.build,
                SessionMode::Plan => t.workflow.plan,
            }
        } else {
            tone.thread
        };
        let preview = item.preview.clone();
        let tooltip_preview = preview.clone();
        let edit_tooltip = if can_edit {
            "Edit queued message"
        } else {
            "Clear draft to edit queued message"
        };
        let mut row = div()
            .id((ids.row, index))
            .test_support()
            .flex()
            .items_center()
            .gap(px(style::SPACE_S))
            .px(px(10.))
            .py(px(3.))
            .when(index > 0, |d| d.border_t_1().border_color(tone.hairline))
            .child(
                div()
                    .size(px(6.))
                    .flex_shrink_0()
                    .rounded_full()
                    .border_1()
                    .border_color(dot_color),
            );
        if show_mode {
            row = row.child(style::meta().flex_shrink_0().text_color(dot_color).child(
                if item.mode == SessionMode::Build {
                    "Build"
                } else {
                    "Plan"
                },
            ));
        }
        row = row.child(
            style::SECONDARY
                .apply(div())
                .id(ids.preview(index))
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text.primary)
                .tooltip(move |window, cx| Tooltip::new(tooltip_preview.clone()).build(window, cx))
                .child(style::observed_text(preview)),
        );
        if item.file_quote_count > 0 {
            let badge = if item.file_quote_count == 1 {
                "1 quote".to_string()
            } else {
                format!("{} quotes", item.file_quote_count)
            };
            row = row.child(
                style::meta()
                    .flex_shrink_0()
                    .px(px(style::SPACE_XS))
                    .rounded(px(style::RADIUS_S))
                    .bg(t.surfaces.overlay)
                    .text_color(t.text.muted)
                    .child(badge),
            );
        }
        row = row
            .child(
                style::icon_button((ids.edit, index), Lucide::Pencil, edit_tooltip)
                    .disabled(disabled || !can_edit)
                    .on_click(
                        cx.listener(move |this, _, window, cx| on_edit(this, index, window, cx)),
                    ),
            )
            .child(
                style::icon_button((ids.remove, index), Lucide::X, "Remove queued message")
                    .disabled(disabled)
                    .on_click(
                        cx.listener(move |this, _, window, cx| on_remove(this, index, window, cx)),
                    ),
            );
        rows = rows.child(row);
    }

    const EXPANDED_QUEUE_MAX_HEIGHT: f32 = 180.;
    let rows_container = if expanded && hidden > 0 {
        div()
            .id((ElementId::from(ids.container), "scroll"))
            .max_h(px(EXPANDED_QUEUE_MAX_HEIGHT))
            .overflow_y_scroll()
            .child(rows)
            .into_any_element()
    } else {
        rows.into_any_element()
    };

    let mut tray = div()
        .id(ids.container)
        .test_support()
        .role(Role::Region)
        .aria_label(if let Some(reason) = paused {
            format!(
                "Queued follow-ups, paused: {}, {total} items",
                reason.label()
            )
        } else {
            format!("Queued follow-ups, {total} items")
        })
        .flex()
        .flex_col()
        .rounded(px(style::RADIUS_M))
        .bg(t.surfaces.panel)
        .border_1()
        .border_color(if paused.is_some() {
            t.feedback.warning.opacity(0.45)
        } else {
            t.surfaces.border
        })
        .child(header)
        .child(rows_container);

    if hidden > 0 {
        let (icon, label) = if expanded {
            (Lucide::ChevronUp, "Show fewer".to_string())
        } else {
            (Lucide::ChevronDown, format!("+{hidden} more queued"))
        };
        tray = tray.child(
            div()
                .flex()
                .items_center()
                .px(px(style::SPACE_S))
                .py(px(style::SPACE_XXS))
                .border_t_1()
                .border_color(tone.hairline)
                .child(
                    Button::new(ids.toggle_expand)
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(icon).size(px(style::ICON_SMALL)))
                        .label(label)
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            on_toggle_expand(this, window, cx)
                        })),
                ),
        );
    }

    tray.into_any_element()
}

pub(super) fn stop_turn_button(
    id: &'static str,
    side_chat: bool,
    stopping: bool,
    cx: &App,
) -> ActionButton {
    let t = palette(cx);
    let label = if stopping {
        "Stopping"
    } else if side_chat {
        "Stop"
    } else {
        "Stop turn"
    };
    let accessible = if stopping {
        "Stopping turn"
    } else if side_chat {
        "Stop Side Chat turn"
    } else {
        "Stop turn"
    };
    const STOP_MIN_WIDTH: f32 = 75.;
    let square = div().size(px(8.)).when_else(
        side_chat,
        |icon| icon.border_1().border_color(t.feedback.error),
        |icon| icon.bg(t.feedback.error),
    );
    action_button(id, ButtonRole::Stop)
        .min_w(px(STOP_MIN_WIDTH))
        .accessibility_label(accessible)
        .child(
            style::LABEL
                .apply(div())
                .flex()
                .items_center()
                .gap(px(style::SPACE_S))
                .child(
                    div()
                        .size(px(style::ICON_ACTION))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(square),
                )
                .child(label),
        )
}

impl DesktopWindow {
    pub(super) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        let Some(slot) = controller.active() else {
            return;
        };
        if slot.phase != Phase::Live
            || controller.capturing_dialog()
            || slot.model.controls.models.is_open()
            || slot.edit.is_awaiting_acceptance()
        {
            return;
        }
        let draft = self.composer.read(cx).value().to_string();
        if let Some(path) = zevria_presentation::file_view::open_command(&draft) {
            if self.open_workspace_file(None, path.map(str::to_owned), window, cx) {
                self.controller
                    .update(cx, |c, cx| c.edit_composer_draft(String::new(), cx));
                self.sync_composer_draft(false, window, cx);
            }
            return;
        }
        if let Some(scope) = zevria_presentation::git_diff::diff_command(&draft) {
            self.open_git_diff(scope, window, cx);
            self.controller
                .update(cx, |c, cx| c.edit_composer_draft(String::new(), cx));
            self.sync_composer_draft(false, window, cx);
            return;
        }
        if let Some(branch_ref) = zevria_presentation::git_graph::graph_command(&draft) {
            self.open_git_graph(branch_ref, window, cx);
            self.controller
                .update(cx, |c, cx| c.edit_composer_draft(String::new(), cx));
            self.sync_composer_draft(false, window, cx);
            return;
        }
        let prev_queue_len = self
            .controller
            .read(cx)
            .active()
            .map_or(0, |slot| slot.queue.len());
        self.controller.update(cx, |this, cx| {
            if this.active().is_some_and(|slot| slot.draft != draft) {
                this.edit_draft(draft, cx);
            }
            this.submit(cx);
        });
        // Reflect admission before handling any subsequent native editor input.
        self.sync_composer_draft(false, window, cx);
        let (awaiting_edit, enqueued) =
            self.controller
                .read(cx)
                .active()
                .map_or((false, false), |slot| {
                    (
                        slot.edit.is_awaiting_acceptance(),
                        slot.queue.len() > prev_queue_len,
                    )
                });
        if awaiting_edit {
            self.transcript
                .update(cx, |view, cx| view.jump_to_latest(cx));
            // Resend disappears while the edit is pending. Keep the focus
            // in the composer so Escape can still stop the operation.
            self.composer
                .update(cx, |input, cx| input.focus(window, cx));
        } else if enqueued {
            self.composer
                .update(cx, |input, cx| input.focus(window, cx));
        }
    }
    pub(super) fn completions(&self, cx: &App) -> Vec<(String, String)> {
        let controller = self.controller.read(cx);
        let Some(slot) = controller.active() else {
            return Vec::new();
        };
        if slot.phase != Phase::Live
            || controller.capturing_dialog()
            || slot.model.controls.models.is_open()
            || slot.edit.is_awaiting_acceptance()
        {
            return Vec::new();
        }
        let text = self.composer.read(cx).value();
        let cursor = self.composer.read(cx).cursor();
        if self.completion_dismissed.as_ref() == Some(&(text.to_string(), cursor)) {
            return Vec::new();
        }
        if let Some((query, _)) = zevria_presentation::side_chats::side_chat_query(&text, cursor) {
            return zevria_presentation::side_chats::side_chat_reference_completions(
                &controller.model().side_chats,
                query,
            )
            .into_iter()
            .map(|item| (item.insertion, item.label))
            .collect();
        }
        let mut entries: Vec<(String, String)> = self
            .controller
            .read(cx)
            .model()
            .controls
            .registry
            .matches(&text, cursor)
            .into_iter()
            .map(|e| {
                (
                    format!("{}{}", e.sigil(), e.name()),
                    e.description().to_string(),
                )
            })
            .collect();
        if let Some(query) = zevria_presentation::completion::command_query(&text, cursor)
            && query.kind == zevria_presentation::completion::CompletionKind::Command
        {
            let prefix = query.prefix.to_ascii_lowercase();
            if "diff".starts_with(&prefix) && !entries.iter().any(|(name, _)| name == "/diff") {
                entries.push((
                    "/diff".into(),
                    "Inspect workspace Git diff side by side".into(),
                ));
            }
            if "graph".starts_with(&prefix) && !entries.iter().any(|(name, _)| name == "/graph") {
                entries.push((
                    "/graph".into(),
                    "Inspect repository Git commit graph".into(),
                ));
            }
        }
        const MAX_COMMAND_COMPLETIONS: usize = 8;
        entries.truncate(MAX_COMMAND_COMPLETIONS);
        entries
    }
    pub(super) fn active_completions(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<(String, String)> {
        if textarea_is_composing(&self.composer, window, cx) {
            return Vec::new();
        }
        self.completions(cx)
    }
    pub(super) fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let matches = self.active_completions(window, cx);
        if let Some((value, _)) = matches.get(
            self.completion_selected
                .min(matches.len().saturating_sub(1)),
        ) {
            let text = self.composer.read(cx).value().to_string();
            let cursor = self.composer.read(cx).cursor();
            let range = if value.starts_with("@side:") {
                zevria_presentation::side_chats::side_chat_query(&text, cursor)
                    .map(|(_, range)| range)
            } else {
                zevria_presentation::completion::command_query(&text, cursor)
                    .map(|query| query.replacement())
            };
            let Some(range) = range else {
                return;
            };
            let caret = range.start + value.len() + 1;
            let mut replacement = text;
            replacement.replace_range(range, &format!("{value} "));
            self.composer.update(cx, |input, cx| {
                input.set_value(replacement.clone(), window, cx);
                input.set_selected_range(caret..caret, cx);
            });
            self.controller
                .update(cx, |this, cx| this.edit_draft(replacement, cx));
            self.remember_committed_draft(cx);
        }
    }
    fn edit_banner(&self, applying: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = palette(cx);
        let title = if applying {
            "Applying edited message…"
        } else {
            "Editing earlier message"
        };
        let description = if self.compact {
            "Replaces this and later turns"
        } else {
            "Sending replaces this message and later turns"
        };
        div()
            .id("composer-edit-banner")
            .test_support()
            .flex()
            .items_center()
            .gap(px(style::SPACE_M))
            .border_b_1()
            .border_color(tones(cx).hairline)
            .pb(px(style::SPACE_S))
            .child(
                Icon::new(Lucide::Pencil)
                    .size(px(style::ICON_INLINE))
                    .text_color(t.roles.you),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(8.))
                    .when(self.compact, |d| d.flex_col().items_start())
                    .child(style::label().child(style::observed_text(title)))
                    .when(!applying, |d| {
                        d.child(style::meta().text_color(t.text.muted).child(description))
                    }),
            )
            .when(!applying, |d| {
                d.child(
                    Button::new("cancel-edit")
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .tooltip("Cancel editing (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller.update(cx, |controller, cx| {
                                controller.cancel_recall(cx);
                            });
                        })),
                )
            })
    }

    pub(super) fn composer_view(
        &mut self,
        compact_top: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = palette(cx);
        let tone = tones(cx);
        let controller = self.controller.read(cx);
        let Some(slot) = controller.active() else {
            return div().into_any_element();
        };
        let busy = slot.model.root.is_busy();
        let turn_in_progress = slot.model.root.session.has_turn_work();
        let queue_mode = slot.is_queue_mode();
        let mode = controller.model().root.next_mode();
        let recalling = slot.edit.is_recalling();
        let applying_edit = slot.edit.is_awaiting_acceptance();
        let editable = slot.phase == Phase::Live
            && controller.model().root.workflow.dialog().is_none()
            && controller.model().controls.question.is_none()
            && !controller.model().controls.models.is_open()
            && !controller.capturing_dialog()
            && !applying_edit;
        let orchestrate = slot.orchestrate;
        let mode_disabled = !editable || busy || recalling;
        let cancelling = slot.cancelling;
        let recovery = slot.edit.is_none() && !slot.draft_slot.recovery().is_empty();
        let has_images = !slot.draft_images.is_empty();
        let attachment_strip = has_images
            .then(|| attachments(&self.controller, None, &slot.draft_images, editable, cx));
        let empty = slot.draft.is_empty() && !has_images && slot.selections.is_empty();
        let empty_send = !recalling && slot.draft.trim().is_empty() && !has_images;
        let can_send_queued =
            !recalling && slot.selections.is_empty() && slot.can_send_queued_now();
        let can_edit_queued = slot.can_edit_queued();
        let queue_paused = slot.queue.paused();
        let queue_items: Vec<QueueTrayItem> = slot
            .queue
            .items()
            .iter()
            .map(|item| QueueTrayItem {
                mode: item.mode,
                preview: item.preview.clone(),
                file_quote_count: item.draft.draft.selections.len(),
            })
            .collect();
        let send_label = if recalling {
            "Resend"
        } else if empty_send && can_send_queued {
            "Send queued"
        } else if queue_mode {
            "Queue"
        } else {
            "Send"
        };
        let send_disabled = !editable
            || if recalling {
                busy
            } else if empty_send && can_send_queued {
                false
            } else if queue_mode {
                empty_send
            } else {
                busy || empty_send
            };
        let primary_send_style = !empty_send || can_send_queued;
        let queue_tray = (!queue_items.is_empty()).then(|| {
            render_queue_tray(
                ROOT_QUEUE_TRAY_IDS,
                &queue_items,
                queue_paused,
                self.queue_expanded,
                true,
                can_send_queued,
                can_edit_queued,
                !editable,
                |this, _, cx| {
                    this.controller.update(cx, |c, cx| {
                        c.send_queued_now(cx);
                    });
                },
                |this, _, cx| {
                    this.queue_expanded = false;
                    this.controller.update(cx, |c, cx| {
                        c.clear_queue(cx);
                    });
                },
                |this, index, _, cx| {
                    this.controller.update(cx, |c, cx| {
                        c.edit_queued(index, cx);
                    });
                },
                |this, index, _, cx| {
                    this.controller.update(cx, |c, cx| {
                        c.remove_queued(index, cx);
                    });
                },
                |this, _, cx| {
                    this.queue_expanded = !this.queue_expanded;
                    cx.notify();
                },
                cx,
            )
        });
        let can_recall_queued = can_edit_queued && editable && !self.shortcuts_open();
        let mut completions = div()
            .id("completions")
            .role(Role::ListBox)
            .aria_label("Command and skill completions")
            .absolute()
            .bottom(relative(1.))
            .mb(px(style::SPACE_M))
            .left_0()
            .w_full()
            .p(px(style::SPACE_XS))
            .rounded(px(style::RADIUS_M))
            .bg(t.surfaces.overlay)
            .shadow_lg()
            .occlude()
            .flex()
            .flex_col();
        let matches = self.active_completions(window, cx);
        let can_recall_queued = can_recall_queued
            && matches.is_empty()
            && !textarea_is_composing(&self.composer, window, cx);
        let selected = self
            .completion_selected
            .min(matches.len().saturating_sub(1));
        for (index, (name, description)) in matches.iter().enumerate() {
            let row = Button::new(("completion", index))
                .ghost()
                .w_full()
                .h_auto()
                .px(px(style::SPACE_M))
                .py(px(style::SPACE_M))
                .accessibility_label(format!("{name}, {description}"))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(style::SPACE_L))
                        .child(style::mono().child(name.clone()))
                        .child(
                            style::LABEL
                                .apply(div())
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(if index == selected {
                                    t.text.secondary
                                } else {
                                    t.text.muted
                                })
                                .child(description.clone()),
                        ),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.completion_selected = index;
                    this.accept_completion(window, cx);
                }));
            completions = completions.child(
                div()
                    .id(("completion-state", index))
                    .test_support()
                    .role(Role::ListBoxOption)
                    .aria_selected(index == selected)
                    .rounded(px(style::RADIUS_M))
                    .when(index == selected, |d| d.bg(tone.list_active))
                    .child(row),
            );
        }
        let focus = self.composer.focus_handle(cx);
        let focused = focus.contains_focused(window, cx);
        let hints = self.transcript.read(cx).is_empty().then(|| {
            div()
                .id("composer-shortcut-hints")
                .test_support()
                .flex()
                .gap(px(style::SPACE_L))
                .child(style::key_hint(Shortcut::ENTER, send_label, cx))
                .child(style::key_hint(Shortcut::SHIFT_ENTER, "New line", cx))
        });
        let picture_target = self.controller.clone();
        let drop_target = self.controller.clone();
        let mut field = div()
            .id("composer-panel")
            .test_support()
            .when(editable, |d| {
                d.on_drop(move |paths: &ExternalPaths, _, cx| {
                    images::drop_paths(&drop_target, None, paths.0.to_vec(), cx)
                })
            })
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .bg(t.surfaces.panel)
            .rounded(px(style::RADIUS_L))
            .border_1()
            .border_color(t.surfaces.border)
            .track_focus(&focus)
            .px(px(COMPOSER_INSET - EDITOR_INSET))
            .py(px(COMPOSER_INSET))
            .when(recalling || applying_edit, |d| {
                d.child(
                    div()
                        .mx(px(EDITOR_INSET))
                        .child(self.edit_banner(applying_edit, cx)),
                )
            })
            .children(self.draft_quotes(None, editable, cx))
            .children(attachment_strip.map(|strip| div().mx(px(EDITOR_INSET)).child(strip)))
            .child(
                div()
                    .id("composer")
                    .test_support()
                    .when(can_recall_queued, |d| {
                        d.key_context("ZevriaQueueRecall").on_action(cx.listener(
                            |this, _: &actions::EditQueued, window, cx| {
                                if !textarea_is_composing(&this.composer, window, cx) {
                                    this.controller.update(cx, |c, cx| {
                                        c.edit_newest_queued(cx);
                                    });
                                }
                            },
                        ))
                    })
                    .child(
                        style::READING.apply(
                            Textarea::new(&self.composer)
                                .xsmall()
                                .appearance(false)
                                .disabled(!editable)
                                .aria_label("Message to Zevria")
                                .on_paste(move |clip, _, cx| {
                                    editable && images::paste(&picture_target, None, clip, cx)
                                }),
                        ),
                    ),
            );
        if !matches.is_empty() {
            field = field.child(completions);
        }
        let mut leading = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(style::SPACE_M))
            .child(
                images::attach_button("attach-image", editable, cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        images::choose(this.controller.clone(), None, cx);
                    },
                )),
            );
        let mut group = ToggleGroup::new("mode-switch")
            .gap_0()
            .small()
            .disabled(mode_disabled);
        for (id, label, icon, value, ink, width) in [
            (
                "mode-build",
                "Build",
                Lucide::Wrench,
                SessionMode::Build,
                t.workflow.build,
                72.,
            ),
            (
                "mode-plan",
                "Plan",
                Lucide::FileText,
                SessionMode::Plan,
                t.workflow.plan,
                67.,
            ),
        ] {
            let selected = mode == value;
            let ink = if selected { ink } else { t.text.secondary };
            group = group.child(
                style::LABEL
                    .apply(Toggle::new(id))
                    .h(px(24.))
                    .w(px(width))
                    .gap(px(style::SPACE_S))
                    .rounded(px(style::RADIUS_S))
                    .text_color(ink)
                    .icon(Icon::new(icon).size(px(style::ICON_INLINE)).text_color(ink))
                    .label(label)
                    .checked(selected)
                    .tooltip(format!("Next turn runs in {label} mode"))
                    .when(selected, |b| {
                        b.bg(t.surfaces.overlay).font_weight(FontWeight::SEMIBOLD)
                    }),
            );
        }
        // Kit owns the item callbacks in a ToggleGroup. Resolve the one
        // changed segment here, including reselecting the active segment:
        // a mode switch must never become a multi-select or turnless state.
        leading = leading.child(
            div()
                .id("composer-modes")
                .test_support()
                .flex()
                .items_center()
                .rounded(px(style::RADIUS_M))
                .border_1()
                .border_color(t.surfaces.border)
                .bg(t.surfaces.canvas)
                .p(px(style::SPACE_XXS))
                .child(
                    group.on_click(cx.listener(move |this, values: &Vec<bool>, _, cx| {
                        let value = if values.first().copied() != Some(mode == SessionMode::Build) {
                            SessionMode::Build
                        } else {
                            SessionMode::Plan
                        };
                        this.controller
                            .update(cx, |this, cx| this.select_mode(value, cx));
                    })),
                ),
        );
        if mode == SessionMode::Build {
            leading = leading.child(
                Toggle::new("orchestrate")
                    .small()
                    .size(px(ICON_ACTION_SIZE))
                    .text_color(t.text.secondary)
                    .icon(Icon::new(Lucide::Waypoints).size(px(style::ICON_ACTION)))
                    // Kit also uses an icon-only Toggle's tooltip as its accessible name.
                    .tooltip("Orchestrate subtasks")
                    .checked(orchestrate)
                    .disabled(mode_disabled)
                    .when(orchestrate, |button| {
                        button.bg(tone.build_tint).text_color(t.workflow.build)
                    })
                    .on_click(cx.listener(|this, value, _, cx| {
                        this.controller.update(cx, |this, cx| {
                            if let Some(slot) = this.active_mut().filter(|slot| slot.edit.is_none())
                            {
                                slot.orchestrate = *value;
                                cx.notify();
                            }
                        })
                    })),
            );
        }
        let mut footer = div()
            .id("composer-actions")
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(style::SPACE_M))
            .child(leading)
            .child(div().flex_1().min_w_0());
        let (inline_hints, stacked_hints) = if self.compact {
            (None, hints)
        } else {
            (hints, None)
        };
        footer = footer.children(inline_hints);
        if recovery {
            footer = footer.child(
                Button::new("recover-draft")
                    .ghost()
                    .small()
                    .label("Recover draft")
                    .disabled(!editable || !empty)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller
                            .update(cx, |controller, cx| controller.recover_draft(cx));
                    })),
            );
        }
        if turn_in_progress {
            footer = footer.child(
                stop_turn_button("stop", false, cancelling, cx)
                    .tooltip(format!("Stop turn {}", Shortcut::STOP.label()))
                    .disabled(cancelling)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |this, cx| this.cancel(cx))
                    })),
            );
        }
        let send_role = if primary_send_style {
            ButtonRole::Mode(mode)
        } else {
            ButtonRole::Quiet
        };
        footer = footer.child(
            action_button("send", send_role)
                .label(send_label)
                .tooltip(format!(
                    "{send_label} {}\nNew line {}",
                    Shortcut::ENTER.label(),
                    Shortcut::SHIFT_ENTER.label()
                ))
                .disabled(send_disabled)
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
        );
        field = field
            .child(div().mx(px(EDITOR_INSET)).child(footer))
            .children(stacked_hints.map(|hints| hints.mx(px(EDITOR_INSET))));
        if focused {
            field = field.focus_ring_style(window, cx);
        }
        div()
            .px(px(style::COLUMN_INSET))
            .pt(px(if compact_top {
                ACTIVITY_GAP
            } else {
                style::SPACE_L
            }))
            .pb(px(style::SPACE_XL))
            .child(
                style::Measure::column()
                    .id("composer-column")
                    .test_support()
                    .when_some(
                        self.controller
                            .read(cx)
                            .model()
                            .root
                            .stopped_jobs_feedback()
                            .filter(|_| self.controller.read(cx).can_inspect_jobs()),
                        |column, text| {
                            column.child(
                                div()
                                    .id("stopped-jobs-feedback")
                                    .test_support()
                                    .flex()
                                    .items_center()
                                    .gap(px(style::SPACE_M))
                                    .mb(px(style::SPACE_S))
                                    .child(
                                        style::meta()
                                            .min_w_0()
                                            .text_color(t.text.secondary)
                                            .child(style::observed_text(text)),
                                    )
                                    .child(
                                        Button::new("stopped-jobs")
                                            .ghost()
                                            .small()
                                            .label("Jobs")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.controller.update(cx, |c, cx| {
                                                    if !c.model().jobs_panel_visible() {
                                                        c.toggle_jobs(cx)
                                                    }
                                                });
                                            })),
                                    ),
                            )
                        },
                    )
                    .children(queue_tray.map(|tray| div().mb(px(style::SPACE_S)).child(tray)))
                    .child(field),
            )
            .into_any_element()
    }
}

pub(super) fn attachments(
    controller: &Entity<crate::controller::SessionController>,
    target: images::Target,
    items: &[zevria_content::PromptImage],
    editable: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let t = palette(cx);
    let strip_id = if target.is_some() {
        "side-composer-attachments"
    } else {
        "composer-attachments"
    };
    let remove_id = if target.is_some() {
        "remove-side-attachment"
    } else {
        "remove-attachment"
    };
    let mut strip = div()
        .id(strip_id)
        .test_support()
        .flex()
        .flex_wrap()
        .gap(px(style::SPACE_XS));
    for (index, image) in items.iter().enumerate() {
        let (width, height) = image.dimensions();
        let format = image.mime_type().trim_start_matches("image/");
        let label = format!("Image {} · {format} · {width}×{height}", index + 1);
        strip = strip.child(
            div()
                .flex()
                .items_center()
                .gap(px(style::SPACE_XXS))
                .pl(px(style::SPACE_S))
                .rounded(px(style::RADIUS_S))
                .border_1()
                .border_color(tones(cx).hairline)
                .child(
                    style::meta()
                        .text_color(t.text.muted)
                        .child(style::observed_text(label)),
                )
                .child(
                    style::icon_button(
                        (remove_id, index),
                        Lucide::X,
                        format!("Remove image {}", index + 1),
                    )
                    .disabled(!editable)
                    .on_click({
                        let controller = controller.clone();
                        move |_, _, cx| {
                            controller.update(cx, |controller, cx| {
                                if let Some(id) = target {
                                    controller.remove_side_image(id, index, cx);
                                } else {
                                    controller.remove_draft_image(index, cx);
                                }
                            })
                        }
                    }),
                ),
        );
    }
    strip
}
