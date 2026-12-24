//! Headless native-control regressions for the left workspace File Explorer tree.
use super::*;
use crate::ui::sidebar::LeftSidebarTab;
use gpui_kit::Focusable as _;
use gpui_kit::{
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px,
};
use std::path::Path;
use zevria_presentation::git_diff::GitFileStatus;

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

fn explorer_workspace(
    controller: &Entity<SessionController>,
    cx: &mut TestAppContext,
) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    run_git(root, &["init"]);
    run_git(root, &["config", "user.name", "Test User"]);
    run_git(root, &["config", "user.email", "test@example.com"]);

    std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
    std::fs::create_dir_all(root.join("src/nested")).unwrap();
    std::fs::create_dir_all(root.join("empty_dir")).unwrap();
    std::fs::create_dir_all(root.join("target/debug")).unwrap();
    std::fs::write(root.join("src/alpha.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
    std::fs::write(root.join("src/nested/deep.rs"), "pub const DEEP: u8 = 7;\n").unwrap();
    std::fs::write(root.join("README.md"), "# Workspace\nHello tree\n").unwrap();
    run_git(root, &["add", ".gitignore", "src", "README.md"]);
    run_git(root, &["commit", "-m", "initial"]);

    // Modify committed file, add untracked file, and populate ignored entries.
    std::fs::write(root.join("src/alpha.rs"), "pub fn alpha() -> i32 { 2 }\n").unwrap();
    std::fs::write(root.join("notes.md"), "# Notes\nUntracked\n").unwrap();
    std::fs::write(root.join("debug.log"), "ignored log\n").unwrap();
    std::fs::write(root.join("target/debug/out.txt"), "build artifact\n").unwrap();
    #[cfg(unix)]
    std::fs::write(root.join("literal:12"), "colon file content\n").unwrap();

    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = root.into();
        cx.notify();
    });
    dir
}

fn settle(window: Window, cx: &mut TestAppContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        interact(window, cx, |_, _| {});
    }
}

fn row_index(view: &Entity<DesktopWindow>, path: &str, cx: &TestAppContext) -> usize {
    view.read_with(cx, |v, _| {
        v.file_explorer
            .visible_paths()
            .iter()
            .position(|p| p == path)
            .unwrap_or_else(|| {
                panic!(
                    "expected {path:?} in visible rows {:?}",
                    v.file_explorer.visible_paths()
                )
            })
    })
}

fn assert_approx_px(actual: Pixels, expected: f32, label: &str) {
    let diff = (f32::from(actual) - expected).abs();
    assert!(
        diff <= 1.5,
        "{label}: expected ~{expected}px, got {}px (diff {diff})",
        f32::from(actual)
    );
}

#[gpui_kit::test]
fn shortcut_toggles_file_explorer_and_restores_previous_sidebar_and_focus(cx: &mut TestAppContext) {
    let (window, view, controller, receiver) = setup(cx);
    let _ws = explorer_workspace(&controller, cx);
    settle(window, cx);
    let composer = view.read_with(cx, |v, cx| v.composer.focus_handle(cx));

    // Initially Sessions sidebar is open and composer is focused.
    interact(window, cx, |w, cx| {
        assert!(w.find("sidebar").visible());
        assert!(w.try_find("file-explorer-sidebar").is_none());
        assert!(composer.is_focused(w));
        w.press(Shortcut::TOGGLE_FILE_EXPLORER.key(), cx);
    });
    settle(window, cx);

    // File Explorer replaces Sessions and focuses the tree list.
    interact(window, cx, |w, cx| {
        assert!(w.find("file-explorer-sidebar").visible());
        assert!(w.try_find("sidebar").is_none());
        assert_eq!(w.find("toggle-file-explorer").expanded(), Some(true));
        assert!(view.read(cx).file_explorer.list_focus.is_focused(w));
    });
    let paths = view.read_with(cx, |v, _| v.file_explorer.visible_paths());
    assert!(paths.iter().any(|p| p == "src"));
    assert!(paths.iter().any(|p| p == "empty_dir"));
    assert!(paths.iter().any(|p| p == "target"));
    assert!(paths.iter().any(|p| p == "README.md"));

    // Pressing Ctrl/Cmd+Shift+E again returns to Sessions and restores composer focus.
    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_FILE_EXPLORER.key(), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("sidebar").visible());
        assert!(w.try_find("file-explorer-sidebar").is_none());
        assert_eq!(view.read(cx).sidebar_tab, LeftSidebarTab::Sessions);
        assert!(composer.is_focused(w));
    });

    // If the sidebar was previously hidden, toggling Files on then off hides it again.
    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_SIDEBAR.key(), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.try_find("sidebar").is_none());
        assert_eq!(view.read(cx).sidebar_override, Some(false));
        w.press(Shortcut::TOGGLE_FILE_EXPLORER.key(), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("file-explorer-sidebar").visible());
        w.press(Shortcut::TOGGLE_FILE_EXPLORER.key(), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.try_find("file-explorer-sidebar").is_none());
        assert!(w.try_find("sidebar").is_none());
        assert_eq!(view.read(cx).sidebar_override, Some(false));
        assert!(composer.is_focused(w));
    });
    assert!(receiver.is_empty());
}

#[gpui_kit::test]
fn switcher_keyboard_navigation_file_opening_reveal_and_collapse_all(cx: &mut TestAppContext) {
    let (window, view, controller, receiver) = setup(cx);
    let _ws = explorer_workspace(&controller, cx);
    settle(window, cx);

    // Open via the segmented switcher in the Sessions sidebar.
    interact(window, cx, |w, cx| w.click("sidebar-tab-files", cx));
    settle(window, cx);
    interact(window, cx, |w, _| {
        assert!(w.find("file-explorer-sidebar").visible());
    });

    // Click `src` directory to expand it lazily, then click `src/alpha.rs` to open in Viewer.
    let src_ix = row_index(&view, "src", cx);
    interact(window, cx, |w, cx| {
        w.click(("file-explorer-row", src_ix), cx)
    });
    settle(window, cx);
    let alpha_ix = row_index(&view, "src/alpha.rs", cx);
    interact(window, cx, |w, cx| {
        w.click(("file-explorer-row", alpha_ix), cx)
    });
    settle(window, cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.active_viewer_path().map(str::to_owned)),
        Some("src/alpha.rs".to_owned())
    );
    interact(window, cx, |w, _| {
        assert!(w.find("workspace-file-editor").visible());
    });

    // On Unix, opening a filename containing `:12` uses FileLocation::Exact, not a line jump.
    #[cfg(unix)]
    {
        let colon_ix = row_index(&view, "literal:12", cx);
        interact(window, cx, |w, cx| {
            w.click(("file-explorer-row", colon_ix), cx)
        });
        settle(window, cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.active_viewer_path().map(str::to_owned)),
            Some("literal:12".to_owned())
        );
    }

    // Open deeply nested file directly via `/open`, collapse all folders, then click Reveal.
    interact(window, cx, |w, cx| {
        view.update(cx, |v, cx| {
            assert!(v.open_exact_workspace_file(None, "src/nested/deep.rs".into(), w, cx));
        });
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click("file-explorer-collapse-all", cx)
    });
    settle(window, cx);
    assert!(view.read_with(cx, |v, _| v.file_explorer.expanded_dirs().is_empty()));

    interact(window, cx, |w, cx| w.click("file-explorer-reveal", cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.file_explorer.expanded_dirs().contains("src"));
        assert!(v.file_explorer.expanded_dirs().contains("src/nested"));
        assert_eq!(v.file_explorer.selected_path(), Some("src/nested/deep.rs"));
    });

    // Keyboard navigation: Left jumps to parent folder, Left again collapses it, Right expands.
    interact(window, cx, |w, cx| {
        let focus = view.read(cx).file_explorer.list_focus.clone();
        w.focus(&focus, cx);
        w.press(Shortcut::LEFT.key(), cx);
    });
    settle(window, cx);
    assert_eq!(
        view.read_with(cx, |v, _| v
            .file_explorer
            .selected_path()
            .map(str::to_owned)),
        Some("src/nested".to_owned())
    );
    interact(window, cx, |w, cx| w.press(Shortcut::LEFT.key(), cx));
    settle(window, cx);
    assert!(!view.read_with(cx, |v, _| {
        v.file_explorer.expanded_dirs().contains("src/nested")
    }));

    interact(window, cx, |w, cx| w.press(Shortcut::RIGHT.key(), cx));
    settle(window, cx);
    assert!(view.read_with(cx, |v, _| {
        v.file_explorer.expanded_dirs().contains("src/nested")
    }));

    // Switch back to Sessions via segmented tab.
    interact(window, cx, |w, cx| w.click("sidebar-tab-sessions", cx));
    settle(window, cx);
    interact(window, cx, |w, _| {
        assert!(w.find("sidebar").visible());
        assert!(w.try_find("file-explorer-sidebar").is_none());
    });
    assert!(receiver.is_empty());
}

#[gpui_kit::test]
fn gitignore_toggle_inline_filter_and_git_status_badges(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let _ws = explorer_workspace(&controller, cx);
    settle(window, cx);

    interact(window, cx, |w, cx| w.click("toggle-file-explorer", cx));
    settle(window, cx);

    // Git status loaded: modified `src/alpha.rs`, untracked `notes.md`, rolled up to `src`.
    view.read_with(cx, |v, _| {
        let git = v.file_explorer.git_status().expect("git status loaded");
        assert_eq!(
            git.files.get("src/alpha.rs"),
            Some(&GitFileStatus::Modified)
        );
        assert_eq!(git.files.get("notes.md"), Some(&GitFileStatus::Untracked));
        assert_eq!(git.dirs.get("src"), Some(&GitFileStatus::Modified));
    });
    let src_ix = row_index(&view, "src", cx);
    let notes_ix = row_index(&view, "notes.md", cx);
    interact(window, cx, |w, _| {
        assert!(w.find(("file-explorer-dir-status", src_ix)).visible());
        assert!(w.find(("file-explorer-file-status", notes_ix)).visible());
    });

    // Ignored items are visible by default and hidden when toggling the Eye button.
    assert!(view.read_with(cx, |v, _| v.file_explorer.show_ignored()));
    assert!(
        view.read_with(cx, |v, _| v.file_explorer.visible_paths())
            .iter()
            .any(|p| p == "target")
    );
    interact(window, cx, |w, cx| {
        w.click("file-explorer-toggle-ignored", cx)
    });
    settle(window, cx);
    assert!(!view.read_with(cx, |v, _| v.file_explorer.show_ignored()));
    let filtered_ignored = view.read_with(cx, |v, _| v.file_explorer.visible_paths());
    assert!(!filtered_ignored.iter().any(|p| p == "target"));
    assert!(!filtered_ignored.iter().any(|p| p == "debug.log"));
    assert!(filtered_ignored.iter().any(|p| p == "empty_dir"));

    // Typing in filter box shows pruned expanded tree without altering saved expanded_dirs.
    assert!(view.read_with(cx, |v, _| v.file_explorer.expanded_dirs().is_empty()));
    interact(window, cx, |w, cx| {
        w.click("file-explorer-filter", cx);
        w.input("deep", cx);
    });
    settle(window, cx);
    let match_paths = view.read_with(cx, |v, _| v.file_explorer.visible_paths());
    assert_eq!(match_paths, vec!["src", "src/nested", "src/nested/deep.rs"]);
    assert!(view.read_with(cx, |v, _| v.file_explorer.expanded_dirs().is_empty()));

    // First Escape clears the filter without closing the explorer.
    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("file-explorer-sidebar").visible());
        assert!(!view.read(cx).file_explorer.has_filter());
        assert!(view.read(cx).file_explorer.expanded_dirs().is_empty());
    });
}

#[gpui_kit::test]
fn sidebar_drag_resize_and_double_click_reset_updates_width(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup_at_size(cx, 1240., 840.);
    let _ws = explorer_workspace(&controller, cx);
    settle(window, cx);

    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_FILE_EXPLORER.key(), cx);
    });
    settle(window, cx);

    // Open a file beside Main Chat so Main + File + Sidebar are all docked.
    let readme_ix = row_index(&view, "README.md", cx);
    interact(window, cx, |w, cx| {
        w.click(("file-explorer-row", readme_ix), cx);
    });
    settle(window, cx);

    interact(window, cx, |w, cx| {
        let initial = w.find("file-explorer-sidebar").bounds().size.width;
        assert_approx_px(initial, style::SIDEBAR, "initial sidebar width");

        let start = w.find("sidebar-resize").bounds().center();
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

        // Drag right by +84px -> 340px.
        let target = point(start.x + px(84.), start.y);
        w.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: target,
                pressed_button: Some(button),
                modifiers,
            }),
            cx,
        );
        w.render_frame(cx);
        assert_approx_px(
            w.find("file-explorer-sidebar").bounds().size.width,
            340.,
            "sidebar width after drag right",
        );

        // Drag far left -> clamps to SIDEBAR_MIN (220px).
        let min_target = point(px(50.), start.y);
        w.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: min_target,
                pressed_button: Some(button),
                modifiers,
            }),
            cx,
        );
        w.render_frame(cx);
        assert_approx_px(
            w.find("file-explorer-sidebar").bounds().size.width,
            style::SIDEBAR_MIN,
            "sidebar width clamped to min",
        );

        w.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position: min_target,
                modifiers,
                click_count: 1,
            }),
            cx,
        );
        w.render_frame(cx);

        // Double-click handle resets to default 256px.
        let handle_pos = w.find("sidebar-resize").bounds().center();
        for click_count in [1usize, 2] {
            w.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position: handle_pos,
                    modifiers,
                    click_count,
                    first_mouse: false,
                }),
                cx,
            );
            w.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position: handle_pos,
                    modifiers,
                    click_count,
                }),
                cx,
            );
        }
        w.render_frame(cx);
        assert_approx_px(
            w.find("file-explorer-sidebar").bounds().size.width,
            style::SIDEBAR,
            "sidebar width after double-click reset",
        );
        assert_eq!(view.read(cx).sidebar_custom_width, None);
    });
}

#[gpui_kit::test]
fn narrow_window_overlay_drawer_dismisses_cleanly_without_cancelling_turn(cx: &mut TestAppContext) {
    let (window, view, controller, receiver) = setup_at_size(cx, 720., 520.);
    let _ws = explorer_workspace(&controller, cx);
    settle(window, cx);

    // Start an active turn and open a file so Main (360) + File (360) fill 720px.
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id: TurnId::new(1),
            mode: SessionMode::Build,
            message: Message::user("Working"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    interact(window, cx, |w, cx| {
        view.update(cx, |v, cx| {
            assert!(v.open_exact_workspace_file(None, "README.md".into(), w, cx));
        });
    });
    settle(window, cx);

    // Press Ctrl/Cmd+Shift+E at 720px with split panes -> opens as left overlay drawer.
    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_FILE_EXPLORER.key(), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(view.read(cx).geometry(w, cx).sidebar_overlay);
        assert!(w.find("file-explorer-sidebar").visible());
        assert!(w.find("file-explorer-overlay-backdrop").visible());
        // Escape closes ONLY the overlay drawer, keeping File Viewer open and turn alive.
        w.press(Shortcut::ESCAPE.key(), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(!view.read(cx).geometry(w, cx).sidebar_overlay);
        assert!(w.try_find("file-explorer-sidebar").is_none());
        assert!(w.find("workspace-file-editor").visible());
    });
    assert!(receiver.is_empty());

    // Reopen overlay and click a file -> opens that file and auto-dismisses overlay.
    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_FILE_EXPLORER.key(), cx);
    });
    settle(window, cx);
    let notes_ix = row_index(&view, "notes.md", cx);
    interact(window, cx, |w, cx| {
        w.click(("file-explorer-row", notes_ix), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(!view.read(cx).geometry(w, cx).sidebar_overlay);
        assert_eq!(view.read(cx).active_viewer_path(), Some("notes.md"));
        assert!(w.try_find("file-explorer-overlay-backdrop").is_none());
    });
    assert!(receiver.is_empty());
}

#[gpui_kit::test]
fn git_exit_resume_reveal_and_workspace_switch_stay_consistent(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let _ws1 = explorer_workspace(&controller, cx);
    settle(window, cx);

    // Open Git Diff, then press Ctrl/Cmd+Shift+E -> exits Git workspace and opens File Explorer.
    interact(window, cx, |w, cx| w.click("toggle-git-diff", cx));
    settle(window, cx);
    assert!(view.read_with(cx, |v, _| v.git_diff_open()));

    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_FILE_EXPLORER.key(), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(!view.read(cx).git_diff_open());
        assert!(w.find("file-explorer-sidebar").visible());
    });

    // `/resume` reveals the Sessions tab instead of leaving the sidebar on Files.
    controller.update(cx, |c, cx| {
        c.resume_reveal_generation = c.resume_reveal_generation.wrapping_add(1);
        cx.notify();
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(view.read(cx).sidebar_tab, LeftSidebarTab::Sessions);
        assert!(w.find("sidebar").visible());
    });

    // Switch back to Files and swap to a fresh workspace -> tree resets & loads new files.
    interact(window, cx, |w, cx| w.click("sidebar-tab-files", cx));
    settle(window, cx);
    let src_ix = row_index(&view, "src", cx);
    interact(window, cx, |w, cx| {
        w.click(("file-explorer-row", src_ix), cx)
    });
    settle(window, cx);
    assert!(view.read_with(cx, |v, _| v.file_explorer.expanded_dirs().contains("src")));

    let ws2 = tempfile::tempdir().unwrap();
    std::fs::write(ws2.path().join("only_in_ws2.txt"), "hello\n").unwrap();
    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = ws2.path().into();
        cx.notify();
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.file_explorer.expanded_dirs().is_empty());
        assert_eq!(v.file_explorer.visible_paths(), vec!["only_in_ws2.txt"]);
    });
}

#[gpui_kit::test]
fn opening_file_from_explorer_after_focusing_side_chat_keeps_side_chat_as_owner(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let _ws = explorer_workspace(&controller, cx);
    settle(window, cx);

    let side_id = zevria_foundation::SideChatId::random();
    event(
        &controller,
        side_chats::created(side_id, "side-1".into(), false),
        cx,
    );
    settle(window, cx);

    // Focus Side Chat composer, then press Ctrl/Cmd+Shift+E and open a file from the tree.
    let side_input = view.read_with(cx, |v, _| v.side_ui.input.clone().unwrap());
    interact(window, cx, |w, cx| {
        side_input.update(cx, |input, cx| input.focus(w, cx));
        w.press(Shortcut::TOGGLE_FILE_EXPLORER.key(), cx);
    });
    settle(window, cx);

    let readme_ix = row_index(&view, "README.md", cx);
    interact(window, cx, |w, cx| {
        w.click(("file-explorer-row", readme_ix), cx);
    });
    settle(window, cx);

    // File Viewer sits on the left of Side Chat and belongs to that Side Chat branch.
    view.read_with(cx, |v, cx| {
        let panels = v.panels(cx);
        assert_eq!(panels.left, Some(crate::ui::layout::Pane::File));
        assert_eq!(panels.right, Some(crate::ui::layout::Pane::Side));
        assert_eq!(v.active_viewer_path(), Some("README.md"));
        assert_eq!(
            v.files.viewer.as_ref().and_then(|viewer| viewer.owner.side),
            Some(side_id)
        );
    });
}
