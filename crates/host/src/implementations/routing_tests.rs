use super::*;
use zevria_foundation::TurnId;
use zevria_transcript::{TranscriptItem, transcript::TranscriptWriter};
use zevria_workflow::{PlanArtifact, PlanId, PlanRecord, PlanVersion};

fn ready_artifact() -> PlanArtifact {
    PlanArtifact {
        version: PlanVersion { id: PlanId::new(), revision: 1 },
        title: "Exact version".into(),
        markdown: "# Exact version\n\n## Goal\nShip it.\n\n## Decisions\nUse Rust.\n\n## Implementation\nBuild it.\n\n## Validation\nTest it.\n\n## Risks\nNone.".into(),
        source_turn_id: TurnId::new(1),
    }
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
            command: TurnCommand::FixImplementation,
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
                assert!(
                    error.contains("No completed implementation review"),
                    "{error}"
                );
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
