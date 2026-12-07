use super::*;
use rig_core::message::Message;
use zevria_foundation::{RequestBehavior, RequestMetadata, TurnId};

fn finding(id: &str) -> ImplementationFinding {
    ImplementationFinding {
        id: id.into(),
        category: ImplementationFindingCategory::ValidationGap,
        title: "Missing test".into(),
        details: "No test for failure".into(),
        plan_reference: "Verification".into(),
        files: vec!["lib.rs".into()],
        evidence: "Only the success path is covered".into(),
    }
}

#[test]
fn scope_selects_only_named_findings_and_treats_unmarked_prose_as_a_constraint() {
    let findings = [
        finding("F1"),
        finding("F2"),
        finding("F3"),
        finding("docs-gap"),
    ];
    let select = |raw| {
        let (selected, constraint) = parse_fix_scope(Some(raw), &findings).unwrap();
        (
            selected.into_iter().map(|f| f.id).collect::<Vec<_>>(),
            constraint,
        )
    };
    for prose in ["keep API unchanged, v2", "docs, tests"] {
        assert_eq!(
            select(prose),
            (
                vec!["F1".into(), "F2".into(), "F3".into(), "docs-gap".into()],
                prose.into()
            )
        );
    }
    for raw in ["F1 F2", "F1，F2", "F1, F2, F1"] {
        assert_eq!(select(raw), (vec!["F1".into(), "F2".into()], String::new()));
    }
    assert_eq!(select("F1, ").0, ["F1"]);
    assert_eq!(select("docs-gap").0, ["docs-gap"]);
    assert_eq!(
        select("F1,F2：仅补单测"),
        (vec!["F1".into(), "F2".into()], "仅补单测".into())
    );
    for invalid in ["F9", "F1,F9", "F1 F9", "F1，other"] {
        assert!(
            parse_fix_scope(Some(invalid), &findings)
                .unwrap_err()
                .contains("Unknown finding ID")
        );
    }
}

#[test]
fn decoded_tool_results_revalidate_intrinsic_fields_and_check_fix_scope() {
    let review = ImplementationReviewSubmission {
        verdict: ImplementationReviewVerdict::Aligned,
        summary: "Inconsistent verdict".into(),
        inspected_files: vec![],
        validation_evidence: vec![],
        findings: vec![finding("F1")],
    };
    assert!(
        serde_json::from_value::<ValidatedImplementationReview>(
            serde_json::to_value(review).unwrap()
        )
        .is_err()
    );
    for status in [SubmittedFixStatus::Applied, SubmittedFixStatus::Blocked] {
        let fix = ImplementationFixSubmission {
            status,
            summary: "   ".into(),
            addressed_finding_ids: vec!["F1".into()],
            stale_finding_ids: vec![],
        };
        assert!(
            serde_json::from_value::<ValidatedImplementationFix>(
                serde_json::to_value(fix).unwrap()
            )
            .is_err()
        );
    }
    let mut fix = ImplementationFixSubmission {
        status: SubmittedFixStatus::Applied,
        summary: "Tests added".into(),
        addressed_finding_ids: vec!["F2".into()],
        stale_finding_ids: vec!["F2".into()],
    };
    assert!(
        serde_json::from_value::<ValidatedImplementationFix>(serde_json::to_value(&fix).unwrap())
            .is_err()
    );
    fix.stale_finding_ids.clear();
    let decoded =
        serde_json::from_value::<ValidatedImplementationFix>(serde_json::to_value(&fix).unwrap())
            .unwrap();
    let scope = ImplementationFixScope {
        fix_id: PlanFixId::new(),
        review_id: PlanReviewId::new(),
        authorized_finding_ids: vec!["F1".into()],
    };
    assert!(decoded.check_scope(&scope).is_err());
    assert!(fix.validate(&scope).is_err());
}

fn review_fixture() -> (PlanImplementationLedger, ImplementationReviewRecord) {
    let mut ledger = PlanImplementationLedger::default();
    let artifact = PlanArtifact {
        version: PlanVersion {
            id: crate::PlanId::new(),
            revision: 1,
        },
        title: "Test plan".into(),
        markdown: "# Test plan\n".into(),
        source_turn_id: TurnId::new(1),
    };
    let record = ImplementationReviewRecord {
        review_id: PlanReviewId::new(),
        implementation_id: PlanImplementationId::new(),
        plan_session_id: "plan".into(),
        plan_version: artifact.version,
        build_session_id: "build".into(),
        verdict: ImplementationReviewVerdict::NeedsFixes,
        summary: "Missing validation".into(),
        inspected_files: vec![],
        validation_evidence: vec![],
        findings: vec![finding("F1"), finding("F2")],
        reviewed_code_state: WorkspaceCodeState::default(),
        explicit_target: false,
        completed_at_unix_ms: 1,
    };
    ledger
        .apply(&PlanRecord::Resolved {
            id: artifact.version.id,
            artifact: Some(artifact),
            resolution: PlanResolution::Implemented {
                implementation_id: record.implementation_id,
            },
        })
        .unwrap();
    (ledger, record)
}

fn start_review(review: &ImplementationReviewRecord) -> PlanRecord {
    PlanRecord::ImplementationReviewStarted {
        review_id: review.review_id,
        implementation_id: review.implementation_id,
        plan_version: review.plan_version,
        build_session_id: review.build_session_id.clone(),
        request: RequestMetadata::new(RequestBehavior::ReviewImplementation),
        prompt: Message::user("Review"),
    }
}

fn start_fix(review: &ImplementationReviewRecord, fix_id: PlanFixId, ids: &[&str]) -> PlanRecord {
    PlanRecord::ImplementationFixStarted {
        fix_id,
        review_id: review.review_id,
        implementation_id: review.implementation_id,
        plan_version: review.plan_version,
        build_session_id: review.build_session_id.clone(),
        authorized_finding_ids: ids.iter().map(|id| (*id).into()).collect(),
        authorized_scope: String::new(),
        request: RequestMetadata::new(RequestBehavior::FixImplementation),
        prompt: Message::user("Fix F1"),
    }
}

#[test]
fn ledger_remembers_interrupted_starts_and_revalidates_completion_records() {
    let (mut ledger, first) = review_fixture();
    let abandoned = start_review(&first);
    ledger.apply(&abandoned).unwrap();
    assert!(ledger.apply(&abandoned).is_err());

    let mut reviewed = first;
    reviewed.review_id = PlanReviewId::new();
    ledger.apply(&start_review(&reviewed)).unwrap();
    let mut malformed = reviewed.clone();
    malformed.findings[0].evidence.clear();
    assert!(
        ledger
            .apply(&PlanRecord::ImplementationReviewCompleted { review: malformed })
            .is_err()
    );
    ledger
        .apply(&PlanRecord::ImplementationReviewCompleted {
            review: reviewed.clone(),
        })
        .unwrap();
    assert!(ledger.apply(&abandoned).is_err());

    let old_fix = PlanFixId::new();
    assert!(
        ledger
            .apply(&start_fix(&reviewed, old_fix, &["F1"]))
            .is_err()
    );
    let handoff = PlanHandoff::new(
        reviewed.implementation_id,
        ledger.artifacts[&reviewed.plan_version].clone(),
        &reviewed.plan_session_id,
    );
    let mut build = PlanImplementationLedger::default();
    build
        .apply(&PlanRecord::Handoff {
            handoff: handoff.clone(),
        })
        .unwrap();
    let mut stored = PlanImplementationRecord::approved(&handoff, 0);
    assert!(!stored.has_fix_for_review(reviewed.review_id));
    stored.pending_fixes.push(PendingImplementationFix {
        fix_id: old_fix,
        review_id: reviewed.review_id,
        build_session_id: reviewed.build_session_id.clone(),
        started_at_unix_ms: 1,
    });
    assert!(stored.has_fix_for_review(reviewed.review_id));
    assert!(stored.has_fix_id(old_fix));
    assert!(
        build
            .apply(&start_fix(&reviewed, old_fix, &["F1", "F1"]))
            .is_err()
    );
    build
        .apply(&start_fix(&reviewed, old_fix, &["F1"]))
        .unwrap();
    assert!(build.fix_was_started(reviewed.review_id));
    assert!(
        build
            .apply(&start_fix(&reviewed, PlanFixId::new(), &["F1"]))
            .is_err()
    );

    let old_review = reviewed.review_id;
    reviewed.review_id = PlanReviewId::new();
    ledger.apply(&start_review(&reviewed)).unwrap();
    ledger
        .apply(&PlanRecord::ImplementationReviewCompleted {
            review: reviewed.clone(),
        })
        .unwrap();
    assert!(
        build
            .apply(&start_fix(&reviewed, old_fix, &["F1"]))
            .is_err()
    );
    let fix_id = PlanFixId::new();
    build.apply(&start_fix(&reviewed, fix_id, &["F1"])).unwrap();
    let mut fix = ImplementationFixRecord {
        fix_id,
        review_id: reviewed.review_id,
        implementation_id: reviewed.implementation_id,
        plan_session_id: reviewed.plan_session_id,
        plan_version: reviewed.plan_version,
        authorized_finding_ids: vec!["F1".into()],
        authorized_scope: String::new(),
        status: ImplementationFixStatus::Applied,
        summary: "Added test".into(),
        addressed_finding_ids: vec!["F2".into()],
        stale_finding_ids: vec![],
        changed_files: vec![],
        commands_run: vec![],
        post_fix_workspace: WorkspaceSnapshot::default(),
        build_session_id: reviewed.build_session_id.clone(),
        completed_at_unix_ms: 2,
    };
    assert!(
        build
            .apply(&PlanRecord::ImplementationFixCompleted { fix: fix.clone() })
            .is_err()
    );
    fix.addressed_finding_ids = vec!["F1".into()];
    let mut wrong_build = fix.clone();
    wrong_build.build_session_id = "another-build".into();
    assert!(
        build
            .apply(&PlanRecord::ImplementationFixCompleted { fix: wrong_build })
            .is_err()
    );
    build
        .apply(&PlanRecord::ImplementationFixCompleted { fix: fix.clone() })
        .unwrap();
    assert!(build.fix_was_started(old_review));
    assert!(build.fix_was_started(reviewed.review_id));
    assert_eq!(build.fixes.len(), 1);
    stored.pending_fixes.clear();
    stored.fixes.push(fix);
    assert!(stored.has_fix_for_review(reviewed.review_id));
}
