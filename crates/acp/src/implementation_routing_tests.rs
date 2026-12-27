use super::*;
use std::collections::HashSet;
use zevria_session_api::{
    ControlCommand, ImplementationFixRequest, ImplementationReviewFixState,
    ImplementationReviewRequest, ManagementCommand, ModeSelectionResult, TurnCommand,
};
use zevria_workflow::{PlanFixId, PlanImplementationId, PlanRecord, PlanReviewId};

#[derive(Clone)]
struct PairFactory {
    handoff: PlanHandoff,
    expected_fix: ImplementationReviewFixState,
    active: Arc<Mutex<HashSet<String>>>,
    starts: Arc<Mutex<Vec<String>>>,
    turns: Arc<Mutex<Vec<(String, TurnCommand)>>>,
    waiting: Arc<tokio::sync::Notify>,
}

struct PairRuntime {
    id: String,
    active: Arc<Mutex<HashSet<String>>>,
    commands: mpsc::UnboundedSender<SessionCommand>,
    task: tokio::task::JoinHandle<()>,
}

impl SessionRuntimeLifecycle for PairRuntime {
    fn shutdown(
        self: Box<Self>,
    ) -> Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send>> {
        Box::pin(async move {
            let _ = self
                .commands
                .send(SessionCommand::Control(ControlCommand::Shutdown));
            self.task.await?;
            assert!(self.active.lock().unwrap().remove(&self.id));
            Ok(())
        })
    }
}

impl SessionRuntimeFactory for PairFactory {
    fn start(
        &self,
        request: StartSessionRequest,
    ) -> Pin<Box<dyn std::future::Future<Output = anyhow::Result<StartedSession>> + Send + '_>>
    {
        Box::pin(async move {
            let SessionStart::Existing { session_id } = request.start else {
                anyhow::bail!("routing must not create a session")
            };
            let (mode, transcript_items) = match session_id.as_str() {
                "plan" => {
                    // This root implemented an earlier Plan, then approved the
                    // Plan implemented by `build`. Both links must coexist.
                    let artifact = self.handoff.artifact.clone();
                    let earlier = PlanHandoff::new(
                        PlanImplementationId::new(),
                        artifact.clone(),
                        "earlier-plan",
                    );
                    (
                        SessionMode::Plan,
                        [
                            PlanRecord::Handoff { handoff: earlier },
                            PlanRecord::Started {
                                id: artifact.version.id,
                            },
                            PlanRecord::Ready {
                                artifact: artifact.clone(),
                            },
                            PlanRecord::Resolved {
                                build_session_id: None,
                                id: artifact.version.id,
                                artifact: Some(artifact),
                                resolution: PlanResolution::Implemented {
                                    implementation_id: self.handoff.implementation_id,
                                },
                            },
                        ]
                        .into_iter()
                        .map(|record| TranscriptItem::Plan(Box::new(record)))
                        .collect(),
                    )
                }
                "build" => (
                    SessionMode::Build,
                    vec![TranscriptItem::Plan(Box::new(PlanRecord::Handoff {
                        handoff: self.handoff.clone(),
                    }))],
                ),
                _ => anyhow::bail!("unknown root"),
            };
            anyhow::ensure!(
                self.active.lock().unwrap().insert(session_id.clone()),
                "target already leased"
            );
            self.starts.lock().unwrap().push(session_id.clone());
            let (tx, events) = session_event_channel(32);
            let (commands, mut inbox) = mpsc::unbounded_channel();
            let handoff = self.handoff.clone();
            let expected_fix = self.expected_fix.clone();
            let turns = self.turns.clone();
            let workspace = request.workspace.clone();
            let id = session_id.clone();
            let waiting = self.waiting.clone();
            let task = tokio::spawn(async move {
                let mut next = 1;
                let mut active = None;
                while let Some(command) = inbox.recv().await {
                    let turn = match command {
                        SessionCommand::Turn(turn) => turn,
                        SessionCommand::Control(ControlCommand::Shutdown) => break,
                        SessionCommand::Control(ControlCommand::CancelTurn { .. }) => {
                            if let Some(turn_id) = active.take() {
                                let _ = tx
                                    .send(SessionEvent::Turn(TurnEvent::Cancelled { turn_id }))
                                    .await;
                            }
                            continue;
                        }
                        SessionCommand::Manage(ManagementCommand::SetMode { request_id, mode }) => {
                            let _ = tx
                                .send(SessionEvent::Manage(ManagementEvent::ModeResult {
                                    request_id,
                                    result: ModeSelectionResult::Accepted {
                                        mode,
                                        changed: true,
                                    },
                                }))
                                .await;
                            continue;
                        }
                        _ => continue,
                    };
                    let turn_id = TurnId::new(next);
                    next += 1;
                    turns.lock().unwrap().push((id.clone(), turn.clone()));
                    let send = |event| tx.send(event);
                    let terminal = match turn {
                        TurnCommand::RequestImplementationReview => {
                            assert_eq!(id, "build");
                            let _ = send(SessionEvent::Plan(
                                PlanEvent::ImplementationReviewRequested {
                                    request: Box::new(ImplementationReviewRequest {
                                        plan_session_id: "plan".into(),
                                        plan_transcript_path: workspace.join("plan.jsonl"),
                                        implementation_id: handoff.implementation_id,
                                        build_session_id: id.clone(),
                                        latest_fix: Some(expected_fix.clone()),
                                    }),
                                },
                            ))
                            .await;
                            TurnEvent::Recovered { turn_id }
                        }
                        TurnCommand::FixImplementation => {
                            assert_eq!(id, "plan");
                            let _ =
                                send(SessionEvent::Plan(PlanEvent::ImplementationFixRequested {
                                    request: Box::new(ImplementationFixRequest {
                                        plan_session_id: id.clone(),
                                        build_session_id: "build".into(),
                                        build_transcript_path: workspace.join("build.jsonl"),
                                        implementation_id: handoff.implementation_id,
                                        review_id: PlanReviewId::new(),
                                        prompt: "Reviewed in original Plan

- Keep exact Markdown
"
                                        .into(),
                                    }),
                                }))
                                .await;
                            TurnEvent::Recovered { turn_id }
                        }
                        TurnCommand::ReviewImplementation {
                            implementation_id,
                            build_session_id,
                            latest_fix,
                        } => {
                            assert_eq!(id, "plan");
                            assert_eq!(implementation_id, handoff.implementation_id);
                            assert_eq!(build_session_id, "build");
                            assert_eq!(latest_fix.as_ref(), Some(&expected_fix));
                            let _ =
                                send(SessionEvent::Plan(PlanEvent::ImplementationReviewStarted {
                                    turn_id,
                                    review_id: PlanReviewId::new(),
                                    implementation_id: handoff.implementation_id,
                                    build_session_id,
                                    prompt: zevria_workflow::IMPLEMENTATION_REVIEW_PROMPT.into(),
                                }))
                                .await;
                            TurnEvent::Completed {
                                turn_id,
                                attempt_id: None,
                                message: Message::assistant("Reviewed in original Plan"),
                            }
                        }
                        TurnCommand::ExecuteImplementationFix { request } => {
                            assert_eq!(id, "build");
                            assert_eq!(request.build_session_id, id);
                            let _ = send(SessionEvent::Plan(PlanEvent::ImplementationFixStarted {
                                turn_id,
                                fix_id: PlanFixId::new(),
                                review_id: request.review_id,
                                implementation_id: handoff.implementation_id,
                                build_session_id: id.clone(),
                                prompt: request.prompt,
                            }))
                            .await;
                            TurnEvent::Completed {
                                turn_id,
                                attempt_id: None,
                                message: Message::assistant("Fixed in original Build"),
                            }
                        }
                        TurnCommand::Submit { mode, .. } => {
                            let _ = send(SessionEvent::Turn(TurnEvent::Started {
                                turn_id,
                                mode,
                                message: Message::user("wait"),
                                file_selections: Default::default(),
                                references: vec![],
                            }))
                            .await;
                            active = Some(turn_id);
                            waiting.notify_one();
                            continue;
                        }
                        _ => panic!("unexpected turn for linked runtime"),
                    };
                    let _ = send(SessionEvent::Turn(terminal)).await;
                }
            });
            Ok(StartedSession {
                session_id: session_id.clone(),
                workspace: request.workspace,
                transcript_items,
                selected_mode: mode,
                plan_state: PlanWorkflowState::Idle,
                startup_notices: vec![],
                commands: commands.clone(),
                events,
                background_exit: Box::pin(std::future::pending()),
                lifecycle: Box::new(PairRuntime {
                    id: session_id,
                    active: self.active.clone(),
                    commands,
                    task,
                }),
            })
        })
    }

    fn list(
        &self,
        _: PathBuf,
    ) -> Pin<
        Box<dyn std::future::Future<Output = anyhow::Result<Vec<SessionDescriptor>>> + Send + '_>,
    > {
        Box::pin(async { Ok(vec![]) })
    }
}

#[tokio::test]
async fn acp_routes_both_directions_to_exact_transient_and_open_roots() {
    let workspace = tempfile::tempdir().unwrap();
    let factory = PairFactory {
        handoff: PlanHandoff::new(
            PlanImplementationId::new(),
            PlanArtifact {
                version: PlanVersion {
                    id: PlanId::new(),
                    revision: 1,
                },
                title: "Approved".into(),
                markdown: "# Approved".into(),
                source_turn_id: TurnId::new(1),
            },
            "plan",
        ),
        expected_fix: ImplementationReviewFixState::Completed {
            review_id: PlanReviewId::new(),
            reply: Some("\n## Build follow-up\r\n\r\n- Kept the original behavior.\n  ".into()),
        },
        active: Arc::default(),
        starts: Arc::default(),
        turns: Arc::default(),
        waiting: Arc::default(),
    };
    let client_factory = factory.clone();
    let inspect = factory.clone();
    let (client_transport, server_transport) = Channel::duplex();
    let cwd = workspace.path().to_path_buf();
    let server = tokio::spawn(serve_on(
        AcpConfig::default(),
        cwd.clone(),
        Arc::new(factory),
        server_transport,
    ));
    let updates = Arc::new(Mutex::new(Vec::new()));
    let log = updates.clone();
    let client = Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _| {
                log.lock().unwrap().push(notification);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(client_transport, async move |connection| {
            connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            connection
                .send_request(LoadSessionRequest::new("build", cwd.clone()))
                .block_task()
                .await?;
            let prompt = |id, verb| {
                connection
                    .send_request(PromptRequest::new(id, vec![ContentBlock::from(verb)]))
                    .block_task()
            };
            assert!(prompt("build", "/fix-implementation").await.is_err());
            let error = prompt("build", "/review-implementation extra")
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("/review-implementation takes no arguments")
            );
            assert_eq!(
                prompt("build", "/review-implementation").await?.stop_reason,
                StopReason::EndTurn
            );
            assert!(!client_factory.active.lock().unwrap().contains("plan"));
            connection
                .send_request(LoadSessionRequest::new("plan", cwd.clone()))
                .block_task()
                .await?;
            assert!(prompt("plan", "/review-implementation").await.is_err());
            assert_eq!(
                prompt("build", "/review-implementation").await?.stop_reason,
                StopReason::EndTurn
            );
            assert!(prompt("plan", "/fix-implementation F1").await.is_err());
            assert_eq!(
                prompt("plan", "/fix-implementation").await?.stop_reason,
                StopReason::EndTurn
            );

            // Each busy sibling rejects without enqueuing target work.
            for (busy, origin, verb) in [
                ("plan", "build", "/review-implementation"),
                ("build", "plan", "/fix-implementation"),
            ] {
                let pending = connection
                    .send_request(PromptRequest::new(busy, vec![ContentBlock::from("wait")]));
                let check = async {
                    client_factory.waiting.notified().await;
                    let error = prompt(origin, verb).await.unwrap_err();
                    assert!(error.data.unwrap().to_string().contains("busy"));
                    connection.send_notification(CancelNotification::new(busy))?;
                    Ok::<_, agent_client_protocol::Error>(())
                };
                let (cancelled, checked) = tokio::join!(pending.block_task(), check);
                checked?;
                assert_eq!(cancelled?.stop_reason, StopReason::Cancelled);
            }
            connection
                .send_request(CloseSessionRequest::new("build"))
                .block_task()
                .await?;
            assert_eq!(
                prompt("plan", "/fix-implementation").await?.stop_reason,
                StopReason::EndTurn
            );
            assert!(!client_factory.active.lock().unwrap().contains("build"));
            connection
                .send_request(LoadSessionRequest::new("build", cwd))
                .block_task()
                .await?;
            connection
                .send_request(CloseSessionRequest::new("plan"))
                .block_task()
                .await?;
            connection
                .send_request(CloseSessionRequest::new("build"))
                .block_task()
                .await?;
            Ok(())
        });
    tokio::time::timeout(std::time::Duration::from_secs(10), client)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(inspect.active.lock().unwrap().is_empty());
    assert_eq!(
        *inspect.starts.lock().unwrap(),
        ["build", "plan", "plan", "build", "build"]
    );
    let serialized = serde_json::to_string(&*updates.lock().unwrap()).unwrap();
    for detail in [
        "Implementation review completed in Plan session plan",
        "Implementation fix completed in Build session build",
        "Reviewed in original Plan",
        "Fixed in original Build",
    ] {
        assert!(serialized.contains(detail), "missing {detail}");
    }
}
