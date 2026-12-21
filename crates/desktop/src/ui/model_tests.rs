use super::*;
use gpui_kit::Focusable as _;
use zevria_foundation::{ModelContextPolicy, ModelProfileRef, ModelRole, ReasoningLevel as Level};
use zevria_model::models::{
    ModelCandidate, ModelManagementRequest as Request, ModelManagementResult as Result,
    ModelSelection, ModelSelectionScope as Scope,
};
use zevria_session_api::ManagementEvent;
fn context() -> ModelContextPolicy {
    ModelContextPolicy {
        profile: ModelProfileRef::new(
            "fixture",
            "model-with-a-deliberately-long-configured-profile-name",
        ),
        context_window_tokens: 128_000,
        input_token_limit: 100_000,
        retained_user_tokens: 100,
        image_accounting: Default::default(),
    }
}
fn seed(controller: &Entity<SessionController>, cx: &mut TestAppContext) {
    controller.update(cx, |this, cx| {
        for role in ModelRole::ALL {
            this.active_mut()
                .unwrap()
                .model
                .root
                .install_model(role, &context(), None);
            this.active_mut()
                .unwrap()
                .model
                .root
                .install_reasoning(role, Level::Medium);
        }
        this.edit_draft("é draft\nkept across selection".into(), cx);
    });
    cx.run_until_parked();
}
fn list(receiver: &mut Receiver) -> (String, Scope) {
    let SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
        request_id,
        request: Request::List {
            mode: SessionMode::Build,
            scope,
        },
    }) = receiver.try_recv().unwrap()
    else {
        panic!("model list, not a submitted turn")
    };
    (request_id, scope)
}
fn catalog(
    controller: &Entity<SessionController>,
    id: &str,
    scope: Scope,
    cx: &mut TestAppContext,
) {
    catalog_with_tiers(controller, id, scope, Vec::new(), cx);
}

fn catalog_with_tiers(
    controller: &Entity<SessionController>,
    id: &str,
    scope: Scope,
    service_tiers: Vec<zevria_foundation::ServiceTier>,
    cx: &mut TestAppContext,
) {
    event(
        controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id.into(),
            result: Box::new(Result::Catalog {
                session_generation: "test-runtime".into(),
                mode: SessionMode::Build,
                scope,
                current: ModelSelection::new(context().profile, Level::Medium),
                profiles: vec![ModelCandidate {
                    context: context(),
                    reasoning_levels: vec![Level::Medium, Level::High],
                    service_tiers,
                }],
                revision: "r".into(),
            }),
        }),
        cx,
    );
}
#[gpui_kit::test]
fn shortcut_sheet_layers_over_models_and_restores_the_exact_prior_control(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    interact(window, cx, |window, cx| {
        window.press(Shortcut::OPEN_MODELS.key(), cx)
    });
    let (id, scope) = list(&mut receiver);
    let mut model_focus = None;
    interact(window, cx, |window, cx| {
        assert!(view.read(cx).model_picker_has_focus(window, cx));
        model_focus = window.focused(cx);
        window.press(Shortcut::TOGGLE_SHORTCUTS.key(), cx);
    });
    // Completing the asynchronous catalog must not refocus the models behind the sheet.
    catalog(&controller, &id, scope, cx);
    interact(window, cx, |window, cx| {
        assert!(window.find("shortcuts-sheet").visible());
        assert!(!view.read(cx).model_picker_has_focus(window, cx));
        window.press(Shortcut::ESCAPE.key(), cx);
    });
    interact(window, cx, |window, cx| {
        assert!(window.try_find("shortcuts-sheet").is_none());
        assert!(view.read(cx).model_picker_has_focus(window, cx));
        assert_eq!(window.focused(cx), model_focus);
    });
    assert!(receiver.is_empty());
    assert_composer(&view, "é draft\nkept across selection", cx);
}

#[gpui_kit::test]
fn compact_status_shortcut_and_menu_open_one_session_only_lifecycle(cx: &mut TestAppContext) {
    for entry in ["click", "shortcut", "menu"] {
        let (window, view, controller, mut receiver) = setup_at_size(cx, 720., 520.);
        seed(&controller, cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let control = window.find("status-model");
            assert!(control.visible());
            assert!(control.bounds().right() <= px(720.));
            match entry {
                "click" => window.click("status-model", cx),
                "shortcut" => window.press(Shortcut::OPEN_MODELS.key(), cx),
                _ => view.read(cx).composer.focus_handle(cx).dispatch_action(
                    &actions::OpenModels,
                    window,
                    cx,
                ),
            }
        })
        .unwrap();
        cx.run_until_parked();
        let (id, scope) = list(&mut receiver);
        assert_eq!(scope, Scope::SessionOnly);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("model-picker").visible());
            let bounds = window.find("model-picker").bounds();
            assert!(bounds.origin.x >= px(0.) && bounds.right() <= px(720.));
            assert!(bounds.origin.y >= px(0.) && bounds.bottom() <= px(520.));
            window.press(Shortcut::OPEN_MODELS.key(), cx);
            window.press(Shortcut::CONFIRM.key(), cx); // Never a background Plan/decision action.
        })
        .unwrap();
        assert!(receiver.try_recv().is_err());
        assert_eq!(
            controller.read_with(cx, |c, _| c.active().unwrap().draft.clone()),
            "é draft\nkept across selection"
        );
        catalog(&controller, &id, scope, cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            for _ in 0..12 {
                window.press("tab", cx);
                assert!(view.read(cx).model_picker_has_focus(window, cx));
            }
            for _ in 0..12 {
                window.press("shift-tab", cx);
                assert!(view.read(cx).model_picker_has_focus(window, cx));
            }
        })
        .unwrap();
        interact(window, cx, |window, cx| {
            assert_text_in(
                window,
                "model-picker-scope",
                "Changes this session only. Your default stays the same.",
            );
            if entry == "click" {
                window.click("model-close", cx);
            } else {
                window.press("escape", cx);
            }
        });
        interact(window, cx, |window, _| {
            assert_eq!(window.find("model-close").disabled(), Some(true));
        });
        assert!(matches!(
            receiver.try_recv().unwrap(),
            SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
                request: Request::Cancel,
                ..
            })
        ));
        assert!(controller.read_with(cx, |c, _| {
            c.active().unwrap().model.controls.models.is_open()
        }));
        event(
            &controller,
            E::Manage(ManagementEvent::ModelsResult {
                request_id: id,
                result: Box::new(Result::Cancelled),
            }),
            cx,
        );
        assert!(!controller.read_with(cx, |c, _| c.active().unwrap().model.root.is_busy()));
    }
}
#[gpui_kit::test]
fn search_effort_apply_and_escape_preserve_nonempty_thinking_disclosures_and_focus(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    let replay = zevria_model::ProviderReplay::openai_responses(
        context().profile,
        vec![
            serde_json::json!({"type":"reasoning","id":"native","summary":[{"type":"summary_text","text":"saved visible thinking"}],"encrypted_content":"cipher"}),
            serde_json::json!({"type":"message","role":"assistant","id":"message","status":"completed","content":[{"type":"output_text","text":"saved answer","annotations":[]}]}),
        ],
    );
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![
                zevria_transcript::transcript::TranscriptItem::Message(Message::user(
                    "saved prompt",
                )),
                zevria_transcript::transcript::TranscriptItem::provider_message(replay).unwrap(),
            ]);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(Shortcut::EXPAND_THINKING.key(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let transcript = view.read_with(cx, |v, _| v.transcript.clone());
    let before = transcript.read_with(cx, |v, cx| {
        v.test_data(cx)
            .iter()
            .map(|b| (b.data.key.clone(), b.expanded))
            .collect::<Vec<_>>()
    });
    let epoch = controller.read_with(cx, |c, _| {
        c.active().unwrap().model.root.conversation.epoch()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::OPEN_MODELS.key(), cx)
    })
    .unwrap();
    cx.run_until_parked();
    let (id, scope) = list(&mut receiver);
    assert_eq!(
        transcript.read_with(cx, |v, cx| v
            .test_data(cx)
            .iter()
            .map(|b| (b.data.key.clone(), b.expanded))
            .collect::<Vec<_>>()),
        before,
        "management must not insert even a transient conversation activity row"
    );
    catalog(&controller, &id, scope, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        receiver.try_recv().is_err(),
        "choosing a model does not apply anything"
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("model-efforts").visible());
        assert!(window.try_find("model-service-tiers").is_none());
        assert!(window.try_find("model-summary-current").is_none());
        assert!(window.try_find("model-summary-target").is_none());
        assert!(window.try_find("model-context-hint").is_none());
        let medium = window.find(("model-effort", 0usize));
        assert_eq!(medium.label(), Some("medium (selected, current)"));
        assert_eq!(
            medium.description(),
            Some("Thinking effort: medium (← / →)")
        );
        window.press("right", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(("model-effort", 0usize)).label(),
            Some("medium (current)")
        );
        assert_eq!(
            window.find(("model-effort", 1usize)).label(),
            Some("high (selected)")
        );
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        matches!(receiver.try_recv().unwrap(), SessionCommand::Manage(zevria_session_api::ManagementCommand::Models { request: Request::Select { target, scope: Scope::SessionOnly, .. }, .. }) if target.reasoning_level == Level::High && target.service_tier.is_none())
    );
    cx.update_window(window.into(), |_, window, cx| window.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
            request: Request::Cancel,
            ..
        })
    ));
    // Persistence already committed; its acknowledgement wins the cancel race.
    event(
        &controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id,
            result: Box::new(Result::Changed {
                role: ModelRole::Build,
                scope,
                context: context(),
                reasoning_level: Level::High,
                service_tier: None,
                snapshot: None,
                revision: "r".into(),
                unchanged: false,
            }),
        }),
        cx,
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .root
            .conversation
            .epoch()),
        epoch
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().draft.clone()),
        "é draft\nkept across selection"
    );
    assert_eq!(
        transcript.read_with(cx, |v, cx| v
            .test_data(cx)
            .iter()
            .map(|b| (b.data.key.clone(), b.expanded))
            .collect::<Vec<_>>()),
        before
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .composer
                .focus_handle(cx)
                .contains_focused(window, cx)
        );
    })
    .unwrap();
}
#[gpui_kit::test]
fn native_model_effort_tier_and_apply_buttons_keep_enter_and_space_ownership(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::ServiceTier::{Flex, Priority};
    let (window, view, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::OPEN_MODELS.key(), cx)
    })
    .unwrap();
    cx.run_until_parked();
    let (id, scope) = list(&mut receiver);
    catalog_with_tiers(&controller, &id, scope, vec![Flex, Priority], cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        for _ in 0..12 {
            if window.find(("choose-model", 0usize)).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find(("choose-model", 0usize)).focused(), Some(true));
        window.press("right", cx);
        assert_eq!(
            controller
                .read(cx)
                .active()
                .unwrap()
                .model
                .controls
                .models
                .staged()
                .unwrap()
                .reasoning,
            1
        );
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        receiver.try_recv().is_err(),
        "a focused model button only selects the model"
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        for _ in 0..12 {
            if window.find(("model-effort", 1usize)).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find(("model-effort", 1usize)).focused(), Some(true));
        window.press("left", cx);
        assert_eq!(
            controller
                .read(cx)
                .active()
                .unwrap()
                .model
                .controls
                .models
                .staged()
                .unwrap()
                .reasoning,
            0
        );
        window.press("space", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        receiver.try_recv().is_err(),
        "a focused effort button does not apply the request"
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .controls
            .models
            .staged()
            .unwrap()
            .reasoning),
        1
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("model-service-tiers").visible());
        assert_eq!(
            window.find(("model-effort", 0usize)).label(),
            Some("medium (current)")
        );
        assert_eq!(
            window.find(("model-service-tier", 0usize)).label(),
            Some("unset (omit) (selected, current)")
        );
        for index in 0..3 {
            assert!(
                window
                    .find(("model-service-tier", index as usize))
                    .visible()
            );
        }
        // Reverse traversal visits every tier and never leaves the sheet.
        for _ in 0..16 {
            if window.find(("model-service-tier", 1usize)).focused() == Some(true) {
                break;
            }
            window.press("shift-tab", cx);
            assert!(view.read(cx).model_picker_has_focus(window, cx));
        }
        assert_eq!(
            window.find(("model-service-tier", 1usize)).focused(),
            Some(true)
        );
        window.press("shift-left", cx);
        assert_eq!(
            controller
                .read(cx)
                .active()
                .unwrap()
                .model
                .controls
                .models
                .staged()
                .unwrap()
                .service_tier,
            Some(Priority)
        );
        window.press("space", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .controls
            .models
            .staged_selection()),
        Some(ModelSelection::new(context().profile, Level::High).with_service_tier(Some(Flex)))
    );
    assert!(receiver.try_recv().is_err());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("model-service-tier", 2usize), cx);
        for _ in 0..16 {
            if window.find("model-apply").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("model-apply").focused(), Some(true));
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        matches!(receiver.try_recv().unwrap(), SessionCommand::Manage(zevria_session_api::ManagementCommand::Models { request: Request::Select { target, .. }, .. }) if target.reasoning_level == Level::High && target.service_tier == Some(Priority))
    );
    event(
        &controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id,
            result: Box::new(Result::Changed {
                role: ModelRole::Build,
                scope,
                context: context(),
                reasoning_level: Level::High,
                service_tier: Some(Priority),
                snapshot: None,
                revision: "r".into(),
                unchanged: false,
            }),
        }),
        cx,
    );
    controller.read_with(cx, |c, _| {
        let status = crate::ui::status::StatusLine::new(&c.active().unwrap().model.root, false);
        assert!(status.model_label().ends_with(" · high · priority"));
        assert_eq!(c.active().unwrap().draft, "é draft\nkept across selection");
    });
}

#[gpui_kit::test]
fn switching_models_in_the_sheet_hides_unsupported_tiers_and_allows_unsetting(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::ServiceTier::{Flex, Priority};

    let (window, view, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    controller.update(cx, |this, cx| {
        this.open_model_picker(Scope::SessionAndDefault, cx)
    });
    cx.run_until_parked();
    let (id, scope) = list(&mut receiver);
    let openai = ModelProfileRef::new("openai", "gpt-test");
    let deepseek = ModelProfileRef::new("deepseek", "deepseek-test");
    let current =
        ModelSelection::new(openai.clone(), Level::Medium).with_service_tier(Some(Priority));
    let candidate = |profile, service_tiers| ModelCandidate {
        context: ModelContextPolicy {
            profile,
            ..context()
        },
        reasoning_levels: vec![Level::Medium],
        service_tiers,
    };
    event(
        &controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id.clone(),
            result: Box::new(Result::Catalog {
                session_generation: "test-runtime".into(),
                mode: SessionMode::Build,
                scope,
                current,
                profiles: vec![
                    candidate(openai.clone(), vec![Priority, Flex]),
                    candidate(deepseek.clone(), Vec::new()),
                ],
                revision: "r".into(),
            }),
        }),
        cx,
    );
    let submitted = |receiver: &mut Receiver| {
        let SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
            request_id,
            request: Request::Select { target, .. },
        }) = receiver.try_recv().unwrap()
        else {
            panic!("model selection request");
        };
        assert_eq!(request_id, id, "the same sheet remains open");
        target
    };
    interact(window, cx, |window, cx| {
        assert!(window.find("model-service-tiers").visible());
        for _ in 0..12 {
            if window.find(("model-service-tier", 1usize)).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(
            window.find(("model-service-tier", 1usize)).focused(),
            Some(true)
        );
        window.press("down", cx);
    });
    interact(window, cx, |window, cx| {
        assert!(window.try_find("model-service-tiers").is_none());
        assert!(
            view.read(cx).model_picker_has_focus(window, cx),
            "changing to a model without the focused tier must keep focus in the sheet"
        );
        assert_eq!(window.find(("model-option", 1usize)).selected(), Some(true));
        assert_eq!(
            window.find(("model-effort", 0usize)).label(),
            Some("medium (selected)")
        );
        assert_eq!(
            controller
                .read(cx)
                .active()
                .unwrap()
                .model
                .controls
                .models
                .staged_selection(),
            Some(ModelSelection::new(deepseek.clone(), Level::Medium))
        );
        window.click("model-apply", cx);
    });
    assert_eq!(
        submitted(&mut receiver),
        ModelSelection::new(deepseek, Level::Medium)
    );

    // A failed save keeps the same picker open and leaves the current tier intact.
    event(
        &controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id.clone(),
            result: Box::new(Result::rejected("save_failed", "Config is read-only.")),
        }),
        cx,
    );
    interact(window, cx, |window, cx| {
        window.click(("choose-model", 0usize), cx)
    });
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .controls
            .models
            .staged_selection()),
        Some(ModelSelection::new(openai.clone(), Level::Medium).with_service_tier(Some(Priority)))
    );
    interact(window, cx, |window, cx| {
        assert!(window.find("model-service-tiers").visible());
        window.click(("model-service-tier", 0usize), cx); // unset (omit)
    });
    interact(window, cx, |window, cx| window.click("model-apply", cx));
    assert_eq!(
        submitted(&mut receiver),
        ModelSelection::new(openai, Level::Medium)
    );
}

#[track_caller]
fn assert_text_in(window: &NativeWindow, id: impl Into<ElementId>, expected: &str) {
    assert_text_inset(window, id, expected, px(0.));
}

#[track_caller]
fn assert_text_inset(
    window: &NativeWindow,
    id: impl Into<ElementId>,
    expected: &str,
    inset: Pixels,
) {
    let id = id.into();
    let bounds = window.find(id.clone()).bounds();
    assert!(
        test_support::texts(window).iter().any(|text| {
            let text_bounds = text.bounds();
            text.path().contains(&id)
                && text.visible()
                && text.text() == expected
                && text_bounds.origin.x >= bounds.origin.x + inset
                && text_bounds.right() <= bounds.right() - inset
        }),
        "{expected:?} should be fully visible in {id:?}"
    );
}

#[gpui_kit::test]
fn compact_sheet_keeps_model_metadata_and_settings_visible_above_the_actions(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::ServiceTier::{Auto, Default, Flex, Priority};
    for tokens in [
        zevria_theme::ZEVRIA_GRAPHITE,
        zevria_theme::ZEVRIA_GRAPHITE_LIGHT,
    ] {
        let (window, _, controller, mut receiver) = setup_at_size(cx, 720., 520.);
        cx.update(|cx| theme::apply(tokens, cx));
        seed(&controller, cx);
        controller.update(cx, |c, cx| {
            c.active_mut()
                .unwrap()
                .model
                .root
                .session
                .install_service_tier(ModelRole::Build, Some(Priority));
            c.open_model_picker(Scope::SessionAndDefault, cx);
        });
        cx.run_until_parked();
        let (id, scope) = list(&mut receiver);
        let current =
            ModelSelection::new(context().profile, Level::Medium).with_service_tier(Some(Priority));
        let target_context = ModelContextPolicy {
            profile: ModelProfileRef::new(
                "other-provider",
                "different-model-with-an-extremely-long-configured-name-to-exercise-truncation",
            ),
            ..context()
        };
        let candidate = |context| ModelCandidate {
            context,
            reasoning_levels: vec![Level::Low, Level::Medium, Level::High],
            service_tiers: vec![Auto, Default, Flex, Priority],
        };
        event(
            &controller,
            E::Manage(ManagementEvent::ModelsResult {
                request_id: id,
                result: Box::new(Result::Catalog {
                    session_generation: "test-runtime".into(),
                    mode: SessionMode::Build,
                    scope,
                    current: current.clone(),
                    profiles: vec![candidate(target_context.clone()), candidate(context())],
                    revision: "r".into(),
                }),
            }),
            cx,
        );
        interact(window, cx, |window, cx| {
            assert_eq!(
                window.find(("model-option", 0usize)).selected(),
                Some(false)
            );
            assert_eq!(window.find(("model-option", 1usize)).selected(), Some(true));
            assert_eq!(
                window.find(("model-service-tier", 4usize)).label(),
                Some("priority (selected, current)")
            );
            assert_ne!(window.find("model-apply").disabled(), Some(true));
            window.click(("choose-model", 0usize), cx);
        });
        interact(window, cx, |window, cx| {
            assert_eq!(window.find(("model-option", 0usize)).selected(), Some(true));
            assert_eq!(
                window.find(("model-option", 1usize)).selected(),
                Some(false)
            );
            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find(("model-option", 1usize)).selected(),
                Some(true),
                "Down starts from the clicked row"
            );
            window.press("up", cx);
            window.press("right", cx);
            window.press("shift-left", cx);
        });
        interact(window, cx, |window, _| {
            assert_eq!(window.find(("model-option", 0usize)).selected(), Some(true));
            assert_eq!(
                window.find(("model-option", 1usize)).selected(),
                Some(false)
            );
            assert!(window.try_find(("model-option-badge", 0usize)).is_none());
            assert_text_in(window, ("model-option-badge", 1usize), "Current");
            for index in 0..2usize {
                assert_text_in(window, ("model-option", index), "128k");
            }
            for (index, label) in ["unset (omit)", "auto", "default", "flex", "priority"]
                .into_iter()
                .enumerate()
            {
                assert_text_in(window, ("model-service-tier", index), label);
            }
            assert_eq!(
                window.find(("model-effort", 2usize)).label(),
                Some("high (selected)")
            );
            assert_eq!(
                window.find(("model-service-tier", 3usize)).label(),
                Some("flex (selected)")
            );
            assert_eq!(
                window.find(("model-effort", 1usize)).label(),
                Some("medium")
            );
            assert_eq!(
                window.find(("model-service-tier", 4usize)).label(),
                Some("priority")
            );
            assert_text_in(
                window,
                "model-context-hint",
                "Switching models may require a source-model call to convert context.",
            );
            let body_bounds = window.find("model-picker-body").bounds();
            let hint_bounds = window.find("model-context-hint").bounds();
            assert!(
                hint_bounds.origin.y >= body_bounds.origin.y
                    && hint_bounds.bottom() <= body_bounds.bottom(),
                "the context note must fit without scrolling: hint {hint_bounds:?}, body {body_bounds:?}"
            );
            let bounds = window.find("model-picker").bounds();
            assert!(
                bounds.origin.x >= px(0.)
                    && bounds.right() <= px(720.)
                    && bounds.origin.y >= px(0.)
                    && bounds.bottom() <= px(520.)
            );
            let footer_top = window.find("model-picker-footer").bounds().origin.y;
            let list = window.find("model-options").bounds();
            assert!(window.find("model-list-heading").bounds().bottom() <= list.origin.y);
            // At the minimum viewport, the current and staged rows both fit.
            for index in 0..2usize {
                let row = window.find(("model-option", index)).bounds();
                assert!(row.origin.y >= list.origin.y && row.bottom() <= list.bottom());
            }
            assert_text_in(window, "model-shortcut-hint", "Select model");
            assert_text_in(
                window,
                "model-picker-scope",
                "Changes this session and sets the default for this mode.",
            );
            for id in [
                "model-options",
                "model-efforts",
                "model-service-tiers",
                "model-context-hint",
                "model-cancel",
                "model-apply",
            ] {
                let control = window.find(id);
                assert!(control.visible(), "{control:?}");
                let b = control.bounds();
                assert!(
                    b.origin.x >= bounds.origin.x
                        && b.right() <= bounds.right()
                        && b.origin.y >= bounds.origin.y
                        && b.bottom() <= bounds.bottom(),
                    "{control:?}"
                );
                if id != "model-cancel" && id != "model-apply" {
                    assert!(
                        b.bottom() <= footer_top,
                        "{control:?} must not clip under the footer"
                    );
                }
            }
        });
        assert!(receiver.try_recv().is_err());
        assert_eq!(
            controller.read_with(cx, |c, _| c
                .active()
                .unwrap()
                .model
                .controls
                .models
                .staged_selection()),
            Some(
                ModelSelection::new(target_context.profile, Level::High)
                    .with_service_tier(Some(Flex))
            )
        );
    }
}

#[gpui_kit::test]
fn compact_tier_track_fits_five_options_and_the_full_catalog(cx: &mut TestAppContext) {
    use zevria_foundation::ServiceTier;

    // Both catalogs include the extra "unset (omit)" segment.
    for tiers in [&ServiceTier::ALL[..4], ServiceTier::ALL.as_slice()] {
        let (window, _, controller, mut receiver) = setup_at_size(cx, 720., 520.);
        seed(&controller, cx);
        interact(window, cx, |window, cx| {
            window.press(Shortcut::OPEN_MODELS.key(), cx)
        });
        let (id, scope) = list(&mut receiver);
        catalog_with_tiers(&controller, &id, scope, tiers.to_vec(), cx);
        let assert_tiers_fit = |window: &NativeWindow| {
            let track = window.find("model-service-tiers").bounds();
            for (index, label) in std::iter::once("unset (omit)")
                .chain(tiers.iter().copied().map(ServiceTier::as_str))
                .enumerate()
            {
                let id = ("model-service-tier", index);
                let bounds = window.find(id).bounds();
                assert!(
                    bounds.origin.x >= track.origin.x + px(1.)
                        && bounds.right() <= track.right() - px(1.),
                    "{label} lies outside the {}-segment track: {bounds:?} vs {track:?}",
                    tiers.len() + 1
                );
                assert_eq!(bounds.origin.y, track.origin.y + px(1.));
                assert_eq!(bounds.bottom(), track.bottom() - px(1.));
                // Kit clips at the button's padded content edge, not its outer edge.
                assert_text_inset(window, id, label, px(6.));
            }
        };
        interact(window, cx, |window, cx| {
            let unset = window.find(("model-service-tier", 0usize));
            assert_eq!(unset.label(), Some("unset (omit) (selected, current)"));
            assert_eq!(
                unset.description(),
                Some("Service tier: unset (omit) (Shift+← / →)")
            );
            assert_tiers_fit(window);
            window.click(("model-service-tier", tiers.len()), cx);
        });
        interact(window, cx, |window, _| {
            assert_eq!(
                window.find(("model-service-tier", 0usize)).label(),
                Some("unset (omit) (current)")
            );
            let selected = format!("{} (selected)", tiers.last().unwrap());
            assert_eq!(
                window.find(("model-service-tier", tiers.len())).label(),
                Some(selected.as_str())
            );
            assert_tiers_fit(window);
        });
    }
}

#[gpui_kit::test]
fn compact_catalog_scroll_keeps_heading_and_actions_pinned(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup_at_size(cx, 720., 520.);
    seed(&controller, cx);
    interact(window, cx, |window, cx| {
        window.press(Shortcut::OPEN_MODELS.key(), cx)
    });
    let (id, scope) = list(&mut receiver);
    let profiles = (0..6)
        .map(|index| ModelCandidate {
            context: if index == 0 {
                context()
            } else {
                ModelContextPolicy {
                    profile: ModelProfileRef::new("fixture", format!("model-{index}")),
                    ..context()
                }
            },
            reasoning_levels: vec![Level::Medium],
            service_tiers: vec![],
        })
        .collect();
    event(
        &controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id,
            result: Box::new(Result::Catalog {
                session_generation: "test-runtime".into(),
                mode: SessionMode::Build,
                scope,
                current: ModelSelection::new(context().profile, Level::Medium),
                profiles,
                revision: "r".into(),
            }),
        }),
        cx,
    );
    // The first switch adds the conversion hint; measure from that layout.
    interact(window, cx, |window, cx| window.press("down", cx));
    let chrome_ids = ["model-list-heading", "model-picker-footer"];
    let mut before = None;
    interact(window, cx, |window, _| {
        before = Some(chrome_ids.map(|id| window.find(id).bounds()));
    });
    for _ in 0..4 {
        interact(window, cx, |window, cx| window.press("down", cx));
    }
    interact(window, cx, |window, _| {
        assert_eq!(before, Some(chrome_ids.map(|id| window.find(id).bounds())));
        let list = window.find("model-options").bounds();
        let last = window.find(("model-option", 5usize));
        assert_eq!(last.selected(), Some(true));
        assert!(last.visible());
        let last = last.bounds();
        assert!(last.origin.y >= list.origin.y && last.bottom() <= list.bottom());
    });
    assert!(
        receiver.try_recv().is_err(),
        "scrolling must not apply the model"
    );
}

#[gpui_kit::test]
fn search_arrows_edit_text_and_enter_stages_a_filtered_model_without_applying(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::ServiceTier::{Flex, Priority};
    let (window, _, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    interact(window, cx, |window, cx| {
        window.press(Shortcut::OPEN_MODELS.key(), cx)
    });
    let (id, scope) = list(&mut receiver);
    let mut other = context();
    other.profile = ModelProfileRef::new("other", "choice");
    let candidate = |context, service_tiers| ModelCandidate {
        context,
        reasoning_levels: vec![Level::Medium, Level::High],
        service_tiers,
    };
    let current = ModelSelection::new(context().profile, Level::Medium);
    event(
        &controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id,
            result: Box::new(Result::Catalog {
                session_generation: "test-runtime".into(),
                mode: SessionMode::Build,
                scope,
                current: current.clone(),
                profiles: vec![
                    candidate(context(), vec![]),
                    candidate(other.clone(), vec![Flex, Priority]),
                ],
                revision: "r".into(),
            }),
        }),
        cx,
    );
    interact(window, cx, |window, cx| window.press("z", cx));
    interact(window, cx, |window, cx| {
        assert_text_in(
            window,
            "model-options-empty",
            "No models match. Try another search or clear the filter.",
        );
        assert!(window.try_find("model-shortcut-hint").is_none());
        window.click("model-clear-search", cx);
    });
    interact(window, cx, |window, _| {
        assert!(window.try_find("model-options-empty").is_none());
        assert!(window.try_find("model-clear-search").is_none());
        assert_eq!(window.find(("model-option", 0usize)).selected(), Some(true));
    });
    // Clearing returns focus to search; horizontal arrows still edit the query.
    for key in ["o", "t", "h", "z", "left", "right", "shift-left", "e", "r"] {
        interact(window, cx, |window, cx| window.press(key, cx));
    }
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .controls
            .models
            .staged_selection()),
        Some(current)
    );
    interact(window, cx, |window, cx| {
        assert!(window.try_find(("model-option", 0usize)).is_none());
        assert_eq!(
            window.find(("model-option", 1usize)).selected(),
            Some(false)
        );
        window.press("enter", cx);
    });
    assert!(receiver.try_recv().is_err());
    interact(window, cx, |window, cx| {
        assert_eq!(window.find(("model-option", 1usize)).selected(), Some(true));
        assert_eq!(
            window.find(("model-effort", 0usize)).label(),
            Some("medium (selected)")
        );
        assert_eq!(
            window.find(("model-service-tier", 0usize)).label(),
            Some("unset (omit) (selected)")
        );
        window.press("left", cx); // effort wraps from medium to high
        window.press("shift-right", cx); // tier advances from unset to flex
    });
    interact(window, cx, |window, cx| {
        assert_eq!(
            window.find(("model-effort", 1usize)).label(),
            Some("high (selected)")
        );
        assert_eq!(
            window.find(("model-service-tier", 1usize)).label(),
            Some("flex (selected)")
        );
        assert_eq!(
            window.find(("model-service-tier", 0usize)).label(),
            Some("unset (omit)")
        );
        window.press("enter", cx);
    });
    assert!(
        matches!(receiver.try_recv().unwrap(), SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
        request: Request::Select { target, .. }, ..
    }) if target == ModelSelection::new(other.profile, Level::High).with_service_tier(Some(Flex)))
    );
}

#[gpui_kit::test]
fn clicking_inline_settings_leaves_search_so_arrows_work_immediately(cx: &mut TestAppContext) {
    use zevria_foundation::ServiceTier::{Flex, Priority};
    for (button, arrow) in [
        ("model-service-tier", "right"),
        ("model-effort", "shift-right"),
    ] {
        let (window, _, controller, mut receiver) = setup(cx);
        seed(&controller, cx);
        interact(window, cx, |window, cx| {
            window.press(Shortcut::OPEN_MODELS.key(), cx)
        });
        let (id, scope) = list(&mut receiver);
        catalog_with_tiers(&controller, &id, scope, vec![Flex, Priority], cx);
        interact(window, cx, |window, cx| window.click((button, 1usize), cx));
        interact(window, cx, |window, cx| window.press(arrow, cx));
        assert_eq!(
            controller.read_with(cx, |c, _| c
                .active()
                .unwrap()
                .model
                .controls
                .models
                .staged_selection()),
            Some(ModelSelection::new(context().profile, Level::High).with_service_tier(Some(Flex)))
        );
        assert!(
            receiver.try_recv().is_err(),
            "clicking a setting never applies it"
        );
    }
}

#[gpui_kit::test]
fn unchanged_selection_can_be_saved_as_global_default(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    controller.update(cx, |c, cx| {
        c.open_model_picker(Scope::SessionAndDefault, cx)
    });
    cx.run_until_parked();
    let (id, scope) = list(&mut receiver);
    catalog(&controller, &id, scope, cx);
    interact(window, cx, |window, cx| window.click("model-apply", cx));
    assert!(
        matches!(receiver.try_recv().unwrap(), SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
        request: Request::Select { target, scope: Scope::SessionAndDefault, .. }, ..
    }) if target == ModelSelection::new(context().profile, Level::Medium))
    );
}

#[gpui_kit::test]
fn compact_status_preserves_reasoning_and_explicit_tier_with_long_model_names(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::ServiceTier::Priority;
    let (window, _, controller, _) = setup_at_size(cx, 720., 520.);
    seed(&controller, cx);
    interact(window, cx, |window, _| {
        assert!(window.try_find("status-service-tier").is_none());
    });
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .session
            .install_service_tier(ModelRole::Build, Some(Priority));
        cx.notify();
    });
    cx.run_until_parked();
    interact(window, cx, |window, _| {
        assert_text_in(window, "status-reasoning", "· medium");
        assert_text_in(window, "status-service-tier", "priority");
        let tier = window.find("status-service-tier").bounds();
        let status = window.find("status-model").bounds();
        assert!(
            tier.origin.x >= status.origin.x
                && tier.right() <= status.right()
                && tier.right() <= px(720.)
        );
        assert!(
            tier.origin.y >= status.origin.y
                && tier.bottom() <= status.bottom()
                && tier.bottom() <= px(520.)
        );
    });
}

fn assert_quiet_management(
    window: Window,
    controller: &Entity<SessionController>,
    paths: &RefCell<Vec<String>>,
    expected: &str,
    active: bool,
    cx: &mut TestAppContext,
) {
    controller.read_with(cx, |c, _| {
        assert!(c.active().unwrap().model.root.is_busy());
        assert!(!c.clock_required());
    });
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert!(window.try_find("root-pane-active").is_none());
        assert_eq!(spinner_count(paths), 0);
        assert_status_activity(window, expected, active);
    });
}

#[gpui_kit::test]
fn picker_browsing_and_mode_selection_do_not_animate_or_tick(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup(cx);
    let paths = record_icon_paths(cx);
    seed(&controller, cx);
    controller.update(cx, |c, cx| {
        c.open_model_picker(Scope::SessionAndDefault, cx)
    });
    cx.run_until_parked();
    let (id, scope) = list(&mut receiver);
    assert_quiet_management(
        window,
        &controller,
        &paths,
        "Loading configured models…",
        true,
        cx,
    );
    catalog(&controller, &id, scope, cx);
    assert_quiet_management(window, &controller, &paths, "Choosing a model", false, cx);
    controller.update(cx, |c, cx| c.cancel_model_selection(cx));
    cx.run_until_parked();
    assert_quiet_management(
        window,
        &controller,
        &paths,
        "Cancelling model selection…",
        true,
        cx,
    );
    event(
        &controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id,
            result: Box::new(Result::Cancelled),
        }),
        cx,
    );
    controller.update(cx, |c, cx| c.select_mode(SessionMode::Plan, cx));
    cx.run_until_parked();
    assert_quiet_management(window, &controller, &paths, "Switching mode", false, cx);
}

#[gpui_kit::test]
fn escape_before_catalog_keeps_cancellation_owned_until_acknowledged(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::OPEN_MODELS.key(), cx)
    })
    .unwrap();
    cx.run_until_parked();
    let (id, scope) = list(&mut receiver);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
            request: Request::Cancel,
            ..
        })
    ));
    catalog(&controller, &id, scope, cx);
    assert!(controller.read_with(cx, |c, _| matches!(
        c.active().unwrap().model.controls.models.phase,
        zevria_presentation::models::ModelPhase::Cancelling { .. }
    )));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).model_picker_has_focus(window, cx));
    })
    .unwrap();
    event(
        &controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id,
            result: Box::new(Result::Cancelled),
        }),
        cx,
    );
    assert!(!controller.read_with(cx, |c, _| {
        c.active().unwrap().model.controls.models.is_open()
    }));
}

#[gpui_kit::test]
fn conversion_and_partial_save_errors_keep_native_controls_visible_at_minimum_size(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::ServiceTier::Priority;

    for (cancel_focused, tokens) in [
        (true, zevria_theme::ZEVRIA_GRAPHITE),
        (false, zevria_theme::ZEVRIA_GRAPHITE_LIGHT),
    ] {
        let (window, view, controller, mut receiver) = setup_at_size(cx, 720., 520.);
        let paths = record_icon_paths(cx);
        cx.update(|cx| theme::apply(tokens, cx));
        seed(&controller, cx);
        controller.update(cx, |c, cx| {
            c.active_mut()
                .unwrap()
                .model
                .root
                .session
                .install_service_tier(ModelRole::Build, Some(Priority));
            c.open_model_picker(Scope::SessionAndDefault, cx);
        });
        cx.run_until_parked();
        let (id, scope) = list(&mut receiver);
        let source =
            ModelSelection::new(context().profile, Level::Medium).with_service_tier(Some(Priority));
        let mut destination = context();
        destination.profile =
            ModelProfileRef::new("other-provider", "other-model-with-a-long-configured-name");
        event(
            &controller,
            E::Manage(ManagementEvent::ModelsResult {
                request_id: id.clone(),
                result: Box::new(Result::Catalog {
                    session_generation: "test-runtime".into(),
                    mode: SessionMode::Build,
                    scope,
                    current: source.clone(),
                    profiles: vec![
                        ModelCandidate {
                            context: context(),
                            reasoning_levels: vec![Level::Medium],
                            service_tiers: vec![Priority],
                        },
                        ModelCandidate {
                            context: destination.clone(),
                            reasoning_levels: vec![Level::Medium, Level::High],
                            service_tiers: Vec::new(),
                        },
                    ],
                    revision: "r".into(),
                }),
            }),
            cx,
        );
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("down", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("right", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
            request: Request::Select { target, .. },
            ..
        }) = receiver.try_recv().unwrap()
        else {
            panic!("explicit effort selection")
        };
        assert_quiet_management(
            window,
            &controller,
            &paths,
            "Applying model selection…",
            true,
            cx,
        );
        let preview = zevria_model::models::ModelSelectionPreview { request_id: id.clone(), session_generation: "native-runtime".into(), generation: 19, mode: SessionMode::Build, scope, target, source, revision: "r".into(), reason: "The effective checkpoint contains source-model-only opaque context. Conversion makes a source-model call and can lose detail. ".repeat(8) };
        event(
            &controller,
            E::Manage(ManagementEvent::ModelsResult {
                request_id: id.clone(),
                result: Box::new(Result::ConfirmationRequired(preview.clone())),
            }),
            cx,
        );
        assert!(
            receiver.try_recv().is_err(),
            "a preview never confirms itself"
        );
        assert_quiet_management(window, &controller, &paths, "Choosing a model", false, cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            for button in ["model-apply", "model-cancel"] {
                assert!(window.find(button).visible());
                assert!(window.find(button).bounds().bottom() <= px(520.));
            }
            let current_row = window.find("model-summary-current");
            let target_row = window.find("model-summary-target");
            assert!(current_row.visible() && target_row.visible());
            assert!(current_row.bounds().bottom() <= target_row.bounds().origin.y);
            for (id, row, title, profile, settings) in [
                (
                    "model-summary-current",
                    current_row,
                    "Current",
                    &preview.source.profile,
                    "medium · priority",
                ),
                (
                    "model-summary-target",
                    target_row,
                    "Switching to",
                    &preview.target.profile,
                    "high · unset (omit)",
                ),
            ] {
                let label = format!("{title}: {profile} · {settings}");
                assert_eq!(row.label(), Some(label.as_str()));
                for text in [
                    title,
                    profile.model.as_str(),
                    profile.provider.as_str(),
                    settings,
                ] {
                    assert_text_in(window, id, text);
                }
            }
            window.press("tab", cx);
            assert!(view.read(cx).model_picker_has_focus(window, cx));
            if cancel_focused {
                for _ in 0..8 {
                    if window.find("model-cancel").focused() == Some(true) {
                        break;
                    }
                    window.press("tab", cx);
                }
                assert_eq!(window.find("model-cancel").focused(), Some(true));
                window.press("enter", cx);
            } else {
                window.click("model-apply", cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        if cancel_focused {
            assert!(
                matches!(
                    receiver.try_recv().unwrap(),
                    SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
                        request: Request::Cancel,
                        ..
                    })
                ),
                "Enter on Cancel must never initiate a paid conversion"
            );
            event(
                &controller,
                E::Manage(ManagementEvent::ModelsResult {
                    request_id: id,
                    result: Box::new(Result::Cancelled),
                }),
                cx,
            );
            continue;
        } else {
            assert!(
                matches!(receiver.try_recv().unwrap(), SessionCommand::Manage(zevria_session_api::ManagementCommand::Models { request: Request::Confirm { preview: actual }, .. }) if actual == preview)
            );
        }
        event(&controller, E::Manage(ManagementEvent::ModelsResult { request_id: id.clone(), result: Box::new(Result::Rejected { code: "session_save_failed".into(), message: "The global default was saved, but the session header could not be written. Fix transcript persistence and retry.".into(), checkpoint_installed: true, current_revision: Some("new-revision".into()), queue_paused: false, }) }), cx);
        assert_eq!(
            controller.read_with(cx, |c, _| c
                .active()
                .unwrap()
                .model
                .root
                .session
                .reasoning(ModelRole::Build)),
            Some(Level::Medium)
        );
        assert_quiet_management(window, &controller, &paths, "Choosing a model", false, cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("model-error").visible());
            window.click("model-cancel", cx);
        })
        .unwrap();
        event(
            &controller,
            E::Manage(ManagementEvent::ModelsResult {
                request_id: id,
                result: Box::new(Result::Cancelled),
            }),
            cx,
        );
    }
}

#[gpui_kit::test]
fn slash_scopes_consume_only_accepted_commands_and_channel_failure_does_not_strand_picker(
    cx: &mut TestAppContext,
) {
    let (_, _, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    for (command, expected) in [
        ("/model", Scope::SessionAndDefault),
        ("/model-session", Scope::SessionOnly),
    ] {
        controller.update(cx, |c, cx| {
            c.edit_draft(command.into(), cx);
            c.submit(cx);
        });
        cx.run_until_parked();
        let (id, scope) = list(&mut receiver);
        assert_eq!(scope, expected);
        assert!(controller.read_with(cx, |c, _| c.active().unwrap().draft.is_empty()));
        event(
            &controller,
            E::Manage(ManagementEvent::ModelsResult {
                request_id: id,
                result: Box::new(Result::Cancelled),
            }),
            cx,
        );
        controller.update(cx, |c, cx| {
            c.set_capturing_dialog(true, cx);
            c.edit_draft(command.into(), cx);
            c.submit(cx);
        });
        assert_eq!(
            controller.read_with(cx, |c, _| c.active().unwrap().draft.clone()),
            command
        );
        assert!(receiver.try_recv().is_err());
        controller.update(cx, |c, cx| c.set_capturing_dialog(false, cx));
    }
    // /resume only labels the noncapturing Sessions sidebar; it must not
    // permanently disable model selection when the user stays in this session.
    controller.update(cx, |c, cx| {
        c.show_sessions = true;
        assert!(c.open_model_picker(Scope::SessionOnly, cx));
    });
    let (id, _) = list(&mut receiver);
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().draft.clone()),
        "/model-session"
    );
    event(
        &controller,
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id,
            result: Box::new(Result::Cancelled),
        }),
        cx,
    );
    drop(receiver);
    controller.update(cx, |c, cx| {
        c.open_model_picker(Scope::SessionOnly, cx);
    });
    cx.run_until_parked();
    assert!(!controller.read_with(
        cx,
        |c, _| c.active().unwrap().model.controls.models.is_open()
            || c.active().unwrap().model.root.is_busy()
    ));
}

#[gpui_kit::test]
fn closing_unsubmitted_turn_picker_resumes_pending_job_continuation(cx: &mut TestAppContext) {
    use zevria_session_api::{JobEvent, ManagementCommand, TurnCommand, TurnEvent};

    let drain_work = |receiver: &mut Receiver| {
        std::iter::from_fn(|| receiver.try_recv().ok())
            // Focus changes can refresh the skill completion catalog.
            .filter(|command| !matches!(command,
                SessionCommand::Manage(ManagementCommand::Skills { request, .. }) if !request.is_mutation()))
            .collect::<Vec<_>>()
    };
    for cancel in [false, true] {
        let (_, _, controller, mut receiver) = setup(cx);
        let turn_id = zevria_foundation::TurnId::new(19);
        let mode = SessionMode::Build;
        event(
            &controller,
            E::Turn(TurnEvent::Started {
                turn_id,
                mode,
                message: Message::user("start the job"),
                file_selections: Default::default(),
                references: Vec::new(),
            }),
            cx,
        );
        controller.update(cx, |c, cx| {
            assert!(c.open_model_picker(Scope::SessionOnly, cx))
        });
        let (id, scope) = list(&mut receiver);
        catalog(&controller, &id, scope, cx);
        event(
            &controller,
            E::Turn(TurnEvent::Completed {
                turn_id,
                message: Message::assistant("job running"),
                attempt_id: None,
            }),
            cx,
        );
        event(
            &controller,
            E::Job(JobEvent::ContinuationChanged { mode: Some(mode) }),
            cx,
        );
        event(&controller, E::EngineIdle, cx);
        assert_eq!(
            drain_work(&mut receiver),
            [],
            "job continuation must wait while browsing models"
        );

        controller.update(cx, |c, cx| {
            if cancel {
                c.cancel_model_selection(cx);
            } else {
                c.close_model_picker(cx);
            }
        });
        assert_eq!(
            drain_work(&mut receiver),
            [SessionCommand::Turn(TurnCommand::ContinueAfterJobs {
                mode
            })],
            "one continuation is dispatched without an engine acknowledgement"
        );
        assert!(controller.read_with(cx, |c, _| c.model().controls.models.is_settled()));
    }
}

#[gpui_kit::test]
fn native_picker_hides_during_a_turn_and_recovers_a_paused_change(cx: &mut TestAppContext) {
    use zevria_session_api::{ManagementCommand, TurnEvent};
    let (window, view, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    let turn_id = zevria_foundation::TurnId::new(20);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Build,
            message: Message::user("first"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    event(
        &controller,
        E::Turn(TurnEvent::ModelCallStarted { turn_id, call: 1 }),
        cx,
    );
    let mut prior_focus = None;
    interact(window, cx, |window, cx| {
        view.read(cx).composer.focus_handle(cx).focus(window, cx);
        prior_focus = window.focused(cx);
        window.press(Shortcut::OPEN_MODELS.key(), cx);
    });
    let (id, scope) = list(&mut receiver);
    catalog(&controller, &id, scope, cx);
    controller.update(cx, |c, cx| c.select_model_effort(1, cx));
    interact(window, cx, |window, cx| window.click("model-apply", cx));
    let SessionCommand::Manage(ManagementCommand::Models {
        request_id,
        request: Request::SelectAfterTurn(selection),
    }) = receiver.try_recv().unwrap()
    else {
        panic!("turn-bound model choice")
    };
    assert_eq!(request_id, id);
    assert_eq!(selection.turn_id, turn_id);
    let reply = |result| {
        E::Manage(ManagementEvent::ModelsResult {
            request_id: id.clone(),
            result: Box::new(result),
        })
    };
    event(&controller, reply(Result::Registered(selection)), cx);
    interact(window, cx, |window, cx| {
        assert!(window.try_find("model-picker").is_none());
        assert!(window.find("status-next-model").visible());
        assert_ne!(window.find("stop").disabled(), Some(true));
        assert_eq!(window.focused(cx), prior_focus);
    });
    assert_composer(&view, "é draft\nkept across selection", cx);
    assert!(controller.read_with(cx, |c, _| c.active().unwrap().root_actively_working()));
    event(
        &controller,
        E::Turn(TurnEvent::Completed {
            turn_id,
            message: Message::assistant("done on A"),
            attempt_id: None,
        }),
        cx,
    );
    event(
        &controller,
        reply(Result::paused("save_failed", "Could not save the change.")),
        cx,
    );
    interact(window, cx, |window, cx| window.click("model-close", cx));
    interact(window, cx, |window, _| {
        assert!(window.try_find("stop").is_none());
        let send = window.find("send");
        assert_eq!(send.label(), Some("Queue"));
        assert_ne!(send.disabled(), Some(true));
    });
    while let Ok(command) = receiver.try_recv() {
        // Restoring composer focus refreshes its skill completion catalog.
        assert!(
            matches!(command, SessionCommand::Manage(ManagementCommand::Skills { ref request, .. }) if !request.is_mutation()),
            "unexpected command while closing: {command:?}"
        );
    }
    interact(window, cx, |window, cx| {
        window.click("status-next-model", cx)
    });
    interact(window, cx, |window, cx| {
        window.click("model-continue-current", cx)
    });
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Manage(ManagementCommand::Models {
            request: Request::ContinueWithCurrent,
            ..
        })
    ));
    event(&controller, reply(Result::ContinuedWithCurrent), cx);
    interact(window, cx, |window, _| {
        assert!(window.try_find("status-next-model").is_none());
        let send = window.find("send");
        assert_eq!(send.label(), Some("Send"));
        assert_ne!(send.disabled(), Some(true));
    });
    assert_composer(&view, "é draft\nkept across selection", cx);
}

#[gpui_kit::test]
fn question_confirmation_shortcut_preempts_model_picker(cx: &mut TestAppContext) {
    use zevria_foundation::question::{
        QuestionOption, QuestionPrompt, QuestionPromptKind, QuestionRequest, QuestionRequestId,
        QuestionResponse,
    };
    use zevria_session_api::{ControlCommand, QuestionEvent, TurnEvent};

    let (window, _, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    let turn_id = zevria_foundation::TurnId::new(21);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Build,
            message: Message::user("first"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    interact(window, cx, |window, cx| {
        window.press(Shortcut::OPEN_MODELS.key(), cx)
    });
    let (id, scope) = list(&mut receiver);
    catalog(&controller, &id, scope, cx);
    let request_id = QuestionRequestId::new("question-over-models");
    event(
        &controller,
        E::Question(QuestionEvent::Asked {
            turn_id,
            request: QuestionRequest {
                id: request_id.clone(),
                source_label: None,
                dismissible: true,
                questions: vec![QuestionPrompt {
                    id: "scope".into(),
                    header: "Scope".into(),
                    question: "Which scope?".into(),
                    kind: QuestionPromptKind::SingleSelect {
                        allow_other: false,
                        allow_note: false,
                    },
                    options: vec![QuestionOption {
                        label: "Focused".into(),
                        description: "Keep it narrow".into(),
                        detail: None,
                    }],
                    required: true,
                    default: None,
                }],
            },
        }),
        cx,
    );
    assert!(controller.read_with(cx, |c, _| c.model().controls.models.is_open()));
    interact(window, cx, |window, cx| {
        assert!(window.try_find("model-picker").is_none());
        window.click(("question-option", 0usize), cx);
    });
    interact(window, cx, |window, cx| {
        window.press(Shortcut::CONFIRM.key(), cx)
    });
    assert!(
        matches!(receiver.try_recv().unwrap(), SessionCommand::Control(ControlCommand::AnswerQuestion { request_id: answered, response: QuestionResponse::Answered { .. } }) if answered == request_id)
    );
    event(
        &controller,
        E::Question(QuestionEvent::Closed {
            turn_id,
            request_id,
        }),
        cx,
    );
    interact(window, cx, |window, _| {
        assert!(window.find("model-picker").visible())
    });
    assert!(controller.read_with(cx, |c, _| c.model().controls.models.request_id == id));
}
