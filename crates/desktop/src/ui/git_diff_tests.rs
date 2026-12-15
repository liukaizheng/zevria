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
