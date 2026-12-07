use super::*;
use zevria_foundation::TurnId;
use zevria_workflow::{
    FileDigestState, PlanArtifact, PlanHandoff, PlanId, PlanImplementationId, PlanVersion,
};

fn service(workspace: &Path) -> LocalPlanImplementationService {
    LocalPlanImplementationService {
        workspace: workspace.canonicalize().unwrap(),
    }
}

fn run_git(root: &Path, args: &[&str]) {
    let mut command = std::process::Command::new("git");
    #[cfg(windows)]
    zevria_foundation::windows_process::configure_captured_std_command(&mut command);
    let output = command
        .current_dir(root)
        .args([
            "-c",
            "user.name=Tests",
            "-c",
            "user.email=tests@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_git_fixture(root: &Path) {
    run_git(root, &["init", "-q"]);
    fs::write(root.join("src.txt"), "baseline\n").unwrap();
    run_git(root, &["add", "src.txt"]);
    run_git(root, &["commit", "-qm", "initial"]);
}

#[test]
fn implementation_lifecycle_survives_restart_and_startup_cannot_rebind() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(directory.path());
    let handoff = PlanHandoff::new(
        PlanImplementationId::new(),
        PlanArtifact {
            version: PlanVersion {
                id: PlanId::new(),
                revision: 1,
            },
            title: "Exact version".into(),
            markdown: "# Exact version\n".into(),
            source_turn_id: TurnId::new(1),
        },
        "plan-session",
    );
    let mut record = PlanImplementationRecord::approved(&handoff, 1);
    host.record_approved(record.clone()).unwrap();
    record.status = ImplementationStatus::Started {
        started_at_unix_ms: 2,
    };
    record.build_session_id = Some("build-session".into());
    let lease =
        RootSessionLease::acquire(&sessions_dir(&host.workspace).join("build-session.jsonl"))
            .unwrap();
    host.save_implementation(record.clone()).unwrap();
    let reopened = service(directory.path());
    let loaded = reopened.load_for_plan_session("plan-session").unwrap();
    assert_eq!(loaded[0].record, record);
    assert!(loaded[0].build_session_active);
    drop(lease);
    assert!(!reopened.load_for_plan_session("plan-session").unwrap()[0].build_session_active);
    let mut duplicate = record.clone();
    duplicate.build_session_id = Some("wrong-build".into());
    assert!(reopened.save_implementation(duplicate).is_err());
    for status in [
        ImplementationStatus::Completed {
            completed_at_unix_ms: 3,
        },
        ImplementationStatus::Failed {
            failed_at_unix_ms: 4,
            error: "test failure".into(),
        },
        ImplementationStatus::Cancelled {
            cancelled_at_unix_ms: 5,
        },
    ] {
        record.status = status;
        reopened.save_implementation(record.clone()).unwrap();
        assert_eq!(
            service(directory.path())
                .load_for_plan_session("plan-session")
                .unwrap()[0]
                .record,
            record
        );
    }
    assert!(
        host.record_approved(PlanImplementationRecord::approved(&handoff, 6))
            .is_err()
    );
    assert!(host.load_for_plan_session("../plan-session").is_err());
}

#[test]
fn non_git_drift_hashes_bytes_and_ignores_session_storage() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(directory.path());
    fs::write(host.workspace.join("a.txt"), "one").unwrap();
    fs::create_dir(host.workspace.join("nested")).unwrap();
    let other = tempfile::tempdir().unwrap();
    let external_file = other.path().join("external.txt");
    fs::write(&external_file, "external evidence").unwrap();
    let observed_edits = vec![
        external_file.to_string_lossy().into_owned(),
        "../external.txt".into(),
    ];
    let (_, before) = host
        .capture_workspace_snapshot(
            &[
                observed_edits[0].clone(),
                observed_edits[1].clone(),
                "a.txt".into(),
                "./a.txt".into(),
                "nested".into(),
                "deleted.txt".into(),
                ".zevria/ignored".into(),
            ],
            None,
        )
        .unwrap();
    assert!(before.git_head.is_none());
    assert_eq!(before.files.len(), 3);
    assert!(matches!(
        before.files[0].state,
        FileDigestState::File { bytes: 3, .. }
    ));
    assert_eq!(before.files[1].state, FileDigestState::Missing);
    assert_eq!(before.files[2].state, FileDigestState::Directory);
    assert!(
        workspace::changed_paths(&host.workspace, &observed_edits, &before, &before).is_empty()
    );
    fs::create_dir(host.workspace.join(".zevria")).unwrap();
    fs::write(host.workspace.join(".zevria/ignored"), "metadata").unwrap();
    assert!(host.check_code_drift(&before).unwrap().is_none());
    fs::write(host.workspace.join("a.txt"), "two").unwrap();
    let drift = host.check_code_drift(&before).unwrap().unwrap();
    assert_eq!(drift.changed_files, vec!["a.txt"]);
    assert!(!drift.status_changed);
}

#[test]
fn git_reports_head_and_same_status_content_drift() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(directory.path());
    init_git_fixture(&host.workspace);
    let git = |args: &[&str]| run_git(&host.workspace, args);
    let head = host
        .capture_workspace_snapshot(&[], None)
        .unwrap()
        .0
        .git_head
        .unwrap();
    fs::write(host.workspace.join("src.txt"), "ready\n").unwrap();
    let (snapshot, before) = host.capture_workspace_snapshot(&[], Some(&head)).unwrap();
    assert!(snapshot.git_dirty);
    assert!(snapshot.diff_stat.unwrap().contains("src.txt"));
    fs::write(host.workspace.join("src.txt"), "drift\n").unwrap();
    let drift = host.check_code_drift(&before).unwrap().unwrap();
    assert_eq!(drift.changed_files, ["src.txt"]);
    assert!(!drift.status_changed);
    git(&["add", "src.txt"]);
    git(&["commit", "-qm", "move HEAD"]);
    let drift = host.check_code_drift(&before).unwrap().unwrap();
    assert!(drift.head_changed.is_some());

    let rewritten_head = host
        .capture_workspace_snapshot(&[], None)
        .unwrap()
        .0
        .git_head
        .unwrap();
    git(&["commit", "--amend", "-qm", "rewrite HEAD"]);
    git(&["reflog", "expire", "--expire=now", "--all"]);
    git(&["gc", "--prune=now"]);
    fs::write(host.workspace.join("src.txt"), "after gc\n").unwrap();
    let (snapshot, state) = host
        .capture_workspace_snapshot(&[], Some(&rewritten_head))
        .unwrap();
    assert_ne!(snapshot.git_head.as_deref(), Some(rewritten_head.as_str()));
    assert!(snapshot.diff_stat.is_none());
    assert!(snapshot.git_dirty);
    assert!(state.status_digest.is_some());
    assert_eq!(state.files[0].path, "src.txt");
    assert!(matches!(
        state.files[0].state,
        FileDigestState::File { bytes: 9, .. }
    ));
}

#[cfg(windows)]
#[test]
fn detached_workspace_git_runs_without_a_console_window() {
    use std::{
        env,
        io::{self, Write as _},
        os::windows::process::CommandExt as _,
        process::Command,
        time::UNIX_EPOCH,
    };
    use windows_sys::Win32::System::{
        Console::{AttachConsole, FreeConsole, GetConsoleCP, GetConsoleWindow},
        Threading::DETACHED_PROCESS,
    };

    const MODE: &str = "ZEVRIA_TEST_WORKSPACE_CONSOLE_MODE";
    const EXE: &str = "ZEVRIA_TEST_WORKSPACE_CONSOLE_EXE";
    const TEST: &str =
        "implementations::tests::detached_workspace_git_runs_without_a_console_window";
    const MARKER: &str = ".git/zevria-console-verified";
    const VERIFIED: &str = "detached workspace Git verified";

    match env::var(MODE).as_deref() {
        Ok("filter") => {
            // Git's clean filter runs while Git is still waiting for its output.
            // Trace2 includes the live Git PID as a hexadecimal -P suffix.
            let sid = env::var("GIT_TRACE2_PARENT_SID").unwrap();
            let (_, pid) = sid.rsplit_once("-P").unwrap();
            let pid = u32::from_str_radix(pid, 16).unwrap();
            // Attach to Git directly rather than relying on what its shell inherited.
            // SAFETY: These APIs validate the PID and affect only this probe's attachment.
            let attached = unsafe { FreeConsole() != 0 && AttachConsole(pid) != 0 };
            assert!(
                attached,
                "attach to Git console: {}",
                io::Error::last_os_error()
            );
            // SAFETY: GetConsoleWindow takes no arguments and returns a borrowed HWND.
            assert!(
                unsafe { GetConsoleWindow() }.is_null(),
                "Git opened a console window"
            );
            fs::write(MARKER, "").unwrap();
        }
        Ok("detached") => {
            // SAFETY: GetConsoleCP takes no arguments.
            assert_eq!(unsafe { GetConsoleCP() }, 0, "test parent must be detached");
            let host = service(&env::current_dir().unwrap());
            let marker = host.workspace.join(MARKER);
            let (snapshot, _) = host.capture_workspace_snapshot(&[], None).unwrap();
            let head = snapshot.git_head.unwrap();
            let write_change = |contents: &[u8]| {
                // Keep the index size but change the mtime so `git status` runs
                // the clean filter instead of deciding from file metadata alone.
                let mut file = fs::File::create(host.workspace.join("src.txt")).unwrap();
                file.write_all(contents).unwrap();
                file.set_modified(UNIX_EPOCH).unwrap();
            };
            write_change(b"ready-v1\n");
            let (snapshot, before) = host.capture_workspace_snapshot(&[], Some(&head)).unwrap();
            assert!(snapshot.git_dirty);
            assert!(snapshot.diff_stat.unwrap().contains("src.txt"));
            fs::remove_file(&marker).expect("snapshot must run the Git console probe");

            write_change(b"drift-v2\n");
            let drift = host.check_code_drift(&before).unwrap().unwrap();
            assert_eq!(drift.changed_files, ["src.txt"]);
            assert!(!drift.status_changed);
            assert!(
                marker.is_file(),
                "drift check must run the Git console probe"
            );
            println!("{VERIFIED}");
        }
        Err(env::VarError::NotPresent) => {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            init_git_fixture(root);
            fs::write(
                root.join(".gitattributes"),
                "src.txt filter=zevria-console\n",
            )
            .unwrap();
            run_git(
                root,
                &[
                    "config",
                    "filter.zevria-console.clean",
                    &format!("{MODE}=filter \"${EXE}\" --exact {TEST} --nocapture >&2 && cat"),
                ],
            );
            run_git(root, &["config", "filter.zevria-console.required", "true"]);

            let exe = env::current_exe().unwrap();
            let output = Command::new(&exe)
                .args(["--exact", TEST, "--nocapture"])
                .current_dir(root)
                .env(MODE, "detached")
                .env(EXE, &exe)
                .env("GIT_TRACE2_EVENT", "1")
                .env_remove("GIT_TRACE2_PARENT_SID")
                .creation_flags(DETACHED_PROCESS)
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains(VERIFIED),
                "detached workspace test failed ({}):\n{}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
        }
        mode => panic!("unexpected {MODE}: {mode:?}"),
    }
}
