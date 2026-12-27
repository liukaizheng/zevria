use super::*;
use crate::test_support::append_approval;
use zevria_foundation::TurnId;
use zevria_transcript::{TranscriptItem, TranscriptWriter, pick_session_id};
use zevria_workflow::{PlanArtifact, PlanId, PlanImplementationId, PlanRecord, PlanVersion};

fn fixture(
    workspace: &Path,
    id: &str,
) -> (
    LocalPlanImplementationService,
    PlanHandoff,
    TranscriptWriter,
) {
    let host = LocalPlanImplementationService {
        workspace: workspace.canonicalize().unwrap(),
    };
    let handoff = PlanHandoff::new(
        PlanImplementationId::new(),
        PlanArtifact {
            version: PlanVersion { id: PlanId::new(), revision: 1 },
            title: "Exact version".into(),
            markdown: "# Exact version\n\n## Goal\nDone\n\n## Decisions\nDone\n\n## Implementation\nDone\n\n## Validation\nDone\n\n## Risks\nNone".into(),
            source_turn_id: TurnId::new(1),
        },
        id,
    );
    let writer = TranscriptWriter::create_with_id(&sessions_dir(&host.workspace), id).unwrap();
    (host, handoff, writer)
}

#[test]
fn source_must_approve_this_exact_handoff_and_target() {
    let dir = tempfile::tempdir().unwrap();
    let (host, handoff, mut writer) = fixture(dir.path(), "plan");
    let target = pick_session_id();
    assert!(host.check_handoff(&handoff, None).is_err());
    append_approval(&mut writer, &handoff, Some(target.clone()));
    let before = fs::read(writer.path()).unwrap();
    let _live_plan = RootSessionLease::acquire(writer.path()).unwrap();
    assert_eq!(host.check_handoff(&handoff, None).unwrap(), target);
    assert!(host.check_handoff(&handoff, Some("wrong")).is_err());
    let mut changed = handoff.artifact.clone();
    changed.source_turn_id = TurnId::new(2);
    let mut tampered = handoff.clone();
    tampered.prompt = zevria_foundation::message::Message::user("replace");
    for bad in [
        tampered,
        PlanHandoff::new(handoff.implementation_id, changed, "plan"),
        PlanHandoff::new(
            PlanImplementationId::new(),
            handoff.artifact.clone(),
            "plan",
        ),
        PlanHandoff::new(
            handoff.implementation_id,
            handoff.artifact.clone(),
            "not-plan",
        ),
        PlanHandoff::new(
            handoff.implementation_id,
            handoff.artifact.clone(),
            "../plan",
        ),
    ] {
        assert!(host.check_handoff(&bad, None).is_err());
    }
    assert_eq!(fs::read(writer.path()).unwrap(), before);
    writer
        .append(&TranscriptItem::Plan(Box::new(PlanRecord::Started {
            id: PlanId::new(),
        })))
        .unwrap();
    assert!(host.check_handoff(&handoff, None).is_err());
}

#[test]
fn older_approvals_and_self_links_cannot_start() {
    for reserve in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let id = pick_session_id();
        let (host, handoff, mut writer) = fixture(dir.path(), &id);
        append_approval(&mut writer, &handoff, reserve.then_some(id));
        let error = host.check_handoff(&handoff, None).unwrap_err().to_string();
        assert!(
            error.contains(if reserve { "itself" } else { "original Build" }),
            "{error}"
        );
    }
}

#[test]
fn busy_conflicting_malformed_and_interrupted_targets_are_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let (host, handoff, mut plan) = fixture(dir.path(), "source");
    let target = pick_session_id();
    append_approval(&mut plan, &handoff, Some(target.clone()));
    let sessions = sessions_dir(&host.workspace);
    let path = sessions.join(format!("{target}.jsonl"));
    assert!(host.build_target_available(&target).unwrap());
    let lease = RootSessionLease::acquire(&path).unwrap();
    assert!(!host.build_target_available(&target).unwrap());
    assert!(
        host.check_handoff(&handoff, None)
            .unwrap_err()
            .to_string()
            .contains("busy")
    );
    assert_eq!(host.check_handoff(&handoff, Some(&target)).unwrap(), target);
    drop(lease);
    assert!(host.build_target_available(&target).unwrap());
    fs::create_dir(&path).unwrap();
    assert!(!host.build_target_available(&target).unwrap());
    assert!(host.check_handoff(&handoff, None).is_err());
    fs::remove_dir(&path).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("missing", &path).unwrap();
        assert!(!host.build_target_available(&target).unwrap());
        assert!(host.check_handoff(&handoff, None).is_err());
        assert!(path.is_symlink());
        fs::remove_file(&path).unwrap();
    }
    fs::write(&path, b"malformed").unwrap();
    // The advisory probe treats even invalid history as occupied, not a decode error.
    assert!(!host.build_target_available(&target).unwrap());
    assert!(host.check_handoff(&handoff, None).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"malformed");
    fs::remove_file(&path).unwrap();
    let mut build = TranscriptWriter::create_with_id(&sessions, &target).unwrap();
    build
        .append(&TranscriptItem::SessionMode(SessionMode::Build))
        .unwrap();
    assert!(
        host.check_handoff(&handoff, None)
            .unwrap_err()
            .to_string()
            .contains("occupied")
    );
    build
        .append(&TranscriptItem::Plan(Box::new(PlanRecord::Handoff {
            handoff: handoff.clone(),
        })))
        .unwrap();
    drop(build);
    let before = fs::read(&path).unwrap();
    let error = host.check_handoff(&handoff, None).unwrap_err().to_string();
    assert!(
        error.contains("already linked") && error.contains(&target),
        "{error}"
    );
    assert_eq!(fs::read(&path).unwrap(), before);
}
