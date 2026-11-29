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
            this.model.root.install_model(role, &context(), None);
            this.model.root.install_reasoning(role, Level::Medium);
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
                "shortcut" => window.press(Shortcut::OPEN_MODELS.0, cx),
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
            window.press(Shortcut::OPEN_MODELS.0, cx);
            window.press(Shortcut::CONFIRM.0, cx); // Never a background Plan/decision action.
        })
        .unwrap();
        assert!(receiver.try_recv().is_err());
        assert_eq!(
            controller.read_with(cx, |c, _| c.draft.clone()),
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
        assert!(controller.read_with(cx, |c, _| c.model.controls.models.is_open()));
        event(
            &controller,
            E::Manage(ManagementEvent::ModelsResult {
                request_id: id,
                result: Box::new(Result::Cancelled),
            }),
            cx,
        );
        assert!(!controller.read_with(cx, |c, _| c.model.root.is_busy()));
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
        c.model.root.conversation.restore(vec![
            zevria_transcript::transcript::TranscriptItem::Message(Message::user("saved prompt")),
            zevria_transcript::transcript::TranscriptItem::provider_message(replay).unwrap(),
        ]);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(Shortcut::EXPAND_THINKING.0, cx);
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
    let epoch = controller.read_with(cx, |c, _| c.model.root.conversation.epoch());
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::OPEN_MODELS.0, cx)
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
        for id in ["model-summary-current", "model-summary-target"] {
            assert_text_in(window, id, "medium");
            assert!(window.find(id).label().unwrap().ends_with(" · medium"));
        }
        window.press("right", cx);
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
        controller.read_with(cx, |c, _| c.model.root.conversation.epoch()),
        epoch
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c.draft.clone()),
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
        window.press(Shortcut::OPEN_MODELS.0, cx)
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
        controller.read_with(cx, |c, _| c.model.controls.models.staged_selection()),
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
        let status = crate::ui::status::StatusLine::new(&c.model.root, false);
        assert!(status.model_label().ends_with(" · high · priority"));
        assert_eq!(c.draft, "é draft\nkept across selection");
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
        assert_text_in(window, "model-summary-current", "medium · priority");
        assert_text_in(window, "model-summary-target", "medium · unset (omit)");
        assert!(
            window
                .find("model-summary-target")
                .label()
                .unwrap()
                .ends_with(" · medium · unset (omit)")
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
        controller.read_with(cx, |c, _| c.model.controls.models.staged_selection()),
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

fn assert_text_in(window: &NativeWindow, id: impl Into<ElementId>, expected: &str) {
    let id = id.into();
    let bounds = window.find(id.clone()).bounds();
    assert!(
        test_support::texts(window).iter().any(|text| {
            let text_bounds = text.bounds();
            text.path().contains(&id)
                && text.visible()
                && text.text() == expected
                && text_bounds.origin.x >= bounds.origin.x
                && text_bounds.right() <= bounds.right()
        }),
        "{expected:?} should be fully visible in {id:?}"
    );
}

#[gpui_kit::test]
fn compact_sheet_has_one_selected_row_and_keeps_badges_summary_and_actions_visible(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::ServiceTier::{Flex, Priority};
    for tokens in [
        zevria_theme::ZEVRIA_GRAPHITE,
        zevria_theme::ZEVRIA_GRAPHITE_LIGHT,
    ] {
        let (window, _, controller, mut receiver) = setup_at_size(cx, 720., 520.);
        cx.update(|cx| theme::apply(tokens, cx));
        seed(&controller, cx);
        controller.update(cx, |c, cx| {
            c.model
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
                "different-model-with-an-extremely-long-configured-name-to-exercise-the-badge",
            ),
            ..context()
        };
        let candidate = |context| ModelCandidate {
            context,
            reasoning_levels: vec![Level::Low, Level::Medium, Level::High],
            service_tiers: vec![Flex, Priority],
        };
        event(
            &controller,
            E::Manage(ManagementEvent::ModelsResult {
                request_id: id,
                result: Box::new(Result::Catalog {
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
            assert_text_in(window, "model-summary-target", "No changes");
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
            assert_text_in(window, ("model-option-badge", 0usize), "Selected");
            assert_text_in(window, ("model-option-badge", 1usize), "Current");
            assert_text_in(window, "model-summary-current", "medium · priority");
            assert_text_in(window, "model-summary-target", "Switching to");
            assert_text_in(window, "model-summary-target", "high · flex");
            assert_eq!(
                window.find(("model-effort", 1usize)).label(),
                Some("medium")
            );
            assert_eq!(
                window.find(("model-service-tier", 2usize)).label(),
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
            let footer_top = window.find("model-apply").bounds().origin.y;
            for id in [
                "model-summary-current",
                "model-summary-target",
                "model-options",
                "model-efforts",
                "model-service-tiers",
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
            controller.read_with(cx, |c, _| c.model.controls.models.staged_selection()),
            Some(
                ModelSelection::new(target_context.profile, Level::High)
                    .with_service_tier(Some(Flex))
            )
        );
    }
}

#[gpui_kit::test]
fn search_arrows_edit_text_and_enter_stages_a_filtered_model_without_applying(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::ServiceTier::{Flex, Priority};
    let (window, _, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    interact(window, cx, |window, cx| {
        window.press(Shortcut::OPEN_MODELS.0, cx)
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
    // The text caret and selection must respond normally to horizontal arrows.
    for key in ["o", "t", "h", "z", "left", "right", "shift-left", "e", "r"] {
        interact(window, cx, |window, cx| window.press(key, cx));
    }
    assert_eq!(
        controller.read_with(cx, |c, _| c.model.controls.models.staged_selection()),
        Some(current)
    );
    interact(window, cx, |window, cx| {
        assert!(window.try_find(("model-option", 0usize)).is_none());
        assert_eq!(
            window.find(("model-option", 1usize)).selected(),
            Some(false)
        );
        assert_text_in(window, "model-summary-target", "No changes");
        window.press("enter", cx);
    });
    assert!(receiver.try_recv().is_err());
    interact(window, cx, |window, cx| {
        assert_eq!(window.find(("model-option", 1usize)).selected(), Some(true));
        assert_text_in(window, "model-summary-current", "medium");
        assert_text_in(window, "model-summary-target", "medium · unset (omit)");
        assert_eq!(
            window.find(("model-service-tier", 0usize)).label(),
            Some("unset (omit) (selected)")
        );
        window.press("left", cx); // effort wraps from medium to high
        window.press("shift-right", cx); // tier advances from unset to flex
    });
    interact(window, cx, |window, cx| {
        assert_text_in(window, "model-summary-current", "medium · unset (omit)");
        assert_text_in(window, "model-summary-target", "high · flex");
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
            window.press(Shortcut::OPEN_MODELS.0, cx)
        });
        let (id, scope) = list(&mut receiver);
        catalog_with_tiers(&controller, &id, scope, vec![Flex, Priority], cx);
        interact(window, cx, |window, cx| window.click((button, 1usize), cx));
        interact(window, cx, |window, cx| window.press(arrow, cx));
        assert_eq!(
            controller.read_with(cx, |c, _| c.model.controls.models.staged_selection()),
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
        c.model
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

#[gpui_kit::test]
fn escape_before_catalog_keeps_cancellation_owned_until_acknowledged(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    seed(&controller, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::OPEN_MODELS.0, cx)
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
        c.model.controls.models.phase,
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
    assert!(!controller.read_with(cx, |c, _| c.model.controls.models.is_open()));
}

#[gpui_kit::test]
fn conversion_and_partial_save_errors_keep_native_controls_visible_at_minimum_size(
    cx: &mut TestAppContext,
) {
    for (cancel_focused, tokens) in [
        (true, zevria_theme::ZEVRIA_GRAPHITE),
        (false, zevria_theme::ZEVRIA_GRAPHITE_LIGHT),
    ] {
        let (window, view, controller, mut receiver) = setup_at_size(cx, 720., 520.);
        cx.update(|cx| theme::apply(tokens, cx));
        seed(&controller, cx);
        controller.update(cx, |c, cx| {
            c.open_model_picker(Scope::SessionAndDefault, cx);
        });
        cx.run_until_parked();
        let (id, scope) = list(&mut receiver);
        let mut destination = context();
        destination.profile =
            ModelProfileRef::new("other-provider", "other-model-with-a-long-configured-name");
        event(
            &controller,
            E::Manage(ManagementEvent::ModelsResult {
                request_id: id.clone(),
                result: Box::new(Result::Catalog {
                    mode: SessionMode::Build,
                    scope,
                    current: ModelSelection::new(context().profile, Level::Medium),
                    profiles: vec![
                        ModelCandidate {
                            context: context(),
                            reasoning_levels: vec![Level::Medium],
                            service_tiers: Vec::new(),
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
        let preview = zevria_model::models::ModelSelectionPreview { request_id: id.clone(), session_generation: "native-runtime".into(), generation: 19, mode: SessionMode::Build, scope, target, source: ModelSelection::new(context().profile, Level::Medium), revision: "r".into(), reason: "The effective checkpoint contains source-model-only opaque context. Conversion makes a source-model call and can lose detail. ".repeat(8) };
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
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            for button in ["model-apply", "model-cancel"] {
                assert!(window.find(button).visible());
                assert!(window.find(button).bounds().bottom() <= px(520.));
            }
            assert!(window.find("model-summary-current").visible());
            assert!(window.find("model-summary-target").visible());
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
        event(&controller, E::Manage(ManagementEvent::ModelsResult { request_id: id.clone(), result: Box::new(Result::Rejected { code: "session_save_failed".into(), message: "The global default was saved, but the session header could not be written. Fix transcript persistence and retry.".into(), checkpoint_installed: true, current_revision: Some("new-revision".into()) }) }), cx);
        assert_eq!(
            controller.read_with(cx, |c, _| c.model.root.session.reasoning(ModelRole::Build)),
            Some(Level::Medium)
        );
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
        assert!(controller.read_with(cx, |c, _| c.draft.is_empty()));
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
        assert_eq!(controller.read_with(cx, |c, _| c.draft.clone()), command);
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
        controller.read_with(cx, |c, _| c.draft.clone()),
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
    assert!(
        !controller.read_with(cx, |c, _| c.model.controls.models.is_open()
            || c.model.root.is_busy())
    );
}
