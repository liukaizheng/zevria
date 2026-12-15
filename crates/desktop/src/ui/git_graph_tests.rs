//! Headless regressions for the native GPUI Git Graph view and unified Changes/Graph workflow.
use super::*;
use crate::ui::git_diff::GitWorkspaceTab;
use crate::ui::git_graph::{CommitFilesViewMode, CompareState, SelectedGraphRow};
use gpui_kit::Focusable as _;
use gpui_kit::component::diff::DiffMode;
use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, px};
use std::path::Path;
use zevria_presentation::git_graph::GitGraphRefFilter;

fn run_git(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

struct GraphRepo {
    _dir: tempfile::TempDir,
    root_oid: String,
    feature_oid: String,
    main_oid: String,
    merge_oid: String,
}

fn graph_workspace(controller: &Entity<SessionController>, cx: &mut TestAppContext) -> GraphRepo {
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.name", "Test User"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);

    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/main.rs"),
        "fn main() { println!(\"v1\"); }\n",
    )
    .unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "initial root commit"]);
    let root_oid = run_git(dir.path(), &["rev-parse", "HEAD"]);
    run_git(dir.path(), &["tag", "-a", "v0.1.0", "-m", "v0.1.0 release"]);

    // Feature branch commit
    run_git(dir.path(), &["checkout", "-b", "feature/graph"]);
    std::fs::write(
        dir.path().join("src/graph.rs"),
        "pub fn paint() -> usize { 42 }\n",
    )
    .unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(
        dir.path(),
        &[
            "commit",
            "-m",
            "add graph painter\n\nBody details for painter.",
        ],
    );
    let feature_oid = run_git(dir.path(), &["rev-parse", "HEAD"]);

    // Advance default branch and merge feature
    run_git(dir.path(), &["checkout", "-"]);
    std::fs::write(
        dir.path().join("src/main.rs"),
        "fn main() { println!(\"v2\"); }\n",
    )
    .unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "bump main to v2"]);
    let main_oid = run_git(dir.path(), &["rev-parse", "HEAD"]);

    run_git(
        dir.path(),
        &[
            "merge",
            "--no-ff",
            "feature/graph",
            "-m",
            "Merge feature/graph",
        ],
    );
    let merge_oid = run_git(dir.path(), &["rev-parse", "HEAD"]);

    // Uncommitted local change
    std::fs::write(dir.path().join("notes.md"), "# Working tree note\n").unwrap();

    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = dir.path().into();
        cx.notify();
    });

    GraphRepo {
        _dir: dir,
        root_oid,
        feature_oid,
        main_oid,
        merge_oid,
    }
}

fn settle(window: Window, cx: &mut TestAppContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        interact(window, cx, |_, _| {});
    }
}

#[gpui_kit::test]
fn opening_git_graph_renders_commits_uncommitted_and_switches_with_changes(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, receiver) = setup(cx);
    let repo = graph_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);

    interact(window, cx, |w, _| {
        assert!(w.try_find("sidebar").is_none());
        assert!(w.find("git-graph-sidebar").visible());
        assert!(w.find("git-graph-workspace").visible());
        assert!(w.find("git-graph-detail-pane").visible());
    });

    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert_eq!(v.git_workspace_tab(), GitWorkspaceTab::Graph);
        let snap = v.git_graph.snapshot().expect("graph snapshot");
        assert_eq!(snap.commit_count(), 4);
        assert!(snap.uncommitted.is_some());
        assert_eq!(
            v.git_graph.selected_row(),
            Some(&SelectedGraphRow::Commit(repo.merge_oid.clone()))
        );
        assert!(v.git_graph.detail_files_len() >= 1);
    });

    // Click row 0 (Uncommitted Changes) and jump straight into Changes Diff mode.
    interact(window, cx, |w, cx| w.click(("git-graph-row", 0usize), cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("git-graph-uncommitted-detail").visible());
        w.click("git-graph-open-working-diff", cx);
    });
    settle(window, cx);

    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert_eq!(v.git_workspace_tab(), GitWorkspaceTab::Changes);
    });
    interact(window, cx, |w, cx| {
        assert!(w.find("git-diff-sidebar").visible());
        assert!(w.find("git-diff-workspace").visible());
        w.click("git-sidebar-tab-graph", cx);
    });
    settle(window, cx);

    view.read_with(cx, |v, _| {
        assert_eq!(v.git_workspace_tab(), GitWorkspaceTab::Graph);
    });

    // Exit back to Sessions and verify composer focus restores.
    interact(window, cx, |w, cx| {
        w.click("git-graph-back-to-sessions", cx)
    });
    settle(window, cx);
    let composer = view.read_with(cx, |v, cx| v.composer.focus_handle(cx));
    view.read_with(cx, |v, _| assert!(!v.git_diff_open()));
    interact(window, cx, |w, _| {
        assert!(w.find("sidebar").visible());
        assert!(composer.is_focused(w));
    });
    assert!(receiver.is_empty());
}

#[gpui_kit::test]
fn slash_graph_commit_file_diff_and_parent_navigation_work_end_to_end(cx: &mut TestAppContext) {
    let (window, view, controller, receiver) = setup(cx);
    let repo = graph_workspace(&controller, cx);

    interact(window, cx, |w, cx| {
        w.input("/graph", cx);
        w.press(Shortcut::ENTER.key(), cx);
    });
    settle(window, cx);
    assert_composer(&view, "", cx);

    // Click the first changed file in the selected merge commit -> opens Split diff.
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx)
    });
    settle(window, cx);

    interact(window, cx, |w, _| {
        assert!(w.find("git-graph-file-diff-workspace").visible());
        assert!(w.find("git-graph-diff-surface").visible());
    });
    view.read_with(cx, |v, cx| {
        assert!(v.git_graph.file_diff_open());
        assert_eq!(v.git_graph.file_diff_mode(), Some(DiffMode::Split));
        let state = v.git_graph.file_diff_state().expect("loaded commit diff");
        assert_eq!(state.read(cx).mode(), DiffMode::Split);
    });

    // Switch commit diff to Unified and back to Split.
    interact(window, cx, |w, cx| {
        w.click("git-graph-diff-mode-unified", cx)
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.file_diff_mode(), Some(DiffMode::Unified));
    });

    // First Escape returns to Graph without closing the Git workspace.
    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert!(!v.git_graph.file_diff_open());
    });

    // Click first parent chip on the merge commit -> jumps to `main_oid`.
    interact(window, cx, |w, cx| {
        w.click(("git-graph-parent", 0usize), cx)
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.git_graph.selected_row(),
            Some(&SelectedGraphRow::Commit(repo.main_oid.clone()))
        );
    });
    assert!(receiver.is_empty());
}

#[gpui_kit::test]
fn two_commit_compare_swap_and_escape_stack_work_cleanly(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let repo = graph_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);

    // Start Compare from the selected HEAD merge commit.
    interact(window, cx, |w, cx| w.click("git-graph-start-compare", cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(matches!(
            v.git_graph.compare_state(),
            CompareState::PickingTarget { base_oid, .. } if base_oid == &repo.merge_oid
        ));
    });
    interact(window, cx, |w, _| {
        assert!(w.find("git-graph-compare-banner").visible());
    });

    // Pick the root commit row (last row: index 4 = 1 uncommitted + 4 commits - 1).
    let root_row_ix = view.read_with(cx, |v, _| {
        v.git_graph
            .snapshot()
            .unwrap()
            .find_oid_index(&repo.root_oid)
            .unwrap()
    });
    interact(window, cx, |w, cx| {
        w.click(("git-graph-row", root_row_ix), cx)
    });
    settle(window, cx);

    view.read_with(cx, |v, _| {
        assert_eq!(
            v.git_graph.compare_state(),
            &CompareState::Comparing {
                base_oid: repo.merge_oid.clone(),
                target_oid: repo.root_oid.clone(),
            }
        );
        // Comparing root and merge spans both src/main.rs and src/graph.rs.
        assert_eq!(v.git_graph.detail_files_len(), 2);
    });

    // Swap base and target.
    interact(window, cx, |w, cx| w.click("git-graph-compare-swap", cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.git_graph.compare_state(),
            &CompareState::Comparing {
                base_oid: repo.root_oid.clone(),
                target_oid: repo.merge_oid.clone(),
            }
        );
    });

    // Open a file diff from the comparison.
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx)
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.git_graph.file_diff_open());
        assert!(v.git_graph.file_diff_state().is_some());
    });

    // Layered Escape: 1) closes diff -> 2) clears compare -> 3) closes Git workspace.
    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert!(!v.git_graph.file_diff_open());
        assert!(matches!(
            v.git_graph.compare_state(),
            CompareState::Comparing { .. }
        ));
    });

    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert_eq!(v.git_graph.compare_state(), &CompareState::Inactive);
    });

    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);
    view.read_with(cx, |v, _| assert!(!v.git_diff_open()));
}

#[gpui_kit::test]
fn ref_filter_search_narrow_layout_and_non_git_empty_state_work(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let repo = graph_workspace(&controller, cx);

    // Open filtered directly to `feature/graph` via `/graph feature/graph`.
    interact(window, cx, |w, cx| {
        w.input("/graph feature/graph", cx);
        w.press(Shortcut::ENTER.key(), cx);
    });
    settle(window, cx);

    view.read_with(cx, |v, _| {
        assert_eq!(
            v.git_graph.ref_filter(),
            &GitGraphRefFilter::Ref("refs/heads/feature/graph".into())
        );
        let snap = v.git_graph.snapshot().expect("filtered graph");
        assert_eq!(snap.commit_count(), 2);
        assert!(snap.find_oid_index(&repo.feature_oid).is_some());
    });

    // Switch back to All branches.
    interact(window, cx, |w, cx| w.click("git-graph-scope-all", cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.ref_filter(), &GitGraphRefFilter::All);
        assert_eq!(v.git_graph.snapshot().unwrap().commit_count(), 4);
    });

    // Search for "painter" matches the feature commit and selects it.
    interact(window, cx, |w, cx| {
        w.click("git-graph-search", cx);
        w.input("painter", cx);
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.search_match_count(), 1);
        assert_eq!(
            v.git_graph.selected_row(),
            Some(&SelectedGraphRow::Commit(repo.feature_oid.clone()))
        );
    });

    // First Escape clears search without closing Graph.
    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert_eq!(v.git_graph.search_match_count(), 0);
    });

    // Narrow window keeps refs sidebar hidden by default when opening Graph directly.
    let (narrow_win, narrow_view, narrow_ctrl, _) = setup_at_size(cx, 720., 520.);
    let _narrow_repo = graph_workspace(&narrow_ctrl, cx);
    interact(narrow_win, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(narrow_win, cx);
    interact(narrow_win, cx, |w, _| {
        assert!(w.try_find("git-graph-sidebar").is_none());
        assert!(w.find("git-graph-workspace").visible());
        assert!(w.find("git-title-back-to-sessions").visible());
    });
    interact(narrow_win, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(narrow_win, cx);
    narrow_view.read_with(cx, |v, _| {
        assert!(!v.git_diff_open());
        assert_eq!(v.sidebar_override, None);
    });

    // Non-git workspace renders clean empty state without crashing.
    let (plain_win, plain_view, plain_ctrl, _) = setup(cx);
    let plain_dir = tempfile::tempdir().unwrap();
    plain_ctrl.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = plain_dir.path().into();
        cx.notify();
    });
    interact(plain_win, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(plain_win, cx);
    interact(plain_win, cx, |w, _| {
        assert!(w.find("git-graph-empty").visible());
    });
    plain_view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert!(v.git_graph.snapshot().is_none());
    });
}

fn nested_tree_workspace(
    controller: &Entity<SessionController>,
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.name", "Test User"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);

    let write_rel = |rel: &str, body: &str| {
        let full = dir.path().join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, body).unwrap();
    };

    write_rel(
        "include/gpf/predicates/arithmetic/interval.hpp",
        "int a = 1;\nint b = 2;\n",
    );
    write_rel(
        "include/gpf/predicates/core/sign.hpp",
        "int sign() { return 0; }\n",
    );
    write_rel(
        "include/gpf/predicates/filter/semi_static.hpp",
        "bool ok() { return true; }\n",
    );
    write_rel("src/detail/grouped.hpp", "struct G {};\n");
    write_rel("src/lib.cpp", "int lib() { return 1; }\n");
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "seed nested files"]);
    let first_oid = run_git(dir.path(), &["rev-parse", "HEAD"]);

    write_rel(
        "include/gpf/predicates/arithmetic/interval.hpp",
        "int a = 10;\nint b = 20;\n",
    );
    write_rel(
        "include/gpf/predicates/core/binary64.hpp",
        "double zero() { return 0.0; }\n",
    );
    write_rel(
        "include/gpf/predicates/core/sign.hpp",
        "int sign() { return 1; }\n",
    );
    write_rel(
        "include/gpf/predicates/filter/semi_static.hpp",
        "bool ok() { return false; }\n",
    );
    write_rel("src/detail/grouped.hpp", "struct G { int x; };\n");
    write_rel("src/lib.cpp", "int lib() { return 2; }\n");
    run_git(dir.path(), &["add", "."]);
    run_git(
        dir.path(),
        &["commit", "-m", "update nested predicate tree"],
    );
    let second_oid = run_git(dir.path(), &["rev-parse", "HEAD"]);

    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = dir.path().into();
        cx.notify();
    });

    (dir, first_oid, second_oid)
}

fn assert_approx_px(actual: gpui_kit::Pixels, expected: f32, context: &str) {
    let actual_f32 = f32::from(actual);
    assert!(
        (actual_f32 - expected).abs() <= 1.5,
        "{context}: expected ~{expected}px, got {actual_f32}px"
    );
}

fn drag_detail_split(
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
    meta_id: &'static str,
    moves: &[(f32, f32)],
) {
    let start = window
        .find("git-graph-detail-split-resize")
        .bounds()
        .center();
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
        assert_approx_px(
            window.find(meta_id).bounds().size.width,
            expected,
            &format!("after split drag delta {delta}"),
        );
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
fn commit_file_tree_compacts_collapses_expands_toggles_view_and_reuses_in_diff_rail(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let (_dir, first_oid, _second_oid) = nested_tree_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);

    // Default mode is Tree with all folders expanded and single-child folders compacted.
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.files_view_mode(), CommitFilesViewMode::Tree);
        assert_eq!(v.git_graph.detail_files_len(), 6);
    });
    interact(window, cx, |w, _| {
        let top_folder = w.find(("git-graph-detail-folder", 0usize));
        assert!(top_folder.visible());
        assert_eq!(top_folder.label(), Some("include / gpf / predicates"));
        // `src` (folder index 4) has both `detail` and `lib.cpp`, so it stays separate.
        let src_folder = w.find(("git-graph-detail-folder", 4usize));
        assert_eq!(src_folder.label(), Some("src"));
        assert!(w.find(("git-graph-detail-file", 0usize)).visible());
        for i in 0..6usize {
            assert!(w.try_find(("git-graph-detail-file", i)).is_some());
        }
    });

    // Click top folder `include / gpf / predicates` -> hides its 4 nested files, keeps `src` files.
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-folder", 0usize), cx)
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.git_graph.is_folder_collapsed("include/gpf/predicates"));
    });
    interact(window, cx, |w, _| {
        for i in 0..4usize {
            assert!(w.try_find(("git-graph-detail-file", i)).is_none());
        }
        assert!(w.find(("git-graph-detail-file", 4usize)).visible());
        assert!(w.find(("git-graph-detail-file", 5usize)).visible());
    });

    // Click again -> re-expands all 4 nested files.
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-folder", 0usize), cx)
    });
    settle(window, cx);
    interact(window, cx, |w, _| {
        assert!(w.find(("git-graph-detail-file", 0usize)).visible());
    });

    // Collapse All -> hides all nested files; Expand All -> restores them.
    interact(window, cx, |w, cx| {
        w.click("git-graph-files-toggle-collapse", cx)
    });
    settle(window, cx);
    interact(window, cx, |w, _| {
        for i in 0..6usize {
            assert!(w.try_find(("git-graph-detail-file", i)).is_none());
        }
    });
    interact(window, cx, |w, cx| {
        w.click("git-graph-files-toggle-collapse", cx)
    });
    settle(window, cx);
    interact(window, cx, |w, _| {
        assert!(w.find(("git-graph-detail-file", 0usize)).visible());
        for i in 0..6usize {
            assert!(w.try_find(("git-graph-detail-file", i)).is_some());
        }
    });

    // Open a file diff -> left file rail also renders the collapsible folder tree.
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx)
    });
    settle(window, cx);
    interact(window, cx, |w, _| {
        assert!(w.find("git-graph-diff-file-rail").visible());
        assert_eq!(
            w.find(("git-graph-diff-rail-folder", 0usize)).label(),
            Some("include / gpf / predicates")
        );
        assert!(w.find(("git-graph-diff-rail-file", 0usize)).visible());
    });
    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    settle(window, cx);

    // Toggle to Flat List mode -> folder rows disappear, files stay visible and clickable.
    interact(window, cx, |w, cx| {
        w.click("git-graph-files-toggle-view", cx)
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.files_view_mode(), CommitFilesViewMode::List);
    });
    interact(window, cx, |w, _| {
        assert!(w.try_find(("git-graph-detail-folder", 0usize)).is_none());
        assert!(w.find(("git-graph-detail-file", 0usize)).visible());
        for i in 0..6usize {
            assert!(w.try_find(("git-graph-detail-file", i)).is_some());
        }
    });

    // Toggle back to Tree mode, collapse a folder, then switch commit -> collapsed state resets.
    interact(window, cx, |w, cx| {
        w.click("git-graph-files-toggle-view", cx)
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-folder", 0usize), cx)
    });
    settle(window, cx);
    let first_row_ix = view.read_with(cx, |v, _| {
        v.git_graph
            .snapshot()
            .unwrap()
            .find_oid_index(&first_oid)
            .unwrap()
    });
    interact(window, cx, |w, cx| {
        w.click(("git-graph-row", first_row_ix), cx)
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.files_view_mode(), CommitFilesViewMode::Tree);
        assert!(!v.git_graph.is_folder_collapsed("include/gpf/predicates"));
    });
}

#[gpui_kit::test]
fn detail_vertical_split_divider_drags_clamps_resets_and_works_in_compare_mode(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, view, controller, _) = setup(cx);
    let repo = graph_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);

    // 1240 viewport - 256 sidebar = 984 avail -> 45% default = 442.8px; clamp [220, 764].
    interact(window, cx, |w, cx| {
        assert_approx_px(
            w.find("git-graph-detail-meta").bounds().size.width,
            442.8,
            "initial commit detail meta width",
        );
        drag_detail_split(
            w,
            cx,
            "git-graph-detail-meta",
            &[(60., 502.8), (600., 764.), (-600., 220.)],
        );
    });
    view.read_with(cx, |v, _| {
        assert!(v.git_graph.detail_split_ratio().is_some());
    });

    // Double-click resets back to default 45% split.
    interact(window, cx, |w, cx| {
        w.double_click("git-graph-detail-split-resize", cx);
        assert_approx_px(
            w.find("git-graph-detail-meta").bounds().size.width,
            442.8,
            "reset commit detail meta width",
        );
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.detail_split_ratio(), None);
    });

    // Compare mode uses 38% default (373.92px) and supports the same draggable divider.
    interact(window, cx, |w, cx| w.click("git-graph-start-compare", cx));
    settle(window, cx);
    let root_row_ix = view.read_with(cx, |v, _| {
        v.git_graph
            .snapshot()
            .unwrap()
            .find_oid_index(&repo.root_oid)
            .unwrap()
    });
    interact(window, cx, |w, cx| {
        w.click(("git-graph-row", root_row_ix), cx)
    });
    settle(window, cx);

    interact(window, cx, |w, cx| {
        assert_approx_px(
            w.find("git-graph-compare-meta").bounds().size.width,
            373.92,
            "initial compare detail meta width",
        );
        drag_detail_split(w, cx, "git-graph-compare-meta", &[(80., 453.92)]);
        w.double_click("git-graph-detail-split-resize", cx);
        assert_approx_px(
            w.find("git-graph-compare-meta").bounds().size.width,
            373.92,
            "reset compare detail meta width",
        );
    });

    // Narrow stacked layout (< 640px available) omits the horizontal split divider.
    let (narrow_win, _, narrow_ctrl, _) = setup_at_size(cx, 600., 520.);
    let _narrow_repo = graph_workspace(&narrow_ctrl, cx);
    interact(narrow_win, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(narrow_win, cx);
    interact(narrow_win, cx, |w, _| {
        assert!(w.find("git-graph-detail-meta").visible());
        assert!(w.try_find("git-graph-detail-split-resize").is_none());
    });
}

fn drag_horizontal_handle(
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
    handle_id: &'static str,
    deltas: &[f32],
    mut verify: impl FnMut(&gpui_kit::Window, f32),
) {
    let start = window.find(handle_id).bounds().center();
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
    for &delta in deltas {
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
        verify(window, delta);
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

fn split_diff_seam_x(window: &gpui_kit::Window, surface_id: &'static str) -> gpui_kit::Pixels {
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
    window.find(surface_id).bounds().left() + original_col_width
}

#[gpui_kit::test]
fn file_diff_rail_divider_drags_clamps_resets_persists_and_omits_when_hidden(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, _view, controller, _) = setup(cx);
    let (_dir, _first_oid, _second_oid) = nested_tree_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx)
    });
    settle(window, cx);

    // 1240 viewport - 256 sidebar = 984 avail -> default 224px; clamp [160, 520].
    interact(window, cx, |w, cx| {
        assert_approx_px(
            w.find("git-graph-diff-file-rail").bounds().size.width,
            224.,
            "initial diff file rail width",
        );
        let expected = [304., 520., 160., 300.];
        let mut step = 0;
        drag_horizontal_handle(
            w,
            cx,
            "git-graph-diff-file-rail-resize",
            &[80., 600., -600., 76.],
            |w, delta| {
                assert_approx_px(
                    w.find("git-graph-diff-file-rail").bounds().size.width,
                    expected[step],
                    &format!("after file rail drag delta {delta}"),
                );
                step += 1;
            },
        );
    });

    // Switching files inside the rail preserves the resized rail width.
    interact(window, cx, |w, cx| {
        w.click(("git-graph-diff-rail-file", 2usize), cx)
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_approx_px(
            w.find("git-graph-diff-file-rail").bounds().size.width,
            300.,
            "file rail width persists across file switches",
        );
        w.double_click("git-graph-diff-file-rail-resize", cx);
        assert_approx_px(
            w.find("git-graph-diff-file-rail").bounds().size.width,
            224.,
            "double-click resets file rail width",
        );
    });

    // Single-file commit omits the file rail and its resize handle while keeping split diff resize.
    let (single_win, single_view, single_ctrl, _) = setup(cx);
    let repo = graph_workspace(&single_ctrl, cx);
    interact(single_win, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(single_win, cx);
    let main_row_ix = single_view.read_with(cx, |v, _| {
        v.git_graph
            .snapshot()
            .unwrap()
            .find_oid_index(&repo.main_oid)
            .unwrap()
    });
    interact(single_win, cx, |w, cx| {
        w.click(("git-graph-row", main_row_ix), cx)
    });
    settle(single_win, cx);
    interact(single_win, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx)
    });
    settle(single_win, cx);
    interact(single_win, cx, |w, _| {
        assert!(w.try_find("git-graph-diff-file-rail").is_none());
        assert!(w.try_find("git-graph-diff-file-rail-resize").is_none());
        assert!(w.find("git-graph-diff-split-resize").visible());
    });

    // Narrow window (< 760px available) omits the file rail handle while keeping split diff resize.
    let (narrow_win, _, narrow_ctrl, _) = setup_at_size(cx, 720., 520.);
    let (_narrow_dir, _, _) = nested_tree_workspace(&narrow_ctrl, cx);
    interact(narrow_win, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(narrow_win, cx);
    interact(narrow_win, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx)
    });
    settle(narrow_win, cx);
    interact(narrow_win, cx, |w, _| {
        assert!(w.try_find("git-graph-diff-file-rail").is_none());
        assert!(w.try_find("git-graph-diff-file-rail-resize").is_none());
        assert!(w.find("git-graph-diff-split-resize").visible());
    });
}

#[gpui_kit::test]
fn file_diff_split_center_divider_drags_clamps_resets_tracks_rail_and_hides_in_unified(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, view, controller, _) = setup(cx);
    let (_dir, _first_oid, _second_oid) = nested_tree_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx)
    });
    settle(window, cx);

    // 1240 - 256 sidebar - 224 file rail = 760px surface starting at x = 480.
    // 50% split = 380px -> Modified gutter at x = 860; clamp [120, 640] -> x in [600, 1120].
    interact(window, cx, |w, cx| {
        let surface = w.find("git-graph-diff-surface").bounds();
        assert_approx_px(surface.left(), 480., "initial diff surface left");
        assert_approx_px(surface.size.width, 760., "initial diff surface width");
        assert_approx_px(
            split_diff_seam_x(w, "git-graph-diff-surface"),
            860.,
            "initial split diff modified column left",
        );
        assert_approx_px(
            w.find("git-graph-diff-split-resize").bounds().center().x,
            860.,
            "initial split diff handle x",
        );

        let expected = [760., 600., 1120.];
        let mut step = 0;
        drag_horizontal_handle(
            w,
            cx,
            "git-graph-diff-split-resize",
            &[-100., -600., 700.],
            |w, delta| {
                assert_approx_px(
                    split_diff_seam_x(w, "git-graph-diff-surface"),
                    expected[step],
                    &format!("modified column left after split drag {delta}"),
                );
                assert_approx_px(
                    w.find("git-graph-diff-split-resize").bounds().center().x,
                    expected[step],
                    &format!("split handle x after drag {delta}"),
                );
                step += 1;
            },
        );
    });
    view.read_with(cx, |v, _| {
        assert!(v.git_graph.diff_split_ratio().is_some());
    });

    // Double-click resets back to 50/50 (x = 860).
    interact(window, cx, |w, cx| {
        w.double_click("git-graph-diff-split-resize", cx);
        assert_approx_px(
            split_diff_seam_x(w, "git-graph-diff-surface"),
            860.,
            "reset split diff modified column left",
        );
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.diff_split_ratio(), None);
    });

    // Resizing the file rail (+120 -> 344px) shifts the surface to x = 600, width = 640px.
    // The split center divider stays aligned at 50% (x = 920) and remains draggable.
    interact(window, cx, |w, cx| {
        drag_horizontal_handle(w, cx, "git-graph-diff-file-rail-resize", &[120.], |w, _| {
            assert_approx_px(
                w.find("git-graph-diff-file-rail").bounds().size.width,
                344.,
                "widened file rail width",
            );
        });
        assert_approx_px(
            split_diff_seam_x(w, "git-graph-diff-surface"),
            920.,
            "split diff follows resized file rail",
        );
        drag_horizontal_handle(w, cx, "git-graph-diff-split-resize", &[-80.], |w, _| {
            assert_approx_px(
                split_diff_seam_x(w, "git-graph-diff-surface"),
                840.,
                "split diff drags after file rail resize",
            );
        });
    });

    // Switching to Unified hides the center divider; switching back to Split restores it with ratio intact.
    interact(window, cx, |w, cx| {
        w.click("git-graph-diff-mode-unified", cx)
    });
    settle(window, cx);
    interact(window, cx, |w, _| {
        assert!(w.try_find("git-graph-diff-split-resize").is_none());
    });

    interact(window, cx, |w, cx| w.click("git-graph-diff-mode-split", cx));
    settle(window, cx);
    interact(window, cx, |w, _| {
        assert!(w.find("git-graph-diff-split-resize").visible());
        assert_approx_px(
            split_diff_seam_x(w, "git-graph-diff-surface"),
            840.,
            "split diff ratio preserved across Unified toggle",
        );
    });
}
