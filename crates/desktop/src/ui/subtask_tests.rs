use super::*;
use zevria_foundation::{SubtaskDescriptor, SubtaskId, SubtaskKind, SubtaskStatus};
use zevria_session_api::{SubtaskEvent, TurnEvent};

const TURN: TurnId = TurnId::new(9);

fn launch(
    controller: &Entity<SessionController>,
    name: &str,
    kind: SubtaskKind,
    status: SubtaskStatus,
    cx: &mut TestAppContext,
) -> SubtaskId {
    let id = SubtaskId::new(name);
    event(
        controller,
        E::Subtask(SubtaskEvent::Launched {
            turn_id: TURN,
            call_id: name.into(),
            entry_index: 0,
            descriptor: Box::new(SubtaskDescriptor {
                id: id.clone(),
                parent_session_id: "session".into(),
                title: format!("Inspect {name}"),
                kind,
                workspace: Some(format!("work/{name}")),
                status: SubtaskStatus::Starting,
            }),
        }),
        cx,
    );
    if status != SubtaskStatus::Starting {
        event(
            controller,
            E::Subtask(SubtaskEvent::Status {
                turn_id: TURN,
                id: id.clone(),
                status,
            }),
            cx,
        );
    }
    id
}

#[gpui_kit::test]
fn selected_sidebar_row_uses_an_independent_marker_without_a_left_border(cx: &mut TestAppContext) {
    let (window, _, controller, _) = setup(cx);
    let id = launch(
        &controller,
        "reader",
        SubtaskKind::Explore,
        SubtaskStatus::Completed,
        cx,
    );
    let title_x = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let row = window.find("root-pane");
            let marker = window.find("root-pane-marker");
            assert!(marker.visible());
            assert!(!marker.path().starts_with(row.path()));
            assert_eq!(marker.bounds().size, size(px(2.), px(16.)));
            assert_eq!(marker.bounds().left(), row.bounds().left());
            assert_eq!(marker.bounds().center().y, row.bounds().center().y);
            window.find("root-pane-title").bounds().left()
        })
        .unwrap();
    controller.update(cx, |controller, cx| controller.select_pane(Some(id), cx));
    interact(window, cx, |window, _| {
        assert!(window.try_find("root-pane-marker").is_none());
        // Selecting the root changes its fill and marker, never its text inset.
        assert_eq!(window.find("root-pane-title").bounds().left(), title_x);
    });
}

#[gpui_kit::test]
fn chip_counts_live_subtasks_and_the_compact_panel_stays_open_when_switching(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, _, controller, _) = setup_at_size(cx, 720., 520.);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("status-subtasks").is_none());
        assert!(window.try_find("subtasks-panel").is_none());
    })
    .unwrap();
    let explore = launch(
        &controller,
        "reader",
        SubtaskKind::Explore,
        SubtaskStatus::Running,
        cx,
    );
    let build = launch(
        &controller,
        "writer",
        SubtaskKind::Build,
        SubtaskStatus::Starting,
        cx,
    );
    launch(
        &controller,
        "docs",
        SubtaskKind::Explore,
        SubtaskStatus::Completed,
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("subtasks-panel").is_none());
        assert_eq!(
            window.find("status-subtasks").label(),
            Some("Show subtasks: 2 subtasks")
        );
        window.click("status-subtasks", cx);
    })
    .unwrap();
    event(
        &controller,
        E::Subtask(SubtaskEvent::Status {
            turn_id: TURN,
            id: explore.clone(),
            status: SubtaskStatus::Completed,
        }),
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.find("subtasks-panel").bounds().bottom()
                <= window.find("status-bar").bounds().top()
        );
        assert_eq!(
            window.find("status-subtasks").label(),
            Some("Hide subtasks: 1 subtask")
        );
        assert!(window.find("subtask-conversation-marker").visible());
        assert!(window.try_find("subtask-row-reader-marker").is_none());
        window.click("subtask-row-reader", cx);
    })
    .unwrap();
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .controls
            .selected_child
            .clone()),
        Some(explore)
    );
    event(
        &controller,
        E::Subtask(SubtaskEvent::Status {
            turn_id: TURN,
            id: build,
            status: SubtaskStatus::Failed,
        }),
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("subtasks-panel").visible());
        assert_eq!(
            window.find("status-subtasks").label(),
            Some("Hide subtasks: Subtasks")
        );
        let row = window.find("subtask-row-reader");
        let marker = window.find("subtask-row-reader-marker");
        assert!(marker.visible());
        assert!(!marker.path().starts_with(row.path()));
        assert_eq!(marker.bounds().size, size(px(2.), px(16.)));
        assert_eq!(marker.bounds().left(), row.bounds().left());
        assert_eq!(marker.bounds().center().y, row.bounds().center().y);
        window.click("subtask-conversation", cx);
    })
    .unwrap();
    assert!(controller.read_with(cx, |c, _| {
        c.active().unwrap().model.controls.selected_child.is_none()
    }));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("subtasks-panel").visible());
        window.click("status-subtasks", cx);
        window.render_frame(cx);
        assert!(window.try_find("subtasks-panel").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn running_read_only_child_shows_live_activity_above_the_status_bar(cx: &mut TestAppContext) {
    let (window, _, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let id = launch(
        &controller,
        "reader",
        SubtaskKind::Explore,
        SubtaskStatus::Running,
        cx,
    );
    let child_turn = |turn| {
        E::Subtask(SubtaskEvent::Session {
            id: id.clone(),
            event: Box::new(E::Turn(turn)),
        })
    };
    event(
        &controller,
        child_turn(TurnEvent::Started {
            turn_id: TURN,
            mode: SessionMode::Build,
            message: Message::user("Inspect the parser"),
            file_selections: Default::default(),
            references: vec![],
        }),
        cx,
    );
    let strip = "turn-live-activity";
    let model_inset = |window: &NativeWindow| {
        window.find("status-model-profile").bounds().left()
            - window.find("status-model-slot").bounds().left()
    };
    let mut root_model_inset = None;
    interact(window, cx, |window, _| {
        assert!(
            window.try_find(strip).is_none(),
            "the idle root is still selected"
        );
        root_model_inset = Some(model_inset(window));
    });
    controller.update(cx, |c, cx| c.select_pane(Some(id.clone()), cx));
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        let bounds = assert_live_activity(window, strip, "Waiting for the model");
        assert!(window.try_find("composer-panel").is_none());
        assert!(window.find("status-child-model").visible());
        assert_eq!(Some(model_inset(window)), root_model_inset);
        assert_eq!(
            bounds.bottom() + px(8.),
            window.find("status-bar").bounds().top()
        );
        assert_eq!(spinner_count(&paths), 1);
    });
    event(
        &controller,
        child_turn(TurnEvent::Completed {
            turn_id: TURN,
            message: Message::assistant("The parser is documented."),
            attempt_id: None,
        }),
        cx,
    );
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert!(window.try_find(strip).is_none());
        assert!(window.try_find("composer-panel").is_none());
        assert!(window.find("status-bar").visible());
        assert_eq!(spinner_count(&paths), 0);
    });
}

#[gpui_kit::test]
fn child_cache_is_isolated_and_title_return_restores_the_root_draft(cx: &mut TestAppContext) {
    use zevria_foundation::{ModelProfileRef, ModelRole};
    use zevria_model::TokenUsage;

    let (window, view, controller, _receiver) = setup(cx);
    let started = || TurnEvent::Started {
        turn_id: TURN,
        mode: SessionMode::Build,
        message: Message::user("Measure response cache"),
        file_selections: Default::default(),
        references: vec![],
    };
    let usage = |model_role, cached_tokens| TurnEvent::UsageUpdated {
        turn_id: TURN,
        usage: TokenUsage {
            input_tokens: 100,
            cached_tokens,
            output_tokens: 1,
            total_tokens: 101,
        },
        profile: ModelProfileRef::new("demo", "build"),
        model_role,
        input_token_limit: 96_000,
        context_window_tokens: 128_000,
    };
    event(&controller, E::Turn(started()), cx);
    event(&controller, E::Turn(usage(ModelRole::Build, 83)), cx);
    controller.update(cx, |c, cx| {
        c.edit_draft("The root still owns this draft.".into(), cx)
    });
    let id = launch(
        &controller,
        "child",
        SubtaskKind::Build,
        SubtaskStatus::Running,
        cx,
    );
    let child = |turn| {
        E::Subtask(SubtaskEvent::Session {
            id: id.clone(),
            event: Box::new(E::Turn(turn)),
        })
    };
    event(&controller, child(started()), cx);
    interact(window, cx, |window, cx| window.click("status-subtasks", cx));
    interact(window, cx, |window, cx| {
        window.click("subtask-row-child", cx)
    });
    interact(window, cx, |window, _| {
        assert!(window.try_find("status-cache-hit").is_none());
        assert!(window.try_find("status-context").is_none());
        assert!(window.try_find("composer-panel").is_none());
        assert!(window.try_find("status-jobs").is_none());
    });
    let assert_cache = |expected| {
        move |window: &mut NativeWindow, _: &mut App| {
            assert!(window.find("status-cache-hit").visible());
            assert!(
                test_support::texts(window)
                    .iter()
                    .any(|text| text.visible() && text.text() == expected)
            );
        }
    };
    event(&controller, child(usage(ModelRole::Builder, 0)), cx);
    interact(window, cx, assert_cache("Cache 0.0% (0/100)"));
    interact(window, cx, |window, cx| window.click("back-to-root", cx));
    interact(window, cx, assert_cache("Cache 83.0% (83/100)"));
    interact(window, cx, |window, _| {
        assert!(window.find("subtasks-panel").visible())
    });
    assert_composer(&view, "The root still owns this draft.", cx);
}

#[gpui_kit::test]
fn shortcut_and_slash_open_subtasks_while_busy_and_escape_closes(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id: TURN,
            mode: SessionMode::Build,
            message: Message::user("Run checks"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    launch(
        &controller,
        "reader",
        SubtaskKind::Explore,
        SubtaskStatus::Running,
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("keep this draft", cx);
        window.press(Shortcut::TOGGLE_SUBTASKS.key(), cx);
        window.render_frame(cx);
        assert!(window.find("subtasks-panel").visible());
    })
    .unwrap();
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().draft.clone()),
        "keep this draft"
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("subtasks-panel").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        view.read(cx).composer.clone().update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        window.render_frame(cx);
        window.input("/subtasks", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(receiver.try_recv().is_err());
    controller.read_with(cx, |c, _| {
        assert!(
            c.active().unwrap().model.subtasks_panel_visible(),
            "draft: {:?}",
            c.active().unwrap().draft
        );
        assert!(c.active().unwrap().model.root.is_busy());
        assert!(c.active().unwrap().draft.is_empty());
    });
}

#[gpui_kit::test]
fn subtasks_and_jobs_replace_each_other(cx: &mut TestAppContext) {
    let (window, _, controller, _receiver) = setup(cx);
    launch(
        &controller,
        "reader",
        SubtaskKind::Explore,
        SubtaskStatus::Running,
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(Shortcut::TOGGLE_JOBS.key(), cx);
        window.render_frame(cx);
        assert!(window.find("jobs-panel").visible());
        window.press(Shortcut::TOGGLE_SUBTASKS.key(), cx);
        window.render_frame(cx);
        assert!(window.try_find("jobs-panel").is_none());
        assert!(window.find("subtasks-panel").visible());
        window.press(Shortcut::TOGGLE_JOBS.key(), cx);
        window.render_frame(cx);
        assert!(window.find("jobs-panel").visible());
        assert!(window.try_find("subtasks-panel").is_none());
    })
    .unwrap();
    assert!(!controller.read_with(cx, |c, _| c.active().unwrap().model.controls.subtasks_open));
}
