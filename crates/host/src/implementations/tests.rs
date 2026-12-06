use super::*;
use zevria_foundation::TurnId;
use zevria_workflow::{
    FileDigestState, PlanArtifact, PlanHandoff, PlanId, PlanImplementationId, PlanVersion,
};

fn service(workspace: &Path) -> LocalPlanImplementationService {
    LocalPlanImplementationService {
        workspace: workspace.canonicalize().unwrap(),
        profiles: Vec::new(),
        preamble: String::new(),
        command: CommandConfig::default(),
        web_search: None,
    }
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

#[tokio::test]
async fn fix_startup_preflight_prioritizes_cancellation_over_drift() {
    use tokio_util::sync::CancellationToken;
    use zevria_foundation::{ModelProfileRef, ReasoningLevel};
    use zevria_model::models::ModelSelection;
    use zevria_workflow::{PlanFixId, PlanReviewId};

    let directory = tempfile::tempdir().unwrap();
    let host = service(directory.path());
    let path = host.workspace.join("a.txt");
    fs::write(&path, "reviewed").unwrap();
    let (_, reviewed_code_state) = host
        .capture_workspace_snapshot(&["a.txt".into()], None)
        .unwrap();
    fs::write(&path, "changed").unwrap();
    let request = ImplementationFixRequest {
        fix_id: PlanFixId::new(),
        plan_session_id: "plan-session".into(),
        implementation_id: PlanImplementationId::new(),
        review_id: PlanReviewId::new(),
        plan_artifact: PlanArtifact {
            version: PlanVersion {
                id: PlanId::new(),
                revision: 1,
            },
            title: "Test plan".into(),
            markdown: "# Test plan\n".into(),
            source_turn_id: TurnId::new(1),
        },
        authorized_findings: vec![],
        authorized_scope: String::new(),
        reviewed_code_state,
        build_model: ModelSelection::new(
            ModelProfileRef::new("unused", "unused"),
            ReasoningLevel::Medium,
        ),
    };
    let (events, _receiver) = session_event_channel(8);
    for (cancelled, status, summary) in [
        (
            false,
            ImplementationFixStatus::StaleNeedsReReview,
            "Changed or unverifiable files: a.txt.",
        ),
        (
            true,
            ImplementationFixStatus::Cancelled,
            "Fix cancelled before startup.",
        ),
    ] {
        let token = CancellationToken::new();
        if cancelled {
            token.cancel();
        }
        let outcome = host
            .execute_fix(
                request.clone(),
                events.clone(),
                TurnContext::new(TurnId::new(2), SessionMode::Plan, token),
            )
            .await
            .unwrap();
        assert_eq!(outcome.status, status);
        assert_eq!(outcome.summary, summary);
        assert!(outcome.fix_transcript_path.is_none());
    }
}

#[test]
fn git_reports_head_and_same_status_content_drift() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(directory.path());
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(&host.workspace)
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
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    fs::write(host.workspace.join("src.txt"), "baseline\n").unwrap();
    git(&["add", "src.txt"]);
    git(&["commit", "-qm", "initial"]);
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
