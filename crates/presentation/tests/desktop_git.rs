//! Separate test binary: Desktop capture is a process-wide, one-way opt-in.
use std::{fs, process::Command};
use zevria_presentation::{
    git_diff::{
        GitDiffRefreshRequest, GitDiffScope, LoadedFileDiff, load_status_and_diff, load_tree_status,
    },
    git_graph::{GitGraphQuery, GitGraphResult, load_graph},
};

#[test]
fn desktop_refresh_preserves_repository_helpers() {
    #[cfg(windows)]
    zevria_foundation::windows_process::enable_desktop_capture();

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| {
        let mut cmd = Command::new(zevria_foundation::shell::git_executable());
        #[cfg(windows)]
        zevria_foundation::windows_process::configure_captured_std_command(&mut cmd);
        let out = cmd.current_dir(root).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&["init"]);
    fs::write(root.join(".gitattributes"), "sample diff=probe\n").unwrap();
    fs::write(root.join("sample"), "before\n").unwrap();
    git(&["add", ".gitattributes", "sample"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-m",
        "initial",
    ]);

    // An fsmonitor v2 hook returning '/' requests a full scan. Keep both
    // markers out of the worktree and install the helpers only after setup.
    let hook = root.join(".git/probe-monitor");
    fs::write(
        &hook,
        "#!/bin/sh\n: >.git/monitored\nprintf 'token\\0/\\0'\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    }
    git(&["config", "core.fsmonitor", ".git/probe-monitor"]);
    git(&[
        "config",
        "diff.probe.textconv",
        ": >.git/converted; sed 's/^/converted: /'",
    ]);
    fs::write(root.join("sample"), "after\n").unwrap();

    let monitored = root.join(".git/monitored");
    assert!(load_tree_status(root).unwrap().is_some());
    fs::remove_file(&monitored).expect("file tree should run fsmonitor");
    let refresh = load_status_and_diff(
        root,
        GitDiffRefreshRequest {
            scope: GitDiffScope::All,
            selected_path: Some("sample".into()),
            filter_query: String::new(),
        },
    )
    .unwrap();
    fs::remove_file(&monitored).expect("changes should run fsmonitor");
    assert!(root.join(".git/converted").is_file());
    let LoadedFileDiff::Patch { patch, .. } = refresh.prefetched.unwrap().diff.unwrap() else {
        panic!("expected a textconv patch");
    };
    assert!(patch.contains("+converted: after"), "{patch}");

    let GitGraphResult::Ready(graph) = load_graph(root, &GitGraphQuery::default()).unwrap() else {
        panic!("expected history");
    };
    assert_eq!(graph.commit_count(), 1);
    assert!(monitored.is_file(), "graph should run fsmonitor");
}
