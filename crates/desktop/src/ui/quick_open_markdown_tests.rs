use super::*;
use crate::ui::{quick_open::FileViewMode, selection::SelectionPane};
use gpui_kit::{ScrollDelta, point};

#[gpui_kit::test]
fn markdown_source_is_lazy_and_preview_quotes_original_utf8(cx: &mut TestAppContext) {
    for side in [None, Some(zevria_foundation::SideChatId::random())] {
        let (window, view, controller, _) = setup(cx);
        let dir = workspace(&controller, cx);
        let source = "First **bold 中** and `code`.\n\n# Next\n";
        std::fs::write(dir.path().join("readme.MD"), source).unwrap();
        if let Some(id) = side {
            event(&controller, side_chats::created(id, id.short(), false), cx);
            interact(window, cx, |w, cx| {
                w.input("Follow up", cx);
                view.update(cx, |v, cx| {
                    assert!(v.open_workspace_file(side, Some("readme.MD".into()), w, cx))
                });
            });
        } else {
            open(window, &view, "readme.MD", cx);
        }
        view.read_with(cx, |view, _| {
            let viewer = view.files.viewer.as_ref().unwrap();
            assert_eq!(viewer.view_mode(), FileViewMode::Source);
            assert!(viewer.preview_state().is_none());
        });
        interact(window, cx, |w, cx| {
            w.press(Shortcut::MARKDOWN_PREVIEW.key(), cx)
        });
        let preview = view.read_with(cx, |view, _| {
            let viewer = view.files.viewer.as_ref().unwrap();
            assert_eq!(viewer.view_mode(), FileViewMode::Preview);
            viewer.preview_state().unwrap().text_view.clone()
        });
        interact(window, cx, |w, cx| {
            assert!(w.try_find("workspace-file-editor").is_none());
            let bounds = preview.read(cx).bounds();
            assert!(
                preview
                    .read(cx)
                    .rendered_text()
                    .as_str()
                    .contains("First bold 中 and code.")
            );
            w.drag(
                point(bounds.left() + px(0.5), bounds.top() + px(8.)),
                point(bounds.right() - px(24.), bounds.top() + px(8.)),
                cx,
            );
        });
        interact(window, cx, |w, cx| {
            assert_eq!(view.read(cx).selection.active(), SelectionPane::FilePreview);
            let range = preview
                .read(cx)
                .selected_source_range()
                .expect("mapped preview drag");
            assert_eq!(&source[range], "First **bold 中** and `code`.");
            w.press(Shortcut::QUOTE_FILE.key(), cx);
        });
        controller.read_with(cx, |c, _| {
            let main = &c.active().unwrap().selections;
            let selections = if side.is_some() {
                assert!(main.is_empty());
                assert_eq!(c.model().side_chats[0].draft, "Follow up");
                &c.model().side_chats[0].selections
            } else {
                main
            };
            let quoted = selections.files().first().unwrap();
            assert_eq!(
                (quoted.path.as_str(), quoted.start_line, quoted.end_line),
                ("readme.MD", 1, 1)
            );
            assert_eq!(quoted.excerpt, "First **bold 中** and `code`.");
        });
        let weak = preview.downgrade();
        drop(preview);
        interact(window, cx, |w, cx| w.click("close-file", cx));
        interact(window, cx, |w, cx| {
            assert_eq!(view.read(cx).selection.active(), SelectionPane::Main);
            assert!(!gpui_kit::base::TextSelection::has_selection(w, cx));
        });
        assert!(
            weak.upgrade().is_none(),
            "closed preview still owns its text state"
        );
    }
}

#[gpui_kit::test]
fn markdown_extensions_outline_find_and_link_history(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let dir = workspace(&controller, cx);
    let source = "[Jump](#%E4%B8%AD%E6%96%87)\n\n[Open next](next.md#target)\n\n# 中文\n\nNeedle needle. $x^2$\n\n> [!TIP]\n> Useful tip\n\n```math\nx^2 + y^2\n```\n\n$$\nf(x) = x\n$$\n";
    let next = "---\ntitle: Metadata on a different page\n---\n\n# Target\n\nNext file\n";
    std::fs::write(dir.path().join("first.md"), source).unwrap();
    std::fs::write(dir.path().join("next.md"), next).unwrap();
    open(window, &view, "first.md", cx);
    interact(window, cx, |w, cx| w.click("file-preview", cx));
    interact(window, cx, |w, cx| {
        let viewer = view.read(cx).files.viewer.as_ref().unwrap();
        let text = viewer.preview_state().unwrap().text_view.read(cx);
        assert!(text.rendered_text().as_str().contains("Useful tip"));
        assert!(!text.rendered_text().as_str().contains("[!TIP]"));
        assert!(
            w.try_find("code-block-lang").is_none(),
            "fenced math must not render a code header"
        );
        let position = text.bounds().origin - w.find("workspace-file-preview").bounds().origin;
        w.click_at(
            "workspace-file-preview",
            position + point(px(8.), px(8.)),
            cx,
        );
    });
    interact(window, cx, |w, cx| {
        let viewer = view.read(cx).files.viewer.as_ref().unwrap();
        assert_eq!(
            viewer
                .preview_state()
                .unwrap()
                .active_heading_slug
                .as_deref(),
            Some("中文")
        );
        w.press(Shortcut::FILE_OUTLINE.key(), cx);
    });
    interact(window, cx, |w, cx| {
        assert!(w.try_find("file-outline-list").is_some());
        w.click(("file-heading", 0usize), cx);
    });
    interact(window, cx, |w, cx| {
        w.press(Shortcut::FIND_IN_FILE.key(), cx)
    });
    interact(window, cx, |w, cx| w.input("needle", cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.files.viewer.as_ref().unwrap().find_status(), Some((0, 2)))
    });
    interact(window, cx, |w, cx| w.press("enter", cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.files.viewer.as_ref().unwrap().find_status(), Some((1, 2)))
    });
    interact(window, cx, |w, cx| w.press("shift-enter", cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.files.viewer.as_ref().unwrap().find_status(), Some((0, 2)))
    });
    interact(window, cx, |w, cx| w.click("file-find-case", cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.files.viewer.as_ref().unwrap().find_status(), Some((0, 1)))
    });
    interact(window, cx, |w, cx| w.press("escape", cx));
    let previous = view.read_with(cx, |v, _| {
        let viewer = v.files.viewer.as_ref().unwrap();
        assert!(viewer.find_status().is_none());
        viewer.preview_state().unwrap().text_view.downgrade()
    });
    interact(window, cx, |w, cx| {
        let id = previous.upgrade().unwrap().entity_id();
        view.update(cx, |v, cx| {
            v.follow_file_preview_link(id, "next.md#target", w, cx)
        });
    });
    interact(window, cx, |w, cx| {
        let viewer = view.read(cx).files.viewer.as_ref().unwrap();
        assert_eq!(viewer.view_mode(), FileViewMode::Preview);
        assert_eq!(viewer.path(), "next.md");
        let preview = viewer.preview_state().unwrap();
        assert_eq!(preview.active_heading_slug.as_deref(), Some("target"));
        assert!(
            preview
                .text_view
                .read(cx)
                .rendered_text()
                .as_str()
                .contains("Metadata on a different page")
        );
        assert!(w.try_find("copy-frontmatter").is_some());
        w.click("file-back", cx);
    });
    interact(window, cx, |_, cx| {
        let viewer = view.read(cx).files.viewer.as_ref().unwrap();
        assert_eq!(
            (viewer.path(), viewer.view_mode()),
            ("first.md", FileViewMode::Preview)
        );
        assert!(
            previous.upgrade().is_none(),
            "history must not keep old preview entities"
        );
    });
}

#[gpui_kit::test]
fn split_uses_content_width_on_toggle_and_resize(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup_at_size(cx, 1500., 800.);
    let dir = workspace(&controller, cx);
    std::fs::write(dir.path().join("guide.md"), "# Guide").unwrap();
    open(window, &view, "guide.md", cx);
    for (width, toggle, expected) in [
        (640., true, FileViewMode::Source),
        (641., true, FileViewMode::Split),
        (640., false, FileViewMode::Preview),
    ] {
        interact(window, cx, |_, cx| {
            view.update(cx, |v, cx| {
                v.files.custom_width = Some(width);
                cx.notify();
            });
        });
        interact(window, cx, |w, cx| {
            assert_eq!(view.read(cx).geometry(w, cx).file, width);
            if toggle {
                w.press(Shortcut::MARKDOWN_SPLIT.key(), cx);
            }
        });
        interact(window, cx, |_, cx| {
            assert_eq!(
                view.read(cx).files.viewer.as_ref().unwrap().view_mode(),
                expected
            );
        });
    }
}

#[gpui_kit::test]
fn split_scrolls_both_ways_and_can_be_unlocked(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup_at_size(cx, 1500., 800.);
    let dir = workspace(&controller, cx);
    let source: String = (0..180)
        .map(|i| format!("# Block {i}\n\nParagraph {i}\n\n"))
        .collect();
    std::fs::write(dir.path().join("guide.md"), source).unwrap();
    open(window, &view, "guide.md", cx);
    interact(window, cx, |w, cx| {
        w.press(Shortcut::MARKDOWN_SPLIT.key(), cx)
    });
    interact(window, cx, |w, cx| {
        assert!(w.try_find("workspace-file-preview").is_some());
        assert!(w.try_find("workspace-file-editor").is_some());
        let v = view.read(cx);
        assert_eq!(
            v.files.viewer.as_ref().unwrap().view_mode(),
            FileViewMode::Split
        );
        assert!(v.geometry(w, cx).file - 1. >= 640.);
    });
    let (editor, preview) = view.read_with(cx, |v, _| {
        (
            v.file_editor().unwrap(),
            v.files
                .viewer
                .as_ref()
                .unwrap()
                .preview_state()
                .unwrap()
                .text_view
                .clone(),
        )
    });
    interact(window, cx, |w, cx| {
        w.scroll(
            "workspace-file-editor",
            ScrollDelta::Pixels(point(px(0.), px(-1280.))),
            cx,
        );
    });
    for _ in 0..4 {
        interact(window, cx, |_, _| {});
    }
    let offsets = |cx: &App| {
        (
            editor.read(cx).scroll_y_f64(),
            preview.read(cx).list_state().logical_scroll_top().item_ix,
        )
    };
    let (mut source_y, mut preview_ix) = view.read_with(cx, |_, cx| offsets(cx));
    assert!(
        source_y < -100. && preview_ix > 5,
        "source={source_y}, preview item={preview_ix}"
    );
    interact(window, cx, |w, cx| {
        w.scroll(
            "workspace-file-preview",
            ScrollDelta::Pixels(point(px(0.), px(-1280.))),
            cx,
        )
    });
    for _ in 0..4 {
        interact(window, cx, |_, _| {});
    }
    interact(window, cx, |w, cx| {
        let (y, ix) = offsets(cx);
        assert!(
            y < source_y - 40. && ix > preview_ix,
            "source {source_y}->{y}, preview {preview_ix}->{ix}"
        );
        source_y = y;
        preview_ix = ix;
        w.click("file-sync", cx);
    });
    interact(window, cx, |w, cx| {
        w.scroll(
            "workspace-file-editor",
            ScrollDelta::Pixels(point(px(0.), px(-800.))),
            cx,
        )
    });
    for _ in 0..4 {
        interact(window, cx, |_, _| {});
    }
    interact(window, cx, |_, cx| {
        let (y, ix) = offsets(cx);
        assert!(y < source_y);
        assert_eq!(ix, preview_ix);
    });
}

#[gpui_kit::test]
fn split_does_not_activate_in_a_narrow_window(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup_at_size(cx, 580., 760.);
    let dir = workspace(&controller, cx);
    std::fs::write(dir.path().join("guide.md"), "# Guide\n").unwrap();
    open(window, &view, "guide.md", cx);
    interact(window, cx, |w, cx| {
        w.press(Shortcut::MARKDOWN_SPLIT.key(), cx)
    });
    view.read_with(cx, |v, _| {
        let viewer = v.files.viewer.as_ref().unwrap();
        assert_eq!(viewer.view_mode(), FileViewMode::Source);
        assert!(viewer.preview_state().is_none());
    });
}
