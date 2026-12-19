//! Headless regressions for the native GPUI Git Graph view and unified Changes/Graph workflow.
use super::*;
use crate::ui::git_diff::GitWorkspaceTab;
use crate::ui::git_graph::{CommitFilesViewMode, CompareState, SelectedGraphRow};
use gpui_kit::Focusable as _;
use gpui_kit::component::diff::DiffMode;
use gpui_kit::{
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, point,
    px,
};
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
fn reselected_commit_never_reuses_a_diff_for_the_same_path(cx: &mut TestAppContext) {
    for explicit_ref in [true, false] {
        let (window, view, controller, _) = setup(cx);
        let (dir, first_oid, second_oid) = nested_tree_workspace(&controller, cx);
        run_git(dir.path(), &["branch", "feature/older", &first_oid]);
        interact(window, cx, |w, cx| {
            w.input(
                if explicit_ref {
                    "/graph"
                } else {
                    "/graph HEAD"
                },
                cx,
            );
            w.press(Shortcut::ENTER.key(), cx);
        });
        settle(window, cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.git_graph.selected_commit_oid(), Some(second_oid.as_str()));
        });
        interact(window, cx, |w, cx| {
            w.click(("git-graph-detail-file", 0usize), cx)
        });
        settle(window, cx);
        let old_diff = view.read_with(cx, |v, cx| {
            let diff = v
                .git_graph
                .file_diff_state()
                .expect("patch for the second commit");
            let file = &diff.read(cx).files()[0];
            assert_eq!(file.path().as_str(), INTERVAL_FILE);
            assert_eq!(file.deletions(), 2);
            diff
        });
        interact(window, cx, |w, cx| {
            w.click("git-title-back-to-sessions", cx)
        });

        if explicit_ref {
            interact(window, cx, |w, cx| {
                w.input("/graph feature/older", cx);
                w.press(Shortcut::ENTER.key(), cx);
                assert!(w.try_find("git-graph-file-diff-workspace").is_none());
            });
        } else {
            // Exercise async reselection without an explicit ref argument.
            run_git(dir.path(), &["checkout", "feature/older"]);
            interact(window, cx, |w, cx| {
                w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
            });
        }
        settle(window, cx);
        interact(window, cx, |w, cx| {
            let graph = &view.read(cx).git_graph;
            assert_eq!(graph.selected_commit_oid(), Some(first_oid.as_str()));
            assert!(graph.list_focus.is_focused(w));
            assert!(w.try_find("git-graph-file-diff-workspace").is_none());
            w.click(("git-graph-detail-file", 0usize), cx);
        });
        settle(window, cx);
        view.read_with(cx, |v, cx| {
            let diff = v
                .git_graph
                .file_diff_state()
                .expect("new patch for the first commit");
            assert_ne!(diff, old_diff);
            let file = &diff.read(cx).files()[0];
            assert_eq!(file.path().as_str(), INTERVAL_FILE);
            assert_eq!((file.additions(), file.deletions()), (2, 0));
        });
    }
}

#[gpui_kit::test]
fn leaving_graph_during_patch_load_allows_opening_the_same_file_again(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let _repo = graph_workspace(&controller, cx);
    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        // Keep both clicks in one update so the patch completion cannot run between them.
        w.click(("git-graph-detail-file", 0usize), cx);
        assert!(w.find("git-graph-diff-empty").visible());
        assert!(view.read(cx).git_graph.file_diff_state().is_none());
        w.click("git-title-back-to-sessions", cx);
    });
    view.read_with(cx, |v, _| {
        assert!(!v.git_diff_open());
        assert!(!v.git_graph.file_diff_open());
    });
    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("git-graph-workspace").visible());
        assert!(w.try_find("git-graph-diff-empty").is_none());
        w.click(("git-graph-detail-file", 0usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(view.read(cx).git_graph.file_diff_state().is_some());
        assert!(w.find("git-graph-diff-surface").visible());
    });
}

#[gpui_kit::test]
fn two_commit_compare_swap_and_escape_stack_work_cleanly(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let repo = graph_workspace(&controller, cx);

    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);

    // The original Graph search stays in place while comparing and reading files.
    interact(window, cx, |w, cx| {
        w.click("git-graph-search", cx);
        w.input("Merge", cx);
    });
    settle(window, cx);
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

    // Layered Escape: floating branches -> file diff -> search -> compare -> Sessions.
    let diff_focus = view.read_with(cx, |v, _| v.git_graph.file_diff_focus.clone());
    interact(window, cx, |w, cx| {
        assert_eq!(
            w.find("git-graph-diff-toggle-files").label(),
            Some("Files 2")
        );
        w.press(Shortcut::TOGGLE_SIDEBAR.key(), cx);
        assert!(w.find("git-graph-diff-navigation").visible());
        w.press(Shortcut::ESCAPE.key(), cx);
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        assert!(w.find("git-graph-file-diff-workspace").visible());
        assert!(diff_focus.is_focused(w));
        w.press(Shortcut::ESCAPE.key(), cx);
    });
    settle(window, cx);
    view.read_with(cx, |v, _| {
        assert!(v.git_diff_open());
        assert!(!v.git_graph.file_diff_open());
        assert!(matches!(
            v.git_graph.compare_state(),
            CompareState::Comparing { .. }
        ));
    });

    interact(window, cx, |w, cx| {
        assert!(w.find("git-graph-sidebar").visible());
        assert!(view.read(cx).git_graph.list_focus.is_focused(w));
        assert_eq!(view.read(cx).git_graph.search_match_count(), 1);
        assert_eq!(
            view.read(cx).git_graph.selected_commit_oid(),
            Some(repo.root_oid.as_str())
        );
        w.press(Shortcut::ESCAPE.key(), cx);
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.search_match_count(), 0);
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

fn assert_scope_label(w: &NativeWindow, expected: &str) {
    let trigger = w.find("git-graph-branch-dropdown");
    assert!(
        test_support::texts(w).iter().any(|text| {
            text.visible() && text.path().starts_with(trigger.path()) && text.text() == expected
        }),
        "expected graph scope {expected}"
    );
}

#[gpui_kit::test]
fn branch_picker_and_sidebar_share_live_selection_and_escape(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let repo = graph_workspace(&controller, cx);
    let current = run_git(repo._dir.path(), &["symbolic-ref", "HEAD"]);
    let feature = "refs/heads/feature/graph";
    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "All branches");
        w.click(("git-graph-local-branch", 1usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "feature/graph");
        assert_eq!(
            view.read(cx).git_graph.selected_commit_oid(),
            Some(repo.feature_oid.as_str())
        );
        w.click("git-graph-branch-dropdown", cx);
        // All, Current (HEAD), checked-out branch, feature/graph.
        w.press("down", cx);
        w.press("down", cx);
        w.press("enter", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            w.find(view.read(cx).git_graph.scope_picker_id()).expanded(),
            Some(true)
        );
        let graph = &view.read(cx).git_graph;
        assert_eq!(
            graph.ref_filter(),
            &GitGraphRefFilter::from_branches([current.clone(), feature.into()])
        );
        assert_scope_label(w, "2 branches");
        assert_eq!(graph.snapshot().unwrap().commit_count(), 4);
        assert_eq!(graph.selected_commit_oid(), Some(repo.feature_oid.as_str()));
        w.press("down", cx);
        w.press("enter", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_graph.ref_filter(),
            &GitGraphRefFilter::Ref(current.clone())
        );
        w.press("escape", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            w.find(view.read(cx).git_graph.scope_picker_id()).expanded(),
            Some(false)
        );
        assert!(view.read(cx).git_diff_open());
        w.click(("git-graph-local-branch", 0usize), cx);
        assert_eq!(
            view.read(cx).git_graph.ref_filter(),
            &GitGraphRefFilter::All
        );
        // Queue several loads before giving the executor a chance to settle.
        w.click(("git-graph-local-branch", 1usize), cx);
        w.click(("git-graph-local-branch", 0usize), cx);
        w.click("git-graph-scope-all", cx);
        w.click(("git-graph-local-branch", 1usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "feature/graph");
        let snap = view.read(cx).git_graph.snapshot().unwrap();
        assert_eq!(snap.ref_filter, GitGraphRefFilter::Ref(feature.into()));
        assert_eq!(snap.commit_count(), 2);
        w.click("git-graph-scope-head", cx);
        w.click(("git-graph-local-branch", 1usize), cx);
        w.click("git-graph-group-tags", cx);
        w.click(("git-graph-tag", 0usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "v0.1.0");
        assert_eq!(
            view.read(cx).git_graph.snapshot().unwrap().commit_count(),
            1
        );
        w.click(("git-graph-local-branch", 0usize), cx);
        w.click(("git-graph-local-branch", 1usize), cx);
    });
    settle(window, cx);
    run_git(repo._dir.path(), &["branch", "-D", "feature/graph"]);
    interact(window, cx, |w, cx| w.click("git-graph-toolbar-refresh", cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_graph.ref_filter(),
            &GitGraphRefFilter::Ref(current.clone())
        );
        assert_scope_label(w, current.strip_prefix("refs/heads/").unwrap());
    });
    assert_eq!(
        run_git(repo._dir.path(), &["rev-parse", "HEAD"]),
        repo.merge_oid
    );
}

#[gpui_kit::test]
fn hiding_remotes_prunes_only_remote_checks_and_workspace_changes_reset_scope(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let repo = graph_workspace(&controller, cx);
    let remote = "refs/remotes/origin/next";
    run_git(repo._dir.path(), &["update-ref", remote, &repo.main_oid]);
    interact(window, cx, |w, cx| w.click("toggle-git-graph", cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click("git-graph-toggle-remotes", cx);
        w.click(("git-graph-local-branch", 1usize), cx);
        w.click("git-graph-group-remote", cx);
        w.click(("git-graph-remote-branch", 0usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "2 branches");
        let snap = view.read(cx).git_graph.snapshot().unwrap();
        assert_eq!(snap.commit_count(), 3);
        assert!(
            snap.rows
                .iter()
                .filter_map(|r| r.commit())
                .any(|c| c.refs.iter().any(|r| r.full_name == remote))
        );
        w.click("git-graph-toggle-remotes", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "feature/graph");
        assert_eq!(
            view.read(cx).git_graph.snapshot().unwrap().commit_count(),
            2
        );
        w.click("git-graph-scope-all", cx);
        w.click(("git-graph-remote-branch", 0usize), cx);
        w.click("git-graph-toggle-remotes", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "All branches");
        assert_eq!(
            view.read(cx).git_graph.snapshot().unwrap().commit_count(),
            4
        );
        w.click(("git-graph-remote-branch", 0usize), cx);
    });
    settle(window, cx);
    let next = graph_workspace(&controller, cx);
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "All branches");
        let graph = &view.read(cx).git_graph;
        assert_eq!(graph.ref_filter(), &GitGraphRefFilter::All);
        assert_eq!(
            graph.snapshot().unwrap().repo_root.canonicalize().unwrap(),
            next._dir.path().canonicalize().unwrap()
        );
        assert!(graph.snapshot().unwrap().remote_branches.is_empty());
    });
    assert_eq!(
        run_git(repo._dir.path(), &["rev-parse", "HEAD"]),
        repo.merge_oid
    );
}

#[gpui_kit::test]
fn picker_search_reaches_late_local_and_remote_refs(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup_at_size(cx, 720., 520.);
    let repo = graph_workspace(&controller, cx);
    for (prefix, count) in [("heads", 42), ("remotes/origin", 32)] {
        for i in 0..count {
            run_git(
                repo._dir.path(),
                &[
                    "update-ref",
                    &format!("refs/{prefix}/topic-{i:02}"),
                    &repo.main_oid,
                ],
            );
        }
    }
    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(window, cx);
    let (local, remote) = view.read_with(cx, |v, _| {
        let snap = v.git_graph.snapshot().unwrap();
        (
            snap.local_branches
                .iter()
                .rev()
                .find(|branch| branch.name.starts_with("topic-"))
                .unwrap()
                .clone(),
            snap.remote_branches.last().unwrap().clone(),
        )
    });
    interact(window, cx, |w, cx| {
        w.click("git-graph-toggle-remotes", cx);
        w.click("git-graph-branch-dropdown", cx);
    });
    for item in [&local, &remote] {
        interact(window, cx, |w, cx| {
            w.press("secondary-a", cx);
            w.input(&item.name, cx);
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(350));
        settle(window, cx);
        interact(window, cx, |w, cx| {
            w.press("down", cx);
            w.press("enter", cx);
        });
        settle(window, cx);
        view.read_with(cx, |v, _| {
            assert!(v.git_graph.ref_filter().contains_ref(&item.full_name))
        });
    }
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "2 branches");
        assert_eq!(
            view.read(cx).git_graph.snapshot().unwrap().commit_count(),
            2
        );
        w.press("escape", cx);
    });
}

#[gpui_kit::test]
fn wide_graph_pans_as_one_column_and_prioritizes_checked_refs_on_narrow_windows(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup_at_size(cx, 720., 520.);
    let repo = graph_workspace(&controller, cx);
    let dir = repo._dir.path();
    let tree = run_git(dir, &["rev-parse", "HEAD^{tree}"]);
    let parents: Vec<_> = (0..17)
        .map(|i| {
            run_git(
                dir,
                &[
                    "commit-tree",
                    &tree,
                    "-m",
                    &format!("Part {i}"),
                    "-p",
                    &repo.merge_oid,
                ],
            )
        })
        .collect();
    let mut args = vec!["commit-tree", &tree, "-m", "Merge all parts"];
    for parent in &parents {
        args.extend(["-p", parent.as_str()]);
    }
    let merge = run_git(dir, &args);
    run_git(dir, &["update-ref", "HEAD", &merge]);
    for name in ["alpha", "beta", "gamma", "zeta"] {
        run_git(dir, &["branch", name, &merge]);
    }
    interact(window, cx, |w, cx| {
        w.input("/graph zeta", cx);
        w.press("enter", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_scope_label(w, "zeta");
        assert_eq!(view.read(cx).git_graph.snapshot().unwrap().max_lanes, 17);
        let graph = w.find(("git-graph-lanes", 1usize)).bounds();
        assert_eq!(graph.size.width, px(248.));
        let row = w.find(("git-graph-row", 1usize));
        let subject = |w: &NativeWindow| {
            let text = test_support::texts(w);
            let cell = |label: &str| {
                text.iter()
                    .find(|t| t.visible() && t.path().starts_with(row.path()) && t.text() == label)
                    .unwrap()
                    .bounds()
            };
            let badge = cell("zeta");
            let title = cell("Merge all parts");
            assert!(graph.right() <= badge.left() && badge.right() <= title.left());
            title.left()
        };
        let before = subject(w);
        w.click("git-graph-lanes-right", cx);
        assert_eq!(w.find("git-graph-lanes-right").disabled(), Some(true));
        assert_eq!(subject(w), before);
        w.click("git-graph-lanes-left", cx);
        assert_eq!(w.find("git-graph-lanes-left").disabled(), Some(true));
        w.click(("git-graph-row", 1usize), cx);
        w.press("right", cx);
        assert_ne!(w.find("git-graph-lanes-left").disabled(), Some(true));
        assert_eq!(subject(w), before);
    });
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

const INTERVAL_FILE: &str = "include/gpf/predicates/arithmetic/robust_for_low_precision_and_near_coincident_points/interval.hpp";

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

    write_rel(INTERVAL_FILE, "int a = 1;\nint b = 2;\n");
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

    write_rel(INTERVAL_FILE, "int a = 10;\nint b = 20;\n");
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
        // The Diff component reads the viewport measured by its list on the previous paint.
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

fn assert_graph_diff_split(window: &gpui_kit::Window, left: f32, width: f32, seam: f32) {
    let surface = window.find("git-graph-diff-surface").bounds();
    assert_approx_px(surface.left(), left, "diff surface left");
    assert_approx_px(surface.size.width, width, "diff surface width");
    assert_approx_px(
        split_diff_seam_x(window, "git-graph-diff-surface"),
        seam,
        "modified code column left",
    );
    assert_approx_px(
        window
            .find("git-graph-diff-split-resize")
            .bounds()
            .center()
            .x,
        seam,
        "split handle x",
    );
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

    // Full 1240px viewport -> default 224px; clamp [160, 520].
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

    // File switches and hiding/reopening the rail preserve the collapsed tree and width.
    interact(window, cx, |w, cx| {
        w.click(("git-graph-diff-rail-folder", 0usize), cx);
        w.click("git-graph-diff-toggle-files", cx);
        w.click("git-graph-diff-toggle-files", cx);
        assert!(w.try_find(("git-graph-diff-rail-file", 0usize)).is_none());
        w.click(("git-graph-diff-rail-file", 5usize), cx);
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
        assert!(w.try_find("git-graph-diff-toggle-files").is_none());
        assert!(w.try_find("git-graph-diff-file-rail").is_none());
        assert!(w.try_find("git-graph-diff-file-rail-resize").is_none());
        assert_graph_diff_split(w, 0., 1240., 620.);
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

    // Branches float over the workspace: 1240 - 224 file rail = 1016px of code.
    interact(window, cx, |w, cx| {
        assert!(w.try_find("git-graph-sidebar").is_none());
        assert_graph_diff_split(w, 224., 1016., 732.);
        w.click("toggle-sidebar", cx);
        assert!(w.find("git-graph-sidebar").visible());
        assert_graph_diff_split(w, 224., 1016., 732.);
        w.click("toggle-sidebar", cx);
        assert!(w.try_find("git-graph-sidebar").is_none());
        assert_graph_diff_split(w, 224., 1016., 732.);
    });

    // Clamp each pane to at least 120px -> seam x in [344, 1120].
    interact(window, cx, |w, cx| {
        let expected = [632., 344., 1120.];
        let mut step = 0;
        drag_horizontal_handle(
            w,
            cx,
            "git-graph-diff-split-resize",
            &[-100., -600., 700.],
            |w, _| {
                assert_graph_diff_split(w, 224., 1016., expected[step]);
                step += 1;
            },
        );
    });
    view.read_with(cx, |v, _| {
        assert!(v.git_graph.diff_split_ratio().is_some());
    });

    // Double-click resets back to 50/50.
    interact(window, cx, |w, cx| {
        w.double_click("git-graph-diff-split-resize", cx);
        assert_graph_diff_split(w, 224., 1016., 732.);
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.diff_split_ratio(), None);
    });

    // Collapse and reopen without reloading the patch or losing the resized width.
    let diff = view.read_with(cx, |v, _| v.git_graph.file_diff_state().unwrap());
    interact(window, cx, |w, cx| {
        drag_horizontal_handle(w, cx, "git-graph-diff-file-rail-resize", &[120.], |w, _| {
            assert_approx_px(
                w.find("git-graph-diff-file-rail-resize")
                    .bounds()
                    .center()
                    .x,
                344.,
                "file rail handle x",
            );
            assert_graph_diff_split(w, 344., 896., 792.);
        });
        w.click("git-graph-diff-toggle-files", cx);
        w.render_frame(cx);
        assert!(w.try_find("git-graph-diff-file-rail").is_none());
        assert!(w.try_find("git-graph-diff-file-rail-resize").is_none());
        assert_graph_diff_split(w, 0., 1240., 620.);
        w.click("git-graph-diff-toggle-files", cx);
        w.render_frame(cx);
        assert_graph_diff_split(w, 344., 896., 792.);
        drag_horizontal_handle(w, cx, "git-graph-diff-split-resize", &[-80.], |w, _| {
            assert_graph_diff_split(w, 344., 896., 712.);
        });
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.git_graph.file_diff_state().unwrap(), diff)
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
        assert_graph_diff_split(w, 344., 896., 712.);
    });
}

#[track_caller]
fn assert_active_filename(window: &NativeWindow, name: &str) {
    let filename = window.find("git-graph-diff-active-filename");
    assert!(
        test_support::texts(window).iter().any(|text| {
            text.visible() && text.path().starts_with(filename.path()) && text.text() == name
        }),
        "filename {name} is not visible"
    );
}

#[track_caller]
fn assert_title_navigation_fits(window: &NativeWindow) {
    let branches = window.find("toggle-sidebar");
    let sessions = window.find("git-title-back-to-sessions");
    assert!(branches.visible() && sessions.visible());
    assert!(
        branches.bounds().right() <= sessions.bounds().left(),
        "Branches overlaps Sessions: {branches:?}, {sessions:?}"
    );
    #[cfg(target_os = "macos")]
    assert!(
        branches.bounds().left() >= px(80.),
        "Branches overlaps traffic lights"
    );
}

#[track_caller]
fn assert_diff_navigation_traps_tab(window: &mut NativeWindow, cx: &mut App) {
    let trap = gpui_kit::base::active_focus_trap(window, cx).expect("floating panel traps focus");
    window.press("tab", cx);
    let first = window.focused(cx).unwrap();
    assert!(trap.contains(&first, window));
    assert_ne!(first, trap, "Tab should reach a control in the panel");
    window.press("shift-tab", cx);
    let previous = window.focused(cx).unwrap();
    assert!(trap.contains(&previous, window));
    assert_ne!(first, previous);
    window.press("tab", cx);
    assert_eq!(window.focused(cx), Some(first));
}

#[gpui_kit::test]
fn narrow_file_picker_switches_files_and_docks_at_760_without_losing_rail_state(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, view, controller, _) = setup_at_size(cx, 720., 520.);
    let (dir, _, _) = nested_tree_workspace(&controller, cx);
    for i in 0..24 {
        std::fs::write(
            dir.path().join(format!("src/sample_{i:02}.cpp")),
            "int sample;\n",
        )
        .unwrap();
    }
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "--amend", "--no-edit"]);
    let branch =
        "feature/measure/long_branch_for_verifying_truncation_in_the_reading_view_title_bar";
    run_git(dir.path(), &["checkout", "-b", branch]);

    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click("git-graph-files-toggle-view", cx);
        w.click(("git-graph-detail-file", 0usize), cx);
        // The sidebar never reserves width, even while the patch is loading.
        assert!(w.try_find("git-graph-sidebar").is_none());
        assert!(w.find("git-title-back-to-sessions").visible());
    });
    settle(window, cx);

    interact(window, cx, |w, cx| {
        assert_graph_diff_split(w, 0., 720., 360.);
        assert_title_navigation_fits(w);
        assert!(w.try_find("git-graph-diff-file-rail").is_none());
        assert!(w.try_find("git-graph-diff-file-rail-resize").is_none());
        assert_eq!(
            w.find("git-graph-diff-toggle-files").label(),
            Some("Files 30")
        );
        assert_eq!(
            w.find("git-graph-diff-active-path").label(),
            Some(INTERVAL_FILE)
        );
        assert_active_filename(w, "interval.hpp");
        assert!(w.find("git-graph-diff-active-filename").bounds().size.width > px(80.));
        let header_right = w.find("git-graph-file-diff-header").bounds().right();
        let mut last = px(0.);
        for id in [
            "git-graph-back-to-graph",
            "git-graph-diff-toggle-files",
            "git-graph-diff-active-filename",
            "git-graph-diff-prev-change",
            "git-graph-diff-next-change",
            "git-graph-diff-toggle-context",
            "git-graph-diff-toggle-wrap",
            "git-graph-diff-mode-split",
            "git-graph-diff-mode-unified",
        ] {
            let bounds = w.find(id).bounds();
            assert!(
                last <= bounds.left() && bounds.right() <= header_right,
                "{id} overlaps or clips"
            );
            last = bounds.right();
        }

        w.click("git-graph-diff-toggle-files", cx);
        assert!(w.find("git-graph-diff-file-rail").visible());
        assert!(w.try_find(("git-graph-diff-rail-folder", 0usize)).is_none());
        assert_graph_diff_split(w, 0., 720., 360.);
        assert_diff_navigation_traps_tab(w, cx);
        // The outside press is consumed instead of reaching the code behind the list.
        w.click("git-graph-diff-surface", cx);
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        assert!(gpui_kit::base::active_focus_trap(w, cx).is_none());
        assert!(view.read(cx).git_graph.file_diff_focus.is_focused(w));
        w.click("git-graph-diff-toggle-files", cx);
        w.press(Shortcut::TOGGLE_SIDEBAR.key(), cx);
        assert!(w.find("git-graph-refs-list").visible());
        assert!(w.try_find("git-graph-diff-file-rail").is_none());
        w.click("git-graph-diff-toggle-files", cx);
        assert!(w.try_find("git-graph-sidebar").is_none());
        assert!(w.find("git-graph-diff-file-rail").visible());
    });

    // Resizing across the exact threshold dismisses the popup and docks the same flat list.
    cx.simulate_window_resize(window.into(), size(px(760.), px(520.)));
    interact(window, cx, |w, cx| {
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        assert!(view.read(cx).git_graph.file_diff_focus.is_focused(w));
        w.render_frame(cx);
        assert_graph_diff_split(w, 224., 536., 492.);
        drag_horizontal_handle(w, cx, "git-graph-diff-file-rail-resize", &[500.], |w, _| {
            assert_graph_diff_split(w, 400., 360., 580.);
        });
        w.scroll(
            "git-graph-diff-file-rail",
            ScrollDelta::Pixels(point(px(0.), px(-52.))),
            cx,
        );
    });
    let row = ("git-graph-diff-rail-file", 3usize);
    let mut list_top = px(0.);
    interact(window, cx, |w, cx| {
        list_top = w.find(row).bounds().top();
        assert!(list_top - w.find("git-graph-diff-file-rail").bounds().top() < px(60.));
        w.click("toggle-sidebar", cx);
        // Scroll over the branches panel must not scroll the docked file list underneath it.
        w.scroll(
            "git-graph-sidebar",
            ScrollDelta::Pixels(point(px(0.), px(-52.))),
            cx,
        );
        // The underlying toolbar control must not switch modes on the dismissing click.
        w.click("git-graph-diff-mode-unified", cx);
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        assert_graph_diff_split(w, 400., 360., 580.);
        assert_approx_px(
            w.find(row).bounds().top(),
            f32::from(list_top),
            "docked list offset",
        );
        w.click("git-graph-diff-toggle-files", cx);
        w.render_frame(cx);
        assert_graph_diff_split(w, 0., 760., 380.);
    });
    cx.simulate_window_resize(window.into(), size(px(720.), px(520.)));
    interact(window, cx, |w, cx| {
        w.click("git-graph-diff-toggle-files", cx);
        assert_approx_px(
            w.find(row).bounds().top(),
            f32::from(list_top),
            "floating list offset",
        );
        w.click(row, cx);
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        assert_active_filename(w, "semi_static.hpp");
        assert!(view.read(cx).git_graph.file_diff_focus.is_focused(w));
    });
    settle(window, cx);

    cx.simulate_window_resize(window.into(), size(px(1240.), px(520.)));
    interact(window, cx, |w, cx| {
        // The temporary narrow picker never changes the wide collapsed preference.
        w.render_frame(cx);
        assert_graph_diff_split(w, 0., 1240., 620.);
        assert_title_navigation_fits(w);
        let branch_badge = w.find("git-title-branch").bounds();
        assert!(branch_badge.size.width <= px(168.));
        assert!(branch_badge.right() <= w.find("toggle-git-graph").bounds().left());
        w.click("git-graph-diff-toggle-files", cx);
        w.render_frame(cx);
        assert_graph_diff_split(w, 400., 840., 820.);
        assert_approx_px(
            w.find(row).bounds().top(),
            f32::from(list_top),
            "restored list offset",
        );
    });
}

#[gpui_kit::test]
fn branch_navigation_filters_without_checkout_and_does_not_leak_out_of_graph_files(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let (dir, first_oid, second_oid) = nested_tree_workspace(&controller, cx);
    run_git(dir.path(), &["branch", "feature/history", &first_oid]);
    std::fs::write(dir.path().join("notes.md"), "# Uncommitted\n").unwrap();

    interact(window, cx, |w, cx| {
        w.click("toggle-sidebar", cx); // explicitly hide the sidebar before entering Graph
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx);
    });
    settle(window, cx);
    let branch_index = view.read_with(cx, |v, _| {
        v.git_graph
            .snapshot()
            .unwrap()
            .local_branches
            .iter()
            .position(|branch| branch.name == "feature/history")
            .unwrap()
    });
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx);
        w.click("toggle-sidebar", cx);
        w.click("git-graph-back-to-graph", cx);
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        assert!(view.read(cx).git_graph.file_diff_focus.is_focused(w));
        w.click("git-graph-back-to-graph", cx);
        assert!(w.find("git-graph-workspace").visible());
        assert!(w.try_find("git-graph-sidebar").is_none());
        assert_eq!(view.read(cx).sidebar_override, Some(false));
        assert!(view.read(cx).git_graph.list_focus.is_focused(w));
        w.click(("git-graph-detail-file", 0usize), cx);
        w.press(Shortcut::TOGGLE_SIDEBAR.key(), cx);
        w.click(("git-graph-local-branch", branch_index), cx);
    });
    settle(window, cx);
    assert_eq!(run_git(dir.path(), &["rev-parse", "HEAD"]), second_oid);
    view.read_with(cx, |v, _| {
        assert_eq!(v.sidebar_override, Some(false));
        assert_eq!(
            v.git_graph.ref_filter(),
            &GitGraphRefFilter::Ref("refs/heads/feature/history".into())
        );
        assert_eq!(v.git_graph.selected_commit_oid(), Some(first_oid.as_str()));
        assert!(!v.git_graph.file_diff_open());
    });

    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx);
        assert_eq!(w.find("git-title-changes").label(), Some("Changes 1"));
        w.click("toggle-sidebar", cx);
        w.click("git-title-changes", cx);
        assert!(w.find("git-diff-sidebar").visible());
        assert!(w.find("git-diff-workspace").visible());
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        assert_eq!(view.read(cx).sidebar_override, Some(false));
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click("git-sidebar-tab-graph", cx);
        assert!(w.find("git-graph-file-diff-workspace").visible());
        assert!(w.try_find("git-graph-sidebar").is_none());
        assert!(view.read(cx).git_graph.file_diff_focus.is_focused(w));
        w.press(Shortcut::ESCAPE.key(), cx);
        assert!(w.find("git-graph-workspace").visible());
        assert!(w.try_find("git-graph-sidebar").is_none());
        assert_eq!(view.read(cx).sidebar_override, Some(false));
        assert!(view.read(cx).git_graph.list_focus.is_focused(w));
        w.click(("git-graph-detail-file", 0usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click("toggle-sidebar", cx);
        assert!(w.find("git-sidebar-tab-changes").visible());
        assert_diff_navigation_traps_tab(w, cx);
        w.click("git-title-back-to-sessions", cx);
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        assert!(w.try_find("sidebar").is_none());
        assert!(view.read(cx).composer.focus_handle(cx).is_focused(w));
    });
    view.read_with(cx, |v, _| assert_eq!(v.sidebar_override, Some(false)));

    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("git-graph-file-diff-workspace").visible());
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        w.click("toggle-sidebar", cx);
        assert!(w.find("git-graph-diff-navigation").visible());
    });
    let new_repo = graph_workspace(&controller, cx);
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.try_find("git-graph-diff-navigation").is_none());
        assert!(w.try_find("git-graph-file-diff-workspace").is_none());
        assert!(w.try_find("git-graph-sidebar").is_none());
        assert_eq!(
            view.read(cx).git_graph.selected_commit_oid(),
            Some(new_repo.merge_oid.as_str())
        );
        assert!(view.read(cx).git_graph.list_focus.is_focused(w));
    });
}

#[gpui_kit::test]
fn git_graph_commit_file_diff_previews_svg_by_default_and_toggles_code(cx: &mut TestAppContext) {
    use crate::ui::git_diff_surface::SvgDiffViewMode;

    let (window, view, controller, _) = setup_at_size(cx, 1280., 800.);
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.name", "Test User"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);

    let v1 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 48 48\"><title>Badge v1</title><circle cx=\"24\" cy=\"24\" r=\"20\" fill=\"#444\"/></svg>\n";
    let v2 = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 96 48\"><title>Badge v2</title><rect width=\"96\" height=\"48\" fill=\"#0a7\"/></svg>\n";

    std::fs::write(dir.path().join("badge.svg"), v1).unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "add badge svg"]);

    std::fs::write(dir.path().join("badge.svg"), v2).unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "update badge svg"]);

    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = dir.path().into();
        cx.notify();
    });

    interact(window, cx, |w, cx| {
        w.press(Shortcut::TOGGLE_GIT_GRAPH.key(), cx)
    });
    settle(window, cx);

    // Top commit is "update badge svg" -> open badge.svg diff -> defaults to SVG Preview.
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx);
    });
    settle(window, cx);

    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_graph.svg_diff_mode(),
            Some(SvgDiffViewMode::Preview)
        );
        assert!(w.find("git-graph-diff-svg-surface").visible());
        assert!(w.find("svg-diff-before-image").visible());
        assert!(w.find("svg-diff-after-image").visible());
        assert!(w.try_find("git-graph-diff-surface").is_none());
        w.click("git-graph-diff-svg-code", cx);
    });
    settle(window, cx);

    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_graph.svg_diff_mode(),
            Some(SvgDiffViewMode::Code)
        );
        assert!(w.find("git-graph-diff-surface").visible());
        assert!(w.try_find("git-graph-diff-svg-surface").is_none());
        w.click("git-graph-diff-svg-preview", cx);
    });
    settle(window, cx);

    interact(window, cx, |w, cx| {
        assert!(w.find("git-graph-diff-svg-surface").visible());
        // Return to graph, select root commit (row 1), open badge.svg -> Added preview only.
        w.click("git-graph-back-to-graph", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click(("git-graph-row", 1usize), cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        w.click(("git-graph-detail-file", 0usize), cx);
    });
    settle(window, cx);

    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).git_graph.svg_diff_mode(),
            Some(SvgDiffViewMode::Preview)
        );
        assert!(w.find("svg-diff-after-image").visible());
        assert!(w.try_find("svg-diff-before").is_none());
    });
}
