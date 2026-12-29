//! Headless regressions for native Side Chat layout, composition, and references.
use super::*;
use crate::ui::{selection::SelectionPane, side_chat::compute_side_chat_layout};
use gpui_kit::{
    EntityInputHandler as _, Focusable as _, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, base::TextSelection, point, test::ClickOptions,
};
use zevria_content::PromptImage;
use zevria_foundation::{
    ModelProfileRef, ReasoningLevel, SideChatDescriptor, SideChatId, SideChatStatus,
};
use zevria_session_api::{SideChatCommand, SideChatEvent};

#[gpui_kit::test]
fn side_composer_and_title_strip_fold_only_the_focused_conversation(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let id = SideChatId::random();
    event(&controller, created(id, "new side".into(), false), cx);
    controller.update(cx, |c, cx| {
        let model = &mut c.active_mut().unwrap().model;
        for (name, pane) in [
            ("main", &mut model.root),
            ("side", &mut model.side_chats[0].model),
        ] {
            pane.conversation.push_user_turn(
                Message::user(name),
                zevria_presentation::blocks::DisplayTurn(1),
            );
        }
        cx.notify();
    });
    cx.run_until_parked();
    interact(window, cx, |window, cx| {
        window.input("keep side draft", cx);
        window.press(Shortcut::FOLD_OLDER.key(), cx);
    });
    let check = |folded, cx: &TestAppContext| {
        view.read_with(cx, |view, cx| {
            assert!(!view.transcript.read(cx).has_turn_folds());
            assert_eq!(
                view.side_ui.transcript().unwrap().read(cx).has_turn_folds(),
                folded
            );
            assert_eq!(
                view.side_ui
                    .input
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .value()
                    .as_ref(),
                "keep side draft"
            );
        })
    };
    check(true, cx);
    interact(window, cx, |window, cx| {
        assert_eq!(window.find("toggle-details").label(), Some("Unfold all"));
        window.click("toggle-details", cx);
    });
    check(false, cx);
}

#[gpui_kit::test]
fn side_chat_ime_preedit_survives_controller_notifications_and_commits(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    let id = SideChatId::random();
    event(&controller, created(id, "new side".into(), false), cx);
    let composer = view.read_with(cx, |view, _| view.side_ui.input.clone().unwrap());
    interact(window, cx, |window, cx| window.input("请", cx));
    interact(window, cx, |window, cx| {
        composer.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "ti'jiao", Some(7..7), window, cx);
        });
    });

    for root_running in [false, true] {
        if root_running {
            event(
                &controller,
                E::Turn(TurnEvent::Started {
                    turn_id: TurnId::new(1),
                    mode: SessionMode::Build,
                    message: Message::user("Main conversation prompt"),
                    selections: Default::default(),
                    references: Vec::new(),
                }),
                cx,
            );
        }
        assert_eq!(
            controller.read_with(cx, |c, _| c.clock_required()),
            root_running
        );
        controller.update(cx, |_, cx| cx.notify());
        interact(window, cx, |window, cx| {
            composer.update(cx, |input, cx| {
                assert_eq!(input.value().as_ref(), "请ti'jiao");
                assert_eq!(input.marked_text_range(window, cx), Some(1..8));
            });
            assert_eq!(controller.read(cx).model().side_chats[0].draft, "请");
        });
    }

    // The Side Chat has a committed draft and is idle even while the main turn runs.
    for key in [
        Shortcut::NEW_SIDE_CHAT,
        Shortcut::FOCUS_SIDE_CHAT,
        Shortcut::CLOSE_SIDE_CHAT,
        Shortcut::EXPAND_SIDE_CHAT,
    ] {
        interact(window, cx, |window, cx| window.press(key.key(), cx));
        assert!(controller.read_with(cx, |c, _| c.model().controls.side_chat_open));
        assert!(!view.read_with(cx, |v, _| v.side_ui.expanded));
    }
    interact(window, cx, |window, cx| window.press("enter", cx));
    assert!(receiver.try_recv().is_err());
    interact(window, cx, |window, cx| {
        composer.update(cx, |input, cx| {
            assert_eq!(input.marked_text_range(window, cx), Some(1..8));
            input.replace_text_in_range(None, "提交", window, cx);
            assert!(input.marked_text_range(window, cx).is_none());
        });
    });
    assert_eq!(composer.read_with(cx, |input, _| input.value()), "请提交");
    assert_eq!(
        controller.read_with(cx, |c, _| c.model().side_chats[0].draft.clone()),
        "请提交"
    );

    interact(window, cx, |window, cx| window.press("enter", cx));
    let SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Submit {
        id: sent,
        text,
    })) = receiver.try_recv().expect("Enter sends after IME commit")
    else {
        panic!("expected a Side Chat submission");
    };
    assert_eq!(sent, id);
    assert_eq!(text.text_projection(), "请提交");
}

pub(super) fn created(id: SideChatId, request_id: String, awaiting_initial_turn: bool) -> E {
    E::SideChat(SideChatEvent::Created {
        request_id,
        descriptor: Box::new(SideChatDescriptor {
            id,
            short_id: id.short(),
            title: "Parser investigation".into(),
            forked_mode: SessionMode::Build,
            forked_profile: ModelProfileRef::new("fixture", "model"),
            forked_reasoning: ReasoningLevel::Medium,
            forked_service_tier: None,
            inherited_turn_count: 0,
            turn_count: 0,
            status: SideChatStatus::Idle,
        }),
        quoted_excerpt: None,
        awaiting_initial_turn,
    })
}

fn side_turn(id: SideChatId, turn: TurnEvent) -> E {
    E::SideChat(SideChatEvent::Session {
        id,
        event: Box::new(E::Turn(turn)),
    })
}

#[gpui_kit::test]
fn side_chat_edit_is_pane_local_and_waits_for_acceptance(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    let id = SideChatId::random();
    event(&controller, created(id, "new side".into(), true), cx);
    let start = |n, text: &str| TurnEvent::Started {
        turn_id: TurnId::new(n),
        mode: SessionMode::Build,
        message: Message::user(text),
        references: Vec::new(),
        selections: Default::default(),
    };
    event(&controller, side_turn(id, start(1, "question")), cx);
    event(
        &controller,
        side_turn(
            id,
            TurnEvent::Completed {
                turn_id: TurnId::new(1),
                message: Message::assistant("answer"),
                attempt_id: None,
            },
        ),
        cx,
    );
    event(&controller, E::Turn(start(2, "parent running")), cx);
    interact(window, cx, |window, cx| window.input("unsent", cx));
    interact(window, cx, |window, cx| window.click("edit-prompt", cx));
    interact(window, cx, |window, cx| {
        assert!(window.find("prompt-editing-badge").visible());
        assert_eq!(window.find("side-send").label(), Some("Resend"));
        let input = view.read(cx).side_ui.input.as_ref().unwrap();
        assert_eq!(input.read(cx).value().as_ref(), "question");
        assert!(input.focus_handle(cx).is_focused(window));
        window.press("escape", cx);
    });
    controller.read_with(cx, |c, _| {
        assert_eq!(c.model().side_chats[0].draft, "unsent");
        assert!(c.model().root.is_busy());
    });
    interact(window, cx, |window, cx| window.click("edit-prompt", cx));
    interact(window, cx, |window, cx| {
        assert!(window.find("prompt-editing-badge").visible());
        window.input(" revised", cx);
    });
    controller.read_with(cx, |c, _| {
        let pane = &c.model().side_chats[0];
        assert_eq!(pane.draft, "question revised");
        assert!(pane.can_begin_edit());
    });
    interact(window, cx, |window, cx| window.press("enter", cx));
    let expected = SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Edit {
        id,
        prompt_ordinal: 0,
        text: "question revised".into(),
    }));
    assert_eq!(receiver.try_recv().unwrap(), expected);
    controller.update(cx, |c, cx| {
        c.update_side_draft(id, "locked".into(), cx);
        c.submit_side_chat(id, cx);
        assert!(c.image_attachment_target(Some(id)).is_none());
        let pane = &c.model().side_chats[0];
        assert!(pane.edit.is_awaiting_acceptance());
        assert_eq!(pane.draft, "question revised");
        assert_eq!(pane.model.conversation.history().len(), 2);
        assert!(pane.queue.is_empty());
    });
    assert!(receiver.try_recv().is_err());
    event(
        &controller,
        E::SideChat(SideChatEvent::SubmitRejected {
            id,
            error: "busy".into(),
        }),
        cx,
    );
    interact(window, cx, |window, cx| window.click("side-send", cx));
    assert_eq!(receiver.try_recv().unwrap(), expected);
    event(&controller, side_turn(id, start(3, "question revised")), cx);
    controller.read_with(cx, |c, _| {
        let pane = &c.model().side_chats[0];
        assert!(pane.edit.is_none() && pane.draft_is_empty() && pane.is_queue_mode());
        assert_eq!(pane.descriptor.turn_count, 1);
        assert_eq!(pane.model.conversation.history().len(), 1);
        assert!(c.model().root.is_busy());
    });
}

fn pixel() -> PromptImage {
    PromptImage::from_rgba(1, 1, &[40, 70, 90, 255]).unwrap()
}

fn request(receiver: &mut Receiver) -> (String, zevria_content::UserPrompt) {
    let SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Create {
        request_id,
        initial_prompt: Some(prompt),
        ..
    })) = receiver.try_recv().unwrap()
    else {
        panic!("expected a Side Chat creation");
    };
    (request_id, prompt)
}

#[test]
fn side_chat_layout_keeps_normal_drags_in_the_same_mode_and_expansion_at_least_as_wide() {
    for (main, width, overlay, max_drag, expanded_width) in [
        (720., 420., true, 720., 633.6),
        (800., 360., false, 360., 704.),
        (820., 380., false, 380., 721.6),
        (860., 420., false, 420., 756.8),
        (984., 420., false, 544., 865.92),
        (1184., 473.6, false, 744., 880.),
        (1664., 600., false, 880., 880.),
    ] {
        let normal = compute_side_chat_layout(main, None, None, false);
        assert_eq!((normal.min_drag, normal.max_drag), (360., max_drag));
        assert_eq!(normal.expanded_max_drag, main);
        assert!((normal.min_drag..=normal.max_drag).contains(&normal.width));
        assert!((normal.width - width).abs() < 0.001, "{main}: {normal:?}");
        assert_eq!(normal.overlay, overlay, "{main}: {normal:?}");

        let expanded = compute_side_chat_layout(main, None, None, true);
        assert_eq!(expanded.max_drag, main);
        assert!(
            (expanded.width - expanded_width).abs() < 0.001,
            "{main}: {expanded:?}"
        );
        assert_eq!(normal.expanded_width, expanded.width);
        assert!(expanded.overlay, "{main}: {expanded:?}");
        assert!(expanded.can_expand(true));

        for (saved, clamped) in [(200., 360.), (1000., max_drag)] {
            let custom = compute_side_chat_layout(main, Some(saved), None, false);
            assert_eq!((custom.width, custom.overlay), (clamped, overlay));
            assert!(compute_side_chat_layout(main, Some(saved), None, true).width >= custom.width);
        }
    }
    // Docked expansion is useful even when the panel does not get wider.
    let capped = compute_side_chat_layout(1664., Some(880.), None, false);
    assert!(!capped.overlay);
    assert_eq!(capped.expanded_width, capped.width);
    assert!(capped.can_expand(false));

    // Normal overlays can expand only when they have at least 16px to gain.
    for (width, can_expand) in [(704., true), (705., false)] {
        let normal = compute_side_chat_layout(720., Some(width), Some(720.), false);
        assert!(normal.overlay);
        assert_eq!(normal.can_expand(false), can_expand, "{width}: {normal:?}");
    }

    // A wide custom overlay must not shrink to the usual 88% on expansion.
    assert_eq!(
        compute_side_chat_layout(720., Some(700.), None, true).width,
        700.
    );
    assert_eq!(
        compute_side_chat_layout(300., None, None, false).width,
        300.
    );
    assert_eq!(
        compute_side_chat_layout(-1., Some(500.), None, true).width,
        0.
    );
}

#[test]
fn side_chat_expanded_custom_width_clamps_to_main_width_and_falls_back_when_narrow() {
    for (main, saved, width) in [
        (984., 340., 360.),
        (984., 480., 480.),
        (984., 544., 544.), // Exactly 440px would remain if docked.
        (984., 545., 545.),
        (984., 900., 900.),
        (984., 1200., 984.),
        (1664., 480., 480.),
        (1664., 880., 880.),
        (1664., 1000., 1000.),
        (300., 200., 300.),
        (-1., 600., 0.),
    ] {
        let expanded = compute_side_chat_layout(main, Some(500.), Some(saved), true);
        assert_eq!(expanded.width, width, "{main}, {saved}");
        assert!(expanded.overlay, "{main}, {saved}: {expanded:?}");
    }

    let normal = |saved| compute_side_chat_layout(984., Some(500.), saved, false);
    assert_eq!(
        normal(Some(515.)).expanded_width,
        normal(None).expanded_width
    );
    assert_eq!(normal(Some(516.)).expanded_width, 516.);
    assert_eq!(normal(Some(1200.)).expanded_width, 984.);

    // A saved width that would widen the panel before clamping may not after clamping.
    let narrow = compute_side_chat_layout(720., Some(710.), Some(740.), false);
    assert_eq!(narrow.expanded_width, 710.);
}

#[track_caller]
fn assert_side_chat_width(window: &NativeWindow, expected: f32) {
    let bounds = window.find("side-chat-panel").bounds();
    let width = f32::from(bounds.size.width);
    assert!(
        (width - expected).abs() < 1.,
        "expected {expected}px, got {bounds:?}"
    );
    assert!(bounds.origin.x >= px(0.));
    assert_eq!(bounds.right(), window.viewport_size().width);
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct MainSessionLayout {
    status_bar: Bounds<Pixels>,
    composer_column: Bounds<Pixels>,
    compact: bool,
}

impl MainSessionLayout {
    fn capture(window: &NativeWindow, view: &Entity<DesktopWindow>, cx: &App) -> Self {
        Self {
            status_bar: window.find("status-bar").bounds(),
            composer_column: window.find("composer-column").bounds(),
            compact: view.read(cx).compact,
        }
    }
}

#[track_caller]
fn assert_expanded_side_chat(
    window: &NativeWindow,
    view: &Entity<DesktopWindow>,
    cx: &App,
    baseline: MainSessionLayout,
) {
    let side = &view.read(cx).side_ui;
    assert!(side.expanded && side.layout.overlay, "{:#?}", side.layout);
    assert_eq!(
        MainSessionLayout::capture(window, view, cx),
        baseline,
        "main session changed with Side Chat expanded to {}px",
        side.layout.width
    );
}

enum DragLayout {
    Docked,
    Overlay,
    Expanded(MainSessionLayout),
}

#[track_caller]
fn drag_side_chat(
    window: &mut NativeWindow,
    view: &Entity<DesktopWindow>,
    cx: &mut App,
    moves: &[(f32, f32)],
    layout: DragLayout,
) {
    let start = window.find("side-chat-resize").bounds().center();
    let button = MouseButton::Left;
    let modifiers = window.modifiers();
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button,
            position: start,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    window.render_frame(cx);
    let mut position = start;
    for &(delta, expected) in moves {
        position.x = start.x + px(delta);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(button),
                modifiers,
            }),
            cx,
        );
        window.render_frame(cx);
        assert_side_chat_width(window, expected);
        match layout {
            DragLayout::Docked => assert!(!view.read(cx).side_ui.layout.overlay, "at {expected}px"),
            DragLayout::Overlay => assert!(view.read(cx).side_ui.layout.overlay, "at {expected}px"),
            DragLayout::Expanded(baseline) => assert_expanded_side_chat(window, view, cx, baseline),
        }
    }
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        }),
        cx,
    );
    window.render_frame(cx);
}

#[gpui_kit::test]
fn running_failed_and_idle_tabs_use_icons_and_clean_accessible_titles(cx: &mut TestAppContext) {
    use gpui_kit::assets::IconName;

    let (window, _, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let running = SideChatId::random();
    let failed = SideChatId::random();
    let idle = SideChatId::random();
    for (id, awaiting_initial_turn) in [(running, true), (failed, false), (idle, false)] {
        event(
            &controller,
            created(id, id.short(), awaiting_initial_turn),
            cx,
        );
    }
    event(
        &controller,
        E::SideChat(SideChatEvent::Status {
            id: failed,
            status: SideChatStatus::Failed,
        }),
        cx,
    );
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        let texts = test_support::texts(window);
        for (id, state) in [(running, "running"), (failed, "failed"), (idle, "idle")] {
            let tab = window.find(format!("side-tab-{id}"));
            let label = format!("Parser investigation ({}), {state}", id.short());
            assert!(tab.label().is_some_and(|name| name.starts_with(&label)));
            let titles: Vec<_> = texts
                .iter()
                .filter(|text| text.visible() && text.path().starts_with(tab.path()))
                .map(|text| text.text())
                .collect();
            assert_eq!(titles, ["Parser investigation"]);
        }
        assert!(
            window
                .within("status-side-chat")
                .find("panel-chip-active")
                .visible()
        );
        assert!(
            window
                .within(format!("side-tab-{running}"))
                .find("side-tab-active")
                .visible()
        );
        // Running markers are static dots; failed and idle keep their distinct SVGs.
        for (icon, count) in [
            (IconName::LoaderCircle, 0),
            (IconName::CircleX, 1),
            (IconName::Circle, 1),
        ] {
            let path = icon.path();
            assert_eq!(
                paths
                    .borrow()
                    .iter()
                    .filter(|p| p.as_str() == path.as_ref())
                    .count(),
                count,
                "{path}"
            );
        }
        assert_no_legacy_indicators(window);
    });
}

#[gpui_kit::test]
fn side_chat_resize_tracks_the_first_move_clamps_and_double_clicks_to_reset(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    for (viewport, height, default, max_drag) in
        [(1240., 840., 420., 544.), (1920., 1080., 600., 880.)]
    {
        let (window, view, controller, _) = setup_at_size(cx, viewport, height);
        event(
            &controller,
            created(SideChatId::random(), "new side".into(), false),
            cx,
        );
        interact(window, cx, |window, cx| {
            assert_side_chat_width(window, default);
            // The first move already crosses the drag threshold and leaves the handle;
            // the subsequent move crosses into the sidebar and must still be delivered.
            drag_side_chat(
                window,
                &view,
                cx,
                &[
                    (-24., default + 24.),
                    (100. - (viewport - default), max_drag),
                ],
                DragLayout::Docked,
            );
            assert_eq!(view.read(cx).side_ui.custom_width, Some(max_drag));
            if viewport == 1920. {
                assert_ne!(window.find("side-chat-expand").disabled(), Some(true));
            }
            drag_side_chat(
                window,
                &view,
                cx,
                &[(max_drag - 340., 360.)],
                DragLayout::Docked,
            );
            assert_eq!(view.read(cx).side_ui.custom_width, Some(360.));
            window.double_click("side-chat-resize", cx);
            assert_side_chat_width(window, default);
            assert_eq!(view.read(cx).side_ui.custom_width, None);
        });
    }
}

#[gpui_kit::test]
fn side_chat_expand_and_escape_restore_custom_width_before_closing(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, view, controller, mut receiver) = setup(cx);
    let id = SideChatId::random();
    event(&controller, created(id, "new side".into(), false), cx);
    interact(window, cx, |window, cx| {
        drag_side_chat(window, &view, cx, &[(-80., 500.)], DragLayout::Docked);
        assert_eq!(
            window.find("side-chat-expand").label(),
            Some("Expand Side Chat")
        );
        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 865.92);
        let desktop = view.read(cx);
        assert!(desktop.side_ui.expanded && desktop.side_ui.layout.overlay);
        assert!(!desktop.plan_overlay);
        assert!(window.try_find("side-chat-resize").is_some());
        assert_eq!(
            window.find("side-chat-expand").label(),
            Some("Restore Side Chat width")
        );

        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 500.);
        assert!(window.try_find("side-chat-resize").is_some());
        window.click("side-chat-expand", cx);
    });
    cx.dispatch_action(window.into(), actions::Cancel);
    interact(window, cx, |window, cx| {
        assert_side_chat_width(window, 500.);
        assert!(!view.read(cx).side_ui.expanded);
        assert!(window.try_find("side-chat-resize").is_some());
    });
    cx.dispatch_action(window.into(), actions::Cancel);
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Discard { id }))
    );
    interact(window, cx, |window, cx| {
        assert!(window.try_find("side-chat-panel").is_none());
        assert!(window.try_find("status-side-chat").is_none());
        window.click("open-side-chat", cx);
    });
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Create {
            initial_prompt: None,
            ..
        }))
    ));
    interact(window, cx, |window, cx| {
        assert_side_chat_width(window, 500.);
        assert!(!view.read(cx).side_ui.expanded);
        assert_eq!(view.read(cx).side_ui.custom_width, Some(500.));
    });
}

#[gpui_kit::test]
fn side_chat_resizes_and_resets_while_expanded_independently_of_normal_width(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, view, controller, _receiver) = setup(cx);
    let (with_sidebar, without_sidebar) = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let with_sidebar = MainSessionLayout::capture(window, &view, cx);
            window.click("toggle-sidebar", cx);
            let without_sidebar = MainSessionLayout::capture(window, &view, cx);
            window.click("toggle-sidebar", cx);
            (with_sidebar, without_sidebar)
        })
        .unwrap();
    assert_eq!(with_sidebar.status_bar.size.width, px(984.));
    assert_eq!(without_sidebar.status_bar.size.width, px(1240.));

    event(
        &controller,
        created(SideChatId::random(), "new side".into(), false),
        cx,
    );
    interact(window, cx, |window, cx| {
        drag_side_chat(window, &view, cx, &[(-80., 500.)], DragLayout::Docked);
        let docked = MainSessionLayout::capture(window, &view, cx);
        assert_eq!(docked.status_bar.size.width, px(484.));
        assert!(docked.composer_column.size.width < with_sidebar.composer_column.size.width);
        assert!(docked.compact);
        assert!(!with_sidebar.compact);

        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 865.92);
        assert_expanded_side_chat(window, &view, cx, with_sidebar);
        assert!(window.try_find("side-chat-resize").is_some());

        drag_side_chat(
            window,
            &view,
            cx,
            &[(-200., 984.)],
            DragLayout::Expanded(with_sidebar),
        );
        assert_eq!(window.find("side-chat-panel").bounds().origin.x, px(256.));
        let side = &view.read(cx).side_ui;
        assert_eq!(side.expanded_custom_width, Some(984.));
        assert_eq!(side.custom_width, Some(500.));

        // Cross the normal docking threshold without moving the main session.
        drag_side_chat(
            window,
            &view,
            cx,
            &[(284., 700.), (504., 480.)],
            DragLayout::Expanded(with_sidebar),
        );
        let side = &view.read(cx).side_ui;
        assert_eq!(side.expanded_custom_width, Some(480.));
        assert_eq!(side.custom_width, Some(500.));

        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 500.);
        assert_eq!(MainSessionLayout::capture(window, &view, cx), docked);
        assert_eq!(view.read(cx).side_ui.expanded_custom_width, Some(480.));
        assert_ne!(window.find("side-chat-expand").disabled(), Some(true));
        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 865.92);
        assert_expanded_side_chat(window, &view, cx, with_sidebar);
        assert_eq!(view.read(cx).side_ui.expanded_custom_width, None);
        drag_side_chat(
            window,
            &view,
            cx,
            &[(865.92 - 720., 720.)],
            DragLayout::Expanded(with_sidebar),
        );
    });
    cx.dispatch_action(window.into(), actions::Cancel);
    interact(window, cx, |window, cx| {
        assert_side_chat_width(window, 500.);
        assert!(!view.read(cx).side_ui.expanded);
        assert_eq!(view.read(cx).side_ui.expanded_custom_width, Some(720.));
        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 720.);
        assert_expanded_side_chat(window, &view, cx, with_sidebar);
        window.double_click("side-chat-resize", cx);
        assert_side_chat_width(window, 865.92);
        assert_expanded_side_chat(window, &view, cx, with_sidebar);
        let side = &view.read(cx).side_ui;
        assert_eq!(side.expanded_custom_width, None);
        assert_eq!(side.custom_width, Some(500.));

        drag_side_chat(
            window,
            &view,
            cx,
            &[(865.92 - 760., 760.)],
            DragLayout::Expanded(with_sidebar),
        );
        window.click("side-chat-close", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(window.try_find("side-chat-panel").is_none());
        assert_eq!(MainSessionLayout::capture(window, &view, cx), with_sidebar);
        window.click("open-side-chat", cx);
    });
    interact(window, cx, |window, cx| {
        assert_side_chat_width(window, 500.);
        assert!(!view.read(cx).side_ui.expanded);
        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 760.);
        assert_expanded_side_chat(window, &view, cx, with_sidebar);
        // The reopened empty panel has no composer to route the key action through.
        let focus = view.read(cx).window_focus.clone();
        window.focus(&focus, cx);
    });

    cx.dispatch_action(window.into(), actions::ToggleSidebar);
    interact(window, cx, |window, cx| {
        assert_expanded_side_chat(window, &view, cx, without_sidebar);
        drag_side_chat(
            window,
            &view,
            cx,
            &[(-482., 1240.)],
            DragLayout::Expanded(without_sidebar),
        );
        assert_eq!(window.find("side-chat-panel").bounds().origin.x, px(0.));
    });
    cx.dispatch_action(window.into(), actions::ToggleSidebar);
    interact(window, cx, |window, cx| {
        assert_side_chat_width(window, 984.);
        assert_expanded_side_chat(window, &view, cx, with_sidebar);
        assert_eq!(window.find("side-chat-panel").bounds().origin.x, px(256.));
        assert_eq!(view.read(cx).side_ui.expanded_custom_width, Some(1240.));

        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 500.);
        window.double_click("side-chat-resize", cx);
        assert_side_chat_width(window, 420.);
        let side = &view.read(cx).side_ui;
        assert_eq!(side.custom_width, None);
        assert_eq!(side.expanded_custom_width, Some(1240.));
    });
}

#[gpui_kit::test]
fn wide_expanded_side_chat_resizes_past_default_cap_and_updates_expand_availability(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, view, controller, _) = setup_at_size(cx, 1920., 1080.);
    let baseline = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            MainSessionLayout::capture(window, &view, cx)
        })
        .unwrap();
    assert_eq!(baseline.status_bar.size.width, px(1664.));
    assert!(!baseline.compact);

    event(
        &controller,
        created(SideChatId::random(), "new side".into(), false),
        cx,
    );
    interact(window, cx, |window, cx| {
        assert_side_chat_width(window, 600.);
        assert_eq!(window.find("status-bar").bounds().size.width, px(1064.));
        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 880.);
        assert_expanded_side_chat(window, &view, cx, baseline);

        drag_side_chat(
            window,
            &view,
            cx,
            &[(-420., 1300.), (-940., 1664.)],
            DragLayout::Expanded(baseline),
        );
        assert_eq!(window.find("side-chat-panel").bounds().origin.x, px(256.));
        drag_side_chat(
            window,
            &view,
            cx,
            &[(664., 1000.)],
            DragLayout::Expanded(baseline),
        );
        assert_eq!(view.read(cx).side_ui.expanded_custom_width, Some(1000.));

        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 600.);
        drag_side_chat(window, &view, cx, &[(-280., 880.)], DragLayout::Docked);
        let docked = MainSessionLayout::capture(window, &view, cx);
        assert_eq!(docked.status_bar.size.width, px(784.));
        assert_ne!(window.find("side-chat-expand").disabled(), Some(true));
        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 1000.);
        assert_expanded_side_chat(window, &view, cx, baseline);
        window.double_click("side-chat-resize", cx);
        assert_side_chat_width(window, 880.);
        assert_expanded_side_chat(window, &view, cx, baseline);
        let side = &view.read(cx).side_ui;
        assert_eq!(side.expanded_custom_width, None);
        assert_eq!(side.custom_width, Some(880.));

        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 880.);
        assert!(!view.read(cx).side_ui.layout.overlay);
        assert_eq!(MainSessionLayout::capture(window, &view, cx), docked);
        assert_ne!(window.find("side-chat-expand").disabled(), Some(true));
        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 880.);
        assert_expanded_side_chat(window, &view, cx, baseline);
    });
}

#[gpui_kit::test]
fn minimum_window_side_chat_stays_inside_the_viewport_and_resets_on_close(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, view, controller, _) = setup_at_size(cx, 720., 520.);
    // No selected chat: this uses window-level Cancel and the early return in sync_side_chat.
    controller.update(cx, |c, cx| {
        assert!(c.active_mut().unwrap().model.open_side_chat(None));
        cx.notify();
    });
    interact(window, cx, |window, cx| {
        assert_side_chat_width(window, 420.);
        assert!(view.read(cx).side_ui.layout.overlay);
        window.click("side-chat-expand", cx);
        assert_side_chat_width(window, 633.6);
        assert!(view.read(cx).side_ui.layout.overlay);
        let focus = view.read(cx).window_focus.clone();
        window.focus(&focus, cx);
    });
    cx.dispatch_action(window.into(), actions::Cancel);
    interact(window, cx, |window, cx| {
        assert_side_chat_width(window, 420.);
        drag_side_chat(window, &view, cx, &[(-80., 500.)], DragLayout::Overlay);
        window.click("side-chat-expand", cx);
        assert!(view.read(cx).side_ui.expanded);
        window.click("side-chat-close", cx);
    });
    assert!(view.read_with(cx, |view, _| !view.side_ui.expanded));
    controller.update(cx, |c, cx| {
        assert!(c.active_mut().unwrap().model.open_side_chat(None));
        cx.notify();
    });
    interact(window, cx, |window, cx| {
        assert_side_chat_width(window, 500.);
        assert!(view.read(cx).side_ui.layout.overlay);
        assert_eq!(view.read(cx).side_ui.custom_width, Some(500.));
        assert!(window.try_find("side-chat-resize").is_some());

        drag_side_chat(window, &view, cx, &[(-205., 705.)], DragLayout::Overlay);
        assert_eq!(window.find("side-chat-expand").disabled(), Some(true));
    });
}

#[gpui_kit::test]
fn image_chooser_captures_input_and_failed_side_creation_retains_the_attached_draft(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, mut receiver) = setup(cx);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pixel.png");
    std::fs::write(&path, pixel().encoded_bytes()).unwrap();
    let draft = "/side What does this image show?";
    controller.update(cx, |c, cx| c.edit_draft(draft.into(), cx));
    cx.run_until_parked();
    interact(window, cx, |window, cx| window.click("attach-image", cx));
    assert!(cx.did_prompt_for_paths());
    controller.update(cx, |c, cx| {
        assert!(c.capturing_dialog());
        c.submit(cx);
    });
    assert!(receiver.try_recv().is_err());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple && !options.directories);
        Some(vec![path])
    });
    cx.run_until_parked();
    controller.update(cx, |c, cx| {
        assert!(!c.capturing_dialog());
        assert_eq!(c.active_mut().unwrap().draft_images.len(), 1);
        c.submit(cx);
        c.submit(cx); // A duplicate must not launch a second fork.
    });
    let (request_id, prompt) = request(&mut receiver);
    assert_eq!(prompt.text_projection(), "What does this image show?");
    assert_eq!(prompt.images().count(), 1);
    assert!(receiver.try_recv().is_err());
    assert_composer(&view, draft, cx);

    event(
        &controller,
        E::SideChat(SideChatEvent::CreateFailed {
            request_id,
            error: "fixture failure".into(),
        }),
        cx,
    );
    assert_composer(&view, draft, cx);
    controller.update(cx, |c, cx| {
        assert_eq!(c.active_mut().unwrap().draft_images.len(), 1);
        c.submit(cx);
    });
    let (retry, retried) = request(&mut receiver);
    assert_eq!(retried, prompt);
    event(
        &controller,
        created(SideChatId::random(), "unrelated".into(), false),
        cx,
    );
    assert_composer(&view, draft, cx);
    event(&controller, created(SideChatId::random(), retry, true), cx);
    assert_composer(&view, "", cx);
    controller.read_with(cx, |c, _| {
        assert!(c.active().unwrap().draft_images.is_empty())
    });
}

#[gpui_kit::test]
fn side_live_activity_stays_above_its_composer_until_the_turn_finishes(cx: &mut TestAppContext) {
    use zevria_content::AssistantStreamSnapshot;
    use zevria_foundation::message::{AssistantContent, Reasoning};
    use zevria_session_api::{SessionStreamBatch, SessionStreamState, SessionUpdate};

    let (window, _, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let id = SideChatId::random();
    let turn_id = TurnId::new(1);
    event(&controller, created(id, "new side".into(), true), cx);
    event(
        &controller,
        side_turn(
            id,
            TurnEvent::Started {
                turn_id,
                message: Message::user("Explain the parser"),
                mode: SessionMode::Build,
                selections: Default::default(),
                references: vec![],
            },
        ),
        cx,
    );
    event(
        &controller,
        side_turn(id, TurnEvent::ModelCallStarted { turn_id, call: 1 }),
        cx,
    );
    let strip = "side-turn-live-activity";
    let mut initial = None;
    let mut assert_frame = |label, cx: &mut TestAppContext| {
        paths.borrow_mut().clear();
        interact(window, cx, |window, _| {
            let bounds = assert_live_activity(window, strip, label);
            assert_eq!(bounds, *initial.get_or_insert(bounds));
            let panel = window.find("side-composer-panel").bounds();
            let editor = window.find("side-composer-editor").bounds();
            let attach = window.find("side-attach-image");
            let stop = window.find("side-stop");
            let queue = window.find("side-send");
            assert_eq!(bounds.bottom() + px(8.), panel.top());
            assert_eq!(panel.size.height, px(81.));
            assert_eq!(
                panel.bottom() + px(12.),
                window.find("side-chat-panel").bounds().bottom()
            );
            assert_eq!(editor.size.height, px(29.));
            assert_eq!(editor.top(), panel.top() + px(9.));
            assert_eq!(stop.bounds().top(), editor.bottom() + px(4.));
            assert_eq!(stop.bounds().size.height, px(30.));
            assert_eq!(queue.bounds().size.height, px(30.));
            assert!(stop.bounds().size.width >= px(75.));
            assert_eq!(stop.bounds().right() + px(6.), queue.bounds().left());
            assert_eq!(queue.bounds().right(), panel.right() - px(11.));
            assert_eq!(stop.label(), Some("Stop Side Chat turn"));
            assert_eq!(queue.label(), Some("Queue"));
            assert_eq!(queue.disabled(), Some(true));
            assert!(window.try_find("turn-live-activity").is_none());
            assert_eq!(attach.bounds().left(), panel.left() + px(11.));
            assert_ne!(attach.disabled(), Some(true));
            assert!(
                window
                    .within("status-side-chat")
                    .find("panel-chip-active")
                    .visible()
            );
            assert_eq!(spinner_count(&paths), 1);
        });
    };
    assert_frame("Waiting for the model", cx);
    for (label, message) in [
        (
            "Thinking",
            Message::from(vec![AssistantContent::Reasoning(Reasoning::new(
                "Trace the parser",
            ))]),
        ),
        (
            "Writing",
            Message::assistant("The parser skips blank lines."),
        ),
    ] {
        event(
            &controller,
            SessionUpdate::Streams(SessionStreamBatch {
                side_chats: [(
                    id,
                    SessionStreamState::new(
                        turn_id,
                        AssistantStreamSnapshot {
                            message: Some(message),
                            attempt: None,
                        },
                    ),
                )]
                .into(),
                ..Default::default()
            }),
            cx,
        );
        assert_frame(label, cx);
    }
    event(
        &controller,
        side_turn(
            id,
            TurnEvent::Completed {
                turn_id,
                message: Message::assistant("The parser skips blank lines."),
                attempt_id: None,
            },
        ),
        cx,
    );
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert!(window.try_find(strip).is_none());
        assert!(window.find("side-composer-panel").visible());
        let chip = window.find("status-side-chat");
        assert_eq!(chip.label(), Some("Hide side chat: Side Chat 1"));
        assert!(
            window
                .within("status-side-chat")
                .try_find("panel-chip-active")
                .is_none()
        );
        assert_eq!(spinner_count(&paths), 0);
    });
}

#[gpui_kit::test]
fn side_answer_actions_and_reference_preview_are_available_only_in_the_correct_pane(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, mut receiver) = setup(cx);
    let id = SideChatId::random();
    event(&controller, created(id, "new side".into(), true), cx);
    let turn_id = TurnId::new(1);
    event(
        &controller,
        side_turn(
            id,
            TurnEvent::Started {
                turn_id,
                message: Message::user("What does the parser do?"),
                mode: SessionMode::Build,
                selections: Default::default(),
                references: Vec::new(),
            },
        ),
        cx,
    );
    event(
        &controller,
        side_turn(id, TurnEvent::ModelCallStarted { turn_id, call: 1 }),
        cx,
    );
    event(
        &controller,
        side_turn(
            id,
            TurnEvent::Intermediate {
                turn_id,
                message: Message::assistant("Inspecting the parser first."),
                attempt_id: None,
            },
        ),
        cx,
    );
    interact(window, cx, |window, _| {
        assert!(window.try_find("quote-side-answer").is_none())
    });
    event(
        &controller,
        side_turn(id, TurnEvent::ModelCallStarted { turn_id, call: 2 }),
        cx,
    );
    event(
        &controller,
        side_turn(
            id,
            TurnEvent::Completed {
                turn_id,
                message: Message::assistant("The parser skips blank lines."),
                attempt_id: None,
            },
        ),
        cx,
    );
    interact(window, cx, |window, cx| {
        let quote = window.find("quote-side-answer");
        let reference = window.find("reference-side-answer");
        let footer = ElementId::from("answer-footer");
        assert_eq!(quote.label(), Some("Quote in main"));
        assert!(quote.path().contains(&footer) && reference.path().contains(&footer));
        assert!(quote.bounds().right() <= reference.bounds().left());
        window.click("reference-side-answer", cx);
    });
    let token = format!("@side:{}#1 ", id.short());
    assert_composer(&view, &token, cx);
    controller.update(cx, |c, cx| {
        assert!(
            c.active_mut()
                .unwrap()
                .model
                .root
                .conversation
                .history()
                .is_empty()
        );
        c.close_side_chat_panel(cx);
        c.submit(cx);
    });
    let SessionCommand::Turn(TurnCommand::Submit {
        text, references, ..
    }) = receiver.try_recv().unwrap()
    else {
        panic!("expected referenced root submission");
    };
    assert_eq!(references.len(), 1);
    assert_eq!(references[0].excerpt, "The parser skips blank lines.");
    interact(window, cx, |window, _| {
        assert!(window.try_find(("side-reference-chip", 0usize)).is_some())
    });
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            selections: Default::default(),
            turn_id,
            message: text.to_message(),
            mode: SessionMode::Build,
            references,
        }),
        cx,
    );
    interact(window, cx, |window, cx| {
        assert!(window.try_find(("side-reference-chip", 0usize)).is_some());
        window.click(("side-reference-chip", 0usize), cx);
        assert!(
            window
                .try_find(("side-reference-excerpt", 0usize))
                .is_some()
        );
        window.click(("copy-side-reference", 0usize), cx);
        assert_eq!(
            window.find(("copy-side-reference", 0usize)).label(),
            Some("Copied")
        );
    });
}

#[gpui_kit::test]
fn side_chat_image_results_belong_to_one_draft_across_recall_switch_cancel_and_accept(
    cx: &mut TestAppContext,
) {
    let (_, _, controller, mut receiver) = setup(cx);
    let id = SideChatId::random();
    event(&controller, created(id, "side".into(), false), cx);
    let start = |n, text: &str| {
        side_turn(
            id,
            TurnEvent::Started {
                turn_id: TurnId::new(n),
                mode: SessionMode::Build,
                message: Message::user(text),
                selections: Default::default(),
                references: vec![],
            },
        )
    };
    for (n, text) in [(1, "A"), (2, "B")] {
        event(&controller, start(n, text), cx);
        event(
            &controller,
            side_turn(
                id,
                TurnEvent::Completed {
                    turn_id: TurnId::new(n),
                    message: Message::assistant("reply"),
                    attempt_id: None,
                },
            ),
            cx,
        );
    }
    controller.update(cx, |c, cx| {
        let slot = c.active_slot_id().unwrap();
        let history = &c.model().side_chats[0].model.conversation;
        let source = |index| {
            (
                index,
                history
                    .selection_identity(history.message_recall_selection(index).unwrap())
                    .unwrap(),
            )
        };
        let (a, b) = (source(0), source(2));
        c.update_side_draft(id, "original".into(), cx);
        let original = c.image_attachment_target(Some(id)).unwrap();
        assert!(c.recall_side_prompt(slot, id, a, cx));
        c.finish_image_attachment(original, Ok(vec![pixel()]), cx);
        assert!(c.model().side_chats[0].draft_images.is_empty());
        let first = c.image_attachment_target(Some(id)).unwrap();
        assert!(c.recall_side_prompt(slot, id, b, cx));
        c.finish_image_attachment(first, Ok(vec![pixel()]), cx);
        c.finish_image_attachment(first, Err("stale error".into()), cx);
        assert!(c.model().side_chats[0].draft_images.is_empty());
        assert!(c.model().side_chats[0].error.is_none());
        let second = c.image_attachment_target(Some(id)).unwrap();
        assert!(c.cancel_side_recall(slot, id, cx));
        c.finish_image_attachment(second, Ok(vec![pixel()]), cx);
        assert_eq!(c.model().side_chats[0].draft, "original");
        assert!(c.model().side_chats[0].draft_images.is_empty());
        assert!(c.recall_side_prompt(slot, id, a, cx));
        let current = c.image_attachment_target(Some(id)).unwrap();
        c.update_side_draft(id, "revised A".into(), cx);
        c.finish_image_attachment(first, Ok(vec![pixel()]), cx);
        c.finish_image_attachment(current, Ok(vec![pixel()]), cx);
        assert_eq!(c.model().side_chats[0].draft_images, [pixel()]);
        let late = c.image_attachment_target(Some(id)).unwrap();
        c.submit_side_chat(id, cx);
        assert!(matches!(
            receiver.try_recv(),
            Ok(SessionCommand::Control(ControlCommand::SideChat(
                SideChatCommand::Edit { .. }
            )))
        ));
        c.fixture_event(start(3, "revised A"), cx);
        c.finish_image_attachment(late, Ok(vec![pixel()]), cx);
        assert!(c.model().side_chats[0].draft_is_empty());
    });
}

#[gpui_kit::test]
fn only_current_editable_composers_receive_image_results(cx: &mut TestAppContext) {
    let (_, _, controller, _) = setup(cx);
    let id = SideChatId::random();
    controller.update(cx, |c, cx| {
        let stale = c.image_attachment_target(None).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let next = c.fixture_add_slot("/tmp".into(), tx, cx);
        assert!(c.activate_slot(next, cx));
        c.set_capturing_dialog(true, cx);
        assert!(!c.finish_image_dialog(stale, cx));
        assert!(
            !c.capturing_dialog(),
            "even a stale picker dismissal releases capture"
        );
        c.fixture_event(created(id, "new side".into(), false), cx);
        let target = c.begin_image_dialog(Some(id), cx).unwrap();
        c.update_side_draft(id, "blocked behind dialog".into(), cx);
        assert!(c.model().side_chats[0].draft.is_empty());
        c.finish_image_attachment(target, Ok(vec![pixel()]), cx);
        assert!(c.model().side_chats[0].draft_images.is_empty());
        assert!(c.finish_image_dialog(target, cx));
        c.finish_image_attachment(stale, Ok(vec![pixel()]), cx);
        c.finish_image_attachment(stale, Err("stale picker error".into()), cx);
        assert!(c.active_mut().unwrap().draft_images.is_empty());
        assert!(
            c.active_mut()
                .unwrap()
                .model
                .root
                .conversation
                .history()
                .is_empty()
        );

        c.active_mut().unwrap().model.side_chats[0].error =
            Some("previous attachment failed".into());
        c.finish_image_attachment(target, Ok(vec![pixel()]), cx);
        assert_eq!(
            c.active_mut().unwrap().model.side_chats[0]
                .draft_images
                .len(),
            1
        );
        assert!(c.active_mut().unwrap().model.side_chats[0].error.is_none());
        assert!(c.active_mut().unwrap().draft_images.is_empty());
        let second = c.begin_image_dialog(Some(id), cx).unwrap();
        c.remove_side_image(id, 0, cx);
        assert_eq!(
            c.active_mut().unwrap().model.side_chats[0]
                .draft_images
                .len(),
            1
        );
        assert!(c.finish_image_dialog(second, cx));
        c.remove_side_image(id, 0, cx);
        assert!(
            c.active_mut().unwrap().model.side_chats[0]
                .draft_images
                .is_empty()
        );
    });
}

#[gpui_kit::test]
fn desktop_discards_empty_side_chat_on_close_switch_and_cancel_while_preserving_drafts(
    cx: &mut TestAppContext,
) {
    let (window, _, controller, mut receiver) = setup(cx);

    // 1. Open an empty Side Chat (with quoted excerpt) and close via Close button -> discarded.
    let quoted_id = SideChatId::random();
    event(
        &controller,
        E::SideChat(SideChatEvent::Created {
            request_id: "quoted".into(),
            descriptor: Box::new(SideChatDescriptor {
                id: quoted_id,
                short_id: quoted_id.short(),
                title: "Selected line".into(),
                forked_mode: SessionMode::Build,
                forked_profile: ModelProfileRef::new("fixture", "model"),
                forked_reasoning: ReasoningLevel::Medium,
                forked_service_tier: None,
                inherited_turn_count: 1,
                turn_count: 0,
                status: SideChatStatus::Idle,
            }),
            quoted_excerpt: Some("Selected line".into()),
            awaiting_initial_turn: false,
        }),
        cx,
    );
    interact(window, cx, |window, cx| {
        assert!(window.try_find("status-side-chat").is_some());
        window.click("side-chat-close", cx);
    });
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Discard {
            id: quoted_id
        }))
    );
    controller.read_with(cx, |c, _| {
        assert!(c.active().unwrap().model.side_chats.is_empty());
        assert!(
            c.active()
                .unwrap()
                .model
                .controls
                .selected_side_chat
                .is_none()
        );
    });
    interact(window, cx, |window, _| {
        assert!(window.try_find("status-side-chat").is_none());
    });

    // 2. Non-blank draft or image preserves the Side Chat on close; clearing it and closing discards it.
    let drafted_id = SideChatId::random();
    event(
        &controller,
        created(drafted_id, "drafted".into(), false),
        cx,
    );
    controller.update(cx, |c, cx| {
        c.update_side_draft(drafted_id, "keep this draft".into(), cx);
        c.close_side_chat_panel(cx);
    });
    assert!(receiver.try_recv().is_err());
    controller.read_with(cx, |c, _| {
        assert_eq!(c.active().unwrap().model.side_chats.len(), 1)
    });

    // Reopen, switch to + New, then switch back to drafted tab -> new empty tab is discarded.
    controller.update(cx, |c, cx| {
        c.select_side_chat(drafted_id, cx);
        c.create_side_chat(None, None, cx);
    });
    let SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Create {
        request_id,
        initial_prompt: None,
        ..
    })) = receiver.try_recv().unwrap()
    else {
        panic!("expected empty Side Chat Create");
    };
    let tab_id = SideChatId::random();
    event(&controller, created(tab_id, request_id, false), cx);
    controller.read_with(cx, |c, _| {
        assert_eq!(c.active().unwrap().model.side_chats.len(), 2)
    });
    interact(window, cx, |window, cx| {
        window.click(format!("side-tab-{drafted_id}"), cx);
    });
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Discard {
            id: tab_id
        }))
    );
    controller.read_with(cx, |c, _| {
        assert_eq!(c.active().unwrap().model.side_chats.len(), 1);
        assert_eq!(
            c.active().unwrap().model.controls.selected_side_chat,
            Some(drafted_id)
        );
    });

    // Clear the draft on drafted_id and close -> now discarded too.
    controller.update(cx, |c, cx| {
        c.update_side_draft(drafted_id, "   ".into(), cx);
        c.close_side_chat_panel(cx);
    });
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Discard {
            id: drafted_id
        }))
    );
    controller.read_with(cx, |c, _| {
        assert!(c.active().unwrap().model.side_chats.is_empty())
    });

    // 3. Closing while an empty Create is in flight discards it immediately upon arrival.
    controller.update(cx, |c, cx| {
        c.create_side_chat(None, None, cx);
    });
    let SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Create {
        request_id,
        initial_prompt: None,
        ..
    })) = receiver.try_recv().unwrap()
    else {
        panic!("expected in-flight empty Create");
    };
    controller.update(cx, |c, cx| c.close_side_chat_panel(cx));
    let late_id = SideChatId::random();
    event(&controller, created(late_id, request_id, false), cx);
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Discard {
            id: late_id
        }))
    );
    controller.read_with(cx, |c, _| {
        assert!(!c.active().unwrap().model.controls.side_chat_open);
        assert!(c.active().unwrap().model.side_chats.is_empty());
    });

    // 4. Opening another panel (e.g. Jobs / Review Plan / + New) also discards an open empty Side Chat.
    let first_empty = SideChatId::random();
    event(
        &controller,
        created(first_empty, "panel-1".into(), false),
        cx,
    );
    controller.update(cx, |c, cx| c.create_side_chat(None, None, cx));
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Discard {
            id: first_empty
        }))
    );
    let SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Create {
        request_id,
        ..
    })) = receiver.try_recv().unwrap()
    else {
        panic!("expected replacement empty Create");
    };
    let second_empty = SideChatId::random();
    event(&controller, created(second_empty, request_id, false), cx);
    controller.update(cx, |c, cx| c.toggle_jobs(cx));
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Discard {
            id: second_empty
        }))
    );
    controller.read_with(cx, |c, _| {
        assert!(!c.active().unwrap().model.controls.side_chat_open);
        assert!(c.active().unwrap().model.side_chats.is_empty());
    });
}

fn multiline_answer(pane: &str, block: &str) -> String {
    format!("{pane} {block} first\n\n{pane} {block} middle\n\n{pane} {block} last")
}

fn multiline_transcript(
    controller: &Entity<SessionController>,
    side: Option<SideChatId>,
    cx: &mut TestAppContext,
) {
    if let Some(id) = side {
        event(controller, created(id, id.short(), true), cx);
    }
    let pane = if side.is_some() { "Side" } else { "Main" };
    for (id, block) in [(1, "one"), (2, "two")] {
        let turn_id = TurnId::new(id);
        for turn in [
            TurnEvent::Started {
                selections: Default::default(),
                turn_id,
                message: Message::user(format!("{pane} prompt {block}")),
                mode: SessionMode::Build,
                references: vec![],
            },
            TurnEvent::ModelCallStarted { turn_id, call: 1 },
            TurnEvent::Completed {
                turn_id,
                message: Message::assistant(multiline_answer(pane, block)),
                attempt_id: None,
            },
        ] {
            let update = match side {
                Some(id) => side_turn(id, turn),
                None => E::Turn(turn),
            };
            event(controller, update, cx);
        }
    }
}

fn transcript_drag_points(window: &NativeWindow, side: bool) -> (Point<Pixels>, Point<Pixels>) {
    let side_panel = ElementId::from("side-chat-panel");
    let bounds = |id| {
        window
            .find_all(id)
            .into_iter()
            .filter(|element| element.path().contains(&side_panel) == side)
            .map(|element| element.bounds())
            .collect::<Vec<_>>()
    };
    let answers = bounds("answer");
    let footers = bounds("answer-footer");
    assert_eq!(answers.len(), 2, "side = {side}");
    assert_eq!(footers.len(), 2, "side = {side}");
    (
        point(
            answers[0].left() + px(1.),
            answers[0].top() + px(style::READING.leading / 2.),
        ),
        // End outside the TextView, after a footer and another prompt card
        // have interrupted the drag between assistant answers.
        point(answers[1].right() + px(8.), footers[1].center().y),
    )
}

fn selection_down(window: &mut NativeWindow, position: Point<Pixels>, shift: bool, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers {
                shift,
                ..Default::default()
            },
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
}

fn selection_move(window: &mut NativeWindow, position: Point<Pixels>, held: bool, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: held.then_some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }),
        cx,
    );
}

fn selection_up(window: &mut NativeWindow, position: Point<Pixels>, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
        }),
        cx,
    );
}

fn drag_transcript(window: &mut NativeWindow, side: bool, cx: &mut App) {
    let (start, end) = transcript_drag_points(window, side);
    selection_down(window, start, false, cx);
    selection_move(window, end, true, cx);
    selection_up(window, end, cx);
}

#[track_caller]
fn assert_transcript_selected(
    window: &mut NativeWindow,
    cx: &mut App,
    expected: &str,
    excluded: &str,
) -> String {
    let selected = TextSelection::selected_text(window, cx);
    for block in ["one", "two"] {
        assert!(
            selected.contains(&format!("{expected} {block} middle")),
            "{selected:?}"
        );
    }
    assert!(!selected.contains(excluded), "{selected:?}");
    selected
}

#[gpui_kit::test]
fn main_multiline_selection_does_not_select_side_chat_text(cx: &mut TestAppContext) {
    let (window, view, controller, _receiver) = setup(cx);
    multiline_transcript(&controller, None, cx);
    multiline_transcript(&controller, Some(SideChatId::random()), cx);
    interact(window, cx, |window, cx| {
        assert!(!view.read(cx).side_ui.layout.overlay);
        let (start, gap) = transcript_drag_points(window, false);
        let side = window.find("side-chat-panel").bounds();
        assert!(gap.x < side.left());
        selection_down(window, start, false, cx);
        selection_move(window, gap, true, cx);
        assert_transcript_selected(window, cx, "Main", "Side");
        // Continue across the divider with the button held.
        let across = point(side.center().x, gap.y);
        selection_move(window, across, true, cx);
        selection_up(window, across, cx);
    });
    for _ in 0..3 {
        interact(window, cx, |window, cx| {
            let selected = assert_transcript_selected(window, cx, "Main", "Side");
            assert_eq!(
                view.update(cx, |this, cx| this.active_transcript_selection(window, cx)),
                Some(selected.trim().to_owned()),
            );
        });
    }
}

#[gpui_kit::test]
fn side_chat_focus_and_new_ignore_the_selected_main_text(cx: &mut TestAppContext) {
    for key in [Shortcut::FOCUS_SIDE_CHAT, Shortcut::NEW_SIDE_CHAT] {
        let (window, _, controller, mut receiver) = setup(cx);
        multiline_transcript(&controller, None, cx);
        interact(window, cx, |w, cx| {
            drag_transcript(w, false, cx);
            assert_transcript_selected(w, cx, "Main", "Side");
            w.press(key.key(), cx);
        });
        let cmds = super::queue::drain_skills_queries(&mut receiver);
        assert!(matches!(
            cmds.as_slice(),
            [SessionCommand::Control(ControlCommand::SideChat(
                SideChatCommand::Create {
                    initial_prompt: None,
                    quoted_excerpt: None,
                    ..
                }
            ))]
        ));
    }
}

#[gpui_kit::test]
fn side_chat_diff_drag_quotes_only_selected_source(cx: &mut TestAppContext) {
    use zevria_foundation::message::{
        AssistantContent, AssistantMessage, CallId, ToolCall, ToolFunction, ToolName,
    };
    use zevria_foundation::{
        FileChange, FileChangeOutput, ToolCallOutcome, ToolResultDetail, ToolResultMetadata,
    };
    let (window, view, controller, _) = setup_at_size(cx, 1480., 900.);
    let id = SideChatId::random();
    event(&controller, created(id, id.short(), true), cx);
    let turn_id = TurnId::new(1);
    let call = ToolCall::new(
        CallId::from_wire("edit"),
        ToolFunction::new(
            ToolName::new("edit").unwrap(),
            serde_json::json!({"file_path":"example.rs","old_string":"original","new_string":"modified"}),
        ),
    );
    let change = FileChangeOutput {
        path: "example.rs".into(),
        change: FileChange::Update {
            unified_diff: "--- a/example.rs\n+++ b/example.rs\n@@ -1 +1 @@\n-original\n+modified\n"
                .into(),
            move_path: None,
        },
    };
    let result = ToolResultMetadata {
        id: "edit".into(),
        call_id: None,
        tool_name: "edit".into(),
        outcome: ToolCallOutcome::Success,
        diagnostic: None,
        detail: Some(ToolResultDetail::FileChanges(vec![change])),
    };
    for turn in [
        TurnEvent::Started {
            turn_id,
            message: Message::user("Check the patch"),
            mode: SessionMode::Build,
            selections: Default::default(),
            references: vec![],
        },
        TurnEvent::Intermediate {
            turn_id,
            message: Message::Assistant(AssistantMessage::new(vec![AssistantContent::ToolCall(
                call,
            )])),
            attempt_id: None,
        },
        TurnEvent::ToolResults {
            turn_id,
            message: Message::tool_result(
                CallId::from_wire("edit"),
                ToolName::new("edit").unwrap(),
                "edited",
            ),
            metadata: vec![result],
        },
    ] {
        event(&controller, side_turn(id, turn), cx);
    }
    interact(window, cx, |w, cx| w.click("block-disclosure", cx));
    interact(window, cx, |w, cx| {
        let bounds = w.find("native-diff").bounds();
        selection_move(w, bounds.center(), false, cx);
    });
    interact(window, cx, |w, cx| {
        let bounds = w.find("native-diff").bounds();
        // Drag a few glyphs below the hunk header and beyond the line gutter.
        let from = point(bounds.left() + px(50.), bounds.top() + px(30.));
        w.drag(from, point(from.x + px(26.), from.y), cx);
    });
    interact(window, cx, |w, cx| {
        let selected = view
            .update(cx, |v, cx| {
                v.side_ui
                    .transcript()
                    .unwrap()
                    .read(cx)
                    .selected_diff(w, cx)
            })
            .expect("drag in the diff source");
        assert!("original".contains(&selected) && selected.len() < "original".len());
        w.press(Shortcut::QUOTE_FILE.key(), cx);
        assert_eq!(
            controller.read(cx).model().side_chats[0]
                .selections
                .conversations()[0]
                .excerpt,
            selected
        );
    });
}

#[gpui_kit::test]
fn side_chat_code_selection_quotes_only_the_dragged_text(cx: &mut TestAppContext) {
    let (window, _, controller, _) = setup(cx);
    let id = SideChatId::random();
    event(&controller, created(id, id.short(), true), cx);
    let turn_id = TurnId::new(1);
    let code = "let 文本 = 42;";
    for turn in [
        TurnEvent::Started {
            turn_id,
            message: Message::user("Question"),
            mode: SessionMode::Build,
            selections: Default::default(),
            references: vec![],
        },
        TurnEvent::ModelCallStarted { turn_id, call: 1 },
        TurnEvent::Completed {
            turn_id,
            attempt_id: None,
            message: Message::assistant(format!("Before\n\n```rust\n{code}\n```\n\nAfter")),
        },
    ] {
        event(&controller, side_turn(id, turn), cx);
    }
    interact(window, cx, |w, cx| {
        let (_, bounds) = assert_code_block_clearance(w, "answer", code, Some("rust"));
        selection_move(w, bounds.center(), false, cx);
    });
    interact(window, cx, |w, cx| {
        let (_, bounds) = assert_code_block_clearance(w, "answer", code, Some("rust"));
        w.drag(
            point(bounds.left() + px(0.5), bounds.center().y),
            point(bounds.right() - px(0.5), bounds.center().y),
            cx,
        );
    });
    interact(window, cx, |w, cx| {
        let text = TextSelection::selected_text(w, cx);
        assert!(text.contains("文本") && code.contains(text.trim()));
        w.press(Shortcut::QUOTE_FILE.key(), cx);
        assert_eq!(
            controller.read(cx).model().side_chats[0]
                .selections
                .conversations()[0]
                .excerpt,
            text
        );
    });
}

#[gpui_kit::test]
fn side_chat_quote_drag_is_exact_local_and_never_submits(cx: &mut TestAppContext) {
    for menu in [false, true] {
        let (window, view, controller, mut receiver) = setup(cx);
        let id = SideChatId::random();
        multiline_transcript(&controller, Some(id), cx);
        interact(window, cx, |w, cx| {
            w.input("半个问题", cx);
            w.press(Shortcut::QUOTE_FILE.key(), cx);
            let (start, _) = transcript_drag_points(w, true);
            selection_move(w, start, false, cx);
        });
        interact(window, cx, |w, cx| drag_transcript(w, true, cx));
        let mut expected = String::new();
        interact(window, cx, |w, cx| {
            expected = assert_transcript_selected(w, cx, "Side", "Main");
            assert!(
                controller.read(cx).model().side_chats[0]
                    .selections
                    .is_empty()
            );
            if menu {
                w.within(("transcript-row", 1_usize)).click_with_options(
                    "answer",
                    ClickOptions::new()
                        .with_button(MouseButton::Right)
                        .with_offset(point(px(3.), px(12.))),
                    cx,
                );
            } else {
                w.press(Shortcut::QUOTE_FILE.key(), cx);
            }
        });
        if menu {
            interact(window, cx, |w, cx| {
                assert!(w.find("popup-menu").visible());
                w.press("down", cx);
                w.press("down", cx);
                w.press("enter", cx);
            });
        }
        interact(window, cx, |w, cx| {
            let slot = controller.read(cx).active().unwrap();
            let pane = &slot.model.side_chats[0];
            assert!(slot.selections.is_empty());
            assert_eq!(pane.draft, "半个问题");
            assert_eq!(pane.selections.len(), 1, "menu={menu}");
            assert_eq!(pane.selections.conversations()[0].excerpt, expected);
            assert!(
                view.read(cx)
                    .side_ui
                    .input
                    .as_ref()
                    .unwrap()
                    .focus_handle(cx)
                    .is_focused(w)
            );
            w.click(("draft-quote", 0usize), cx);
        });
        interact(window, cx, |w, cx| {
            assert!(w.try_find(("file-current", 0usize)).is_none());
            w.click(("remove-quote", 0usize), cx);
        });
        assert!(controller.read_with(cx, |c, _| c.model().side_chats[0].selections.is_empty()));
        assert!(super::queue::drain_skills_queries(&mut receiver).is_empty());
    }
}

#[gpui_kit::test]
fn side_chat_keys_cycle_visual_order_and_reject_stale_menu(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    let first = SideChatId::random();
    let second = SideChatId::random();
    multiline_transcript(&controller, Some(first), cx);
    multiline_transcript(&controller, Some(second), cx);
    interact(window, cx, |w, cx| {
        w.input("draft two", cx);
        let (start, _) = transcript_drag_points(w, true);
        selection_move(w, start, false, cx);
    });
    interact(window, cx, |w, cx| drag_transcript(w, true, cx));
    let mut stale = None;
    interact(window, cx, |w, cx| {
        stale = view.update(cx, |this, cx| this.side_quote(w, cx));
        assert!(stale.is_some());
        w.press(Shortcut::NEXT_SIDE_CHAT.key(), cx);
    });
    let selected = |cx: &TestAppContext| {
        controller.read_with(cx, |c, _| c.model().controls.selected_side_chat)
    };
    assert_eq!(selected(cx), Some(first));
    interact(window, cx, |w, cx| {
        assert!(!TextSelection::has_selection(w, cx));
        w.press(Shortcut::PREVIOUS_SIDE_CHAT.key(), cx);
    });
    assert_eq!(selected(cx), Some(second));
    interact(window, cx, |w, cx| {
        view.update(cx, |this, cx| {
            this.add_side_quote(stale.take().unwrap(), w, cx)
        });
        assert!(
            controller
                .read(cx)
                .model()
                .side_chats
                .iter()
                .all(|p| p.selections.is_empty())
        );
        w.press(Shortcut::SIDE_TABS[1].key(), cx);
    });
    assert_eq!(selected(cx), Some(first));
    interact(window, cx, |w, cx| {
        w.press(Shortcut::SIDE_TABS[8].key(), cx);
        w.press(Shortcut::FOCUS_SIDE_CHAT.key(), cx);
    });
    assert_eq!(selected(cx), Some(first));
    interact(window, cx, |w, cx| {
        assert!(
            !view
                .read(cx)
                .side_ui
                .input
                .as_ref()
                .unwrap()
                .focus_handle(cx)
                .is_focused(w)
        );
        w.press(Shortcut::FOCUS_SIDE_CHAT.key(), cx);
    });
    interact(window, cx, |w, cx| {
        assert!(
            view.read(cx)
                .side_ui
                .input
                .as_ref()
                .unwrap()
                .focus_handle(cx)
                .is_focused(w)
        );
        w.press(Shortcut::EXPAND_SIDE_CHAT.key(), cx);
    });
    interact(window, cx, |w, cx| {
        assert!(view.read(cx).side_ui.expanded);
        w.press(Shortcut::CLOSE_SIDE_CHAT.key(), cx);
    });
    interact(window, cx, |w, cx| {
        assert!(w.try_find("side-chat-panel").is_none());
        w.press(Shortcut::FOCUS_SIDE_CHAT.key(), cx);
    });
    assert_eq!(selected(cx), Some(first));
    interact(window, cx, |w, cx| {
        assert!(w.find("side-chat-panel").visible());
        w.press(Shortcut::SIDE_TABS[0].key(), cx);
    });
    assert_eq!(selected(cx), Some(second));
    assert_eq!(
        controller.read_with(cx, |c, _| c.model().side_chats[1].draft.clone()),
        "draft two"
    );
    assert!(super::queue::drain_skills_queries(&mut receiver).is_empty());
}

#[gpui_kit::test]
fn side_chat_multiline_selection_is_isolated_and_switches_cleanly(cx: &mut TestAppContext) {
    let (window, view, controller, _receiver) = setup(cx);
    multiline_transcript(&controller, None, cx);
    multiline_transcript(&controller, Some(SideChatId::random()), cx);
    interact(window, cx, |window, cx| {
        let (start, _) = transcript_drag_points(window, true);
        selection_move(window, start, false, cx);
        assert_eq!(view.read(cx).selection.active(), SelectionPane::SideChat);
    });
    interact(window, cx, |window, cx| drag_transcript(window, true, cx));
    for _ in 0..3 {
        interact(window, cx, |window, cx| {
            assert_transcript_selected(window, cx, "Side", "Main");
            assert_eq!(
                view.update(cx, |this, cx| this.active_transcript_selection(window, cx)),
                None,
            );
        });
    }
    interact(window, cx, |window, cx| {
        // Idle hover must not switch away from an existing selection.
        let (start, _) = transcript_drag_points(window, false);
        selection_move(window, start, false, cx);
        assert_eq!(view.read(cx).selection.active(), SelectionPane::SideChat);
        assert_transcript_selected(window, cx, "Side", "Main");
        // A quick drag can release before the destination scope is painted.
        drag_transcript(window, false, cx);
        assert!(!TextSelection::has_selection(window, cx));
    });
    interact(window, cx, |_, _| {}); // Paint the new scope and flush the deferred replay.
    interact(window, cx, |window, cx| {
        assert_transcript_selected(window, cx, "Main", "Side");
        // Switch directly back without hovering. Shift must not extend Main's selection.
        let (start, _) = transcript_drag_points(window, true);
        selection_down(window, start, true, cx);
        assert!(!TextSelection::has_selection(window, cx));
    });
    interact(window, cx, |window, cx| {
        let (_, end) = transcript_drag_points(window, true);
        selection_move(window, end, true, cx);
    });
    interact(window, cx, |window, cx| {
        let (_, end) = transcript_drag_points(window, true);
        assert_transcript_selected(window, cx, "Side", "Main");
        selection_up(window, end, cx);
        window.click("side-chat-expand", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(view.read(cx).side_ui.layout.overlay);
        drag_transcript(window, true, cx);
        assert_transcript_selected(window, cx, "Side", "Main");
        // The titlebar toggle should close, not quote the Side Chat's own text.
        window.click("open-side-chat", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(window.try_find("side-chat-panel").is_none());
        assert_eq!(view.read(cx).selection.active(), SelectionPane::Main);
        assert!(!TextSelection::has_selection(window, cx));
        drag_transcript(window, false, cx);
        assert_transcript_selected(window, cx, "Main", "Side");
    });
}

#[track_caller]
fn copy_context_menu(window: &mut NativeWindow, cx: &mut App) -> Option<String> {
    assert!(
        window
            .try_find("popup-menu")
            .is_some_and(|menu| menu.visible())
    );
    window.press("down", cx);
    window.press("enter", cx);
    cx.read_from_clipboard().and_then(|item| item.text())
}

#[gpui_kit::test]
fn plan_panel_multiline_selection_stays_isolated_from_main_session(cx: &mut TestAppContext) {
    let markdown = "Plan first\n\nPlan middle\n\nPlan last";
    for (width, overlay) in [(1920., false), (1240., true)] {
        let (window, view, controller, _receiver) = setup_at_size(cx, width, 840.);
        multiline_transcript(&controller, None, cx);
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
                        markdown: markdown.into(),
                        source_turn_id: TurnId::new(2),
                    },
                }),
            }),
            cx,
        );
        interact(window, cx, |window, cx| {
            assert_eq!(view.read(cx).plan_overlay, overlay);
            let (start, gap) = transcript_drag_points(window, false);
            let end = point(start.x, gap.y);
            selection_down(window, start, false, cx);
            selection_move(window, end, true, cx);
            selection_up(window, end, cx);
            assert_transcript_selected(window, cx, "Main", "Plan");
            window.right_click("plan-review-body", cx);
        });
        // Kit builds the context menu in a deferred callback after the right click.
        interact(window, cx, |window, cx| {
            assert_eq!(copy_context_menu(window, cx).as_deref(), Some(markdown));
        });
        interact(window, cx, |window, cx| {
            let bounds = window.find("plan-review-body").bounds();
            let start = point(
                bounds.left() + px(1.),
                bounds.top() + px(style::DOCUMENT.leading / 2.),
            );
            let end = point(bounds.center().x, bounds.bottom() - px(8.));
            selection_down(window, start, false, cx);
            selection_move(window, end, true, cx);
            selection_up(window, end, cx);
        });
        interact(window, cx, |_, _| {});
        interact(window, cx, |window, cx| {
            assert_eq!(view.read(cx).selection.active(), SelectionPane::Plan);
            let selected = TextSelection::selected_text(window, cx);
            assert!(
                selected.contains("Plan middle") && selected.contains("Plan last"),
                "{selected:?}"
            );
            assert!(!selected.contains("Main"), "{selected:?}");
            window
                .within(("transcript-row", 1_usize))
                .click_with_options(
                    "answer",
                    ClickOptions::new()
                        .with_button(MouseButton::Right)
                        .with_offset(point(px(3.), px(12.))),
                    cx,
                );
        });
        interact(window, cx, |window, cx| {
            assert_eq!(
                copy_context_menu(window, cx),
                Some(multiline_answer("Main", "one"))
            );
        });
    }
}
