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

fn dispatch_mouse_down(
    window: &mut NativeWindow,
    button: gpui_kit::MouseButton,
    position: Point<Pixels>,
    cx: &mut App,
) -> gpui_kit::DispatchEventResult {
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
            button,
            position,
            modifiers: gpui_kit::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    )
}

fn dispatch_mouse_up(
    window: &mut NativeWindow,
    button: gpui_kit::MouseButton,
    position: Point<Pixels>,
    cx: &mut App,
) -> gpui_kit::DispatchEventResult {
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
            button,
            position,
            modifiers: gpui_kit::Modifiers::default(),
            click_count: 1,
        }),
        cx,
    )
}

fn assert_title_bar_button_stops_caption_drag(
    window: &mut NativeWindow,
    id: &'static str,
    cx: &mut App,
) {
    let center = window.find(id).bounds().center();
    for button in [gpui_kit::MouseButton::Left, gpui_kit::MouseButton::Right] {
        let down = dispatch_mouse_down(window, button, center, cx);
        assert!(
            !down.propagate,
            "{id} must stop {button:?} mouse-down propagation so DefWindowProcW does not capture HTCAPTION"
        );
        // Release outside the button so the probe does not trigger the button's on_click side effects.
        let outside = gpui_kit::point(px(0.), px(style::TITLE_BAR + 40.));
        dispatch_mouse_up(window, button, outside, cx);
    }
}

#[gpui_kit::test]
fn title_bar_buttons_stop_caption_drag_while_empty_strip_remains_draggable(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::{SubtaskDescriptor, SubtaskId, SubtaskKind, SubtaskStatus};
    use zevria_session_api::SubtaskEvent;

    let (window, view, controller, _receiver) = setup(cx);

    // 1. Default live session buttons + empty drag area.
    interact(window, cx, |window, cx| {
        for id in [
            "toggle-sidebar",
            "toggle-git-diff",
            "toggle-git-graph",
            "open-side-chat",
            "toggle-details",
            "open-shortcuts",
        ] {
            assert_title_bar_button_stops_caption_drag(window, id, cx);
        }

        let bar = window.find("title-bar").bounds();
        let title = window.find("workspace-title").bounds();
        let diff = window.find("toggle-git-diff").bounds();
        let empty_strip = gpui_kit::point((title.right() + diff.left()) / 2., bar.center().y);
        let down = dispatch_mouse_down(window, gpui_kit::MouseButton::Left, empty_strip, cx);
        assert!(
            down.propagate,
            "empty title bar strip must keep propagating so Windows caption drag still works"
        );
        dispatch_mouse_up(window, gpui_kit::MouseButton::Left, empty_strip, cx);

        // A real mouse-down + mouse-up click still triggers button actions.
        let shortcuts = window.find("open-shortcuts").bounds().center();
        let down = dispatch_mouse_down(window, gpui_kit::MouseButton::Left, shortcuts, cx);
        assert!(!down.propagate);
        dispatch_mouse_up(window, gpui_kit::MouseButton::Left, shortcuts, cx);
    });
    interact(window, cx, |window, cx| {
        assert!(window.find("shortcuts-sheet").visible());
        window.press("escape", cx);
    });

    // 2. Conditional "Review plan" button (submitted plan with dialog hidden).
    event(
        &controller,
        E::Plan(PlanEvent::StateChanged {
            state: Box::new(PlanWorkflowState::Ready {
                artifact: PlanArtifact {
                    version: PlanVersion {
                        id: PlanId::new(),
                        revision: 1,
                    },
                    title: "Plan".into(),
                    markdown: "Review steps".into(),
                    source_turn_id: TurnId::new(1),
                },
            }),
        }),
        cx,
    );
    controller.update(cx, |controller, cx| {
        if let Some(slot) = controller.active_mut() {
            slot.model.root.workflow.hide();
        }
        cx.notify();
    });
    interact(window, cx, |window, cx| {
        assert_title_bar_button_stops_caption_drag(window, "review-plan", cx);
    });

    // 3. Conditional "Conversation" (`back-to-root`) button while inspecting a subtask.
    let child_id = SubtaskId::new("child");
    event(
        &controller,
        E::Subtask(SubtaskEvent::Launched {
            turn_id: TurnId::new(2),
            call_id: "child".into(),
            entry_index: 0,
            descriptor: Box::new(SubtaskDescriptor {
                id: child_id.clone(),
                parent_session_id: "session".into(),
                title: "Inspect child".into(),
                kind: SubtaskKind::Explore,
                workspace: None,
                status: SubtaskStatus::Running,
            }),
        }),
        cx,
    );
    controller.update(cx, |controller, cx| {
        controller.select_pane(Some(child_id), cx)
    });
    interact(window, cx, |window, cx| {
        assert_title_bar_button_stops_caption_drag(window, "back-to-root", cx);
        let back = window.find("back-to-root").bounds().center();
        let down = dispatch_mouse_down(window, gpui_kit::MouseButton::Left, back, cx);
        assert!(!down.propagate);
        dispatch_mouse_up(window, gpui_kit::MouseButton::Left, back, cx);
    });
    interact(window, cx, |window, _| {
        assert!(window.try_find("back-to-root").is_none());
    });

    // 4. Conditional narrow-window "Sessions" (`git-title-back-to-sessions`) button in Git workspace.
    let (narrow_win, narrow_view, narrow_ctrl, _narrow_rx) = setup_at_size(cx, 720., 520.);
    let temp = tempfile::tempdir().unwrap();
    narrow_ctrl.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = temp.path().into();
        cx.notify();
    });
    interact(narrow_win, cx, |window, cx| {
        let graph = window.find("toggle-git-graph").bounds().center();
        let down = dispatch_mouse_down(window, gpui_kit::MouseButton::Left, graph, cx);
        assert!(!down.propagate);
        dispatch_mouse_up(window, gpui_kit::MouseButton::Left, graph, cx);
    });
    interact(narrow_win, cx, |window, cx| {
        assert!(narrow_view.read(cx).git_diff_open());
        assert_title_bar_button_stops_caption_drag(window, "git-title-back-to-sessions", cx);
        let back = window.find("git-title-back-to-sessions").bounds().center();
        let down = dispatch_mouse_down(window, gpui_kit::MouseButton::Left, back, cx);
        assert!(!down.propagate);
        dispatch_mouse_up(window, gpui_kit::MouseButton::Left, back, cx);
    });
    interact(narrow_win, cx, |_, cx| {
        assert!(!narrow_view.read(cx).git_diff_open());
        assert!(view.read(cx).sidebar_visible(1240.));
    });
}

#[gpui_kit::test]
fn title_bar_button_occludes_underlying_drag_hitbox(cx: &mut TestAppContext) {
    use gpui_kit::{
        Context, Hitbox, HitboxBehavior, IntoElement, ParentElement as _, Render, Styled as _,
        canvas, div, point,
    };
    use std::cell::RefCell;

    struct DragProbe {
        drag_hitbox: Rc<RefCell<Option<Hitbox>>>,
    }

    impl Render for DragProbe {
        fn render(&mut self, _: &mut NativeWindow, _: &mut Context<Self>) -> impl IntoElement {
            let drag_hitbox = self.drag_hitbox.clone();
            div()
                .w(px(240.))
                .h(px(style::TITLE_BAR))
                .relative()
                .flex()
                .items_center()
                .child(
                    canvas(
                        move |bounds, window, _| {
                            // Mirrors `TitleBar`'s `bar` drag hitbox (`HitboxBehavior::Normal`).
                            let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                            *drag_hitbox.borrow_mut() = Some(hitbox);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(super::super::window::title_bar_button(
                    gpui_kit::component::button::Button::new("probe-button").label("Expand"),
                ))
        }
    }

    let drag_hitbox = Rc::new(RefCell::new(None));
    let (window, _) = cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(320.), px(120.)),
                })),
                ..Default::default()
            },
            cx,
            {
                let drag_hitbox = drag_hitbox.clone();
                move |_, cx| cx.new(|_| DragProbe { drag_hitbox })
            },
        )
        .unwrap()
    });
    let window = window.downcast::<gpui_kit::base::Root>().unwrap();

    interact(window, cx, |window, cx| {
        let hitbox = drag_hitbox
            .borrow()
            .clone()
            .expect("background drag hitbox");
        let button = window.find("probe-button").bounds();

        // Moving over the button must exclude the underlying drag hitbox from
        // `window.mouse_hit_test.ids` (`should_handle_scroll` checks `ids.contains`),
        // which is the exact predicate GPUI's `on_hit_test_window_control` uses.
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: button.center(),
                pressed_button: None,
                modifiers: gpui_kit::Modifiers::default(),
            }),
            cx,
        );
        assert!(
            !hitbox.should_handle_scroll(window),
            "title_bar_button must occlude the underlying drag hitbox from WM_NCHITTEST"
        );

        // Moving onto the uncovered drag strip must still hit the drag hitbox.
        let empty = point(button.right() + px(24.), button.center().y);
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: empty,
                pressed_button: None,
                modifiers: gpui_kit::Modifiers::default(),
            }),
            cx,
        );
        assert!(
            hitbox.should_handle_scroll(window),
            "uncovered drag strip must still hit the drag hitbox"
        );
    });
}

#[gpui_kit::test]
fn open_side_chat_title_bar_button_preserves_and_quotes_transcript_selection(
    cx: &mut TestAppContext,
) {
    use gpui_kit::base::TextSelection;
    use zevria_session_api::SideChatCommand;

    let (window, _, controller, mut receiver) = setup(cx);
    let turn_id = TurnId::new(1);
    for turn in [
        TurnEvent::Started {
            turn_id,
            mode: SessionMode::Build,
            message: Message::user("Quote me"),
            file_selections: Default::default(),
            references: vec![],
        },
        TurnEvent::ModelCallStarted { turn_id, call: 1 },
        TurnEvent::Completed {
            turn_id,
            message: Message::assistant("Quoted first line\n\nQuoted second line"),
            attempt_id: None,
        },
    ] {
        event(&controller, E::Turn(turn), cx);
    }

    // Drain startup management commands (e.g. initial skill discovery) before clicking Side Chat.
    while receiver.try_recv().is_ok() {}

    interact(window, cx, |window, cx| {
        let answer = window.find("answer").bounds();
        let start = gpui_kit::point(
            answer.left() + px(1.),
            answer.top() + px(style::READING.leading / 2.),
        );
        let end = gpui_kit::point(answer.right() - px(1.), answer.bottom() - px(1.));
        dispatch_mouse_down(window, gpui_kit::MouseButton::Left, start, cx);
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: end,
                pressed_button: Some(gpui_kit::MouseButton::Left),
                modifiers: gpui_kit::Modifiers::default(),
            }),
            cx,
        );
        dispatch_mouse_up(window, gpui_kit::MouseButton::Left, end, cx);
        assert!(TextSelection::has_selection(window, cx));

        let side_chat = window.find("open-side-chat").bounds().center();
        let down = dispatch_mouse_down(window, gpui_kit::MouseButton::Left, side_chat, cx);
        assert!(!down.propagate);
        dispatch_mouse_up(window, gpui_kit::MouseButton::Left, side_chat, cx);
    });

    match receiver.try_recv().unwrap() {
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Create {
            quoted_excerpt: Some(excerpt),
            ..
        })) => {
            assert!(
                excerpt.contains("Quoted first line"),
                "expected selected transcript text to be preserved and quoted, got {excerpt:?}"
            );
        }
        other => panic!("expected SideChatCommand::Create with quoted_excerpt, got {other:?}"),
    }
}
