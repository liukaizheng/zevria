//! Cross-runtime Plan approval, attachment, and linked review/fix lifecycle.
use super::*;
use zevria_host::test_support::RootSessionLease;
use zevria_workflow::{PlanHandoff, PlanVersion};

fn send(session: &runtime::StartedSession, command: TurnCommand) {
    session
        .running
        .command_sender()
        .send(SessionCommand::Turn(command))
        .unwrap();
}

async fn implement(
    plan: &runtime::StartedSession,
    events: &mut SessionEventReceiver,
    expected: PlanVersion,
) -> PlanHandoff {
    send(
        plan,
        TurnCommand::ResolvePlan {
            expected,
            decision: PlanDecision::Implement,
        },
    );
    loop {
        match event(events).await {
            SessionEvent::Plan(PlanEvent::FreshHandoffRequested { handoff }) => return *handoff,
            SessionEvent::Turn(
                TurnEvent::Rejected { error, .. } | TurnEvent::Failed { error, .. },
            ) => panic!("{error}"),
            _ => {}
        }
    }
}

async fn wait_for_route(events: &mut SessionEventReceiver) -> PlanEvent {
    loop {
        match event(events).await {
            SessionEvent::Plan(
                route @ (PlanEvent::ImplementationReviewRequested { .. }
                | PlanEvent::ImplementationFixRequested { .. }),
            ) => return route,
            SessionEvent::Turn(
                TurnEvent::Rejected { error, .. } | TurnEvent::Failed { error, .. },
            ) => panic!("{error}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn direct_handoff_cannot_bypass_the_reservation_or_dispatch() {
    let mut server = Server::new().await;
    let fixture = Fixture::new(&server.url);
    let mut other = fixture
        .start(runtime::SessionStart::New {
            inherited_models: None,
        })
        .await;
    let mut events = other.running.take_event_receiver().unwrap();
    let mut source =
        TranscriptWriter::create_with_id(&other.restored.sessions_dir, "source").unwrap();
    let approved = plan_handoff("source");
    let reserved = transcript::pick_session_id();
    zevria_host::test_support::append_approval(&mut source, &approved, Some(reserved.clone()));
    for (handoff, reason) in [
        (plan_handoff("source"), "no persisted approval"),
        (approved, reserved.as_str()),
    ] {
        send(
            &other,
            TurnCommand::StartFromPlan {
                handoff: Box::new(handoff),
            },
        );
        loop {
            match event(&mut events).await {
                SessionEvent::Turn(TurnEvent::Rejected { error, .. }) => {
                    assert!(error.contains(reason), "{error}");
                    break;
                }
                SessionEvent::Plan(PlanEvent::HandoffStarted { .. })
                | SessionEvent::Turn(TurnEvent::ModelCallStarted { .. }) => {
                    panic!("unapproved start")
                }
                _ => {}
            }
        }
        assert!(!other.restored.transcript_path.exists());
        assert!(server.requests.try_recv().is_err());
    }
    other.running.shutdown().await.unwrap();
}

#[tokio::test]
async fn active_failed_and_cancelled_builds_stay_linked() {
    for cancel in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fixture = Fixture::new(&format!(
            "http://{}/v1/responses",
            listener.local_addr().unwrap()
        ));
        let workspace = fixture.directory.path();
        let mut source =
            TranscriptWriter::create_with_id(&transcript::sessions_dir(workspace), "source")
                .unwrap();
        let initial = fixture
            .start(runtime::SessionStart::New {
                inherited_models: None,
            })
            .await;
        source
            .rewrite(&[
                TranscriptItem::SessionModels(Box::new(tui_models(&initial.restored))),
                TranscriptItem::SessionMode(SessionMode::Plan),
            ])
            .unwrap();
        initial.running.shutdown().await.unwrap();
        let handoff = plan_handoff("source");
        let target = transcript::pick_session_id();
        zevria_host::test_support::append_approval(&mut source, &handoff, Some(target.clone()));
        let path = source.path().to_owned();
        drop(source);
        let launch = || runtime::SessionStart::FromPlan {
            handoff: handoff.clone(),
            inherited_models: None,
        };
        let mut build = fixture.start(launch()).await;
        let mut events = build.running.take_event_receiver().unwrap();
        let (mut stream, _) =
            tokio::time::timeout(std::time::Duration::from_secs(10), listener.accept())
                .await
                .unwrap()
                .unwrap();
        let plan = fixture
            .start(runtime::SessionStart::Resume(path.clone()))
            .await;
        assert!(!plan.restored.fresh_handoff_pending);
        plan.running.shutdown().await.unwrap();
        assert!(
            runtime::start_session(&fixture.config, workspace, launch())
                .await
                .is_err()
        );
        if cancel {
            build
                .running
                .command_sender()
                .send(SessionCommand::Control(
                    zevria_session_api::ControlCommand::CancelTurn { turn_id: None },
                ))
                .unwrap();
        } else {
            stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        }
        loop {
            match event(&mut events).await {
                SessionEvent::Turn(TurnEvent::Failed { .. }) if !cancel => break,
                SessionEvent::Turn(TurnEvent::Cancelled { .. }) if cancel => break,
                SessionEvent::EngineIdle => panic!("missing terminal event"),
                _ => {}
            }
        }
        build.running.shutdown().await.unwrap();
        let before = std::fs::read(&build.restored.transcript_path).unwrap();
        let mut plan = fixture.start(runtime::SessionStart::Resume(path)).await;
        assert!(!plan.restored.fresh_handoff_pending);
        let mut events = plan.running.take_event_receiver().unwrap();
        send(
            &plan,
            TurnCommand::ResolvePlan {
                expected: handoff.artifact.version,
                decision: PlanDecision::Implement,
            },
        );
        loop {
            match event(&mut events).await {
                SessionEvent::Turn(TurnEvent::Rejected { error, .. }) => {
                    assert!(
                        error.contains("already linked") && error.contains(&target),
                        "{error}"
                    );
                    break;
                }
                SessionEvent::Plan(PlanEvent::FreshHandoffRequested { .. }) => {
                    panic!("duplicate launch")
                }
                _ => {}
            }
        }
        assert_eq!(
            std::fs::read(&build.restored.transcript_path).unwrap(),
            before
        );
        plan.running.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn retry_after_failed_start_races_once_then_routes_across_resume_and_compaction() {
    for legacy in [false, true] {
        let mut server = Server::new().await;
        let fixture = Fixture::new(&server.url);
        let workspace = fixture.directory.path();
        let retired = workspace.join(".zevria/implementations");
        let sentinel = retired.join("source/invalid.json");
        if legacy {
            std::fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
            std::fs::write(&sentinel, b"not json").unwrap();
        }
        let check_storage = || {
            if legacy {
                assert_eq!(std::fs::read(&sentinel).unwrap(), b"not json");
                assert_eq!(
                    std::fs::read_dir(sentinel.parent().unwrap())
                        .unwrap()
                        .count(),
                    1
                );
            } else {
                assert!(!retired.exists());
            }
        };
        let initial = fixture
            .start(runtime::SessionStart::New {
                inherited_models: None,
            })
            .await;
        let models = tui_models(&initial.restored);
        let directory = initial.restored.sessions_dir;
        initial.running.shutdown().await.unwrap();
        let proposal = plan_handoff("source");
        let version = proposal.artifact.version;
        let mut writer = TranscriptWriter::create_with_id(&directory, "source").unwrap();
        writer
            .rewrite(&[
                TranscriptItem::SessionModels(Box::new(models.clone())),
                TranscriptItem::SessionMode(SessionMode::Plan),
                TranscriptItem::Message(zevria_foundation::message::Message::user(
                    "SOURCE_CONVERSATION",
                )),
                TranscriptItem::Plan(Box::new(PlanRecord::Started { id: version.id })),
                TranscriptItem::Plan(Box::new(PlanRecord::Ready {
                    artifact: proposal.artifact.clone(),
                })),
            ])
            .unwrap();
        let path = writer.path().to_owned();
        drop(writer);
        let start = |handoff: &PlanHandoff| runtime::SessionStart::FromPlan {
            handoff: handoff.clone(),
            inherited_models: Some(models.clone()),
        };
        // A perfectly canonical request is not consent.
        assert!(
            runtime::start_session(&fixture.config, workspace, start(&proposal))
                .await
                .is_err()
        );
        let mut plan = fixture
            .start(runtime::SessionStart::Resume(path.clone()))
            .await;
        let mut events = plan.running.take_event_receiver().unwrap();
        let handoff = implement(&plan, &mut events, version).await;
        let source = std::fs::read(&path).unwrap();
        let report = transcript::load_report(&path).unwrap();
        let target = report
            .replay()
            .plan_ledger
            .reserved_build_id(&report.replay().plan, &handoff)
            .unwrap()
            .to_owned();
        let build_path = directory.join(format!("{target}.jsonl"));
        let lease = RootSessionLease::acquire(&build_path).unwrap();
        assert!(
            runtime::start_session(&fixture.config, workspace, start(&handoff))
                .await
                .is_err()
        );
        assert!(!build_path.exists());
        plan.running.shutdown().await.unwrap();
        let busy = fixture
            .start(runtime::SessionStart::Resume(path.clone()))
            .await;
        assert!(!busy.restored.fresh_handoff_pending);
        busy.running.shutdown().await.unwrap();
        drop(lease);
        let mut plan = fixture
            .start(runtime::SessionStart::Resume(path.clone()))
            .await;
        assert!(plan.restored.fresh_handoff_pending);
        let mut events = plan.running.take_event_receiver().unwrap();
        assert_eq!(implement(&plan, &mut events, version).await, handoff);
        assert_eq!(std::fs::read(&path).unwrap(), source);
        assert!(server.requests.try_recv().is_err());
        check_storage();
        let launch = || runtime::start_session(&fixture.config, workspace, start(&handoff));
        let mut build = match tokio::join!(launch(), launch()) {
            (Ok(build), Err(_)) | (Err(_), Ok(build)) => build,
            _ => panic!("exactly one start must own the reservation"),
        };
        assert_eq!(build.restored.session_id, target);
        assert_models(&build.restored, &models, &fixture.config);
        let mut events = build.running.take_event_receiver().unwrap();
        completed(
            &mut events,
            &models.for_mode(SessionMode::Build).profile,
            SessionMode::Build,
            100000,
        )
        .await;
        let first = server.expect("p", "old").await;
        assert!(!first["input"].to_string().contains("SOURCE_CONVERSATION"));
        assert_persisted_handoff(&build_path, &handoff, &models);
        assert!(launch().await.is_err());
        let ordinary = submit(
            &build,
            &mut events,
            SessionMode::Build,
            &models,
            &mut server,
        )
        .await;
        assert_eq!(first["instructions"], ordinary["instructions"]);
        assert_eq!(std::fs::read(&path).unwrap(), source);
        plan.running.shutdown().await.unwrap();
        check_storage();
        for after_fix in [false, true] {
            send(&build, TurnCommand::RequestImplementationReview);
            let PlanEvent::ImplementationReviewRequested { request } =
                wait_for_route(&mut events).await
            else {
                panic!()
            };
            assert_eq!(request.plan_transcript_path, path);
            assert_eq!(request.build_session_id, target);
            assert_eq!(request.implementation_id, handoff.implementation_id);
            assert_eq!(request.latest_fix.is_some(), after_fix);
            build.running.shutdown().await.unwrap();
            let before = std::fs::read(&build_path).unwrap();
            assert!(launch().await.is_err());
            assert_eq!(std::fs::read(&build_path).unwrap(), before);
            let mut review = fixture
                .start(runtime::SessionStart::ResumeWithCommand {
                    path: request.plan_transcript_path,
                    command: TurnCommand::ReviewImplementation {
                        implementation_id: request.implementation_id,
                        build_session_id: request.build_session_id,
                        latest_fix: request.latest_fix,
                    },
                })
                .await;
            assert_eq!(review.restored.session_id, "source");
            assert!(!review.restored.fresh_handoff_pending);
            let mut review_events = review.running.take_event_receiver().unwrap();
            loop {
                match event(&mut review_events).await {
                    SessionEvent::Plan(PlanEvent::ImplementationReviewStarted {
                        prompt, ..
                    }) => {
                        assert_eq!(
                            prompt,
                            if after_fix {
                                "done"
                            } else {
                                zevria_workflow::IMPLEMENTATION_REVIEW_PROMPT
                            }
                        );
                    }
                    SessionEvent::Turn(
                        TurnEvent::Rejected { error, .. } | TurnEvent::Failed { error, .. },
                    ) => panic!("{error}"),
                    SessionEvent::EngineIdle => break,
                    _ => {}
                }
            }
            let review_request = server.expect("p", "new/with:separators").await;
            assert_eq!(
                review_request["input"]
                    .to_string()
                    .contains(zevria_workflow::POST_FIX_REPLY_PROVENANCE),
                after_fix
            );
            check_storage();
            if after_fix {
                review.running.shutdown().await.unwrap();
                break;
            }
            send(&review, TurnCommand::FixImplementation);
            let PlanEvent::ImplementationFixRequested { request } =
                wait_for_route(&mut review_events).await
            else {
                panic!()
            };
            assert_eq!(request.prompt, "done");
            assert_eq!(request.build_transcript_path, build_path);
            review.running.shutdown().await.unwrap();
            build = fixture
                .start(runtime::SessionStart::ResumeWithCommand {
                    path: request.build_transcript_path.clone(),
                    command: TurnCommand::ExecuteImplementationFix { request },
                })
                .await;
            assert_eq!(build.restored.session_id, target);
            events = build.running.take_event_receiver().unwrap();
            completed(
                &mut events,
                &models.for_mode(SessionMode::Build).profile,
                SessionMode::Build,
                100000,
            )
            .await;
            let fix = server.expect("p", "old").await;
            assert_eq!(first["instructions"], fix["instructions"]);
            check_storage();
            send(
                &build,
                TurnCommand::Compact {
                    mode: SessionMode::Build,
                },
            );
            loop {
                match event(&mut events).await {
                    SessionEvent::Turn(TurnEvent::CompactionCompleted { .. }) => break,
                    SessionEvent::Turn(
                        TurnEvent::Rejected { error, .. } | TurnEvent::Failed { error, .. },
                    ) => panic!("{error}"),
                    _ => {}
                }
            }
            server.expect("p", "old").await;
            build.running.shutdown().await.unwrap();
            build = fixture
                .start(runtime::SessionStart::Resume(build_path.clone()))
                .await;
            events = build.running.take_event_receiver().unwrap();
            check_storage();
        }
        assert!(server.requests.try_recv().is_err());
    }
}
