use super::{DesktopWindow, FileViewMode, Loaded, MIN_SPLIT_WIDTH, Viewer};
use crate::{
    actions::{self, Shortcut},
    ui::{
        button::{ActionButton, ButtonRole, ButtonSize},
        selection::SelectionPane,
        style,
        svg_preview::{format_byte_size, format_svg_dimensions, render_svg_stage},
        theme::{palette, tones},
    },
};
use gpui_kit::{
    assets::IconName as Lucide,
    base::{ElementExt, GlobalState, InteractiveElementExt, Selectable},
    component::{
        Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        input::{self, Editor, Textarea},
        menu::{ContextMenuExt, PopupMenuItem},
        resizable::{HandleEdge, resize_handle},
    },
    prelude::*,
    *,
};

fn icon_button(id: &'static str, icon: Lucide, name: impl Into<SharedString>) -> Button {
    let name = name.into();
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(Icon::new(icon))
        .tooltip(name.clone())
        .accessibility_label(name)
}

impl DesktopWindow {
    pub(in crate::ui) fn file_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let v = self.files.viewer.as_ref()?;
        let layout = self.geometry(window, cx);
        let compact = layout.file < 480.;
        let left = v.owner.side.is_some();
        let t = palette(cx);
        let is_markdown = v.loaded.as_ref().is_some_and(Loaded::is_markdown);
        let is_svg = v.loaded.as_ref().is_some_and(Loaded::is_svg);
        let svg_preview_active = is_svg && v.options.mode == FileViewMode::Preview;
        let svg_failed = v.loaded.as_ref().is_some_and(Loaded::svg_preview_failed);
        let can_split = layout.file_content() >= MIN_SPLIT_WIDTH;
        let modes = [
            (
                FileViewMode::Source,
                "file-source",
                "Source",
                "Show Markdown source".to_owned(),
            ),
            (
                FileViewMode::Preview,
                "file-preview",
                "Preview",
                format!(
                    "Toggle Markdown preview ({})",
                    Shortcut::MARKDOWN_PREVIEW.label()
                ),
            ),
            (
                FileViewMode::Split,
                "file-split",
                "Split",
                if can_split {
                    format!(
                        "Toggle Markdown split ({})",
                        Shortcut::MARKDOWN_SPLIT.label()
                    )
                } else {
                    "Widen the window to show source and preview side by side".to_owned()
                },
            ),
        ];
        let svg_modes = [
            (
                FileViewMode::Preview,
                "file-preview",
                "Preview",
                if svg_failed {
                    "SVG preview unavailable".to_owned()
                } else {
                    format!(
                        "Toggle SVG preview ({})",
                        Shortcut::MARKDOWN_PREVIEW.label()
                    )
                },
            ),
            (
                FileViewMode::Source,
                "file-source",
                "Source",
                "Show SVG source".to_owned(),
            ),
        ];
        let title = div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(8.))
            .px(px(10.))
            .pt(px(8.))
            .when(!v.history.is_empty(), |d| {
                d.child(
                    icon_button("file-back", Lucide::ArrowLeft, "Back to previous file")
                        .on_click(cx.listener(|this, _, window, cx| this.back_file(window, cx))),
                )
            })
            .child(
                style::mono()
                    .id("file-path")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text.primary)
                    .child(v.location.path().to_owned())
                    .tooltip({
                        let path = v.location.path().to_owned();
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(path.clone())
                                .build(window, cx)
                        }
                    }),
            )
            .when_some(v.location.lines(), |d, lines| {
                d.child(
                    style::mono()
                        .flex_shrink_0()
                        .text_color(t.feedback.info)
                        .child(lines.to_string()),
                )
            })
            .when(compact && (is_markdown || is_svg), |d| d.flex_wrap())
            .when(is_markdown, |d| {
                d.child(
                    div()
                        .flex()
                        .p(px(2.))
                        .gap(px(2.))
                        .flex_shrink_0()
                        .rounded(px(style::RADIUS_M))
                        .bg(t.surfaces.canvas)
                        .border_1()
                        .border_color(tones(cx).hairline)
                        .children(modes.into_iter().map(|(mode, id, name, hint)| {
                            Button::new(id)
                                .ghost()
                                .xsmall()
                                .label(name)
                                .tooltip(hint)
                                .selected(v.options.mode == mode)
                                .disabled(mode == FileViewMode::Split && !can_split)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_file_view_mode(mode, window, cx)
                                }))
                        })),
                )
            })
            .when(is_svg, |d| {
                d.child(
                    div()
                        .flex()
                        .p(px(2.))
                        .gap(px(2.))
                        .flex_shrink_0()
                        .rounded(px(style::RADIUS_M))
                        .bg(t.surfaces.canvas)
                        .border_1()
                        .border_color(tones(cx).hairline)
                        .children(svg_modes.into_iter().map(|(mode, id, name, hint)| {
                            Button::new(id)
                                .ghost()
                                .xsmall()
                                .label(name)
                                .tooltip(hint)
                                .selected(v.options.mode == mode)
                                .disabled(mode == FileViewMode::Preview && svg_failed)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_file_view_mode(mode, window, cx)
                                }))
                        })),
                )
            });
        let selected = v.selection(window, cx);
        let enabled = selected.is_some() && self.file_owner(v.owner.side, cx).is_some();
        let copy_svg_source = svg_preview_active
            .then(|| v.loaded.as_ref().map(|l| l.file.text().to_owned()))
            .flatten();
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(5.))
            .when_else(
                svg_preview_active,
                |d| {
                    d.children(copy_svg_source.map(|source| {
                        style::KeyedCopyButton::new(
                            "file-copy-svg",
                            source,
                            "Copy SVG source",
                            "Copied SVG source",
                        )
                    }))
                },
                |d| {
                    d.child(
                        ActionButton::new("quote-file", ButtonRole::Secondary)
                            .size(ButtonSize::Compact)
                            .disabled(!enabled)
                            .label(if compact { "Quote" } else { "Quote selection" })
                            .tooltip("Quote selection")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.quote_file_selection(window, cx)
                            })),
                    )
                },
            )
            .child(div().flex_1())
            .when(is_markdown, |d| {
                d.child(
                    icon_button(
                        "file-outline",
                        Lucide::ListTree,
                        format!("Outline ({})", Shortcut::FILE_OUTLINE.label()),
                    )
                    .selected(v.options.outline_open)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_file_outline(cx))),
                )
            })
            .when(v.loaded.is_some() && !svg_preview_active, |d| {
                d.child(
                    icon_button(
                        "file-find",
                        Lucide::Search,
                        format!("Find in file ({})", Shortcut::FIND_IN_FILE.label()),
                    )
                    .selected(v.find.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.find_in_file(window, cx))),
                )
            })
            .when(v.split(), |d| {
                d.child(
                    icon_button(
                        "file-sync",
                        if v.options.sync_scroll {
                            Lucide::Link2
                        } else {
                            Lucide::Unlink2
                        },
                        if v.options.sync_scroll {
                            "Sync scroll is on. Unlock scrolling"
                        } else {
                            "Sync scroll is off. Lock scrolling"
                        },
                    )
                    .selected(v.options.sync_scroll)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_split_sync(cx))),
                )
            })
            .child(
                icon_button(
                    "file-reload",
                    Lucide::RotateCw,
                    if v.loaded.is_some() {
                        "Reload"
                    } else {
                        "Retry"
                    },
                )
                .on_click(cx.listener(|this, _, window, cx| this.reload_file(window, cx))),
            )
            .child(
                icon_button(
                    "expand-file",
                    if self.files.expanded {
                        Lucide::Minimize2
                    } else {
                        Lucide::Maximize2
                    },
                    if self.files.expanded {
                        "Restore"
                    } else {
                        "Expand"
                    },
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.files.expanded = !this.files.expanded;
                    if this.files.expanded {
                        this.focus_file_content(window, cx);
                    }
                    this.sync_pane_selection(window, cx);
                    cx.notify();
                })),
            )
            .child(
                icon_button("close-file", Lucide::X, "Close file viewer")
                    .on_click(cx.listener(|this, _, window, cx| this.close_file(window, cx))),
            );

        let mut pane = div()
            .id("file-viewer")
            .test_support()
            .track_focus(&v.focus)
            .key_context("ZevriaFileViewer")
            .relative()
            .w(px(layout.file))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(t.surfaces.panel)
            .when_else(left, |d| d.border_r_1(), |d| d.border_l_1())
            .border_color(t.surfaces.border)
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<FileResize>, window, cx| {
                    this.resize_file(left, event.event.position.x, window, cx);
                },
            ))
            .on_action(
                cx.listener(|this, _: &actions::QuoteFileSelection, window, cx| {
                    this.quote_file_selection(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::FileCancel, window, cx| {
                this.cancel(window, cx);
            }))
            .child(title)
            .child(toolbar);
        if let Some(l) = &v.loaded {
            if v.options.outline_open && l.is_markdown() {
                pane = pane.child(file_outline(v, l, cx));
            }
            if let Some(find) = &v.find {
                let count = find.matches.len();
                let count_label = if count == 0 {
                    "0 / 0".into()
                } else if count == 4096 {
                    format!("{} / {count}+", find.active + 1)
                } else {
                    format!("{} / {count}", find.active + 1)
                };
                pane = pane.child(
                    div()
                        .id("file-find-bar")
                        .key_context("ZevriaFindInFile")
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(8.))
                        .py(px(4.))
                        .border_t_1()
                        .border_color(tones(cx).hairline)
                        .bg(t.surfaces.overlay)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Textarea::new(&find.input).aria_label("Find in file")),
                        )
                        .child(
                            style::meta()
                                .text_color(t.text.secondary)
                                .child(count_label),
                        )
                        .child(
                            icon_button(
                                "file-find-prev",
                                Lucide::ChevronUp,
                                "Previous match (Shift+Enter)",
                            )
                            .disabled(count == 0)
                            .on_click(cx.listener(|this, _, _, cx| this.step_file_find(-1, cx))),
                        )
                        .child(
                            icon_button(
                                "file-find-next",
                                Lucide::ChevronDown,
                                "Next match (Enter)",
                            )
                            .disabled(count == 0)
                            .on_click(cx.listener(|this, _, _, cx| this.step_file_find(1, cx))),
                        )
                        .child(
                            Button::new("file-find-case")
                                .xsmall()
                                .ghost()
                                .label("Aa")
                                .tooltip("Match case")
                                .selected(find.case_sensitive)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.toggle_case_in_file(cx)),
                                ),
                        )
                        .child(
                            icon_button("file-find-close", Lucide::X, "Close find (Esc)").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.close_file_find(window, cx);
                                }),
                            ),
                        ),
                );
            }
            let mut columns = div()
                .flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .border_t_1()
                .border_color(tones(cx).hairline);
            if v.options.mode.shows_source() {
                columns = columns.child(source_column(l, v.split(), cx));
                if l.scroll_line.is_some() {
                    let focus = v.focus.clone();
                    let viewer = cx.weak_entity();
                    columns = columns.child(
                        canvas(
                            |_, _, _| (),
                            move |_, (), window, cx| {
                                window.defer(cx, move |_, cx| {
                                    let _ = viewer
                                        .update(cx, |this, cx| this.reveal_source(&focus, cx));
                                });
                            },
                        )
                        .absolute()
                        .size_0(),
                    );
                }
            }
            if svg_preview_active {
                let source_copy = l.file.text().to_owned();
                let view = cx.weak_entity();
                let focus = v.focus.clone();
                let body: AnyElement = if let Some(raster) = l
                    .svg_preview
                    .as_ref()
                    .and_then(|svg| svg.displayed_raster())
                {
                    render_svg_stage("svg-file-preview", raster.read(cx), &l.file.path, cx)
                        .into_any_element()
                } else {
                    div()
                        .id("svg-file-rendering")
                        .test_support()
                        .flex_1()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            style::meta()
                                .text_color(t.text.secondary)
                                .child("Rendering SVG…"),
                        )
                        .into_any_element()
                };
                columns = columns.child(
                    div()
                        .id("workspace-svg-preview")
                        .test_support()
                        .h_full()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .bg(t.surfaces.canvas)
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            window.focus(&focus, cx);
                        })
                        .child(body)
                        .context_menu(move |menu, _, _| {
                            let source = source_copy.clone();
                            let owner = view.clone();
                            menu.item(PopupMenuItem::new("Copy SVG source").on_click(
                                move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(source.clone()))
                                },
                            ))
                            .item(
                                PopupMenuItem::new("View Source").on_click(move |_, window, cx| {
                                    let _ = owner.update(cx, |this, cx| {
                                        this.set_file_view_mode(FileViewMode::Source, window, cx)
                                    });
                                }),
                            )
                        }),
                );
            }
            if v.options.mode.shows_preview()
                && let Some(p) = &l.preview
            {
                let view = cx.weak_entity();
                let text = p.text_view.downgrade();
                let file = l.file.clone();
                let id = p.text_view.entity_id();
                let scope = self.selection.scope_for(SelectionPane::FilePreview);
                columns = columns.child(
                    div()
                        .id("workspace-file-preview")
                        .test_support()
                        .h_full()
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .bg(t.surfaces.canvas)
                        .when(v.split(), |d| {
                            d.border_l_1().border_color(t.surfaces.border)
                        })
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                            this.selection.on_pane_mouse_move(
                                SelectionPane::FilePreview,
                                event,
                                window,
                                cx,
                            );
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                if let Some(v) = this.files.viewer.as_mut() {
                                    v.prefer_preview = true;
                                }
                                this.selection.on_pane_mouse_down(
                                    SelectionPane::FilePreview,
                                    event,
                                    cx,
                                );
                                // Links and document controls handle their own focus first.
                                if !window.default_prevented() {
                                    this.focus_file_content(window, cx);
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .size_full()
                                .px(px(if v.split() { 14. } else { 18. }))
                                .py(px(12.))
                                .child(p.document(&l.file.path, cx))
                                .text_selection_scope(scope),
                        )
                        .context_menu(move |menu, _, cx| {
                            let Some(content) = text.upgrade() else {
                                return menu;
                            };
                            let state = content.read(cx);
                            let selection = state.selected_source_range().filter(|r| !r.is_empty());
                            let plain = state.selected_text();
                            let markdown = selection
                                .as_ref()
                                .and_then(|r| file.text().get(r.clone()))
                                .unwrap_or(file.text())
                                .to_owned();
                            let owner = view.clone();
                            let select_all = text.clone();
                            let enabled = selection.is_some();
                            menu.item(
                                PopupMenuItem::new("Quote selection")
                                    .disabled(!enabled)
                                    .on_click(move |_, _, cx| {
                                        if let Some(range) = selection.clone() {
                                            let _ = owner.update(cx, |this, cx| {
                                                this.quote_preview_range(id, range, cx)
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("Copy")
                                    .disabled(plain.is_empty())
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            plain.clone(),
                                        ))
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("Copy Markdown").on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        markdown.clone(),
                                    ))
                                }),
                            )
                            .item(
                                PopupMenuItem::new("Select All").on_click(move |_, window, cx| {
                                    let _ = select_all.update(cx, |view, cx| {
                                        window.focus(view.focus_handle(), cx);
                                        view.select_all(cx);
                                    });
                                }),
                            )
                        }),
                );
                if v.split() && p.sync.enabled {
                    let focus = v.focus.clone();
                    let viewer = cx.weak_entity();
                    columns = columns.child(
                        canvas(
                            |_, _, _| (),
                            move |_, (), window, cx| {
                                // Read both scroll positions after their layout has
                                // settled, including frames painted by a scrollbar.
                                let (focus, viewer) = (focus.clone(), viewer.clone());
                                window.defer(cx, move |_, cx| {
                                    let _ = viewer
                                        .update(cx, |this, cx| this.sample_file_split(&focus, cx));
                                });
                            },
                        )
                        .absolute()
                        .size_0(),
                    );
                }
            }
            let (footer_left, footer_right) = if svg_preview_active {
                let mut parts = Vec::new();
                if let Some(raster) = l
                    .svg_preview
                    .as_ref()
                    .and_then(|svg| svg.displayed_raster())
                {
                    let raster = raster.read(cx);
                    parts.push(format_svg_dimensions(raster.intrinsic_size));
                    if let Some(title) = &raster.title {
                        parts.push(title.to_string());
                    }
                }
                parts.push(format_byte_size(l.file.text().len()));
                (parts.join(" · "), Shortcut::MARKDOWN_PREVIEW.label())
            } else {
                let label = selected.map_or_else(
                    || "Select text to quote".into(),
                    |(range, _)| {
                        l.file
                            .selection_label(range)
                            .unwrap_or_else(|e| e.to_string())
                    },
                );
                (label, Shortcut::QUOTE_FILE.label())
            };
            pane = pane.child(columns).child(
                div()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(tones(cx).hairline)
                    .px(px(10.))
                    .py(px(5.))
                    .gap(px(8.))
                    .child(
                        style::mono()
                            .id("file-footer-meta")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text.secondary)
                            .child(style::observed_text(footer_left)),
                    )
                    .child(style::meta().text_color(t.text.muted).child(footer_right)),
            );
        }
        if !v.note.is_empty() {
            pane = pane.child(
                style::label()
                    .px(px(10.))
                    .py(px(5.))
                    .text_color(t.text.secondary)
                    .child(v.note.clone()),
            );
        }
        if !self.files.expanded {
            let view = cx.weak_entity();
            let edge = if left {
                HandleEdge::Trailing
            } else {
                HandleEdge::Leading
            };
            pane = pane.child(
                resize_handle("file-resize", Axis::Horizontal)
                    .inside(edge)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            GlobalState::suppress_text_selection(cx);
                            let sidebar_w = if layout.sidebar {
                                layout.sidebar_width
                            } else {
                                0.
                            };
                            let distance = file_distance(left, sidebar_w, event.position.x, window);
                            this.files.drag_offset = px(layout.file) - distance;
                        }),
                    )
                    .on_drag(FileResize, move |_, _, window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.resize_file(left, window.mouse_position().x, window, cx)
                        });
                        cx.new(|_| FileResize)
                    })
                    .on_double_click(cx.listener(|this, _, _, cx| {
                        this.files.custom_width = None;
                        cx.notify();
                    })),
            );
        }
        Some(pane.into_any_element())
    }

    fn resize_file(&mut self, left: bool, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let layout = self.geometry(window, cx);
        let sidebar_w = if layout.sidebar {
            layout.sidebar_width
        } else {
            0.
        };
        let width = file_distance(left, sidebar_w, x, window) + self.files.drag_offset;
        self.files.custom_width = Some(
            f32::from(width)
                .max(crate::ui::layout::MIN_PANE)
                .min(layout.file_max),
        );
        cx.notify();
    }
}

fn file_distance(left: bool, sidebar_width: f32, x: Pixels, window: &Window) -> Pixels {
    if left {
        x - px(sidebar_width)
    } else {
        window.viewport_size().width - x
    }
}

struct FileResize;
impl Render for FileResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

fn source_column(
    l: &Loaded,
    split: bool,
    cx: &mut Context<DesktopWindow>,
) -> impl IntoElement + use<> {
    let editor = l.editor.downgrade();
    let input = Editor::new(&l.editor)
        .readonly(true)
        .appearance(false)
        .h(relative(1.))
        .aria_label("Workspace file")
        .context_menu(move |menu, _, cx| {
            let empty = editor
                .upgrade()
                .is_none_or(|e| e.read(cx).selected_range().is_empty());
            menu.menu_with_disabled(
                "Quote selection",
                empty,
                Box::new(actions::QuoteFileSelection),
            )
            .menu_with_disabled("Copy", empty, Box::new(input::Copy))
            .menu("Select All", Box::new(input::SelectAll))
        });
    style::mono()
        .id("workspace-file-editor")
        .test_support()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .when(split || l.mark.is_some(), |d| {
            d.on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(v) = this.files.viewer.as_mut() {
                        v.prefer_preview = false;
                        // The editor has already placed the caret or selected a word.
                        if let Some(l) = &mut v.loaded
                            && let Some(mark) = &mut l.mark
                        {
                            mark.selection_on_press = Some(l.editor.read(cx).selected_range());
                        }
                    }
                    cx.notify();
                }),
            )
        })
        .when(l.mark.is_some(), |d| {
            d.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.track_source_drag(false, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.track_source_drag(true, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.track_source_drag(true, cx)),
            )
        })
        .child(input)
}

fn file_outline(
    v: &Viewer,
    l: &Loaded,
    cx: &mut Context<DesktopWindow>,
) -> impl IntoElement + use<> {
    let t = palette(cx);
    let headings = l.headings.as_deref().unwrap_or_default();
    let active = v
        .preview()
        .and_then(|p| p.active_heading_slug.as_deref())
        .or(v.options.anchor.as_deref());
    div()
        .id("file-outline-list")
        .test_support()
        .flex()
        .flex_col()
        .max_h(px(168.))
        .overflow_y_scroll()
        .px(px(8.))
        .py(px(4.))
        .bg(t.surfaces.overlay)
        .border_t_1()
        .border_color(tones(cx).hairline)
        .when(headings.is_empty(), |d| {
            d.child(
                style::meta()
                    .p(px(6.))
                    .text_color(t.text.secondary)
                    .child("No headings in this file"),
            )
        })
        .children(headings.iter().enumerate().map(|(ix, heading)| {
            let chosen = active == Some(&heading.slug);
            let jump = heading.clone();
            Button::new(("file-heading", ix))
                .ghost()
                .xsmall()
                .w_full()
                .flex_shrink_0()
                .justify_start()
                .selected(chosen)
                .tooltip(heading.text.clone())
                .child(
                    style::label()
                        .min_w_0()
                        .truncate()
                        .pl(px(9. * (heading.level - 1) as f32))
                        .child(heading.text.clone()),
                )
                .child(div().flex_1())
                .child(
                    style::meta()
                        .text_color(t.text.muted)
                        .child(format!("{}", heading.line)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.jump_file_line(jump.line, Some(jump.clone()), window, cx)
                }))
        }))
}
