use super::*;
use gpui_kit::{ClipboardItem, Focusable as _, base::test_support};
use zevria_session_api::PlanEvent;

fn assert_painted(window: &gpui_kit::Window, label: &str) {
    assert!(
        test_support::texts(window)
            .iter()
            .any(|text| text.visible() && text.text() == label),
        "{label:?} was not painted"
    );
}

#[gpui_kit::test]
fn ctrl_enter_confirms_only_a_visible_unblocked_decision(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("keep the draft", cx);
        window.press("ctrl-enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        receiver.try_recv().is_err(),
        "Ctrl+Enter must not submit a draft"
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().draft.clone()),
        "keep the draft"
    );

    let version = PlanVersion {
        id: PlanId::new(),
        revision: 1,
    };
    event(
        &controller,
        E::Plan(PlanEvent::StateChanged {
            state: Box::new(PlanWorkflowState::Ready {
                artifact: PlanArtifact {
                    version,
                    title: "Plan".into(),
                    markdown: "Review the change".into(),
                    source_turn_id: TurnId::new(1),
                },
            }),
        }),
        cx,
    );
    let (sender, _rx) = tokio::sync::mpsc::unbounded_channel();
    controller.update(cx, |c, cx| {
        let background = c.fixture_add_slot("/tmp/second".into(), sender, cx);
        c.fixture_event_for(
            background,
            E::Turn(TurnEvent::Started {
                turn_id: TurnId::new(1),
                mode: SessionMode::Build,
                message: Message::user("Background work"),
                file_selections: Default::default(),
                references: Vec::new(),
            }),
            cx,
        );
        c.request_quit(cx);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-enter", cx);
    })
    .unwrap();
    assert!(
        receiver.try_recv().is_err(),
        "a quit modal blocks the background Plan"
    );

    controller.update(cx, SessionController::cancel_quit);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-enter", cx);
    })
    .unwrap();
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Turn(TurnCommand::ResolvePlan {
            expected: version,
            decision: PlanDecision::Implement,
        })
    );
}

#[gpui_kit::test]
fn stock_ctrl_editing_keys_still_reach_the_composer(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    controller.update(cx, |c, cx| c.edit_draft("retain this draft".into(), cx));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).composer.focus_handle(cx).is_focused(window));
        window.press("ctrl-a", cx);
        window.press("ctrl-c", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("retain this draft")
        );
        cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
        window.press("ctrl-v", cx);
        assert_eq!(view.read(cx).composer.read(cx).value().as_str(), "pasted");
        window.press("ctrl-z", cx);
        assert_eq!(
            view.read(cx).composer.read(cx).value().as_str(),
            "retain this draft"
        );
    })
    .unwrap();
    assert!(receiver.try_recv().is_err());
}

#[gpui_kit::test]
fn windows_menu_is_inside_the_same_title_bar_as_the_caption_buttons(cx: &mut TestAppContext) {
    for (width, sidebar) in [(1240., true), (720., false)] {
        let (window, _, _, _) = setup_at_size(cx, width, 520.);
        interact(window, cx, |window, _| {
            let bar = window.find("title-bar").bounds();
            assert_eq!(bar.size.height, px(style::TITLE_BAR));
            let title = window.find("workspace-title").bounds();
            let mut strip = window.within("title-bar");
            let close = strip.find("close").bounds();
            let toggle = strip.find("toggle-sidebar").bounds();
            let mut menu = strip.within("app-menu-bar");
            for i in 0..4_usize {
                let item = menu.within(i).find("menu");
                assert!(item.visible());
                assert!(item.bounds().top() >= bar.top() && item.bounds().bottom() <= bar.bottom());
                assert!(
                    item.bounds().left() >= toggle.right() && item.bounds().right() <= title.left()
                );
            }
            assert!(close.bottom() <= bar.bottom());
            if sidebar {
                // There is no intervening 30 px menu row before the window body.
                assert_eq!(window.find("sidebar").bounds().top(), bar.bottom());
                assert_painted(window, "New session");
            } else {
                assert!(window.try_find("sidebar").is_none());
                assert!(
                    test_support::texts(window).iter().any(|text| {
                        text.visible() && text.text().ends_with(" › New session")
                    })
                );
            }
        });
    }
}

#[gpui_kit::test]
fn windows_view_menu_dispatches_to_the_window_and_restores_focus(cx: &mut TestAppContext) {
    let (window, view, _, _) = setup(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("close").visible());
        assert_painted(window, "Ctrl+N");
        assert!(view.read(cx).sidebar_visible(1240.));
        // The fourth top-level menu is View.
        window
            .within("title-bar")
            .within("app-menu-bar")
            .within(3_usize)
            .click("menu", cx);
        assert!(window.find("popup-menu").visible());
        assert_painted(window, "Ctrl+Shift+S");
        let mut menu = window.within("popup-menu");
        let sidebar_item = menu.find_by_label("Toggle sidebar");
        menu.click(sidebar_item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    // GPUI defers menu action dispatch until the window update has returned.
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        assert!(!view.read(cx).sidebar_visible(1240.));
        assert!(view.read(cx).composer.focus_handle(cx).is_focused(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn windows_zevria_menu_opens_shortcuts_and_restores_composer_focus(cx: &mut TestAppContext) {
    let (window, view, _, _) = setup(cx);
    interact(window, cx, |window, cx| {
        window
            .within("title-bar")
            .within("app-menu-bar")
            .within(0_usize)
            .click("menu", cx);
        let mut menu = window.within("popup-menu");
        let shortcuts = menu.find_by_label("Keyboard shortcuts…");
        menu.click(shortcuts.path().last().unwrap().clone(), cx);
    });
    interact(window, cx, |window, cx| {
        assert!(window.find("shortcuts-sheet").visible());
        window.press("ctrl-/", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(window.try_find("shortcuts-sheet").is_none());
        assert!(view.read(cx).composer.focus_handle(cx).is_focused(window));
    });
}

#[gpui_kit::test]
fn windows_quit_shortcut_and_menu_stop_the_controller(cx: &mut TestAppContext) {
    for menu in [false, true] {
        let (window, _, _, mut receiver) = setup(cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            if menu {
                window
                    .within("title-bar")
                    .within("app-menu-bar")
                    .within(0_usize)
                    .click("menu", cx);
                assert_painted(window, "Ctrl+Q");
                assert_painted(window, "Ctrl+/");
                let mut menu = window.within("popup-menu");
                assert!(menu.find_by_label("Keyboard shortcuts…").visible());
                let quit = menu.find_by_label("Quit Zevria");
                menu.click(quit.path().last().unwrap().clone(), cx);
            } else {
                window.press("ctrl-q", cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        // Ordered shutdown drops the command sender, even with no real engine in this fixture.
        assert_eq!(
            receiver.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
        );
    }
}
