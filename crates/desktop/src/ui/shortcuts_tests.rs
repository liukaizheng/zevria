use super::*;
use crate::{actions::ShortcutPlatform, controller::Phase, ui::shortcuts::filter_shortcut_groups};
use gpui_kit::{FocusHandle, Focusable as _, point};
use zevria_foundation::message::{AssistantContent, AssistantMessage, Reasoning};
use zevria_transcript::transcript::TranscriptItem;

fn focused(window: Window, cx: &mut TestAppContext) -> FocusHandle {
    cx.update_window(window.into(), |_, window, cx| window.focused(cx).unwrap())
        .unwrap()
}

fn painted(window: &NativeWindow, expected: &str) -> bool {
    let sheet = window.find("shortcuts-sheet");
    test_support::texts(window).iter().any(|text| {
        text.visible() && text.path().starts_with(sheet.path()) && text.text() == expected
    })
}

#[gpui_kit::test]
fn shortcut_button_and_welcome_hint_open_and_all_close_paths_restore_focus(
    cx: &mut TestAppContext,
) {
    let (window, view, _, receiver) = setup(cx);
    let composer = view.read_with(cx, |view, cx| view.composer.focus_handle(cx));
    for (opener, dismissal) in [
        (None, "escape"),
        (Some("open-shortcuts"), "toggle"),
        (Some("empty-open-shortcuts"), "shortcuts-done"),
        (None, "shortcuts-close"),
        (None, "backdrop"),
    ] {
        interact(window, cx, |window, cx| match opener {
            Some(id) => window.click(id, cx),
            None => window.press(Shortcut::TOGGLE_SHORTCUTS.key(), cx),
        });
        interact(window, cx, |window, cx| {
            assert!(window.find("shortcuts-sheet").visible());
            assert_ne!(window.focused(cx).as_ref(), Some(&composer));
            assert!(painted(window, "59 shortcuts"));
            match dismissal {
                "escape" => window.press(Shortcut::ESCAPE.key(), cx),
                "toggle" => window.press(Shortcut::TOGGLE_SHORTCUTS.key(), cx),
                "backdrop" => window.click_at("shortcuts-sheet-scrim", point(px(8.), px(80.)), cx),
                id => window.click(id, cx),
            }
        });
        interact(window, cx, |window, _| {
            assert!(window.try_find("shortcuts-sheet").is_none());
            assert!(composer.is_focused(window));
        });
    }
    assert!(receiver.is_empty());
}

#[gpui_kit::test]
fn slash_completion_reveals_the_sheet_without_submitting_a_turn(cx: &mut TestAppContext) {
    for busy in [false, true] {
        let (window, view, controller, receiver) = setup(cx);
        if busy {
            event(
                &controller,
                E::Turn(TurnEvent::Started {
                    turn_id: TurnId::new(1),
                    mode: SessionMode::Build,
                    message: Message::user("Run checks"),
                    selections: Default::default(),
                    references: Vec::new(),
                }),
                cx,
            );
        }
        let epoch = controller.read_with(cx, |c, _| {
            c.active().unwrap().model.root.conversation.epoch()
        });
        interact(window, cx, |window, cx| {
            window.input(if busy { "/shortcuts" } else { "/sh" }, cx);
            window.press(Shortcut::ENTER.key(), cx);
        });
        interact(window, cx, |window, _| {
            assert!(window.find("shortcuts-sheet").visible())
        });
        assert_composer(&view, "", cx);
        controller.read_with(cx, |c, _| {
            assert_eq!(c.active().unwrap().model.root.is_busy(), busy);
            assert_eq!(c.active().unwrap().model.root.conversation.epoch(), epoch);
        });
        assert!(receiver.is_empty());
    }
}

#[test]
fn search_combines_section_action_description_keywords_and_key_specs() {
    let titles = |query, platform| {
        filter_shortcut_groups(query, platform)
            .into_iter()
            .flat_map(|(_, entries)| entries.into_iter().map(|e| e.title))
            .collect::<Vec<_>>()
    };
    let mac = ShortcutPlatform::MacOs;
    let win = ShortcutPlatform::Windows;
    assert_eq!(titles("", mac).len(), 59);
    assert_eq!(titles("⌥⇧⌘R", mac), ["Fold older turns"]);
    assert_eq!(titles("Alt+Shift+R", win), ["Fold older turns"]);
    assert_eq!(titles("Ctrl+Shift+R", win), ["Fold earlier content"]);
    assert_eq!(titles("Ctrl+Shift+A", win), ["Unfold all"]);
    assert_eq!(titles("file explorer", mac), ["Toggle file explorer"]);
    assert_eq!(titles("Ctrl+Shift+E", win), ["Toggle file explorer"]);
    assert_eq!(titles("⇧⌘E", mac), ["Toggle file explorer"]);
    assert_eq!(titles("Quick Open", mac), ["Quick Open"]);
    assert_eq!(
        titles("Quote selection", win),
        ["Quote selection", "Quote conversation selection"]
    );
    assert_eq!(
        titles("side chat ctrl+5", win),
        ["Select Side Chat tab 1–9"]
    );
    assert_eq!(titles("⌘I", mac), ["Focus Side Chat"]);
    assert_eq!(titles(" TrAnScRiPt\tNaViGaTiOn ", mac).len(), 4);
    assert_eq!(titles("project FoLdEr", mac), ["Open workspace"]);
    assert_eq!(titles("picker provider", mac), ["Change model"]);
    assert_eq!(titles("Ctrl+K", win), ["Previous turn"]);
    assert_eq!(titles("alt-cmd-up", mac), ["Previous turn"]);
    assert_eq!(titles("⌥⌘↑", mac), ["Previous turn"]);
    assert_eq!(titles("cmd-/", mac), ["Keyboard shortcuts"]);
    assert!(!titles("cmd", mac).is_empty());
    assert!(titles("cmd", win).is_empty());
    assert!(titles("Ctrl+K", mac).is_empty());
    assert_eq!(
        titles("escape", mac),
        ["Dismiss / cancel", "Dismiss completion / edit"]
    );
    assert_eq!(titles("escape", mac), titles("⎋", mac));
    assert!(titles("unmatched keys", mac).is_empty());
}

#[gpui_kit::test]
fn live_search_and_platform_preview_update_keycaps_in_place(cx: &mut TestAppContext) {
    let (window, _, _, _) = setup(cx);
    interact(window, cx, |window, cx| window.click("open-shortcuts", cx));
    interact(window, cx, |window, cx| {
        window.click("shortcuts-platform-macos", cx)
    });
    interact(window, cx, |window, cx| {
        assert!(painted(window, "⌘/"));
        window.input("NaViGaTiOn PREVIOUS cmd", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(painted(window, "1 match"));
        assert!(painted(window, "Previous turn"));
        assert!(painted(window, "⌥⌘↑"));
        assert!(!painted(window, "Next turn"));
        window.click("shortcuts-platform-windows", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(painted(window, "0 matches"));
        assert!(painted(
            window,
            "No shortcuts match. Try another action, section, or key."
        ));
        let right_edge = window.find("shortcuts-body").bounds().right();
        let clear = window.find("shortcuts-clear-search").bounds();
        assert_eq!(right_edge - clear.right(), px(12.)); // 10 px inset + 2 px field border.
        window.click("shortcuts-clear-search", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(painted(window, "59 shortcuts"));
        assert!(painted(window, "Ctrl+/"));
        assert!(!painted(window, "⌘/"));
        if cfg!(target_os = "macos") {
            assert!(painted(
                window,
                "Previewing Windows bindings · Active: macOS"
            ));
        }
        window.input("CTRL+K", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(painted(window, "Ctrl+K"));
        assert!(painted(window, "Previous turn"));
        window.click("shortcuts-clear-search", cx);
        window.input("quote selected text", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(painted(window, "Ctrl+Shift+L"));
        window.click("shortcuts-platform-macos", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(painted(window, "⇧⌘S"));
        window.press(Shortcut::TOGGLE_SHORTCUTS.key(), cx); // Preview never changes dispatch.
    });
    interact(window, cx, |window, _| {
        assert!(window.try_find("shortcuts-sheet").is_none())
    });
}

#[gpui_kit::test]
fn tab_wraps_inside_sheet_and_page_keys_scroll_only_the_list(cx: &mut TestAppContext) {
    let (window, view, _, _) = setup_at_size(cx, 720., 520.);
    interact(window, cx, |window, cx| {
        window.press(Shortcut::TOGGLE_SHORTCUTS.key(), cx)
    });
    let search = focused(window, cx);
    let mut controls = vec![search.clone()];
    for _ in 0..3 {
        interact(window, cx, |window, cx| {
            window.press(Shortcut::TAB.key(), cx)
        });
        let focus = focused(window, cx);
        assert!(!controls.contains(&focus));
        controls.push(focus);
    }
    interact(window, cx, |window, cx| {
        window.press(Shortcut::TAB.key(), cx)
    });
    assert_eq!(focused(window, cx), search);
    interact(window, cx, |window, cx| {
        window.press(Shortcut::SHIFT_TAB.key(), cx)
    });
    assert_eq!(focused(window, cx), controls[3]);
    interact(window, cx, |window, cx| {
        assert!(painted(window, "App & Session"));
        window.press("pagedown", cx);
        window.press(Shortcut::DOWN.key(), cx);
    });
    interact(window, cx, |window, cx| {
        assert!(!painted(window, "App & Session"));
        assert!(window.find("shortcuts-done").visible());
        window.press("pageup", cx);
        window.press(Shortcut::UP.key(), cx);
    });
    interact(window, cx, |window, cx| {
        assert!(painted(window, "App & Session"));
        assert!(view.read(cx).shortcuts_open());
        window.press(Shortcut::ENTER.key(), cx);
    });
    assert!(!view.read_with(cx, |view, _| view.shortcuts_open()));
}

#[gpui_kit::test]
fn shortcut_sheet_keeps_background_session_panel_plan_and_transcript_state(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, receiver) = setup_at_size(cx, 720., 520.);
    let version = PlanVersion {
        id: PlanId::new(),
        revision: 1,
    };
    controller.update(cx, |c, cx| {
        let mut items = Vec::new();
        for i in 1..=3 {
            items.extend([
                TranscriptItem::Message(Message::user(format!("Prompt {i}"))),
                TranscriptItem::Message(Message::Assistant(AssistantMessage::new(vec![
                    AssistantContent::Reasoning(Reasoning::new("Compare session layouts")),
                ]))),
                TranscriptItem::Message(Message::assistant("Long answer.\n\n".repeat(32))),
            ]);
        }
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(items);
        c.edit_draft("keep the composer text".into(), cx);
        cx.notify();
    });
    interact(window, cx, |window, cx| {
        window.press(Shortcut::EXPAND_THINKING.key(), cx);
        window.press(Shortcut::PREVIOUS_TURN.key(), cx);
    });
    event(
        &controller,
        E::Plan(PlanEvent::StateChanged {
            state: Box::new(PlanWorkflowState::Ready {
                artifact: PlanArtifact {
                    version,
                    title: "Plan".into(),
                    markdown: "Implement this plan".into(),
                    source_turn_id: TurnId::new(1),
                },
            }),
        }),
        cx,
    );
    let mode = controller.read_with(cx, |c, _| c.active().unwrap().model.root.next_mode());
    let snapshot = |cx: &TestAppContext| {
        view.read_with(cx, |view, cx| {
            let transcript = view.transcript.read(cx);
            let scroller = transcript.scroller();
            let anchor = scroller.read(cx).logical_scroll_top();
            let rows: Vec<_> = transcript
                .test_data(cx)
                .into_iter()
                .map(|row| (row.data.key.clone(), row.expanded))
                .collect();
            (
                anchor.item_ix,
                anchor.offset_in_item,
                rows,
                view.sidebar_override,
            )
        })
    };
    interact(window, cx, |window, cx| window.click("open-shortcuts", cx));
    let before = snapshot(cx);
    assert!(before.2.iter().any(|(_, expanded)| *expanded));
    interact(window, cx, |window, cx| {
        for shortcut in [
            Shortcut::TOGGLE_MODE,
            Shortcut::OPEN_MODELS,
            Shortcut::TOGGLE_SIDEBAR,
            Shortcut::TOGGLE_FILE_EXPLORER,
            Shortcut::PREVIOUS_TURN,
            Shortcut::CONFIRM,
            Shortcut::FOLD_EARLIER,
            Shortcut::FOLD_OLDER,
            Shortcut::UNFOLD_ALL,
            Shortcut::TOGGLE_JOBS,
        ] {
            window.press(shortcut.key(), cx);
        }
        // Native menus dispatch the actions directly rather than through key contexts.
        for action in [
            Box::new(actions::OpenModels) as Box<dyn gpui_kit::Action>,
            Box::new(actions::ConfirmDecision),
            Box::new(actions::FoldEarlier),
            Box::new(actions::FoldOlder),
            Box::new(actions::UnfoldAll),
            Box::new(actions::PreviousTurn),
        ] {
            window.dispatch_action(action, cx);
        }
        window.press(Shortcut::ESCAPE.key(), cx);
    });
    interact(window, cx, |window, _| {
        assert!(window.try_find("shortcuts-sheet").is_none())
    });
    assert_eq!(snapshot(cx), before);
    assert_composer(&view, "keep the composer text", cx);
    controller.read_with(cx, |c, _| {
        assert_eq!(c.active().unwrap().model.root.next_mode(), mode);
        assert!(!c.active().unwrap().model.controls.models.is_open());
        assert!(!c.active().unwrap().model.jobs_panel_visible());
        assert!(c.active().unwrap().model.root.workflow.dialog().is_some());
    });
    assert!(receiver.is_empty());
}

#[gpui_kit::test]
fn title_entry_works_on_non_live_screens_and_startup_cannot_steal_focus(cx: &mut TestAppContext) {
    for (phase, has_workspace, config_error) in [
        (Phase::Idle, false, false),
        (Phase::Idle, true, true),
        (Phase::Starting, true, false),
        (Phase::Stopping, true, false),
        (Phase::Failed("Failed to connect".into()), true, false),
        (Phase::Idle, true, false),
    ] {
        let starting = phase == Phase::Starting;
        let (window, view, controller, _) = setup_at_size(cx, 720., 520.);
        controller.update(cx, |c, cx| {
            c.active_mut().unwrap().phase = phase;
            if !has_workspace {
                c.fixture_clear_workspace();
            }
            if config_error {
                c.config_error = Some("Configure a model".into());
            }
            cx.notify();
        });
        interact(window, cx, |window, cx| {
            assert!(window.find("open-shortcuts").visible());
            assert!(view.read(cx).window_focus.is_focused(window));
            window.click("open-shortcuts", cx);
        });
        let search = focused(window, cx);
        if starting {
            controller.update(cx, |c, cx| {
                c.active_mut().unwrap().phase = Phase::Live;
                cx.notify();
            });
        }
        interact(window, cx, |window, cx| {
            let bounds = window.find("shortcuts-sheet").bounds();
            assert!(bounds.left() >= px(0.) && bounds.right() <= px(720.));
            assert!(bounds.top() >= px(18.) && bounds.bottom() <= px(502.));
            let close_y = window.find("shortcuts-close").bounds().center().y;
            let platform_y = window
                .find("shortcuts-platform-windows")
                .bounds()
                .center()
                .y;
            // Allow half a pixel for independent rounding of the button bounds.
            assert!(f32::from(close_y - platform_y).abs() <= 0.5);
            assert!(search.is_focused(window));
            window.press(Shortcut::ESCAPE.key(), cx);
        });
        interact(window, cx, |window, cx| {
            let view = view.read(cx);
            assert!(!view.shortcuts_open());
            if starting {
                assert!(view.composer.focus_handle(cx).is_focused(window));
            } else {
                assert!(view.window_focus.is_focused(window));
            }
        });
    }
}

#[gpui_kit::test]
fn a_native_capture_or_pending_quit_takes_precedence(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    controller.update(cx, |controller, cx| {
        controller.set_capturing_dialog(true, cx)
    });
    interact(window, cx, |window, cx| {
        window.press(Shortcut::TOGGLE_SHORTCUTS.key(), cx)
    });
    assert!(!view.read_with(cx, |view, _| view.shortcuts_open()));
    controller.update(cx, |controller, cx| {
        controller.set_capturing_dialog(false, cx)
    });
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id: TurnId::new(1),
            mode: SessionMode::Build,
            message: Message::user("Running work"),
            selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    controller.update(cx, SessionController::request_quit);
    interact(window, cx, |window, cx| {
        window.press(Shortcut::TOGGLE_SHORTCUTS.key(), cx)
    });
    assert!(!view.read_with(cx, |view, _| view.shortcuts_open()));
}
