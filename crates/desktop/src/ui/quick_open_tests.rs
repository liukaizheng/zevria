//! Headless viewer regressions. Render the actual Editor so Kit installs its
//! menu handler, and advance the executor only after intentional focus changes.
use super::*;
use gpui_kit::Focusable as _;

#[path = "quick_open_markdown_tests.rs"]
mod markdown;
#[path = "quick_open_svg_tests.rs"]
mod svg;

fn workspace(controller: &Entity<SessionController>, cx: &mut TestAppContext) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("first.rs"), "one\ntwo\n").unwrap();
    std::fs::write(dir.path().join("second.rs"), "three\nfour\n").unwrap();
    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = dir.path().into();
        cx.notify();
    });
    dir
}

fn open(window: Window, view: &Entity<DesktopWindow>, path: &str, cx: &mut TestAppContext) {
    interact(window, cx, |window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.open_workspace_file(None, Some(path.into()), window, cx))
        });
    });
    interact(window, cx, |_, cx| {
        assert!(view.read(cx).file_editor().is_some())
    });
}

#[cfg(unix)]
#[gpui_kit::test]
fn reload_and_retry_never_reinterpret_a_missing_literal_filename(cx: &mut TestAppContext) {
    let (window, view, controller, _rx) = setup(cx);
    let dir = workspace(&controller, cx);
    let literal = dir.path().join("x:12");
    std::fs::write(dir.path().join("x"), "other file\n".repeat(12)).unwrap();
    std::fs::write(&literal, "original").unwrap();
    open(window, &view, "x:12", cx);
    std::fs::remove_file(&literal).unwrap();
    for _ in 0..2 {
        interact(window, cx, |w, cx| w.click("file-reload", cx));
        interact(window, cx, |_, cx| {
            assert!(
                view.read(cx).file_editor().is_none(),
                "must not open line 12 of x"
            );
        });
    }
    std::fs::write(literal, "restored").unwrap();
    interact(window, cx, |w, cx| w.click("file-reload", cx));
    view.read_with(cx, |v, cx| {
        assert_eq!(
            v.file_editor().unwrap().read(cx).value().as_ref(),
            "restored"
        );
    });
}

#[gpui_kit::test]
fn reload_preserves_the_requested_line_not_the_old_byte_offset(cx: &mut TestAppContext) {
    let (window, view, controller, _rx) = setup(cx);
    let dir = workspace(&controller, cx);
    open(window, &view, "first.rs:2", cx);
    let prefix = "longer first line\n";
    std::fs::write(dir.path().join("first.rs"), format!("{prefix}two\n")).unwrap();
    interact(window, cx, |w, cx| w.click("file-reload", cx));
    view.read_with(cx, |v, cx| {
        assert_eq!(
            v.file_editor().unwrap().read(cx).selected_range(),
            prefix.len()..prefix.len()
        );
    });
}

#[gpui_kit::test]
fn closed_and_replaced_viewers_release_editor(cx: &mut TestAppContext) {
    let (window, view, controller, _rx) = setup(cx);
    let _dir = workspace(&controller, cx);
    open(window, &view, "first.rs", cx);
    let first = view.read_with(cx, |v, _| v.file_editor().unwrap().downgrade());
    open(window, &view, "second.rs", cx);
    assert!(first.upgrade().is_none(), "replaced editor retained");
    let second = view.read_with(cx, |v, _| v.file_editor().unwrap().downgrade());
    interact(window, cx, |w, cx| w.click("close-file", cx));
    interact(window, cx, |_, cx| {
        assert!(view.read(cx).file_editor().is_none())
    });
    assert!(second.upgrade().is_none(), "closed editor retained");
}

fn select(
    window: Window,
    view: &Entity<DesktopWindow>,
    range: std::ops::Range<usize>,
    cx: &mut TestAppContext,
) {
    interact(window, cx, |_, cx| {
        let editor = view.read(cx).file_editor().unwrap();
        editor.update(cx, |e, cx| e.set_selected_range(range, cx));
    });
}

#[gpui_kit::test]
fn snapshot_reopens_in_its_own_draft_even_with_side_chat_visible(cx: &mut TestAppContext) {
    for in_side in [false, true] {
        let (window, view, controller, _rx) = setup_at_size(cx, 1480., 900.);
        let _dir = workspace(&controller, cx);
        let side = zevria_foundation::SideChatId::random();
        let create = || side_chats::created(side, "new side".into(), false);
        if in_side {
            event(&controller, create(), cx);
        }
        interact(window, cx, |w, cx| {
            view.update(cx, |v, cx| {
                assert!(v.open_workspace_file(
                    in_side.then_some(side),
                    Some("first.rs".into()),
                    w,
                    cx
                ))
            })
        });
        select(window, &view, 0..3, cx);
        interact(window, cx, |w, cx| w.click("quote-file", cx));
        interact(window, cx, |w, cx| w.click("close-file", cx));
        if !in_side {
            event(&controller, create(), cx);
        }
        interact(window, cx, |w, cx| {
            assert!(controller.read(cx).model().controls.side_chat_open);
            w.click(("draft-quote", 0usize), cx);
        });
        interact(window, cx, |w, cx| w.click(("file-current", 0usize), cx));
        select(window, &view, 4..7, cx);
        interact(window, cx, |w, cx| w.click("quote-file", cx));
        controller.read_with(cx, |c, _| {
            let slot = c.active().unwrap();
            let main = &slot.file_selections;
            let branch = &slot.model.side_chats[0].file_selections;
            let (target, other) = if in_side {
                (branch, main)
            } else {
                (main, branch)
            };
            assert!(other.is_empty());
            assert_eq!(
                target
                    .iter()
                    .map(|f| f.excerpt.as_str())
                    .collect::<Vec<_>>(),
                ["one", "two"]
            );
        });
    }
}

fn assert_side_chat_reopen(cx: &mut TestAppContext, during_load: bool) {
    let (window, view, controller, _rx) = setup_at_size(cx, 1480., 900.);
    let dir = workspace(&controller, cx);
    std::fs::write(dir.path().join("binary.bin"), [0u8, 1]).unwrap();
    let side = zevria_foundation::SideChatId::random();
    event(
        &controller,
        side_chats::created(side, "new side".into(), false),
        cx,
    );
    if during_load {
        // Do both navigations in the same UI update: no background task can
        // publish the first editor before Quick Open resolves its target.
        interact(window, cx, |w, cx| {
            view.update(cx, |v, cx| {
                assert!(v.open_workspace_file(Some(side), Some("second.rs".into()), w, cx));
                assert!(v.file_editor().is_none());
                v.quick_open(w, cx);
            });
        });
    } else {
        interact(window, cx, |w, cx| w.press(Shortcut::QUICK_OPEN.key(), cx));
        interact(window, cx, |w, cx| w.input("binary.bin", cx));
        interact(window, cx, |w, cx| w.press("enter", cx));
        interact(window, cx, |w, cx| {
            assert!(view.read(cx).file_editor().is_none());
            assert!(w.find("return-side").visible());
            w.click("file-reload", cx);
        });
        interact(window, cx, |w, cx| {
            assert!(view.read(cx).file_editor().is_none());
            w.press(Shortcut::QUICK_OPEN.key(), cx);
        });
    }
    interact(window, cx, |w, cx| {
        assert!(view.read(cx).files.picker.is_some());
        w.input("first.rs", cx);
    });
    interact(window, cx, |w, cx| w.press("enter", cx));
    select(window, &view, 0..3, cx);
    interact(window, cx, |w, cx| w.click("quote-file", cx));
    controller.read_with(cx, |c, _| {
        let slot = c.active().unwrap();
        assert!(
            slot.file_selections.is_empty(),
            "reopening must not redirect to main"
        );
        let branch = slot
            .model
            .side_chats
            .iter()
            .find(|p| p.descriptor.id == side)
            .unwrap();
        assert_eq!(branch.file_selections.len(), 1);
        assert_eq!(branch.file_selections[0].path, "first.rs");
        assert_eq!(branch.file_selections[0].excerpt, "one");
    });
}

#[gpui_kit::test]
fn quick_open_preserves_side_chat_after_failed_load_and_retry(cx: &mut TestAppContext) {
    assert_side_chat_reopen(cx, false);
}

#[gpui_kit::test]
fn quick_open_preserves_side_chat_during_inflight_load(cx: &mut TestAppContext) {
    assert_side_chat_reopen(cx, true);
}

#[gpui_kit::test]
fn send_does_not_capture_a_highlight_or_the_open_path(cx: &mut TestAppContext) {
    let (window, view, controller, mut rx) = setup(cx);
    let _dir = workspace(&controller, cx);
    interact(window, cx, |w, cx| w.input("Explain this", cx));
    open(window, &view, "first.rs", cx);
    select(window, &view, 0..3, cx);
    interact(window, cx, |w, cx| w.click("send", cx));
    let SessionCommand::Turn(TurnCommand::Submit { text, .. }) = rx.try_recv().unwrap() else {
        panic!("expected a submission")
    };
    assert!(text.file_selections().is_empty());
    assert_eq!(text.text_projection(), "Explain this");
}

#[gpui_kit::test]
fn context_menu_quotes_only_the_live_selection(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, point, test::ClickOptions};
    let (window, view, controller, _rx) = setup(cx);
    let _dir = workspace(&controller, cx);
    open(window, &view, "first.rs", cx);
    let right_click = |cx: &mut TestAppContext| {
        interact(window, cx, |w, cx| {
            w.click_with_options(
                "workspace-file-editor",
                ClickOptions::new()
                    .with_button(MouseButton::Right)
                    .with_offset(point(px(51.), px(10.))),
                cx,
            )
        })
    };
    select(window, &view, 4..7, cx);
    right_click(cx);
    interact(window, cx, |w, cx| {
        assert!(
            view.read(cx)
                .file_editor()
                .unwrap()
                .read(cx)
                .selected_range()
                .is_empty()
        );
        // Kit's OS menu is not rendered by the headless test platform.
        // Exercise the same native menu dispatch, including a stale action.
        w.dispatch_action(Box::new(actions::QuoteFileSelection), cx);
    });
    select(window, &view, 0..8, cx);
    right_click(cx);
    interact(window, cx, |w, cx| {
        assert!(
            controller
                .read(cx)
                .active()
                .unwrap()
                .file_selections
                .is_empty()
        );
        w.dispatch_action(Box::new(actions::QuoteFileSelection), cx);
    });
    controller.read_with(cx, |c, _| {
        let files = &c.active().unwrap().file_selections;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].excerpt, "one\ntwo\n");
    });
}

#[gpui_kit::test]
fn composer_refocus_wins_over_inflight_file_load(cx: &mut TestAppContext) {
    let (window, view, controller, _rx) = setup(cx);
    let _dir = workspace(&controller, cx);
    interact(window, cx, |w, cx| {
        view.update(cx, |v, cx| {
            assert!(v.open_workspace_file(None, Some("first.rs".into()), w, cx));
            assert!(v.file_editor().is_none());
            v.composer.update(cx, |c, cx| c.focus(w, cx));
        });
    });
    interact(window, cx, |w, cx| {
        assert!(view.read(cx).file_editor().is_some());
        assert!(view.read(cx).composer.focus_handle(cx).is_focused(w));
        w.input("Still typing", cx);
    });
    assert_composer(&view, "Still typing", cx);
}
