use super::*;
use zevria_foundation::TurnId;
use zevria_transcript::{TranscriptItem, transcript::TranscriptWriter};
use zevria_workflow::{
    ImplementationFixStatus, ImplementationResult, ImplementationReviewRecord, PlanArtifact,
    PlanFixId, PlanHandoff, PlanId, PlanRecord, PlanReviewId, PlanVersion,
};

fn ready_artifact() -> PlanArtifact {
    PlanArtifact {
        version: PlanVersion { id: PlanId::new(), revision: 1 },
        title: "Exact version".into(),
        markdown: "# Exact version\n\n## Goal\nShip it.\n\n## Decisions\nUse Rust.\n\n## Implementation\nBuild it.\n\n## Validation\nTest it.\n\n## Risks\nNone.".into(),
        source_turn_id: TurnId::new(1),
    }
}

#[test]
fn fix_claim_is_single_use_and_finish_preserves_the_original_build_result() {
    let directory = tempfile::tempdir().unwrap();
    let host = LocalPlanImplementationService {
        workspace: directory.path().canonicalize().unwrap(),
    };
    let handoff = PlanHandoff::new(PlanImplementationId::new(), ready_artifact(), "plan");
    let mut record = PlanImplementationRecord::approved(&handoff, 1);
    let load = || host.load_for_plan_session("plan").unwrap().remove(0).record;
    host.record_approved(record.clone()).unwrap();
    record.build_session_id = Some("build".into());
    record.status = ImplementationStatus::Started {
        started_at_unix_ms: 2,
    };
    host.save_implementation(record.clone()).unwrap();
    record.status = ImplementationStatus::Completed {
        completed_at_unix_ms: 3,
    };
    record.result = Some(ImplementationResult {
        build_session_id: "build".into(),
        turn_count: 1,
        final_summary: "Implemented".into(),
        changed_files: vec![],
        commands_run: vec![],
        completed_workspace: Default::default(),
    });
    host.save_implementation(record.clone()).unwrap();
    let review_id = PlanReviewId::new();
    record.reviews.push(ImplementationReviewRecord {
        review_id,
        implementation_id: handoff.implementation_id,
        plan_version: handoff.artifact.version,
        plan_session_id: "plan".into(),
        build_session_id: "build".into(),
        verdict: ImplementationReviewVerdict::NeedsFixes,
        summary: "Missing a test".into(),
        findings: vec![],
        inspected_files: vec![],
        validation_evidence: vec![],
        completed_at_unix_ms: 4,
    });
    host.save_implementation(record.clone()).unwrap();

    let pending = PendingImplementationFix {
        fix_id: PlanFixId::new(),
        review_id,
        build_session_id: "build".into(),
        started_at_unix_ms: 5,
    };
    let claim = |pending| host.claim_fix("plan", handoff.implementation_id, pending);
    assert!(
        claim(PendingImplementationFix {
            build_session_id: "other".into(),
            ..pending.clone()
        })
        .is_err()
    );
    // Two independent callers contend for the same review with different fix IDs.
    let contenders = [
        pending.clone(),
        PendingImplementationFix {
            fix_id: PlanFixId::new(),
            ..pending
        },
    ];
    std::thread::scope(|scope| {
        let a = scope.spawn(|| claim(contenders[0].clone()));
        let b = scope.spawn(|| claim(contenders[1].clone()));
        assert_ne!(a.join().unwrap().is_ok(), b.join().unwrap().is_ok());
    });
    host.save_implementation(record.clone()).unwrap(); // An older snapshot cannot erase the claim.
    let pending = load().pending_fixes.pop().unwrap();
    let fix = ImplementationFixRecord {
        fix_id: pending.fix_id,
        review_id,
        implementation_id: handoff.implementation_id,
        plan_session_id: "plan".into(),
        build_session_id: "build".into(),
        plan_version: handoff.artifact.version,
        authorized_finding_ids: vec!["F1".into()],
        authorized_scope: "test only".into(),
        status: ImplementationFixStatus::Cancelled,
        summary: "Stopped".into(),
        addressed_finding_ids: vec![],
        stale_finding_ids: vec![],
        changed_files: vec![],
        commands_run: vec![],
        post_fix_workspace: Default::default(),
        completed_at_unix_ms: 6,
    };
    assert!(
        host.finish_fix(ImplementationFixRecord {
            build_session_id: "wrong".into(),
            ..fix.clone()
        })
        .is_err()
    );
    host.finish_fix(fix.clone()).unwrap();
    assert!(host.finish_fix(fix.clone()).is_err());
    assert!(claim(pending).is_err());
    let saved = load();
    assert_eq!(saved.status, record.status);
    assert_eq!(saved.result, record.result);
    assert!(saved.pending_fixes.is_empty());
    assert_eq!(saved.fixes, [fix]);

    // Save a review that started before the previous fix. The newer fix result
    // must not block the save or be overwritten by the review's stale snapshot.
    let reviewed = ImplementationReviewRecord {
        review_id: PlanReviewId::new(),
        ..record.reviews[0].clone()
    };
    record.reviews.push(reviewed.clone());
    host.save_implementation(record).unwrap();
    let mut latest = saved;
    latest.reviews.push(reviewed.clone());
    assert_eq!(load(), latest);

    // An authorization prepared against this review must still lose to a later
    // Plan review at claim time.
    let delayed = PendingImplementationFix {
        fix_id: PlanFixId::new(),
        review_id: reviewed.review_id,
        build_session_id: "build".into(),
        started_at_unix_ms: 8,
    };
    latest.reviews.push(ImplementationReviewRecord {
        review_id: PlanReviewId::new(),
        verdict: ImplementationReviewVerdict::Aligned,
        summary: "Already aligned".into(),
        ..reviewed
    });
    // Identical snapshot/time intentionally: precedence is append order.
    host.save_implementation(latest.clone()).unwrap();
    let error = claim(delayed).unwrap_err();
    assert!(
        error.to_string().contains("latest completed review"),
        "{error:#}"
    );
    assert_eq!(load(), latest, "a rejected claim must not mutate the store");
}

#[tokio::test]
async fn resume_with_command_uses_the_existing_root_and_dispatches_the_opening_turn() {
    use zevria_model::models::SessionModels;
    use zevria_session_api::{SessionEvent, SessionUpdate, TurnCommand, TurnEvent};
    let directory = tempfile::tempdir().unwrap();
    let workspace = crate::runtime::canonical_workspace(directory.path()).unwrap();
    let config = crate::config::test_config();
    let mut writer = TranscriptWriter::create_with_id(&sessions_dir(&workspace), "plan").unwrap();
    let path = writer.path().to_path_buf();
    let models = SessionModels::new(
        config.modes.build.selection(),
        config.modes.plan.selection(),
    )
    .unwrap();
    writer
        .append(&TranscriptItem::SessionModels(Box::new(models)))
        .unwrap();
    writer
        .append(&TranscriptItem::SessionMode(SessionMode::Plan))
        .unwrap();
    drop(writer);
    let before = fs::read(&path).unwrap();
    let crate::runtime::StartedSession {
        mut running,
        restored,
    } = crate::start_session(
        &config,
        &workspace,
        crate::runtime::SessionStart::ResumeWithCommand {
            path: path.clone(),
            command: TurnCommand::ReviewImplementation {
                implementation_id: PlanImplementationId::new(),
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(restored.session_id, "plan");
    assert_eq!(restored.transcript_path, path);
    assert_eq!(restored.selected_mode, SessionMode::Plan);
    let mut events = running.take_event_receiver().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let SessionUpdate::Lifecycle(SessionEvent::Turn(TurnEvent::Rejected {
                error, ..
            })) = events.recv().await.expect("opening turn settled")
            {
                assert!(error.contains("No implementation approved"), "{error}");
                break;
            }
        }
    })
    .await
    .unwrap();
    drop(events);
    running.shutdown().await.unwrap();
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn linked_target_preflight_rejects_missing_busy_wrong_mode_and_ready_without_writing() {
    let directory = tempfile::tempdir().unwrap();
    let host = LocalPlanImplementationService {
        workspace: directory.path().canonicalize().unwrap(),
    };
    let root = sessions_dir(&host.workspace);
    let path = root.join("linked.jsonl");
    let check = |mode| preflight_session_target(&host.workspace, &path, mode);
    assert!(
        check(SessionMode::Plan)
            .unwrap_err()
            .contains("could not be found")
    );
    let mut writer = TranscriptWriter::create_with_id(&root, "linked").unwrap();
    writer
        .append(&TranscriptItem::SessionMode(SessionMode::Plan))
        .unwrap();
    assert_eq!(
        host.session_transcript_path("linked").unwrap(),
        Some(path.clone())
    );
    let bytes = fs::read(&path).unwrap();
    let lease = RootSessionLease::acquire(&path).unwrap();
    assert!(check(SessionMode::Plan).unwrap_err().contains("busy"));
    drop(lease);
    assert!(check(SessionMode::Build).unwrap_err().contains("Plan mode"));
    assert!(check(SessionMode::Plan).is_ok());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let artifact = ready_artifact();
    for record in [
        PlanRecord::Started {
            id: artifact.version.id,
        },
        PlanRecord::Ready { artifact },
    ] {
        writer
            .append(&TranscriptItem::Plan(Box::new(record)))
            .unwrap();
    }
    assert!(check(SessionMode::Plan).unwrap_err().contains("Ready Plan"));
}
