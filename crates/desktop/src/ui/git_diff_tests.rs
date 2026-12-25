//! Headless regressions for the full-workspace split Git Diff view.
use super::*;
use gpui_kit::Focusable as _;
use gpui_kit::component::diff::DiffMode;
use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, px};
use std::path::Path;
use zevria_presentation::git_diff::GitDiffScope;

fn run_git(dir: &Path, args: &[&str]) {
    let mut cmd = std::process::Command::new(zevria_foundation::shell::git_executable());
    #[cfg(windows)]
    zevria_foundation::windows_process::configure_captured_std_command(&mut cmd);
    let output = cmd.current_dir(dir).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_workspace(
    controller: &Entity<SessionController>,
    cx: &mut TestAppContext,
) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.name", "Test User"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);

    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/alpha.rs"),
        "fn alpha() -> i32 {\n    1\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/beta.rs"),
        "fn beta() -> &'static str {\n    \"old\"\n}\n",
    )
    .unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "initial"]);

    // alpha.rs: both staged and unstaged changes (MM)
    std::fs::write(
        dir.path().join("src/alpha.rs"),
        "fn alpha() -> i32 {\n    2\n}\n",
    )
    .unwrap();
    run_git(dir.path(), &["add", "src/alpha.rs"]);
    std::fs::write(
        dir.path().join("src/alpha.rs"),
        "fn alpha() -> i32 {\n    2\n    // unstaged\n}\n",
    )
    .unwrap();

    // beta.rs: unstaged modification
    std::fs::write(
        dir.path().join("src/beta.rs"),
        "fn beta() -> &'static str {\n    \"new\"\n}\n",
    )
    .unwrap();

    // notes.md: untracked new file
    std::fs::write(dir.path().join("notes.md"), "# Notes\nHello diff\n").unwrap();

    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = dir.path().into();
        cx.notify();
    });
    dir
}

fn settle(window: Window, cx: &mut TestAppContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        interact(window, cx, |_, _| {});
    }
}

#[gpui_kit::test]
fn opening_git_diff_replaces_sidebar_and_renders_split_diff_for_selected_file(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, receiver) = setup(cx);
    let _repo = git_workspace(&controller, cx);

    // Initially the session list is visible and Git Diff is closed.
    interact(window, cx, |w, _| {
        assert!(w.try_find("sidebar").is_some());
        assert!(w.try_find("git-diff-sidebar").is_none());
        assert!(w.try_find("git-diff-workspace").is_none());
    });

    // Click the TitleBar Git Diff button.
    interact(window, cx, |w, cx| w.click("toggle-git-diff", cx));
    settle(window, cx);

    // Left sidebar is replaced by changed files; right side shows split diff.
    interact(window, cx, |w, _| {
        assert!(w.try_find("sidebar").is_none());
        assert!(w.find("git-diff-sidebar").visible());
        assert!(w.find("git-diff-workspace").visible());
        assert!(w.find("git-diff-surface").visible());
        // Split mode draws both `old` and `new` columns (or `new` for untracked).
        assert!(w.try_find("git-diff-mode-split").is_some());
    });

    view.read_with(cx, |v, cx| {
        assert!(v.git_diff_open());
        assert_eq!(v.git_diff.mode(), DiffMode::Split);
        assert_eq!(v.git_diff.scope(), GitDiffScope::All);
        assert_eq!(v.git_diff.selected_repo_path(), Some("notes.md"));
        let diff_state = v.git_diff.diff_state().expect("loaded DiffState");
        assert_eq!(diff_state.read(cx).mode(), DiffMode::Split);
    });

    // Click second file (`src/alpha.rs`) and verify right diff updates.
    interact(window, cx, |w, cx| w.click(("git-diff-file", 1usize), cx));
    settle(window, cx);

    view.read_with(cx, |v, cx| {
        assert_eq!(v.git_diff.selected_repo_path(), Some("src/alpha.rs"));
        let diff_state = v.git_diff.diff_state().expect("loaded alpha.rs diff");
        assert_eq!(diff_state.read(cx).mode(), DiffMode::Split);
        assert_eq!(
            diff_state.read(cx).files()[0].path().as_str(),
            "src/alpha.rs"
        );
    });

    // Switch to Unified and back to Split.
    interact(window, cx, |w, cx| w.click("git-diff-mode-unified", cx));
    settle(window, cx);
    view.read_with(cx, |v, cx| {
        assert_eq!(v.git_diff.mode(), DiffMode::Unified);
        assert_eq!(
            v.git_diff.diff_state().unwrap().read(cx).mode(),
            DiffMode::Unified
        );
    });

    interact(window, cx, |w, cx| w.click("git-diff-mode-split", cx));
    settle(window, cx);
    view.read_with(cx, |v, cx| {
        assert_eq!(v.git_diff.mode(), DiffMode::Split);
        assert_eq!(
            v.git_diff.diff_state().unwrap().read(cx).mode(),
            DiffMode::Split
        );
    });

    // Toggle soft wrap.
    interact(window, cx, |w, cx| w.click("git-diff-toggle-wrap", cx));
    view.read_with(cx, |v, _| assert!(v.git_diff.soft_wrap()));

    // Click Back to Sessions and verify session list + composer focus restore.
    interact(window, cx, |w, cx| w.click("git-diff-back-to-sessions", cx));
    settle(window, cx);

    let composer = view.read_with(cx, |v, cx| v.composer.focus_handle(cx));
    interact(window, cx, |w, _| {
        assert!(w.try_find("git-diff-sidebar").is_none());
        assert!(w.find("sidebar").visible());
        assert!(composer.is_focused(w));
    });
    assert!(receiver.is_empty());
}

#[gpui_kit::test]
fn scope_switching_and_slash_diff_command_filter_files_accurately(cx: &mut TestAppContext) {
    let (window, view, controller, receiver) = setup(cx);
    let _repo = git_workspace(&controller, cx);

    // Open directly to Staged via `/diff staged`.
    interact(window, cx, |w, cx| {
        w.input("/diff staged", cx);
        w.press(Shortcut::ENTER.key(), cx);
    });
    settle(window, cx);

    assert_composer(&view, "", cx);
    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert_eq!(v.git_diff.scope(), GitDiffScope::Staged);
        let paths: Vec<_> = v
            .git_diff
            .visible_files()
            .into_iter()
            .map(|f| f.display_path)
            .collect();
        assert_eq!(paths, vec!["src/alpha.rs"]);
        assert_eq!(v.git_diff.selected_repo_path(), Some("src/alpha.rs"));
    });

    // Switch to Unstaged -> all 3 files have unstaged/untracked changes.
    interact(window, cx, |w, cx| w.click("git-diff-scope-unstaged", cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.scope(), GitDiffScope::Unstaged);
        assert_eq!(v.git_diff.visible_files().len(), 3);
    });

    // Switch to All -> all 3 files.
    interact(window, cx, |w, cx| w.click("git-diff-scope-all", cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.scope(), GitDiffScope::All);
        assert_eq!(v.git_diff.visible_files().len(), 3);
    });

    // Press Escape to exit Git Diff.
    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);
    view.read_with(cx, |v, _| assert!(!v.git_diff_open()));
    assert!(receiver.is_empty());
}

#[gpui_kit::test]
fn narrow_window_reveals_changed_files_sidebar_and_restores_previous_state_on_close(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup_at_size(cx, 720., 520.);
    let _repo = git_workspace(&controller, cx);

    // Below 900px the sessions sidebar auto-hides.
    interact(window, cx, |w, _| {
        assert!(w.try_find("sidebar").is_none());
    });

    // Pressing TOGGLE_GIT_DIFF opens Git Diff AND reveals the left changed-files sidebar.
    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_DIFF.key(), cx)
    });
    settle(window, cx);

    interact(window, cx, |w, _| {
        assert!(w.find("git-diff-sidebar").visible());
        assert!(w.find("git-diff-workspace").visible());
    });

    // Closing Git Diff restores the auto-hidden sidebar state.
    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_DIFF.key(), cx)
    });
    settle(window, cx);

    view.read_with(cx, |v, _| {
        assert!(!v.git_diff_open());
        assert_eq!(v.sidebar_override, None);
    });
    interact(window, cx, |w, _| {
        assert!(w.try_find("sidebar").is_none());
        assert!(w.try_find("git-diff-sidebar").is_none());
    });
}

#[gpui_kit::test]
fn non_git_workspace_shows_clean_empty_state_without_crashing(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let plain_dir = tempfile::tempdir().unwrap();
    std::fs::write(plain_dir.path().join("plain.txt"), "hello\n").unwrap();
    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = plain_dir.path().into();
        cx.notify();
    });

    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_DIFF.key(), cx)
    });
    settle(window, cx);

    interact(window, cx, |w, _| {
        assert!(w.find("git-diff-sidebar").visible());
        assert!(w.find("git-diff-empty").visible());
        assert!(w.try_find("git-diff-surface").is_none());
    });
    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert!(v.git_diff.diff_state().is_none());
    });
}

#[gpui_kit::test]
fn filter_escape_keyboard_navigation_and_refresh_work_end_to_end(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let repo = git_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-diff", cx));
    settle(window, cx);

    // Arrow down in the file list moves selection from `notes.md` to `src/alpha.rs`.
    interact(window, cx, |w, cx| {
        w.click(("git-diff-file", 0usize), cx);
        w.press(Shortcut::DOWN.key(), cx);
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.selected_repo_path(), Some("src/alpha.rs"));
    });

    // Typing into the filter narrows to `beta` and selects `src/beta.rs`.
    interact(window, cx, |w, cx| {
        w.click("git-diff-filter", cx);
        w.input("beta", cx);
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.visible_files().len(), 1);
        assert_eq!(v.git_diff.selected_repo_path(), Some("src/beta.rs"));
    });

    // First Escape clears the filter without closing Git Diff.
    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert_eq!(v.git_diff.visible_files().len(), 3);
    });

    // Add a new untracked file and click Refresh.
    std::fs::write(repo.path().join("added_later.txt"), "fresh\n").unwrap();
    interact(window, cx, |w, cx| w.click("git-diff-refresh", cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.visible_files().len(), 4);
    });

    // Second Escape closes Git Diff.
    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);
    view.read_with(cx, |v, _| assert!(!v.git_diff_open()));
}

fn assert_approx_px(actual: gpui_kit::Pixels, expected: f32, context: &str) {
    let actual_f32 = f32::from(actual);
    assert!(
        (actual_f32 - expected).abs() <= 1.5,
        "{context}: expected ~{expected}px, got {actual_f32}px"
    );
}

fn split_diff_seam_x(window: &gpui_kit::Window) -> gpui_kit::Pixels {
    let mut lefts: Vec<_> = window
        .find_all(("line", 0usize))
        .into_iter()
        .map(|el| el.bounds().left())
        .collect();
    lefts.sort_by(|a, b| f32::from(*a).total_cmp(&f32::from(*b)));
    assert_eq!(
        lefts.len(),
        2,
        "expected Original and Modified line 0 gutters"
    );
    let original_col_width = lefts[1] - lefts[0];
    window.find("git-diff-surface").bounds().left() + original_col_width
}

#[gpui_kit::test]
fn split_diff_center_divider_drags_clamps_resets_and_hides_in_unified_mode(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, view, controller, _) = setup(cx);
    let _repo = git_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-diff", cx));
    settle(window, cx);
    // Select `src/alpha.rs` (modified on both Original and Modified sides).
    interact(window, cx, |w, cx| w.click(("git-diff-file", 1usize), cx));
    settle(window, cx);

    // 1240 viewport - 256 sidebar = 984px surface starting at x = 256.
    // 50% split = 492px -> Modified gutter at x = 748; clamp [120, 864] -> x in [376, 1120].
    interact(window, cx, |w, cx| {
        let surface = w.find("git-diff-surface").bounds();
        assert_approx_px(surface.left(), 256., "initial changes diff surface left");
        assert_approx_px(
            surface.size.width,
            984.,
            "initial changes diff surface width",
        );
        assert_approx_px(
            split_diff_seam_x(w),
            748.,
            "initial changes split diff modified column left",
        );
        assert_approx_px(
            w.find("git-diff-split-resize").bounds().center().x,
            748.,
            "initial changes split diff handle x",
        );

        let start = w.find("git-diff-split-resize").bounds().center();
        let button = MouseButton::Left;
        let modifiers = w.modifiers();
        w.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position: start,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        w.render_frame(cx);

        let mut position = start;
        for (delta, expected) in [(-120., 628.), (-600., 376.), (900., 1120.)] {
            position.x = start.x + px(delta);
            w.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: Some(button),
                    modifiers,
                }),
                cx,
            );
            w.render_frame(cx);
            assert_approx_px(
                split_diff_seam_x(w),
                expected,
                &format!("changes modified column left after drag {delta}"),
            );
            assert_approx_px(
                w.find("git-diff-split-resize").bounds().center().x,
                expected,
                &format!("changes split handle x after drag {delta}"),
            );
        }

        w.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            }),
            cx,
        );
        w.render_frame(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.git_diff.diff_split_ratio().is_some());
    });

    // Unified mode omits the center divider; returning to Split restores it with ratio preserved.
    interact(window, cx, |w, cx| w.click("git-diff-mode-unified", cx));
    settle(window, cx);
    interact(window, cx, |w, _| {
        assert!(w.try_find("git-diff-split-resize").is_none());
    });

    interact(window, cx, |w, cx| w.click("git-diff-mode-split", cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("git-diff-split-resize").visible());
        assert_approx_px(
            split_diff_seam_x(w),
            1120.,
            "changes split ratio preserved across Unified toggle",
        );

        // Double-click resets back to 50/50 (x = 748).
        w.double_click("git-diff-split-resize", cx);
        assert_approx_px(
            split_diff_seam_x(w),
            748.,
            "double-click resets changes split diff",
        );
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.diff_split_ratio(), None);
    });
}

#[gpui_kit::test]
fn git_diff_previews_svg_changes_by_default_toggles_code_and_falls_back(cx: &mut TestAppContext) {
    use crate::ui::git_diff_surface::SvgDiffViewMode;

    let (window, view, controller, _) = setup_at_size(cx, 1280., 800.);
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.name", "Test User"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);

    let v1 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\"><title>V1</title><rect width=\"64\" height=\"64\" fill=\"#222\"/></svg>\n";
    let v2 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 128 64\"><title>V2</title><rect width=\"128\" height=\"64\" fill=\"#0a7\"/></svg>\n";
    let bad = "<svg xmlns=\"http://www.w3.org/2000/svg\"><image href=\"external.png\"/></svg>\n";

    std::fs::write(dir.path().join("a_modified.svg"), v1).unwrap();
    std::fs::write(dir.path().join("b_deleted.svg"), v1).unwrap();
    std::fs::write(dir.path().join("c_partial.svg"), v1).unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "initial svgs"]);

    std::fs::write(dir.path().join("a_modified.svg"), v2).unwrap();
    std::fs::remove_file(dir.path().join("b_deleted.svg")).unwrap();
    std::fs::write(dir.path().join("c_partial.svg"), bad).unwrap();
    std::fs::write(dir.path().join("d_added.svg"), v2).unwrap();
    std::fs::write(dir.path().join("e_broken.svg"), bad).unwrap();

    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = dir.path().into();
        cx.notify();
    });

    interact(window, cx, |w, cx| w.click("toggle-git-diff", cx));
    settle(window, cx);

    // 0: a_modified.svg opens in Preview with both Before and After images.
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_diff.selected_repo_path(),
            Some("a_modified.svg")
        );
        assert_eq!(
            view.read(cx).git_diff.svg_diff_mode(),
            Some(SvgDiffViewMode::Preview)
        );
        assert!(w.find("git-diff-svg-surface").visible());
        assert!(w.find("svg-diff-before-image").visible());
        assert!(w.find("svg-diff-after-image").visible());
        assert!(w.try_find("git-diff-surface").is_none());
        w.click("copy-svg-after", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(v2)
        );
        w.click("git-diff-svg-code", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_diff.svg_diff_mode(),
            Some(SvgDiffViewMode::Code)
        );
        assert!(w.find("git-diff-surface").visible());
        assert!(w.try_find("git-diff-svg-surface").is_none());
        w.click("git-diff-svg-preview", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("git-diff-svg-surface").visible());
        // 1: b_deleted.svg -> only Before card.
        w.click(("git-diff-file", 1usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("svg-diff-before-image").visible());
        assert!(w.try_find("svg-diff-after").is_none());
        // 2: c_partial.svg -> Before image valid, After shows fallback button to Code diff.
        w.click(("git-diff-file", 2usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_diff.svg_diff_mode(),
            Some(SvgDiffViewMode::Preview)
        );
        assert!(w.find("svg-diff-before-image").visible());
        assert!(w.find("svg-diff-view-code-after").visible());
        w.click("svg-diff-view-code-after", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_diff.svg_diff_mode(),
            Some(SvgDiffViewMode::Code)
        );
        assert!(w.find("git-diff-surface").visible());
        // 3: d_added.svg -> only After card.
        w.click(("git-diff-file", 3usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("svg-diff-after-image").visible());
        assert!(w.try_find("svg-diff-before").is_none());
        // 4: e_broken.svg -> total failure auto-falls back to Code with warning banner.
        w.click(("git-diff-file", 4usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_diff.svg_diff_mode(),
            Some(SvgDiffViewMode::Code)
        );
        assert!(w.find("git-diff-svg-fallback").visible());
        assert!(w.find("git-diff-surface").visible());
    });
}

#[gpui_kit::test]
fn manual_refresh_spins_for_minimum_feedback_duration_and_clears_afterward(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let repo = git_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-diff", cx));
    settle(window, cx);

    view.read_with(cx, |v, _| {
        assert!(!v.git_diff.status_loading());
        assert!(!v.git_diff.is_refresh_spinning());
    });

    // External edit followed by clicking the Refresh button: button spins immediately
    // and stays spinning for at least REFRESH_FEEDBACK_MIN_DURATION even after git finishes.
    std::fs::write(repo.path().join("manual_refresh.txt"), "clicked\n").unwrap();
    interact(window, cx, |w, cx| w.click("git-diff-refresh", cx));
    view.read_with(cx, |v, _| {
        assert!(v.git_diff.is_refresh_spinning());
    });

    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.visible_files().len(), 4);
        assert!(!v.git_diff.status_loading());
        assert!(
            v.git_diff.is_refresh_spinning(),
            "manual click must keep spinning for minimum feedback duration"
        );
    });

    cx.executor()
        .advance_clock(super::style::REFRESH_FEEDBACK_MIN_DURATION);
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(!v.git_diff.is_refresh_spinning());
    });
}

#[gpui_kit::test]
fn window_reactivation_refreshes_git_diff_and_preserves_state_seamlessly(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let repo = git_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-diff", cx));
    settle(window, cx);

    // Select `src/alpha.rs` and expand full unchanged context.
    interact(window, cx, |w, cx| w.click(("git-diff-file", 1usize), cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click("git-diff-toggle-context", cx);
    });
    settle(window, cx);

    let initial_diff_entity_id = view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.selected_repo_path(), Some("src/alpha.rs"));
        assert!(v.git_diff.context_expanded());
        v.git_diff
            .diff_state()
            .expect("loaded alpha.rs diff")
            .entity_id()
    });

    // Deactivating and reactivating the window with no file changes preserves the DiffState.
    window
        .update(cx, |_, w, cx| {
            view.update(cx, |v, cx| {
                v.handle_window_activation_change(false, w, cx);
                assert!(!v.git_diff.status_loading());
                v.handle_window_activation_change(true, w, cx);
                assert!(v.git_diff.status_loading());
                assert!(v.git_diff.is_refresh_spinning());
                assert!(!v.git_diff.is_diff_loading_placeholder());
            });
        })
        .unwrap();
    settle(window, cx);

    view.read_with(cx, |v, _| {
        assert!(!v.git_diff.is_refresh_spinning());
        assert!(v.git_diff.context_expanded());
        assert_eq!(
            v.git_diff.diff_state().unwrap().entity_id(),
            initial_diff_entity_id
        );
    });

    // Modify the selected file AND add a new file externally, then reactivate window.
    std::fs::write(
        repo.path().join("src/alpha.rs"),
        "fn alpha() -> i32 {\n    2\n    // updated externally\n}\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("external_change.txt"), "hello\n").unwrap();

    window
        .update(cx, |_, w, cx| {
            view.update(cx, |v, cx| {
                v.handle_window_activation_change(false, w, cx);
                v.handle_window_activation_change(true, w, cx);
                assert!(!v.git_diff.is_diff_loading_placeholder());
            });
        })
        .unwrap();
    settle(window, cx);

    view.read_with(cx, |v, cx| {
        assert_eq!(v.git_diff.visible_files().len(), 4);
        assert!(v.git_diff.context_expanded());
        let diff_state = v.git_diff.diff_state().expect("updated alpha.rs diff");
        assert_eq!(
            diff_state.entity_id(),
            initial_diff_entity_id,
            "in-place update should reuse DiffState entity"
        );
        let modified_text: String = diff_state.read(cx).files()[0]
            .source_lines()
            .filter(|(pos, _)| pos.side() == gpui_kit::component::diff::DiffSide::Modified)
            .map(|(_, line)| line.as_ref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            modified_text.contains("updated externally"),
            "expected updated content in diff, got:\n{modified_text}"
        );
    });

    // Closing Git Diff suppresses window-activation refreshes; reopening loads fresh changes.
    interact(window, cx, |w, cx| w.click("git-diff-back-to-sessions", cx));
    settle(window, cx);
    std::fs::write(repo.path().join("while_closed.txt"), "later\n").unwrap();
    window
        .update(cx, |_, w, cx| {
            view.update(cx, |v, cx| {
                v.handle_window_activation_change(false, w, cx);
                v.handle_window_activation_change(true, w, cx);
                assert!(!v.git_diff.status_loading());
            });
        })
        .unwrap();

    interact(window, cx, |w, cx| w.click("toggle-git-diff", cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.visible_files().len(), 5);
    });
}

#[gpui_kit::test]
fn svg_diff_refresh_preserves_code_view_mode_on_update(cx: &mut TestAppContext) {
    use crate::ui::git_diff_surface::SvgDiffViewMode;

    let (window, view, controller, _) = setup_at_size(cx, 1280., 800.);
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.name", "Test User"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);

    let v1 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"><rect width=\"10\" height=\"10\"/></svg>\n";
    let v2 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 20 10\"><rect width=\"20\" height=\"10\"/></svg>\n";
    let v3 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 30 10\"><rect width=\"30\" height=\"10\"/></svg>\n";
    std::fs::write(dir.path().join("icon.svg"), v1).unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "init"]);
    std::fs::write(dir.path().join("icon.svg"), v2).unwrap();

    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = dir.path().into();
        cx.notify();
    });

    interact(window, cx, |w, cx| w.click("toggle-git-diff", cx));
    settle(window, cx);
    interact(window, cx, |w, cx| w.click("git-diff-svg-code", cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_diff.svg_diff_mode(), Some(SvgDiffViewMode::Code));
    });

    std::fs::write(dir.path().join("icon.svg"), v3).unwrap();
    window
        .update(cx, |_, w, cx| {
            view.update(cx, |v, cx| {
                v.handle_window_activation_change(false, w, cx);
                v.handle_window_activation_change(true, w, cx);
            });
        })
        .unwrap();
    settle(window, cx);

    view.read_with(cx, |v, cx| {
        assert_eq!(v.git_diff.svg_diff_mode(), Some(SvgDiffViewMode::Code));
        let diff_state = v.git_diff.diff_state().expect("updated svg code diff");
        let modified_text: String = diff_state.read(cx).files()[0]
            .source_lines()
            .filter(|(pos, _)| pos.side() == gpui_kit::component::diff::DiffSide::Modified)
            .map(|(_, line)| line.as_ref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(modified_text.contains("width=\"30\""));
    });
}

#[gpui_kit::test]
fn git_graph_refresh_button_spins_and_window_reactivation_syncs_new_commits(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let repo = git_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);

    view.read_with(cx, |v, _| {
        assert!(!v.git_graph.is_refresh_spinning());
    });

    // Clicking graph refresh spins immediately and clears after minimum feedback window.
    interact(window, cx, |w, cx| w.click("git-graph-refresh", cx));
    view.read_with(cx, |v, _| {
        assert!(v.git_graph.is_refresh_spinning());
    });
    settle(window, cx);
    assert!(view.read_with(cx, |v, _| v.git_graph.is_refresh_spinning()));
    cx.executor()
        .advance_clock(super::style::REFRESH_FEEDBACK_MIN_DURATION);
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(!v.git_graph.is_refresh_spinning());
    });

    // Commit externally and reactivate the window -> graph refreshes automatically.
    std::fs::write(repo.path().join("committed_later.txt"), "ok\n").unwrap();
    run_git(repo.path(), &["add", "committed_later.txt"]);
    run_git(repo.path(), &["commit", "-m", "external commit"]);

    window
        .update(cx, |_, w, cx| {
            view.update(cx, |v, cx| {
                v.handle_window_activation_change(false, w, cx);
                v.handle_window_activation_change(true, w, cx);
            });
        })
        .unwrap();
    settle(window, cx);

    view.read_with(cx, |v, _| {
        let snap = v.git_graph.snapshot().expect("refreshed graph snapshot");
        assert!(
            snap.rows.iter().any(|row| match &row.kind {
                zevria_presentation::git_graph::GitGraphRowKind::Commit(c) => {
                    c.subject == "external commit"
                }
                _ => false,
            }),
            "expected new commit after window reactivation"
        );
    });
}
