use super::startup_assessments;
use std::sync::Mutex;
use zevria_foundation::ModelProfileRef;
use zevria_model::{ContextTokenEstimate, ModelRequest, ModelRequestItem, models::ReplayPreflight};
use zevria_session_api::{ModelProvider, ProgressReporter, ProviderFuture};

#[tokio::test(flavor = "current_thread")]
async fn unpublished_handoff_retires_before_retry_and_replays_opening_events_once() {
    use super::{ExecutionProfile, SessionStart, TranscriptWriter};
    use zevria_session_api::{
        ControlCommand, PlanEvent, SessionCommand, SessionEvent, SessionUpdate,
    };
    use zevria_workflow::{PlanArtifact, PlanHandoff, PlanId, PlanImplementationId, PlanVersion};

    let workspace = tempfile::tempdir().unwrap();
    let mut config = crate::config::test_config();
    config.session.event_queue_capacity = 1;
    let directory = zevria_transcript::sessions_dir(&workspace.path().canonicalize().unwrap());
    let mut source = TranscriptWriter::create_with_id(&directory, "plan").unwrap();
    let handoff = PlanHandoff::new(PlanImplementationId::new(), PlanArtifact {
        version: PlanVersion { id: PlanId::new(), revision: 1 },
        title: "Exact version".into(),
        markdown: "# Exact version\n\n## Goal\nDone\n\n## Decisions\nDone\n\n## Implementation\nDone\n\n## Validation\nDone\n\n## Risks\nNone".into(),
        source_turn_id: zevria_foundation::TurnId::new(1),
    }, "plan");
    let id = zevria_transcript::pick_session_id();
    let path = directory.join(format!("{id}.jsonl"));
    crate::test_support::append_approval(&mut source, &handoff, Some(id.clone()));
    let start = || SessionStart::FromPlan {
        handoff: handoff.clone(),
        inherited_models: None,
    };
    for cancel in [true, false] {
        let resolved = super::resolve(
            &config,
            workspace.path(),
            start(),
            ExecutionProfile::Interactive,
            false,
        )
        .await
        .unwrap();
        let mut storage = super::open_storage(resolved, true).await.unwrap();
        let services = super::build_services(&storage, Vec::new()).await.unwrap();
        let built = super::build_engine(&mut storage, services).await.unwrap();
        let provisional = super::spawn(storage, built, false).unwrap();
        // On the current-thread runtime the engine cannot run until we yield.
        // Cancel before admission or collide after allocation but before publish.
        let commands = provisional.running.command_sender();
        assert!(!path.exists());
        let occupied = if cancel {
            commands
                .send(SessionCommand::Control(ControlCommand::CancelTurn {
                    turn_id: None,
                }))
                .unwrap();
            None
        } else {
            let mut other = TranscriptWriter::create_with_id(&directory, &id).unwrap();
            other
                .append(&zevria_transcript::TranscriptItem::SessionMode(
                    zevria_foundation::SessionMode::Build,
                ))
                .unwrap();
            Some(std::fs::read(&path).unwrap())
        };
        let error = super::finish_startup(provisional)
            .await
            .err()
            .expect("opening must fail");
        assert!(
            error
                .to_string()
                .contains(if cancel { "cancelled" } else { "occupied" }),
            "{error:#}"
        );
        assert!(commands.is_closed());
        assert!(!super::RootSessionLease::is_active(&path).unwrap());
        if let Some(bytes) = occupied {
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            std::fs::remove_file(&path).unwrap();
        }
        assert!(!path.exists());
        assert!(
            crate::implementations::can_retry_handoff(workspace.path().to_owned(), handoff.clone())
                .await
        );
    }
    let timeout = std::time::Duration::from_secs(10);
    let mut session = tokio::time::timeout(
        timeout,
        crate::start_session(&config, workspace.path(), start()),
    )
    .await
    .expect("one-slot event queue must not block admission")
    .unwrap();
    assert_eq!(session.restored.session_id, id);
    assert!(
        path.is_file(),
        "startup must not expose an unpublished runtime"
    );
    let mut events = session.running.take_event_receiver().unwrap();
    let mut admissions = 0;
    loop {
        match tokio::time::timeout(timeout, events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            SessionUpdate::Lifecycle(SessionEvent::Plan(PlanEvent::HandoffStarted {
                handoff: saved,
                ..
            })) => {
                admissions += 1;
                assert_eq!(*saved, handoff);
            }
            SessionUpdate::Lifecycle(SessionEvent::Turn(
                zevria_session_api::TurnEvent::ModelCallStarted { .. },
            )) => break,
            _ => {}
        }
    }
    assert_eq!(admissions, 1);
    drop(events);
    session.running.shutdown().await.unwrap();
}

struct CountingPreflight(Mutex<Vec<ModelProfileRef>>);
impl ModelProvider for CountingPreflight {
    fn application_prompt(&self) -> &str {
        ""
    }
    fn complete<'a>(&'a mut self, _: ModelRequest<'a>, _: ProgressReporter) -> ProviderFuture<'a> {
        Box::pin(async { anyhow::bail!("startup preflight must not dispatch") })
    }
    fn preflight_input(
        &self,
        target: &ModelProfileRef,
        _: &[ModelRequestItem<'_>],
    ) -> anyhow::Result<ReplayPreflight> {
        self.0.lock().unwrap().push(target.clone());
        Ok(ReplayPreflight::Compatible(ContextTokenEstimate::new(1, 1)))
    }
    fn reset(&mut self) {}
}

#[test]
fn startup_preflight_assesses_each_distinct_profile_once_in_role_order() {
    let first = ModelProfileRef::new("provider", "shared");
    let other = ModelProfileRef::new("provider", "review");
    let profiles = [first.clone(), first.clone(), other.clone()];
    let provider = CountingPreflight(Mutex::new(Vec::new()));
    let assessments = startup_assessments(&provider, &[], profiles.iter());
    assert_eq!(assessments.len(), 2);
    assert_eq!(provider.0.into_inner().unwrap(), [first, other]);
}
