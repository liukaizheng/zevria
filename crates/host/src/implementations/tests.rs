use super::*;
use zevria_foundation::TurnId;
use zevria_workflow::{PlanArtifact, PlanHandoff, PlanId, PlanImplementationId, PlanVersion};

fn service(workspace: &Path) -> LocalPlanImplementationService {
    LocalPlanImplementationService {
        workspace: workspace.canonicalize().unwrap(),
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
