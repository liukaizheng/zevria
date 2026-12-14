//! Headless regressions for the native GPUI Git Graph view and unified Changes/Graph workflow.
use super::*;
use crate::ui::git_diff::GitWorkspaceTab;
use crate::ui::git_graph::{CompareState, SelectedGraphRow};
use gpui_kit::Focusable as _;
use gpui_kit::component::diff::DiffMode;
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
