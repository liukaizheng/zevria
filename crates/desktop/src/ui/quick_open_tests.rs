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
fn source_jump_highlight_survives_click_but_yields_to_drag_selection(cx: &mut TestAppContext) {
    use gpui_kit::point;
    let (window, view, controller, _rx) = setup(cx);
    let dir = workspace(&controller, cx);
    std::fs::write(
        dir.path().join("first.rs"),
        "let value = calculate_total();\nsecond line\n",
    )
    .unwrap();
    open(window, &view, "first.rs:1", cx);
    let source = "workspace-file-editor";
    let start = point(px(75.), px(10.));
    let editor = view.read_with(cx, |v, _| v.file_editor().unwrap());
    interact(window, cx, |w, cx| w.click_at(source, start, cx));
    interact(window, cx, |_, cx| {
        let v = view.read(cx);
        assert!(v.files.viewer.as_ref().unwrap().marked_range().is_some());
        assert!(editor.read(cx).selected_range().is_empty());
    });
    // A plain click inside the selection or on another line clears only the
    // manual selection. It must not bring the original jump highlight back.
    for offset in [point(px(110.), px(10.)), point(px(85.), px(28.))] {
        interact(window, cx, |w, cx| {
            let origin = w.find(source).bounds().origin;
            w.drag(origin + start, origin + point(px(156.), px(10.)), cx);
        });
        interact(window, cx, |w, cx| {
            let v = view.read(cx);
            assert!(!editor.read(cx).selected_range().is_empty());
            assert!(v.files.viewer.as_ref().unwrap().marked_range().is_none());
            assert_ne!(w.find("quote-file").disabled(), Some(true));
            w.click_at(source, offset, cx);
        });
        interact(window, cx, |w, cx| {
            let v = view.read(cx);
            assert!(editor.read(cx).selected_range().is_empty());
            assert!(v.files.viewer.as_ref().unwrap().marked_range().is_none());
            assert_eq!(w.find("quote-file").disabled(), Some(true));
            assert!(controller.read(cx).active().unwrap().selections.is_empty());
        });
    }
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
fn expanded_side_file_quote_returns_to_same_caret_and_keeps_both_snapshots(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, mut rx) = setup_at_size(cx, 1170., 840.);
    let dir = workspace(&controller, cx);
    let id = zevria_foundation::SideChatId::random();
    event(&controller, side_chats::created(id, id.short(), false), cx);
    let input = view.read_with(cx, |v, _| v.side_ui.input.clone().unwrap());
    interact(window, cx, |w, cx| w.input("why now", cx));
    controller.update(cx, |c, cx| {
        let pane = &mut c.active_mut().unwrap().model.side_chats[0];
        pane.selections
            .push_conversation(zevria_foundation::ConversationSelection {
                excerpt: "中\ncode".into(),
            })
            .unwrap();
        cx.notify();
    });
    interact(window, cx, |w, cx| {
        input.update(cx, |input, cx| input.set_selected_range(3..3, cx));
        view.update(cx, |v, cx| {
            assert!(v.open_workspace_file(Some(id), Some("first.rs".into()), w, cx))
        });
    });
    interact(window, cx, |w, cx| w.click("expand-file", cx));
    select(window, &view, 0..8, cx);
    interact(window, cx, |w, cx| {
        assert!(w.try_find("side-chat-panel").is_none());
        w.press(Shortcut::CLOSE_SIDE_CHAT.key(), cx);
        w.click("quote-file", cx);
    });
    std::fs::write(dir.path().join("first.rs"), "changed").unwrap();
    interact(window, cx, |w, cx| {
        assert!(w.find("side-chat-panel").visible());
        assert!(w.find("workspace-file-editor").visible());
        assert!(input.focus_handle(cx).is_focused(w));
        w.input("?", cx);
    });
    interact(window, cx, |w, cx| {
        w.press(Shortcut::EXPAND_SIDE_CHAT.key(), cx)
    });
    interact(window, cx, |w, cx| {
        assert!(view.read(cx).files.side_only);
        w.press(Shortcut::EXPAND_SIDE_CHAT.key(), cx);
    });
    interact(window, cx, |w, cx| {
        assert!(!view.read(cx).files.side_only);
        w.press("enter", cx);
    });
    let cmds = super::queue::drain_skills_queries(&mut rx);
    let [
        SessionCommand::Control(ControlCommand::SideChat(
            zevria_session_api::SideChatCommand::Submit { id: dest, text },
        )),
    ] = cmds.as_slice()
    else {
        panic!("expected one side submit");
    };
    assert_eq!(*dest, id);
    assert_eq!(text.text_projection(), "why? now");
    assert_eq!(text.selections().conversations()[0].excerpt, "中\ncode");
    assert_eq!(text.selections().files()[0].excerpt, "one\ntwo\n");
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
            let main = &slot.selections;
            let branch = &slot.model.side_chats[0].selections;
            let (target, other) = if in_side {
                (branch, main)
            } else {
                (main, branch)
            };
            assert!(other.is_empty());
            assert_eq!(
                target
                    .files()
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
            assert!(w.find("side-chat-panel").visible());
            assert!(w.try_find("return-side").is_none());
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
            slot.selections.is_empty(),
            "reopening must not redirect to main"
        );
        let branch = slot
            .model
            .side_chats
            .iter()
            .find(|p| p.descriptor.id == side)
            .unwrap();
        assert_eq!(branch.selections.len(), 1);
        assert_eq!(branch.selections.files()[0].path, "first.rs");
        assert_eq!(branch.selections.files()[0].excerpt, "one");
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
    assert!(text.selections().is_empty());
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
        assert!(controller.read(cx).active().unwrap().selections.is_empty());
        w.dispatch_action(Box::new(actions::QuoteFileSelection), cx);
    });
    controller.read_with(cx, |c, _| {
        let files = c.active().unwrap().selections.files();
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

const REFERENCES: [(&str, &str, usize, usize); 3] = [
    (
        "[`ScreenIndex` 的构造函数](src/screen-index.ts#L44-L122)",
        "src/screen-index.ts",
        44,
        122,
    ),
    (
        "[`PaintSession.project()`](src/paint-session.ts#L30-L35)",
        "src/paint-session.ts",
        30,
        35,
    ),
    (
        "[`PIXEL = 1024`](src/planar.ts#L63-L68)",
        "src/planar.ts",
        63,
        68,
    ),
];

fn source_answer(
    controller: &Entity<SessionController>,
    side: Option<zevria_foundation::SideChatId>,
    markdown: &str,
    cx: &mut TestAppContext,
) {
    use zevria_session_api::SideChatEvent;
    let turn_id = TurnId::new(1);
    for turn in [
        TurnEvent::Started {
            turn_id,
            message: Message::user("Where is the implementation?"),
            mode: SessionMode::Build,
            selections: Default::default(),
            references: vec![],
        },
        TurnEvent::ModelCallStarted { turn_id, call: 1 },
        TurnEvent::Completed {
            turn_id,
            message: Message::assistant(markdown.to_owned()),
            attempt_id: None,
        },
    ] {
        let mut e = E::Turn(turn);
        if let Some(id) = side {
            e = E::SideChat(SideChatEvent::Session {
                id,
                event: Box::new(e),
            });
        }
        event(controller, e, cx);
    }
}

#[gpui_kit::test]
fn painter_links_navigate_from_both_conversations_without_selecting(cx: &mut TestAppContext) {
    use gpui_kit::point;
    for in_side in [false, true] {
        for (markdown, path, first, last) in REFERENCES {
            let (window, view, controller, _rx) = setup_at_size(cx, 1240., 840.);
            let dir = workspace(&controller, cx);
            std::fs::create_dir(dir.path().join("src")).unwrap();
            let line = "// 源码 😀\r\n";
            let source = line.repeat(149) + "// final";
            std::fs::write(dir.path().join(path), source).unwrap();
            let side = in_side.then(zevria_foundation::SideChatId::random);
            if let Some(id) = side {
                event(
                    &controller,
                    side_chats::created(id, "side".into(), true),
                    cx,
                );
            }
            source_answer(&controller, side, markdown, cx);
            interact(window, cx, |w, cx| w.input("Keep this draft", cx));
            interact(window, cx, |w, cx| {
                w.click_at("answer", point(px(14.), px(10.)), cx)
            });
            interact(window, cx, |w, cx| {
                let v = view.read(cx);
                let viewer = v.files.viewer.as_ref().expect("inline code is clickable");
                assert_eq!(viewer.owner.side, side);
                assert_eq!(viewer.path(), path);
                let editor = v.file_editor().unwrap();
                let e = editor.read(cx);
                assert!(e.selected_range().is_empty());
                let rows = e.visible_row_range().unwrap();
                assert!(rows.contains(&(first - 1)), "{path}: {rows:?}");
                assert_eq!(
                    viewer.marked_range(),
                    Some((first - 1) * line.len()..last * line.len())
                );
                let slot = controller.read(cx).active().unwrap();
                assert!(slot.selections.is_empty());
                if in_side {
                    assert!(slot.model.side_chats[0].selections.is_empty());
                    assert_eq!(
                        w.find("file-viewer").bounds().right(),
                        w.find("side-chat-panel").bounds().left()
                    );
                    assert!(w.try_find("composer-column").is_none());
                } else {
                    assert!(w.find("composer-column").visible());
                }
                w.press("escape", cx);
            });
            interact(window, cx, |_, cx| {
                let v = view.read(cx);
                assert!(v.files.viewer.is_none());
                let input = if in_side {
                    v.side_ui.input.as_ref().unwrap()
                } else {
                    &v.composer
                };
                assert_eq!(input.read(cx).value(), "Keep this draft");
            });
        }
    }
}

#[gpui_kit::test]
fn display_only_links_support_drag_reference_definitions_and_retry(cx: &mut TestAppContext) {
    use gpui_kit::point;
    for label in [
        "first.rs:2",
        "`first.rs#L2`",
        "[the `symbol`][src]\n\n[src]: first.rs#L2",
    ] {
        let (window, view, controller, _rx) = setup_at_size(cx, 720., 520.);
        let dir = workspace(&controller, cx);
        source_answer(&controller, None, label, cx);
        interact(window, cx, |w, cx| {
            let origin = w.find("answer").bounds().origin;
            w.drag(
                origin + point(px(3.), px(8.)),
                origin + point(px(45.), px(8.)),
                cx,
            );
        });
        interact(window, cx, |w, cx| {
            assert!(view.read(cx).files.viewer.is_none());
            gpui_kit::base::TextSelection::clear(w, cx);
            w.click_at("answer", point(px(14.), px(10.)), cx);
        });
        interact(window, cx, |w, cx| {
            assert_eq!(
                view.read(cx).files.viewer.as_ref().map(|v| v.path()),
                Some("first.rs"),
                "{label}"
            );
            assert_eq!(w.find("file-viewer").bounds().size.width, px(360.));
            assert_eq!(w.find("status-bar").bounds().size.width, px(360.));
            w.click("expand-file", cx);
        });
        interact(window, cx, |w, cx| {
            assert!(w.try_find("composer-column").is_none());
            w.press("escape", cx);
        });
        interact(window, cx, |w, cx| {
            assert!(w.find("composer-column").visible());
            std::fs::write(dir.path().join("first.rs"), "one").unwrap();
            w.click("file-reload", cx);
        });
        interact(window, cx, |w, cx| {
            assert!(view.read(cx).file_editor().is_none());
            std::fs::write(dir.path().join("first.rs"), "one\r\n二").unwrap();
            w.click("file-reload", cx);
        });
        view.read_with(cx, |v, _| {
            assert_eq!(v.files.viewer.as_ref().unwrap().marked_range(), Some(5..8))
        });
    }
}

#[gpui_kit::test]
fn main_files_park_a_branch_and_keep_its_input_and_width(cx: &mut TestAppContext) {
    let (window, view, controller, _rx) = setup_at_size(cx, 1240., 840.);
    let _dir = workspace(&controller, cx);
    let side = zevria_foundation::SideChatId::random();
    event(
        &controller,
        side_chats::created(side, "side".into(), false),
        cx,
    );
    interact(window, cx, |w, cx| w.input("branch draft", cx));
    let input = view.read_with(cx, |v, _| v.side_ui.input.clone().unwrap());
    open(window, &view, "first.rs", cx);
    interact(window, cx, |w, cx| {
        assert!(w.try_find("side-chat-panel").is_none());
        assert_eq!(w.find("file-viewer").bounds().size.width, px(564.));
        let origin = w.find("file-resize").bounds().center();
        w.drag(origin, origin + gpui_kit::point(px(80.), px(0.)), cx);
    });
    interact(window, cx, |w, cx| {
        assert!(w.find("file-viewer").bounds().size.width < px(564.));
        w.double_click("file-resize", cx);
        assert_eq!(w.find("file-viewer").bounds().size.width, px(564.));
        w.click("open-side-chat", cx);
    });
    interact(window, cx, |w, cx| {
        assert!(view.read(cx).files.viewer.is_none());
        assert_eq!(w.find("side-chat-panel").bounds().size.width, px(420.));
        assert_eq!(view.read(cx).side_ui.input.as_ref(), Some(&input));
        assert_eq!(input.read(cx).value(), "branch draft");
    });
}

#[gpui_kit::test]
fn switching_branch_invalidates_a_pending_file_and_old_quick_open(cx: &mut TestAppContext) {
    let (window, view, controller, _rx) = setup_at_size(cx, 1240., 840.);
    let _dir = workspace(&controller, cx);
    let a = zevria_foundation::SideChatId::random();
    let b = zevria_foundation::SideChatId::random();
    event(
        &controller,
        side_chats::created(a, "side".into(), false),
        cx,
    );
    interact(window, cx, |w, cx| {
        view.update(cx, |v, cx| {
            assert!(v.open_workspace_file(Some(a), Some("first.rs".into()), w, cx));
            v.quick_open(w, cx);
        })
    });
    event(
        &controller,
        side_chats::created(b, "second side".into(), false),
        cx,
    );
    interact(window, cx, |_, cx| {
        let v = view.read(cx);
        assert!(v.files.viewer.is_none() && v.files.picker.is_none());
        assert_eq!(
            controller.read(cx).model().controls.selected_side_chat,
            Some(b)
        );
    });
}

#[gpui_kit::test]
fn branch_transcript_quick_open_and_git_keep_the_source(cx: &mut TestAppContext) {
    let (window, view, controller, _rx) = setup_at_size(cx, 1240., 840.);
    let _dir = workspace(&controller, cx);
    let id = zevria_foundation::SideChatId::random();
    event(
        &controller,
        side_chats::created(id, "side".into(), true),
        cx,
    );
    source_answer(&controller, Some(id), "Check the implementation.", cx);
    interact(window, cx, |w, cx| {
        w.focus(&view.read(cx).composer.focus_handle(cx), cx);
        w.click_at("answer", gpui_kit::point(px(14.), px(10.)), cx);
    });
    interact(window, cx, |w, cx| w.press(Shortcut::QUICK_OPEN.key(), cx));
    interact(window, cx, |w, cx| w.input("first.rs", cx));
    interact(window, cx, |w, cx| w.press("enter", cx));
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).files.viewer.as_ref().unwrap().owner.side,
            Some(id)
        );
        w.press(Shortcut::TOGGLE_GIT_DIFF.key(), cx);
    });
    interact(window, cx, |w, cx| {
        assert!(w.try_find("file-viewer").is_none());
        w.press(Shortcut::QUICK_OPEN.key(), cx);
        assert!(view.read(cx).files.picker.is_none());
        w.press("escape", cx);
    });
    interact(window, cx, |w, cx| {
        let v = view.read(cx);
        assert_eq!(v.files.viewer.as_ref().unwrap().owner.side, Some(id));
        assert!(v.file_editor().unwrap().focus_handle(cx).is_focused(w));
        assert!(w.try_find("side-chat-panel").is_some());
    });
}

#[gpui_kit::test]
fn newer_load_wins_and_back_restores_the_prior_reading_position(cx: &mut TestAppContext) {
    let (window, view, controller, _rx) = setup_at_size(cx, 1240., 840.);
    let dir = workspace(&controller, cx);
    std::fs::write(dir.path().join("first.rs"), "one\n".repeat(180)).unwrap();
    open(window, &view, "first.rs:15", cx);
    interact(window, cx, |w, cx| {
        w.scroll(
            "workspace-file-editor",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-720.))),
            cx,
        )
    });
    let top = view.read_with(cx, |v, cx| {
        v.file_editor()
            .unwrap()
            .read(cx)
            .visible_row_range()
            .unwrap()
            .start
    });
    assert!(top > 15);
    open(window, &view, "second.rs", cx);
    interact(window, cx, |w, cx| w.click("file-back", cx));
    interact(window, cx, |_, cx| {
        let v = view.read(cx);
        assert_eq!(
            v.file_editor()
                .unwrap()
                .read(cx)
                .visible_row_range()
                .unwrap()
                .start,
            top
        );
        assert_eq!(
            v.files.viewer.as_ref().unwrap().marked_range(),
            Some(56..60)
        );
    });
    interact(window, cx, |w, cx| {
        view.update(cx, |v, cx| {
            for name in ["first.rs:8", "second.rs:2"] {
                assert!(v.open_workspace_file(None, Some(name.into()), w, cx));
            }
        })
    });
    interact(window, cx, |w, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(v.files.viewer.as_ref().unwrap().path(), "second.rs");
            assert!(v.open_workspace_file(None, Some("first.rs".into()), w, cx));
            v.close_file(w, cx);
        })
    });
    view.read_with(cx, |v, _| assert!(v.files.viewer.is_none()));
}
