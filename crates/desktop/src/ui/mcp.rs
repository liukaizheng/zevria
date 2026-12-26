//! Native connection inspector. Protocol state and transaction correlation live
//! in the shared inspector; the panel owns only focus, scroll, and editors.
use super::{
    button::{ActionButton, ButtonRole, ButtonSize},
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::actions::Shortcut;
use gpui_kit::{
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        input::{Textarea, TextareaState},
    },
    prelude::*,
    *,
};
use zevria_foundation::{McpServerOrigin, McpServerStatus};
use zevria_presentation::mcp::{self, McpTab, status_label, tool_policy, transport_label};

pub(super) struct McpPanelView {
    pub(super) focus: FocusHandle,
    scroll: ScrollHandle,
    pub(super) visible: bool,
    draft_key: Option<(String, String)>,
    inputs: Vec<(String, Entity<TextareaState>)>,
}

impl McpPanelView {
    pub(super) fn reset_editors(&mut self) {
        self.inputs.clear();
        self.draft_key = None;
        self.scroll = ScrollHandle::new();
    }

    pub(super) fn new(cx: &App) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            visible: false,
            draft_key: None,
            inputs: vec![],
        }
    }
}

impl DesktopWindow {
    pub(super) fn sync_mcp_panel(
        &mut self,
        slot_changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let controller = self.controller.read(cx);
        let visible = self.panels(cx).shows(super::layout::Pane::Mcp);
        if !controller.model().controls.mcp.open {
            self.mcp_ui.reset_editors();
        }
        if visible != self.mcp_ui.visible || (slot_changed && visible) {
            self.mcp_ui.visible = visible;
            if self.panels(cx).top != super::layout::Layer::Body {
                return;
            }
            if visible {
                window.focus(&self.mcp_ui.focus, cx);
            } else if self.mcp_ui.focus.contains_focused(window, cx)
                && *controller.phase() == crate::controller::Phase::Live
                && controller.model().controls.selected_child.is_none()
                && !controller.capturing_dialog()
                && !self.jobs_ui.visible
                && !self.subtasks_ui.visible
            {
                self.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            }
        }
    }

    pub(super) fn mcp_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let controller = self.controller.read(cx);
        let mcp = &controller.model().controls.mcp;
        if !mcp.open {
            self.mcp_ui.inputs.clear();
            self.mcp_ui.draft_key = None;
            return None;
        }
        let busy = controller.model().root.is_busy();
        let change = mcp.can_change(busy);
        let project = mcp.view.as_ref().and_then(|v| v.project.clone());
        let global = mcp.view.as_ref().and_then(|v| v.global_file.clone());
        let disabled = mcp.view.as_ref().is_some_and(|v| !v.enabled);
        let reopen = mcp.view.as_ref().is_some_and(|v| v.reopen_required);
        let loading = mcp.loading();
        let notice = mcp.notice.clone();
        let servers = mcp
            .view
            .as_ref()
            .map(|view| view.servers.clone())
            .unwrap_or_default();
        let detail = mcp.detail().cloned();
        let section = mcp.tab;
        let draft = mcp
            .draft
            .as_ref()
            .map(|draft| (draft.server.to_string(), draft.prompt.clone()));
        let p = palette(cx);
        let mut actions = div().flex().items_center().gap(px(5.));
        if detail.is_some() || draft.is_some() {
            actions = actions.child(
                Button::new("mcp-back")
                    .small()
                    .ghost()
                    .label("Back")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |controller, cx| {
                            if let Some(slot) = controller.active_mut() {
                                slot.model.controls.mcp.back();
                            }
                            controller.flush_mcp_commands(cx);
                        });
                    })),
            );
        }
        actions = actions
            .child(
                Button::new("mcp-reload")
                    .small()
                    .ghost()
                    .label("Reload")
                    .disabled(!change)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |controller, cx| {
                            if let Some(slot) = controller.active_mut() {
                                slot.model.controls.mcp.reload(slot.model.root.is_busy());
                            }
                            controller.flush_mcp_commands(cx);
                        });
                    })),
            )
            .child(
                Button::new("mcp-close")
                    .small()
                    .ghost()
                    .label("Close")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.controller.update(cx, |controller, cx| {
                            if let Some(slot) = controller.active_mut() {
                                slot.model.controls.mcp.close();
                            }
                            cx.notify();
                        });
                    })),
            );
        let title = detail.as_ref().map_or_else(
            || "MCP servers".into(),
            |detail| format!("MCP / {}", detail.summary.name),
        );
        let mut panel = div()
            .id("mcp-panel")
            .track_focus(&self.mcp_ui.focus)
            .tab_stop(true)
            .on_key_down(cx.listener(|this, key: &KeyDownEvent, _, cx| {
                if Shortcut::ESCAPE.is_pressed(&key.keystroke) {
                    this.controller.update(cx, |controller, cx| {
                        if let Some(slot) = controller.active_mut() {
                            slot.model.controls.mcp.back();
                        }
                        controller.flush_mcp_commands(cx);
                    });
                    cx.stop_propagation();
                }
            }))
            .w(px(self.plan_width))
            .flex_shrink_0()
            .border_l_1()
            .border_color(p.surfaces.border)
            .bg(p.surfaces.panel)
            .flex()
            .flex_col()
            .gap(px(style::SPACE_M))
            .text_color(p.text.primary)
            .child(
                div()
                    .px(px(style::SPACE_L))
                    .py(px(style::SPACE_M))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(title)
                    .child(actions),
            );
        if let Some(notice) = notice {
            panel = panel.child(
                div()
                    .px(px(style::SPACE_L))
                    .text_color(p.feedback.warning)
                    .child(notice),
            );
        }
        if loading {
            panel = panel.child(
                div()
                    .px(px(style::SPACE_L))
                    .text_color(p.text.muted)
                    .child("Updating MCP servers…"),
            );
        }
        let mut body = div()
            .id("mcp-body")
            .track_scroll(&self.mcp_ui.scroll)
            .overflow_y_scroll()
            .min_h(px(0.))
            .flex_1()
            .px(px(style::SPACE_L))
            .pb(px(style::SPACE_XL))
            .flex()
            .flex_col()
            .gap(px(style::SPACE_M));
        if let Some((server, prompt)) = draft {
            const ARGUMENT_MAX_LINES: usize = 3;
            let key = (server.clone(), prompt.name.clone());
            if self.mcp_ui.draft_key.as_ref() != Some(&key) {
                self.mcp_ui.draft_key = Some(key);
                self.mcp_ui.inputs = prompt
                    .arguments
                    .iter()
                    .map(|arg| {
                        let label = arg.description.clone().unwrap_or_else(|| arg.name.clone());
                        (
                            arg.name.clone(),
                            cx.new(|cx| {
                                TextareaState::new(window, cx)
                                    .auto_grow(1, ARGUMENT_MAX_LINES)
                                    .placeholder(label)
                            }),
                        )
                    })
                    .collect();
                if let Some((_, input)) = self.mcp_ui.inputs.first() {
                    input.update(cx, |input, cx| input.focus(window, cx));
                }
            }
            body = body.child(div().child(format!("Run {server}:{}", prompt.name)));
            if let Some(description) = prompt.description {
                body = body.child(div().text_color(p.text.muted).child(description));
            }
            for (arg, (_, field)) in prompt.arguments.iter().zip(&self.mcp_ui.inputs) {
                let label = if arg.required {
                    format!("{} (required)", arg.name)
                } else {
                    arg.name.clone()
                };
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(style::SPACE_XS))
                        .child(label.clone())
                        .child(Textarea::new(field).small().aria_label(label).w_full()),
                );
            }
            let mode = self.controller.read(cx).model().root.next_mode();
            body = body.child(
                ActionButton::new("mcp-run-prompt", ButtonRole::Mode(mode))
                    .size(ButtonSize::Action)
                    .label("Run prompt")
                    .disabled(
                        busy || self
                            .controller
                            .read(cx)
                            .active()
                            .is_some_and(|slot| slot.edit.is_active()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let args = this
                            .mcp_ui
                            .inputs
                            .iter()
                            .filter_map(|(key, field)| {
                                let value = field.read(cx).value().to_string();
                                (!value.is_empty()).then(|| (key.clone(), value))
                            })
                            .collect();
                        this.controller
                            .update(cx, |controller, cx| controller.run_mcp_prompt(args, cx));
                    })),
            );
        } else {
            self.mcp_ui.inputs.clear();
            self.mcp_ui.draft_key = None;
            if disabled {
                body = body.child("MCP is disabled in config.toml.");
            }
            if reopen {
                body = body.child(mcp::REOPEN);
            }
            if let Some(detail) = detail {
                body = body
                    .child(div().child(status_label(&detail.summary.status)))
                    .child(mcp::source_label(&detail.summary))
                    .child(mcp::policy_label(&detail.summary))
                    .child(
                        div()
                            .text_color(p.text.muted)
                            .child(transport_label(&detail.summary.transport)),
                    );
                if let Some(info) = detail.server_info {
                    body = body.child(div().text_color(p.text.muted).child(info));
                }
                if let McpServerStatus::Failed { error, stderr_tail } = detail.summary.status {
                    body = body.child(div().text_color(p.feedback.error).child(error));
                    if let Some(tail) = stderr_tail {
                        body = body.child(div().text_color(p.text.muted).child(tail));
                    }
                } else if !reopen && matches!(detail.summary.status, McpServerStatus::Pending) {
                    body = body.child(
                        div()
                            .text_color(p.text.muted)
                            .child("Connects on first prompt, or use Connect to start now."),
                    );
                }
                if let Some(instr) = detail.instructions {
                    const INSTRUCTION_PREVIEW_CHARS: usize = 420;
                    body = body.child(div().text_color(p.text.muted).child(format!(
                        "Instructions: {}",
                        instr.chars().take(INSTRUCTION_PREVIEW_CHARS).collect::<String>()
                    )));
                }
                let mut tabs = div()
                    .flex()
                    .items_center()
                    .gap(px(style::SPACE_XXS))
                    .p(px(style::SPACE_XXS))
                    .rounded(px(style::RADIUS_M))
                    .border_1()
                    .border_color(p.surfaces.border)
                    .bg(p.surfaces.panel);
                for (index, tab) in McpTab::ALL.into_iter().enumerate() {
                    let active = section == tab;
                    tabs = tabs.child(
                        Button::new(("mcp-tab", index))
                            .ghost()
                            .small()
                            .label(tab.title())
                            .when(active, |b| {
                                b.bg(tones(cx).list_selected)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text.primary)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.controller.update(cx, |controller, cx| {
                                    if let Some(slot) = controller.active_mut() {
                                        slot.model.controls.mcp.tab = tab;
                                    }
                                    cx.notify();
                                })
                            })),
                    );
                }
                body = body.child(tabs);
                match section {
                    McpTab::Tools => {
                        if detail.tools.is_empty() {
                            body = body.child("No tools from this server.");
                        }
                        for tool in detail.tools {
                            body = body.child(
                                div()
                                    .border_t_1()
                                    .border_color(p.surfaces.border)
                                    .pt(px(style::SPACE_S))
                                    .child(tool.name.clone())
                                    .child(div().text_color(p.text.muted).child(tool_policy(&tool)))
                                    .child(
                                        div()
                                            .text_color(p.text.muted)
                                            .child(tool.description.unwrap_or_default()),
                                    ),
                            );
                        }
                    }
                    McpTab::Resources => {
                        if detail.resources.is_empty() && detail.templates.is_empty() {
                            body = body.child("No resources or templates from this server.");
                        }
                        for resource in detail.resources {
                            body = body.child(
                                div()
                                    .child(resource.name)
                                    .child(div().text_color(p.text.muted).child(resource.uri)),
                            );
                        }
                        for template in detail.templates {
                            body = body.child(
                                div().child(format!("Template: {}", template.name)).child(
                                    div().text_color(p.text.muted).child(template.uri_template),
                                ),
                            );
                        }
                    }
                    McpTab::Prompts => {
                        if detail.prompts.is_empty() {
                            body = body.child("No prompts from this server.");
                        }
                        for (index, prompt) in detail.prompts.into_iter().enumerate() {
                            body = body.child(
                                Button::new(("mcp-select-prompt", index))
                                    .small()
                                    .ghost()
                                    .label(prompt.name)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.controller.update(cx, |controller, cx| {
                                            if let Some(slot) = controller.active_mut() {
                                                slot.model.controls.mcp.draft_prompt(index);
                                            }
                                            cx.notify();
                                        })
                                    })),
                            );
                        }
                    }
                }
            } else {
                if let Some(project) = project {
                    body = body.child(
                        div()
                            .text_color(p.text.muted)
                            .child(format!("Project: {}", project.file)),
                    );
                    if let Some(error) = project.error {
                        body = body.child(div().text_color(p.feedback.warning).child(error));
                    }
                } else if !loading && servers.is_empty() {
                    body = body.child("Add servers in mcp.toml or .zevria/mcp.toml, then start or reopen a session.");
                }
                if let Some(path) = global {
                    body = body.child(
                        div()
                            .text_color(p.text.muted)
                            .child(format!("Global: {path}")),
                    );
                }
                for (index, server) in servers.into_iter().enumerate() {
                    let origin = mcp::source_label(&server);
                    let policy = mcp::policy_label(&server);
                    let name = server.name;
                    let inspect = name.clone();
                    let toggle = name.clone();
                    let ink = match server.status {
                        McpServerStatus::Connected => p.feedback.success,
                        McpServerStatus::Failed { .. } => p.feedback.error,
                        _ => p.text.muted,
                    };
                    let is_pending = matches!(server.status, McpServerStatus::Pending);
                    let subtitle = match &server.status {
                        McpServerStatus::Pending if !reopen => "Connects on first prompt".into(),
                        McpServerStatus::Connecting => "Connecting…".into(),
                        _ => format!(
                            "{} tools / {} resources / {} prompts",
                            server.tool_count, server.resource_count, server.prompt_count
                        ),
                    };
                    let row = div()
                        .border_b_1()
                        .border_color(p.surfaces.border)
                        .pb(px(style::SPACE_M))
                        .flex()
                        .flex_col()
                        .gap(px(style::SPACE_XS))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    Button::new(("mcp-inspect-server", index))
                                        .small()
                                        .ghost()
                                        .label(name.to_string())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.controller.update(cx, |controller, cx| {
                                                controller
                                                    .active_mut()
                                                    .expect("live MCP panel")
                                                    .model
                                                    .controls
                                                    .mcp
                                                    .inspect(inspect.clone());
                                                controller.flush_mcp_commands(cx);
                                            });
                                        })),
                                )
                                .child(div().text_color(ink).child(status_label(&server.status))),
                        )
                        .child(
                            div()
                                .text_color(p.text.muted)
                                .child(transport_label(&server.transport)),
                        )
                        .child(format!("{origin}: {policy}"))
                        .child(div().text_color(p.text.muted).child(subtitle))
                        .child(
                            div()
                                .flex()
                                .gap(px(style::SPACE_S))
                                .child(
                                    Button::new(("mcp-toggle-server", index))
                                        .small()
                                        .ghost()
                                        .label(if server.enabled { "Disable" } else { "Enable" })
                                        .disabled(!change || server.origin == McpServerOrigin::Acp)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.controller.update(cx, |controller, cx| {
                                                if let Some(slot) = controller.active_mut() {
                                                    slot.model.controls.mcp.toggle(
                                                        slot.model.root.is_busy(),
                                                        toggle.clone(),
                                                    );
                                                }
                                                controller.flush_mcp_commands(cx);
                                            })
                                        })),
                                )
                                .child(
                                    Button::new(("mcp-reconnect-server", index))
                                        .small()
                                        .ghost()
                                        .label(if is_pending { "Connect" } else { "Reconnect" })
                                        .disabled(!change || !server.enabled || reopen || disabled)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.controller.update(cx, |controller, cx| {
                                                if let Some(slot) = controller.active_mut() {
                                                    slot.model.controls.mcp.reconnect(
                                                        slot.model.root.is_busy(),
                                                        name.clone(),
                                                    );
                                                }
                                                controller.flush_mcp_commands(cx);
                                            })
                                        })),
                                ),
                        );
                    body = body.child(row);
                }
            }
        }
        Some(panel.child(body).into_any_element())
    }
}
