use super::*;
use zevria_foundation::{ModelContextPolicy, ModelProfileRef, ModelRole, ReasoningLevel as Level};
use zevria_model::models::ModelSelectionScope::{SessionAndDefault, SessionOnly};
fn candidate(index: usize) -> ModelCandidate {
    ModelCandidate {
        context: ModelContextPolicy {
            profile: ModelProfileRef::new("p", format!("model-{index}")),
            context_window_tokens: 10000,
            input_token_limit: 9000,
            retained_user_tokens: 100,
            image_accounting: Default::default(),
        },
        reasoning_levels: vec![Level::Low, Level::Medium, Level::High],
        service_tiers: Vec::new(),
    }
}
fn selection(index: usize) -> ModelSelection {
    ModelSelection::new(candidate(index).context.profile, Level::Medium)
}
fn catalog(picker: &mut ModelPicker) -> Result {
    Result::Catalog {
        session_generation: "test-runtime".into(),
        mode: picker.mode.unwrap(),
        scope: picker.scope.unwrap(),
        current: selection(0),
        profiles: vec![candidate(0), candidate(1)],
        revision: "r1".into(),
    }
}
fn loaded(mode: SessionMode, scope: ModelSelectionScope) -> ModelPicker {
    let mut picker = ModelPicker::default();
    assert!(picker.show(mode, scope));
    let id = picker.request_id.clone();
    let result = catalog(&mut picker);
    assert!(picker.accept(&id, &result));
    picker.commands.clear();
    picker
}
fn preview(picker: &ModelPicker) -> ModelSelectionPreview {
    ModelSelectionPreview {
        request_id: picker.request_id.clone(),
        mode: picker.mode.unwrap(),
        scope: picker.scope.unwrap(),
        target: picker.phase.target().unwrap().clone(),
        source: selection(0),
        revision: "r1".into(),
        session_generation: "engine-issued-runtime".into(),
        generation: 42,
        reason: "Source-only opaque checkpoint".into(),
    }
}
fn changed(picker: &ModelPicker) -> Result {
    Result::Changed {
        role: mode_role(picker.mode.unwrap()),
        scope: picker.scope.unwrap(),
        context: candidate(1).context,
        reasoning_level: Level::Medium,
        service_tier: None,
        snapshot: None,
        revision: "r1".into(),
        unchanged: false,
    }
}
#[test]
fn captures_assignment_requires_supported_effort_and_rejects_duplicate_activation() {
    for mode in SessionMode::ALL {
        for scope in [SessionOnly, SessionAndDefault] {
            let mut picker = loaded(mode, scope);
            let id = picker.request_id.clone();
            assert!(!picker.show(SessionMode::Build, SessionOnly));
            assert_eq!(picker.request_id, id);
            assert_eq!(picker.staged_selection(), Some(selection(0)));
            assert!(!picker.has_changes());
            assert!(!picker.choose_model(99));
            assert!(picker.choose_model(1));
            assert_eq!(picker.staged_selection(), Some(selection(1)));
            assert!(picker.has_changes());
            assert!(!picker.choose_effort(99));
            assert!(picker.choose_effort(2));
            assert!(picker.apply());
            assert!(!picker.apply());
            assert!(
                matches!(picker.commands.pop_front(), Some(SessionCommand::Manage(ManagementCommand::Models { request: Request::Select { mode: m, scope: s, target, revision }, .. })) if m == mode && s == scope && target.reasoning_level == Level::High && revision == "r1")
            );
        }
    }
}
#[test]
fn request_mode_scope_role_target_and_revision_must_correlate() {
    let mut picker = loaded(SessionMode::Plan, SessionOnly);
    picker.choose_model(1);
    picker.apply();
    let id = picker.request_id.clone();
    let good = preview(&picker);
    for bad in [
        ModelSelectionPreview {
            request_id: "stale".into(),
            ..good.clone()
        },
        ModelSelectionPreview {
            mode: SessionMode::Build,
            ..good.clone()
        },
        ModelSelectionPreview {
            scope: SessionAndDefault,
            ..good.clone()
        },
        ModelSelectionPreview {
            revision: "stale".into(),
            ..good.clone()
        },
        ModelSelectionPreview {
            target: selection(0),
            ..good.clone()
        },
    ] {
        assert!(!picker.accept(&id, &Result::ConfirmationRequired(bad)));
    }
    let result = changed(&picker);
    assert!(!picker.accept("stale-session", &result));
    for index in 0..5 {
        let mut bad = result.clone();
        if let Result::Changed {
            role,
            scope,
            reasoning_level,
            service_tier,
            context,
            ..
        } = &mut bad
        {
            match index {
                0 => *role = ModelRole::Build,
                1 => *scope = SessionAndDefault,
                2 => *reasoning_level = Level::Low,
                3 => *service_tier = Some(ServiceTier::Flex),
                _ => *context = candidate(0).context,
            }
        }
        assert!(!picker.accept(&id, &bad));
    }
    assert!(picker.accept(&id, &Result::ConfirmationRequired(good.clone())));
    assert!(!picker.apply());
    picker.commands.clear();
    assert!(picker.confirm_conversion());
    assert!(
        matches!(picker.commands.pop_front(), Some(SessionCommand::Manage(ManagementCommand::Models { request: Request::Confirm { preview }, .. })) if preview == good)
    );
    assert!(picker.accept(&id, &result));
    assert!(!picker.is_open());
}
#[test]
fn catalog_stages_current_even_when_it_is_not_first_and_can_save_it_as_default() {
    let mut picker = ModelPicker::default();
    picker.show(SessionMode::Build, SessionAndDefault);
    assert!(!picker.apply());
    let mut result = catalog(&mut picker);
    let Result::Catalog {
        current, profiles, ..
    } = &mut result
    else {
        unreachable!()
    };
    *current = selection(1).with_service_tier(Some(ServiceTier::Priority));
    profiles[1].service_tiers = vec![ServiceTier::Priority];
    let current = current.clone();
    assert!(picker.accept(&picker.request_id.clone(), &result));
    assert_eq!(picker.staged().unwrap().profile, 1);
    assert_eq!(picker.staged_selection().as_ref(), Some(&current));
    assert!(!picker.has_changes());
    assert!(picker.apply());
    assert_eq!(picker.phase.target(), Some(&current));
}

#[test]
fn catalog_falls_back_to_first_selectable_profile_or_stages_nothing() {
    for (given_current, selectable) in [(0, true), (99, true), (0, false), (99, false)] {
        let mut picker = ModelPicker::default();
        picker.show(SessionMode::Build, SessionOnly);
        let mut first = candidate(0);
        first.reasoning_levels.clear();
        let mut second = candidate(1);
        second.reasoning_levels = vec![Level::Low];
        let profiles = if selectable {
            vec![first, second]
        } else if given_current == 0 {
            vec![first]
        } else {
            vec![]
        };
        let result = Result::Catalog {
            session_generation: "test-runtime".into(),
            mode: SessionMode::Build,
            scope: SessionOnly,
            current: selection(given_current).with_service_tier(Some(ServiceTier::Priority)),
            profiles,
            revision: "r1".into(),
        };
        assert!(picker.accept(&picker.request_id.clone(), &result));
        assert!(!picker.choose_model(0));
        assert!(!picker.step_effort(1));
        assert!(!picker.step_service_tier(1));
        if selectable {
            assert_eq!(picker.filter_indices(""), [1]);
            assert_eq!(
                picker.staged_selection(),
                Some(ModelSelection::new(
                    candidate(1).context.profile,
                    Level::Low
                ))
            );
        } else {
            assert!(matches!(picker.phase, ModelPhase::Selecting(None)));
            assert!(picker.filter_indices("").is_empty());
            assert!(!picker.has_changes());
            assert!(!picker.apply());
        }
    }
}

#[test]
fn settings_wrap_and_remember_independent_profile_drafts() {
    use ServiceTier::{Flex, Priority, Scale};
    let mut picker = loaded(SessionMode::Build, SessionOnly);
    picker.profiles[0].service_tiers = vec![Priority, Flex];
    picker.profiles[1].service_tiers = vec![Priority];
    picker.current.as_mut().unwrap().service_tier = Some(Flex);
    assert_eq!(
        picker.service_tier_options(0),
        [None, Some(Priority), Some(Flex)]
    );
    assert!(picker.choose_model(0));
    assert!(!picker.has_changes());
    assert!(picker.step_effort(-1)); // medium → low
    assert!(picker.has_changes());
    assert!(picker.step_effort(-1)); // low → high
    assert_eq!(picker.staged().unwrap().reasoning, 2);
    assert!(picker.step_effort(1)); // high → low
    assert_eq!(picker.staged().unwrap().reasoning, 0);
    assert!(picker.step_effort(1));
    assert!(!picker.has_changes());
    assert!(picker.step_service_tier(1)); // flex → unset
    assert_eq!(picker.staged().unwrap().service_tier, None);
    assert!(picker.has_changes());
    assert!(picker.step_service_tier(-1)); // unset → flex
    assert!(!picker.has_changes());
    assert!(!picker.choose_service_tier(Some(Scale)));
    assert!(picker.choose_service_tier(Some(Priority)));
    assert!(picker.choose_effort(2));
    let first = picker.staged().unwrap();

    assert!(picker.choose_model(1));
    assert_eq!(picker.staged_selection(), Some(selection(1))); // Active tier not supported.
    assert!(picker.choose_effort(0));
    assert!(picker.choose_service_tier(Some(Priority)));
    let second = picker.staged().unwrap();
    assert!(picker.choose_model(0));
    assert_eq!(picker.staged(), Some(first));
    assert!(picker.choose_model(1));
    assert_eq!(picker.staged(), Some(second));
    assert!(picker.apply());
    assert_eq!(picker.phase.target(), picker.staged_selection().as_ref());
    assert!(!picker.step_effort(1));
    assert!(!picker.step_service_tier(1));
}

#[test]
fn unchanged_choices_preserve_a_rejection_until_retry_or_edit() {
    let mut picker = loaded(SessionMode::Build, SessionOnly);
    picker.profiles[0].service_tiers = vec![ServiceTier::Priority];
    assert!(picker.choose_service_tier(Some(ServiceTier::Priority)));
    let staged = picker.staged().unwrap();
    let id = picker.request_id.clone();
    let rejected = Result::rejected("save_failed", "Fix transcript persistence and retry");
    assert!(picker.apply());
    assert!(picker.accept(&id, &rejected));
    assert!(!picker.choose_model(staged.profile));
    assert!(!picker.choose_effort(staged.reasoning));
    assert!(!picker.choose_service_tier(staged.service_tier));
    assert!(!picker.step_effort(0));
    assert!(!picker.step_service_tier(2)); // A full cycle is also a no-op.
    assert_eq!(picker.error(), Some("Fix transcript persistence and retry"));
    assert_eq!(picker.staged(), Some(staged));
    assert!(picker.apply(), "an unchanged draft can still be retried");
    assert!(picker.accept(&id, &rejected));
    assert!(picker.step_effort(1));
    assert!(picker.error().is_none());
}

#[test]
fn stepping_effort_is_inert_when_the_staged_profile_has_no_alternatives() {
    let mut picker = loaded(SessionMode::Build, SessionOnly);
    let staged = picker.staged();
    for len in [1, 0] {
        picker.profiles[0].reasoning_levels.truncate(len);
        assert!(!picker.step_effort(1));
        assert_eq!(picker.staged(), staged);
    }
    picker.profiles.clear();
    assert!(!picker.step_effort(-1));
}

#[test]
fn late_catalog_and_preview_cannot_reopen_cancelling_but_committed_success_wins() {
    let mut picker = ModelPicker::default();
    picker.show(SessionMode::Build, SessionOnly);
    let id = picker.request_id.clone();
    picker.cancel();
    picker.cancel();
    assert_eq!(picker.commands.len(), 2); // List + one Cancel
    let result = catalog(&mut picker);
    assert!(picker.accept(&id, &result));
    assert!(matches!(picker.phase, ModelPhase::Cancelling { .. }));
    assert!(!picker.choose_model(0));
    assert!(picker.accept(&id, &Result::Cancelled));
    let mut picker = loaded(SessionMode::Build, SessionOnly);
    picker.choose_model(1);
    picker.apply();
    let id = picker.request_id.clone();
    let preview = preview(&picker);
    let result = changed(&picker);
    picker.cancel();
    assert!(picker.accept(&id, &Result::ConfirmationRequired(preview)));
    assert!(matches!(picker.phase, ModelPhase::Cancelling { .. }));
    assert!(picker.accept(&id, &result));
    assert!(!picker.is_open());
    assert!(!picker.accept(&id, &Result::Cancelled));
}
#[test]
fn partial_save_error_and_disconnect_new_session_retire_old_identity() {
    for scope in [SessionOnly, SessionAndDefault] {
        let mut picker = loaded(SessionMode::Plan, scope);
        picker.choose_model(1);
        picker.apply();
        let id = picker.request_id.clone();
        assert!(picker.accept(
            &id,
            &Result::Rejected {
                code: "session_save_failed".into(),
                message: "Fix transcript persistence and retry".into(),
                checkpoint_installed: false,
                current_revision: Some("saved-global".into()),
                queue_paused: false,
            }
        ));
        assert!(picker.error().is_some());
        assert_eq!(picker.staged_selection(), Some(selection(1)));
        assert_eq!(
            picker.revision,
            if scope == SessionOnly {
                "r1"
            } else {
                "saved-global"
            }
        );
        let stale = changed_for_reset();
        picker.reset();
        assert!(picker.commands.is_empty());
        picker.show(SessionMode::Plan, scope);
        assert_ne!(picker.request_id, id);
        assert!(!picker.accept(&id, &stale));
        assert!(picker.pending());
    }
}
#[test]
fn cancelling_partial_save_failures_retain_an_authoritative_notice_after_settlement() {
    for (checkpoint_installed, revision) in
        [(true, None), (false, Some("committed-global".to_string()))]
    {
        let mut picker = loaded(SessionMode::Build, SessionAndDefault);
        picker.choose_model(1);
        picker.apply();
        picker.cancel();
        let id = picker.request_id.clone();
        let message = "The global default or portable checkpoint was saved, but the session selection is unchanged.";
        assert!(picker.accept(
            &id,
            &Result::Rejected {
                code: "session_save_failed".into(),
                message: message.into(),
                checkpoint_installed,
                current_revision: revision,
                queue_paused: false,
            }
        ));
        assert!(!picker.is_open());
        assert_eq!(picker.take_settlement_notice().as_deref(), Some(message));
        assert!(picker.take_settlement_notice().is_none());
        assert!(!picker.accept(&id, &Result::Cancelled));
    }
}
fn changed_for_reset() -> Result {
    let mut p = loaded(SessionMode::Plan, SessionOnly);
    p.choose_model(1);
    p.apply();
    changed(&p)
}

fn submitted_for_turn() -> (ModelPicker, DeferredModelSelection) {
    let mut picker = ModelPicker::default();
    let turn = TurnId::new(13);
    assert!(picker.show_at(SessionMode::Plan, SessionAndDefault, Some(turn)));
    let id = picker.request_id.clone();
    let catalog = catalog(&mut picker);
    assert!(picker.accept(&id, &catalog));
    picker.commands.clear();
    assert!(picker.choose_model(1));
    assert!(picker.apply());
    assert!(!picker.is_open());
    assert!(!picker.is_settled());
    let Some(SessionCommand::Manage(ManagementCommand::Models {
        request_id,
        request: Request::SelectAfterTurn(selection),
    })) = picker.commands.pop_front()
    else {
        panic!("turn-bound selection")
    };
    assert_eq!(request_id, id);
    assert_eq!(selection.turn_id, turn);
    assert_eq!(selection.mode, SessionMode::Plan);
    assert_eq!(selection.scope, SessionAndDefault);
    (picker, selection)
}

#[test]
fn hidden_selection_rejects_late_or_unrelated_results_and_retains_authority() {
    let (mut picker, selection) = submitted_for_turn();
    let id = picker.request_id.clone();
    let mut wrong = selection.clone();
    wrong.turn_id = TurnId::new(14);
    assert!(!picker.accept(&id, &Result::Registered(wrong)));
    assert!(picker.accept(&id, &Result::Registered(selection)));
    assert!(!picker.is_open());
    assert!(!picker.show(SessionMode::Build, SessionOnly));
    assert!(picker.deferred_status().unwrap().contains("(pending)"));
    assert!(picker.reopen());
    picker.cancel();
    picker.close();
    assert!(matches!(
        picker.commands.pop_front(),
        Some(SessionCommand::Manage(ManagementCommand::Models {
            request: Request::Cancel,
            ..
        }))
    ));
    let changed = changed(&picker);
    assert!(!picker.accept("another session", &changed));
    assert!(
        picker.accept(&id, &changed),
        "durable success wins the withdrawal race"
    );
    assert!(picker.is_settled());
    assert!(!picker.accept(&id, &Result::Cancelled));
}

#[test]
fn closing_registration_failure_requires_explicit_recovery_even_without_an_engine_barrier() {
    for queue_paused in [false, true] {
        let (mut picker, _) = submitted_for_turn();
        let id = picker.request_id.clone();
        let result = if queue_paused {
            Result::paused("question_pending", "Answer the question first.")
        } else {
            Result::rejected("stale_selection", "The captured turn ended.")
        };
        assert!(picker.accept(&id, &result));
        picker.close();
        assert!(!picker.is_open());
        assert!(!picker.is_settled());
        assert!(picker.deferred_status().unwrap().contains("(paused)"));
        assert!(picker.commands.is_empty());
        assert!(picker.reopen());
        assert!(picker.continue_with_current());
        if queue_paused {
            assert!(!picker.is_settled());
            assert!(matches!(
                picker.commands.pop_front(),
                Some(SessionCommand::Manage(ManagementCommand::Models {
                    request: Request::ContinueWithCurrent,
                    ..
                }))
            ));
            assert!(picker.accept(&id, &Result::ContinuedWithCurrent));
        }
        assert!(picker.is_settled());
        assert!(picker.commands.is_empty());
    }

    let mut browsing = ModelPicker::default();
    assert!(browsing.show_at(SessionMode::Plan, SessionOnly, Some(TurnId::new(13))));
    assert!(browsing.accept(
        &browsing.request_id.clone(),
        &Result::rejected("question_pending", "Answer the question first.")
    ));
    assert!(!browsing.can_continue_with_current());
    browsing.close();
    assert!(
        browsing.is_settled(),
        "a catalog failure never submitted a change"
    );
}

#[test]
fn closing_or_declining_never_releases_a_deferred_change() {
    let (mut picker, selection) = submitted_for_turn();
    let id = picker.request_id.clone();
    let mut preview = preview(&picker);
    assert!(!picker.accept(&id, &Result::ConfirmationRequired(preview.clone())));
    preview.session_generation = selection.session_generation.clone();
    assert!(picker.accept(&id, &Result::Registered(selection)));
    assert!(picker.accept(&id, &Result::ConfirmationRequired(preview)));
    assert!(picker.is_open());
    picker.close();
    assert!(picker.commands.is_empty());
    assert!(!picker.is_settled());
    assert!(picker.reopen());
    picker.cancel();
    assert!(picker.accept(
        &id,
        &Result::paused("conversion_declined", "The queue is still paused.")
    ));
    assert!(picker.can_continue_with_current());
    assert!(picker.choose_effort(2));
    assert!(
        picker.can_continue_with_current(),
        "staging a different target is not applying it"
    );
    assert!(picker.continue_with_current());
    assert!(!picker.is_settled());
    assert!(picker.accept(&id, &Result::ContinuedWithCurrent));
    assert!(picker.is_settled());
}
