use super::*;
use ModelSelectionScope::{SessionAndDefault, SessionOnly};
use zevria_foundation::{
    ModelContextPolicy, ModelProfileRef, ReasoningLevel as Level, ServiceTier,
};

fn context(index: usize) -> ModelContextPolicy {
    ModelContextPolicy {
        image_accounting: Default::default(),
        profile: ModelProfileRef::new("provider/with:separator", format!("model/{index}")),
        context_window_tokens: 10000,
        input_token_limit: 9000,
        retained_user_tokens: 100,
    }
}
fn selection(index: usize) -> ModelSelection {
    ModelSelection::new(context(index).profile, Level::Medium)
}
fn candidate(index: usize) -> ModelCandidate {
    ModelCandidate {
        context: context(index),
        reasoning_levels: vec![Level::Low, Level::Medium, Level::High],
        service_tiers: Vec::new(),
    }
}
fn catalog(picker: &mut ModelPicker) {
    load(picker, selection(0), (0..40).map(candidate).collect());
}
fn load(picker: &mut ModelPicker, current: ModelSelection, profiles: Vec<ModelCandidate>) {
    let id = picker.request_id.clone();
    assert!(picker.accept(
        &id,
        &Result::Catalog {
            session_generation: "test-runtime".into(),
            mode: picker.mode.unwrap(),
            scope: picker.scope.unwrap(),
            current,
            profiles,
            revision: "revision".into()
        }
    ));
}
fn preview(picker: &ModelPicker) -> ModelSelectionPreview {
    ModelSelectionPreview {
        request_id: picker.request_id.clone(),
        generation: 3,
        session_generation: "runtime".into(),
        mode: picker.mode.unwrap(),
        scope: picker.scope.unwrap(),
        target: selection(1),
        source: selection(0),
        revision: "revision".into(),
        reason: "Costs tokens, can lose detail, and changes shared root context".into(),
    }
}

#[test]
fn picker_captures_mode_and_scope_and_waits_for_authoritative_results() {
    for scope in [SessionOnly, SessionAndDefault] {
        for mode in SessionMode::ALL {
            let mut picker = ModelPicker::default();
            picker.show(mode, scope);
            assert!(picker.pending());
            assert!(
                matches!(picker.commands.pop_front(), Some(SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
                request: Request::List { mode: actual_mode, scope: actual_scope }, ..
            })) if actual_mode == mode && actual_scope == scope)
            );
            picker.handle_key(KeyCode::Enter);
            assert!(picker.commands.is_empty());
            catalog(&mut picker);
            picker.handle_key(KeyCode::Char('/'));
            for ch in "model/39".chars() {
                picker.handle_key(KeyCode::Char(ch));
            }
            assert_eq!(picker.filtered(), vec![39]);
            picker.handle_key(KeyCode::Enter);
            assert!(!picker.pending() && picker.commands.is_empty());
            picker.handle_key(KeyCode::Enter);
            assert!(picker.pending() && picker.is_open());
            assert_eq!(picker.current, Some(selection(0)));
            assert!(
                matches!(picker.commands.pop_front(), Some(SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
                request: Request::Select { target, mode: actual_mode, scope: actual_scope, .. }, ..
            })) if target == selection(39) && actual_mode == mode && actual_scope == scope)
            );
            let changed = Result::Changed {
                role: mode_role(mode),
                scope,
                context: context(39),
                snapshot: None,
                reasoning_level: zevria_foundation::ReasoningLevel::Medium,
                service_tier: None,
                revision: "next".into(),
                unchanged: false,
            };
            assert!(!picker.accept("old-session", &changed));
            assert!(picker.is_open() && picker.pending());
            let id = picker.request_id.clone();
            assert!(picker.accept(&id, &changed));
            assert!(!picker.is_open());
        }
    }
}

#[test]
fn partial_save_rejection_only_adopts_a_global_revision_for_global_scope() {
    for scope in [SessionOnly, SessionAndDefault] {
        let mut picker = ModelPicker::default();
        picker.show(SessionMode::Build, scope);
        catalog(&mut picker);
        picker.commands.clear();
        let id = picker.request_id.clone();
        picker.accept(
            &id,
            &Result::Rejected {
                code: "session_save_failed".into(),
                message: "Session unchanged".into(),
                checkpoint_installed: true,
                current_revision: Some("committed-global-revision".into()),
                queue_paused: false,
            },
        );
        assert!(picker.is_open());
        assert_eq!(picker.current, Some(selection(0)));
        picker.handle_key(KeyCode::Enter);
        let expected = if scope == SessionOnly {
            "revision"
        } else {
            "committed-global-revision"
        };
        assert!(
            matches!(picker.commands.pop_front(), Some(SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
            request: Request::Select { revision, .. }, ..
        })) if revision == expected)
        );
    }
}

#[test]
fn wrong_scope_mode_and_preview_identity_do_not_change_pending_state() {
    let mut picker = ModelPicker::default();
    picker.show(SessionMode::Plan, SessionOnly);
    catalog(&mut picker);
    picker.handle_key(KeyCode::Down);
    picker.handle_key(KeyCode::Enter);
    let id = picker.request_id.clone();
    let original = preview(&picker);
    let mut wrong_scope = original.clone();
    wrong_scope.scope = SessionAndDefault;
    let mut wrong_mode = original.clone();
    wrong_mode.mode = SessionMode::Build;
    let mut wrong_id = original.clone();
    wrong_id.request_id = "old".into();
    let mut wrong_revision = original;
    wrong_revision.revision = "stale".into();
    for invalid in [wrong_scope, wrong_mode, wrong_id, wrong_revision] {
        assert!(!picker.accept(&id, &Result::ConfirmationRequired(invalid)));
        assert!(picker.pending() && picker.is_open() && picker.preview().is_none());
    }
    for (mode, scope) in [
        (SessionMode::Build, SessionOnly),
        (SessionMode::Plan, SessionAndDefault),
    ] {
        for invalid in [
            Result::Catalog {
                session_generation: "test-runtime".into(),
                mode,
                scope,
                current: selection(1),
                profiles: vec![],
                revision: "wrong".into(),
            },
            Result::Changed {
                role: mode_role(mode),
                scope,
                context: context(1),
                snapshot: None,
                reasoning_level: zevria_foundation::ReasoningLevel::Medium,
                service_tier: None,
                revision: "wrong".into(),
                unchanged: false,
            },
        ] {
            assert!(!picker.accept(&id, &invalid));
            assert!(picker.pending() && picker.is_open());
            assert_eq!(picker.current, Some(selection(0)));
            assert_eq!(picker.revision, "revision");
        }
    }
}

#[test]
fn picker_cancel_and_confirmation_are_correlated() {
    for scope in [SessionOnly, SessionAndDefault] {
        let mut picker = ModelPicker::default();
        picker.show(SessionMode::Build, scope);
        catalog(&mut picker);
        picker.commands.clear();
        let id = picker.request_id.clone();
        let preview = preview(&picker);
        picker.phase = ModelPhase::PendingChange {
            target: preview.target.clone(),
            staged: picker.staged(),
        };
        assert!(picker.accept(&id, &Result::ConfirmationRequired(preview.clone())));
        picker.handle_key(KeyCode::Enter);
        assert!(
            matches!(picker.commands.pop_front(), Some(SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
            request: Request::Confirm { preview: p }, ..
        })) if p == preview)
        );
        picker.handle_key(KeyCode::Esc);
        picker.handle_key(KeyCode::Esc);
        assert!(picker.pending() && picker.is_open());
        assert!(
            matches!(picker.commands.pop_front(), Some(SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
            request: Request::Cancel, request_id
        })) if request_id == id)
        );
        assert!(picker.commands.is_empty());
        // A late preview cannot undo a pending cancellation.
        picker.accept(&id, &Result::ConfirmationRequired(preview));
        assert!(picker.pending());
        picker.accept(&id, &Result::Cancelled);
        assert!(!picker.is_open());
        picker.show(SessionMode::Build, scope);
        assert!(!picker.accept(&id, &Result::Cancelled));
        assert!(picker.is_open());
    }
}

#[test]
fn picker_viewport_and_scope_text_render_on_small_terminals() {
    for scope in [SessionOnly, SessionAndDefault] {
        for (width, height) in [(1, 1), (10, 3), (30, 8), (100, 24)] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            let mut picker = ModelPicker::default();
            picker.show(SessionMode::Build, scope);
            terminal
                .draw(|frame| picker.render(frame, frame.area()))
                .unwrap();
            catalog(&mut picker);
            picker.handle_key(KeyCode::End);
            terminal
                .draw(|frame| picker.render(frame, frame.area()))
                .unwrap();
            assert_eq!(picker.nav.selected, 39);
            picker.handle_key(KeyCode::PageUp);
            assert_eq!(
                picker.nav.selected,
                39usize.saturating_sub(picker.nav.viewport.visible_rows().max(1))
            );
            if width == 100 {
                let buffer = terminal.backend().buffer();
                let text = buffer
                    .content
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>();
                assert!(text.contains(picker.scope_label()), "{text}");
                assert!(text.contains(scope.command()));
            }
            picker.phase = ModelPhase::Conversion {
                preview: preview(&picker),
                staged: picker.staged(),
            };
            picker.details.viewport.set_top(usize::MAX);
            terminal
                .draw(|frame| picker.render(frame, frame.area()))
                .unwrap();
        }
    }
}

#[test]
fn build_and_orchestrate_picker_titles_explain_the_shared_build_role() {
    for mode in [SessionMode::Build] {
        for width in [1, 8, 24, 100] {
            let mut picker = ModelPicker::default();
            picker.show(mode, SessionOnly);
            catalog(&mut picker);
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 18)).unwrap();
            terminal
                .draw(|frame| picker.render(frame, frame.area()))
                .unwrap();
            assert_eq!(mode_role(mode), zevria_foundation::ModelRole::Build);
            if width == 100 {
                let text = terminal
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>();
                assert!(text.contains("Build role"), "{text}");
            }
        }
    }
}

#[test]
fn model_commands_are_bare_builtins_with_completion_and_literal_escaping() {
    use crate::command::{ClassifiedInput, CommandRegistry, SlashCommand};
    let registry = CommandRegistry::default();
    for (text, command) in [
        ("/model", SlashCommand::Model),
        ("/model-session", SlashCommand::ModelSession),
    ] {
        assert_eq!(
            registry.classify(text).unwrap(),
            ClassifiedInput::Builtin(command)
        );
        assert!(
            registry
                .classify(&format!("{text} provider/model"))
                .is_err()
        );
        assert_eq!(
            registry.classify(&format!(" {text}")).unwrap(),
            ClassifiedInput::Message(text.into())
        );
    }
    for removed in ["/reasoning", "/reasoning-session", "/model-reasoning"] {
        assert!(registry.classify(removed).is_err());
        assert!(registry.matches(removed, removed.len()).is_empty());
    }
    assert_eq!(registry.matches("/model", 6).len(), 2);
    assert_eq!(registry.matches("/model-s", 8).len(), 1);
}

fn loaded_with_tiers() -> ModelPicker {
    let mut picker = ModelPicker::default();
    picker.show(SessionMode::Build, SessionOnly);
    let mut tiered = candidate(0);
    tiered.service_tiers = vec![ServiceTier::Flex, ServiceTier::Priority];
    let mut other = candidate(1);
    other.reasoning_levels = vec![Level::Low];
    load(
        &mut picker,
        selection(0).with_service_tier(Some(ServiceTier::Priority)),
        vec![tiered, other],
    );
    picker.commands.clear();
    picker
}

fn render_text(picker: &mut ModelPicker, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| picker.render(frame, frame.area()))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(usize::from(width))
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn models_and_both_settings_render_together_without_list_jitter() {
    let mut picker = loaded_with_tiers();
    let text = render_text(&mut picker, 104, 18);
    for expected in [
        "▸ * provider/with:separator/model/0",
        "provider/with:separator/model/1",
        "Effort [h/l]",
        "[*medium]",
        "Tier   [H/L]",
        "unset (omit)",
        "flex",
        "[*priority]",
        "Enter apply",
    ] {
        assert!(text.contains(expected), "missing {expected}:\n{text}");
    }
    let effort = text
        .lines()
        .find(|row| row.contains("Effort [h/l]"))
        .unwrap();
    let tier = text
        .lines()
        .find(|row| row.contains("Tier   [H/L]"))
        .unwrap();
    assert_eq!(effort.find("[h/l]"), tier.find("[H/L]"));
    assert_eq!(effort.find("low"), tier.find("unset (omit)"));
    let height = picker.nav.viewport.visible_rows();
    picker.handle_key(KeyCode::Char('j'));
    let text = render_text(&mut picker, 104, 18);
    assert!(text.contains("Tier   [H/L]  not supported"), "{text}");
    assert!(
        text.contains("▸   provider/with:separator/model/1"),
        "{text}"
    );
    assert_eq!(picker.nav.viewport.visible_rows(), height);
    for action in [
        Action::ServiceTierPrevious,
        Action::ServiceTierNext,
        Action::EffortPrevious,
        Action::EffortNext,
    ] {
        assert!(picker.hint_eligibility().disabled.contains(&action));
    }
    assert!(picker.commands.is_empty());
}

#[test]
fn horizontal_keys_wrap_and_keep_drafts_when_browsing_models() {
    use KeyCode::{Char, Left, Right};
    use ServiceTier::{Flex, Priority};
    let mut picker = loaded_with_tiers();
    for (code, level) in [
        (Char('h'), Level::Low),
        (Left, Level::High),
        (Char('l'), Level::Low),
        (Right, Level::Medium),
        (Char('l'), Level::High),
    ] {
        picker.handle_key(code);
        assert_eq!(picker.staged_selection().unwrap().reasoning_level, level);
    }
    for (code, mods, tier) in [
        (Char('L'), KeyModifiers::SHIFT, None),
        (Char('H'), KeyModifiers::NONE, Some(Priority)),
        (Right, KeyModifiers::SHIFT, None),
        (Left, KeyModifiers::SHIFT, Some(Priority)),
        (Char('H'), KeyModifiers::SHIFT, Some(Flex)),
    ] {
        picker.handle_input(KeyEvent::new(code, mods));
        assert_eq!(picker.staged().unwrap().service_tier, tier);
    }
    let draft = picker.staged_selection().unwrap();
    picker.handle_key(Char('j'));
    let unsupported = picker.staged().unwrap();
    assert_eq!(
        (
            unsupported.profile,
            unsupported.reasoning,
            unsupported.service_tier
        ),
        (1, 0, None)
    );
    for code in [Char('H'), Char('L'), Left, Right] {
        picker.handle_key(code);
        assert_eq!(picker.staged(), Some(unsupported));
    }
    picker.handle_key(Char('k'));
    assert_eq!(picker.staged_selection().as_ref(), Some(&draft));
    assert!(picker.commands.is_empty());
    picker.handle_key(KeyCode::Enter);
    assert!(
        matches!(picker.commands.pop_front(), Some(SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
        request: Request::Select { target, .. }, ..
    })) if target == draft)
    );
}

#[test]
fn catalog_and_vertical_keys_keep_the_staged_profile_in_sync() {
    use KeyCode::{Char, Down, PageDown, PageUp, Up};
    let mut picker = ModelPicker::default();
    picker.show(SessionMode::Build, SessionOnly);
    load(&mut picker, selection(3), (0..40).map(candidate).collect());
    assert_eq!(picker.nav.selected, 3);
    assert_eq!(picker.staged().unwrap().profile, 3);
    assert!(!picker.has_changes());
    render_text(&mut picker, 100, 18);
    let page = picker.nav.viewport.visible_rows();
    let half = (page / 2).max(1);
    for (code, mods, index) in [
        (Char('G'), KeyModifiers::SHIFT, 39),
        (Down, KeyModifiers::NONE, 39),
        (Char('g'), KeyModifiers::NONE, 0),
        (Up, KeyModifiers::NONE, 0),
        (PageDown, KeyModifiers::NONE, page),
        (Char('d'), KeyModifiers::CONTROL, page + half),
        (PageUp, KeyModifiers::NONE, half),
        (Char('u'), KeyModifiers::CONTROL, 0),
    ] {
        picker.handle_input(KeyEvent::new(code, mods));
        assert_eq!(picker.nav.selected, index);
        assert_eq!(picker.staged().unwrap().profile, index);
    }
    assert_eq!(picker.commands.len(), 1); // Only List; browsing never applies.
}

#[test]
fn filtering_syncs_the_model_and_enter_exits_before_applying() {
    let mut picker = loaded_with_tiers();
    picker.handle_key(KeyCode::Char('/'));
    picker.paste("MODEL/\n1");
    assert_eq!(picker.context(), KeyContext::TextEntry);
    assert_eq!(picker.staged().unwrap().profile, 1);
    let text = render_text(&mut picker, 76, 14);
    assert!(
        text.contains("Filter: MODEL/1_") && text.contains("not supported"),
        "{text}"
    );
    picker.handle_key(KeyCode::Backspace);
    assert_eq!(picker.staged().unwrap().profile, 0);
    for ch in ['h', 'L', 'j'] {
        picker.handle_key(KeyCode::Char(ch));
    }
    assert_eq!(picker.filter.text(), "MODEL/hLj");
    assert!(picker.filtered().is_empty());
    picker.handle_key(KeyCode::Esc);
    assert_eq!(picker.context(), KeyContext::ModelList);
    let staged = picker.staged();
    for code in [
        KeyCode::Enter,
        KeyCode::Down,
        KeyCode::Char('h'),
        KeyCode::Char('L'),
    ] {
        picker.handle_key(code);
    }
    assert_eq!(picker.staged(), staged);
    assert!(picker.commands.is_empty());
    assert!(
        picker
            .hint_eligibility()
            .disabled
            .contains(&Action::Confirm)
    );
    picker.handle_key(KeyCode::Char('/'));
    for _ in 0..3 {
        picker.handle_key(KeyCode::Backspace);
    }
    assert!(
        picker
            .hint_eligibility()
            .labels
            .contains(&(Action::Confirm, "done"))
    );
    picker.handle_key(KeyCode::Enter);
    assert_eq!(picker.context(), KeyContext::ModelList);
    assert!(!picker.pending() && picker.commands.is_empty());
    picker.handle_key(KeyCode::Char('l'));
    picker.handle_key(KeyCode::Char('H'));
    picker.handle_key(KeyCode::Enter);
    assert!(
        matches!(picker.commands.pop_front(), Some(SessionCommand::Manage(zevria_session_api::ManagementCommand::Models {
        request: Request::Select { target, .. }, ..
    })) if target == ModelSelection::new(context(0).profile, Level::High).with_service_tier(Some(ServiceTier::Flex)))
    );
}

#[test]
fn wrapped_errors_keep_selected_settings_visible_in_tiny_and_narrow_viewports() {
    let mut picker = loaded_with_tiers();
    picker.handle_key(KeyCode::Char('l'));
    picker.handle_key(KeyCode::Char('L')); // priority → unset
    picker.handle_key(KeyCode::Enter);
    assert!(picker.accept(
        &picker.request_id.clone(),
        &Result::rejected(
            "save_failed",
            "Cannot save model settings: config is read-only. Check permissions."
        )
    ));
    for width in [30, 32, 38] {
        for height in 1..=10 {
            let text = render_text(&mut picker, width, height);
            if height >= 3 {
                assert!(text.contains("Cannot save"), "{width}×{height}:\n{text}");
            }
            if height >= 4 {
                assert!(
                    text.contains("[high]") && text.contains("[unset (omit)]"),
                    "{width}×{height}:\n{text}"
                );
            }
            if height >= 8 {
                assert!(text.contains("read-only."), "{width}×{height}:\n{text}");
            }
        }
    }
    let text = render_text(&mut picker, 30, 8);
    assert!(text.contains("›"), "{text}");
}

#[test]
fn late_catalog_cannot_replace_inline_edits_or_a_pending_change() {
    let mut picker = loaded_with_tiers();
    picker.handle_key(KeyCode::Right);
    let id = picker.request_id.clone();
    let late_catalog = Result::Catalog {
        session_generation: "test-runtime".into(),
        mode: SessionMode::Build,
        scope: SessionOnly,
        current: selection(1),
        profiles: vec![],
        revision: "late".into(),
    };
    assert!(!picker.accept(&id, &late_catalog));
    assert_eq!(
        picker.staged_selection().unwrap().reasoning_level,
        Level::High
    );
    picker.handle_key(KeyCode::Enter);
    assert!(!picker.accept(&id, &late_catalog));
    assert!(picker.pending());
    assert_eq!(picker.revision, "revision");
    picker.cancel();
    assert!(picker.accept(&id, &late_catalog));
    assert!(matches!(picker.phase, ModelPhase::Cancelling { .. }));
    picker.accept(&id, &Result::Cancelled);
    assert!(!picker.accept(&id, &late_catalog));
}

#[test]
fn conversion_details_share_scroll_keys_without_changing_the_target() {
    let mut picker = ModelPicker::default();
    picker.show(SessionMode::Plan, SessionOnly);
    catalog(&mut picker);
    let mut preview = preview(&picker);
    preview.reason = "A long conversion detail line.\n".repeat(60);
    picker.phase = ModelPhase::Conversion {
        preview: preview.clone(),
        staged: picker.staged(),
    };
    picker.commands.clear();
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 10)).unwrap();
    terminal
        .draw(|frame| picker.render(frame, frame.area()))
        .unwrap();
    picker.handle_key(KeyCode::Char('G'));
    assert_eq!(
        picker.details.viewport.top(),
        picker.details.viewport.max_top()
    );
    picker.handle_key(KeyCode::Char('g'));
    picker.handle_key(KeyCode::Char('j'));
    assert_eq!(picker.details.viewport.top(), 1);
    picker.handle_key(KeyCode::Char('k'));
    assert_eq!(picker.details.viewport.top(), 0);
    picker.handle_input(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert_eq!(
        picker.details.viewport.top(),
        (picker.details.viewport.visible_rows() / 2).max(1)
    );
    assert_eq!(picker.preview(), Some(&preview));
    assert!(picker.commands.is_empty());
}
