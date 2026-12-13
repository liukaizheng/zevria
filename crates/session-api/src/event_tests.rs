use crate::*;
use crate::{EnsembleEvent, JobEvent, ManagementEvent, SubtaskEvent, TurnEvent};

#[tokio::test]
async fn non_turn_events_do_not_fence_an_unread_root_preview() {
    for event in [
        SessionEvent::EngineIdle,
        SessionEvent::Job(JobEvent::ContinuationChanged {
            mode: Some(SessionMode::Build),
        }),
        SessionEvent::Manage(ManagementEvent::ModeResult {
            request_id: "set-mode".into(),
            result: ModeSelectionResult::rejected("busy", "turn in progress"),
        }),
        SessionEvent::PersistenceChanged {
            path: "session.jsonl".into(),
            error: Some("fixture error".into()),
        },
        SessionEvent::Manage(ManagementEvent::SkillsChanged {
            revision: "next".into(),
            counts: crate::skill::SkillCatalogCounts::default(),
        }),
        SessionEvent::Manage(ManagementEvent::McpLoading {
            loading: true,
            pending: 2,
        }),
        SessionEvent::Manage(ManagementEvent::McpChanged {
            revision: "rev:1".into(),
            connected: 1,
            total: 2,
            tool_count: 3,
            diagnostics: vec!["MCP 'broken': boom".into()],
        }),
    ] {
        let (sender, mut receiver) = session_event_channel(1);
        let reporter = ProgressReporter::new(sender.clone());
        reporter.stream_updated(Message::assistant("keep this preview"));
        sender.send(event.clone()).await.unwrap();
        assert_eq!(receiver.try_recv(), Ok(SessionUpdate::Lifecycle(event)));
        assert!(matches!(
            receiver.try_recv(),
            Ok(SessionUpdate::Streams(SessionStreamBatch {
                root: Some(SessionStreamState {
                    message: Some(_),
                    ..
                }),
                ..
            }))
        ));
        assert_eq!(receiver.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    }
}

#[tokio::test]
async fn command_job_events_do_not_fence_an_unread_root_preview() {
    let (sender, mut receiver) = session_event_channel(8);
    ProgressReporter::new(sender.clone()).stream_updated(Message::assistant("keep job preview"));
    let jobs = CommandJobs::new(
        CommandJobLimits {
            max_running_background: 1,
            retained_finished: 8,
            capture_bytes: 1024,
            foreground_timeout: std::time::Duration::from_secs(30),
            background_timeout: None,
        },
        Some(sender.clone()),
    );
    let job = jobs
        .register("example".into(), None, CommandJobMode::Background, None)
        .await
        .unwrap();
    sender
        .send(SessionEvent::Job(JobEvent::ControlResult {
            request_id: "inspect".into(),
            result: Box::new(CommandControlResult::Accepted(job.snapshot())),
        }))
        .await
        .unwrap();
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(SessionEvent::Job(
            JobEvent::Updated { .. }
        )))
    ));
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(SessionEvent::Job(
            JobEvent::ControlResult { .. }
        )))
    ));
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Streams(SessionStreamBatch {
            root: Some(_),
            ..
        }))
    ));
}

#[tokio::test]
async fn network_status_is_call_scoped_and_does_not_fence_unread_preview() {
    use crate::event::{NetworkStatus, NetworkTransport};
    let (sender, mut receiver) = session_event_channel(8);
    let reporter = ProgressReporter::new(sender).with_model_call(3);
    reporter.stream_updated(Message::assistant("keep this preview"));
    reporter
        .network_status(
            2,
            NetworkTransport::Http,
            NetworkStatus::Quiet {
                idle_for: std::time::Duration::from_secs(30),
                will_retry: true,
                retry_in: std::time::Duration::from_secs(150),
            },
        )
        .await;
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(SessionEvent::Turn(
            TurnEvent::NetworkStatus {
                call: 3,
                attempt: 2,
                ..
            }
        )))
    ));
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Streams(SessionStreamBatch {
            root: Some(SessionStreamState {
                message: Some(_),
                ..
            }),
            ..
        }))
    ));
}
#[tokio::test]
async fn retry_reporter_forwards_delay_and_silent_reporters_suppress_progress() {
    let (sender, mut receiver) = session_event_channel(8);
    let turn = TurnContext::new(TurnId::new(7), SessionMode::Build, CancellationToken::new());
    let policy = CompactionPolicy::default();
    let reporter = ProgressReporter::for_turn(
        sender.clone(),
        turn.clone(),
        ModelRole::Build,
        policy.for_role(ModelRole::Build),
    );
    let retry_after = std::time::Duration::from_millis(500);
    reporter.stream_updated(Message::assistant("stale preview"));
    reporter
        .retrying(
            2,
            retry_after,
            std::time::Duration::from_secs(280),
            "offline".into(),
        )
        .await;
    assert_eq!(
        receiver.try_recv(),
        Ok(SessionUpdate::Lifecycle(SessionEvent::Turn(
            TurnEvent::Retrying {
                call: 1,
                turn_id: turn.id,
                attempt: 2,
                retrying_for: std::time::Duration::from_secs(280),
                retry_after,
                error: "offline".into(),
            }
        )))
    );
    assert_eq!(receiver.try_recv(), Err(mpsc::error::TryRecvError::Empty));

    let silent = ProgressReporter::silent_for_turn(
        sender,
        turn,
        ModelRole::Build,
        policy.for_role(ModelRole::Build),
    );
    silent
        .retrying(
            1,
            retry_after,
            std::time::Duration::from_secs(280),
            "hidden summary retry".into(),
        )
        .await;
    silent
        .network_status(
            1,
            crate::event::NetworkTransport::Http,
            crate::event::NetworkStatus::Connecting,
        )
        .await;
    silent.stream_updated(Message::assistant("hidden summary"));
    silent.stream_cleared();
    silent.usage_updated(TokenUsage::default()).await;
    let attempt =
        zevria_content::ResponseAttempt::new(zevria_foundation::ModelProfileRef::new("p", "m"));
    assert!(!silent.records_attempts());
    silent.collect_attempt(attempt.clone());
    silent.stream_snapshot(zevria_content::AssistantStreamSnapshot {
        message: None,
        attempt: Some(attempt.clone()),
    });
    silent
        .checkpoint_failed_attempt(attempt.clone())
        .await
        .unwrap();
    silent.attempt_updated(attempt).await;
    assert!(silent.drain_attempts().is_empty());
    assert_eq!(receiver.try_recv(), Err(mpsc::error::TryRecvError::Empty));
}

#[test]
fn streaming_updates_coalesce_while_lifecycle_events_stay_bounded() {
    let (events, mut receiver) = session_event_channel(1);
    let turn_id = TurnId::new(9);
    events
        .try_send(SessionEvent::Turn(TurnEvent::Started {
            turn_id,
            message: Message::user("question"),
            mode: SessionMode::Build,
            file_selections: Default::default(),
            references: Vec::new(),
        }))
        .expect("the sole lifecycle slot is available");

    for index in 0..1_000 {
        events.stream_updated(turn_id, Message::assistant(format!("draft {index}")));
    }

    assert!(matches!(
        events.try_send(SessionEvent::Turn(TurnEvent::Completed {
            attempt_id: None,
            turn_id,
            message: Message::assistant("done"),
        })),
        Err(mpsc::error::TrySendError::Full(_))
    ));
    events.stream_updated(turn_id, Message::assistant("latest after full"));

    assert!(matches!(
        receiver.try_recv(),
        Ok(SessionUpdate::Lifecycle(SessionEvent::Turn(
            TurnEvent::Started { .. }
        )))
    ));
    let batch = match receiver.try_recv().expect("latest stream batch") {
        SessionUpdate::Streams(batch) => batch,
        update => panic!("expected streams, got {update:?}"),
    };
    assert_eq!(
        batch.root,
        Some(SessionStreamState {
            attempt: None,
            // TurnStarted is 1, the original 1,000 streams are 2..=1,001,
            // the failed try_send consumes nothing, and this is 1,002.
            revision: 1_002,
            turn_id,
            message: Some(Message::assistant("latest after full").into()),
        })
    );
}

#[test]
fn slow_consumers_receive_only_the_latest_large_indexed_answer_and_collector_revision() {
    let (events, mut receiver) = session_event_channel(1);
    let progress = ProgressReporter::new(events);
    let mut attempt = zevria_content::ResponseAttempt::new(
        zevria_foundation::ModelProfileRef::new("test", "test"),
    );
    attempt
        .presentation
        .push(zevria_content::AssistantPresentationPart {
            source: zevria_content::AssistantSourceAddress {
                output_index: 0,
                part: zevria_content::AssistantPartIdentity::Content(0),
                item_id: Some("answer".into()),
            },
            content: zevria_content::AssistantPresentationContent::answer(String::new()),
        });
    let mut answer = String::new();
    for _ in 0..1000 {
        answer.push_str("🦀 Readable provisional answer, with an unfinished **Markdown span.\n");
        attempt.presentation[0].content =
            zevria_content::AssistantPresentationContent::answer(answer.clone());
        attempt.touch();
        progress.stream_snapshot(zevria_content::AssistantStreamSnapshot {
            message: Some(Message::assistant(&answer)),
            attempt: Some(attempt.clone()),
        });
    }
    let SessionUpdate::Streams(batch) = receiver.try_recv().unwrap() else {
        panic!("latest preview")
    };
    let root = batch.root.unwrap();
    assert_eq!(root.attempt.as_deref(), Some(&attempt));
    assert_eq!(
        zevria_content::assistant_plain_text(root.message.as_ref().unwrap()),
        answer
    );
    assert!(
        matches!(receiver.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "no queued token frames"
    );
    assert_eq!(progress.drain_attempts(), [attempt]);
}

#[tokio::test]
async fn model_call_markers_are_lossless_and_fence_root_and_forwarded_previews() {
    let (sender, mut receiver) = session_event_channel(4);
    let turn_id = TurnId::new(3);
    let child_id = SubtaskId::generate();
    let child_call = SessionEvent::Subtask(SubtaskEvent::Session {
        id: child_id.clone(),
        event: Box::new(SessionEvent::Turn(TurnEvent::ModelCallStarted {
            turn_id: TurnId::new(1),
            call: 2,
        })),
    });
    let root_call = SessionEvent::Turn(TurnEvent::ModelCallStarted { turn_id, call: 1 });
    sender.send(root_call.clone()).await.unwrap();
    sender.stream_updated(turn_id, Message::assistant("root preview"));
    sender.send(child_call.clone()).await.unwrap();
    sender.set_subtask_stream(
        child_id.clone(),
        SessionStreamState {
            turn_id: TurnId::new(1),
            revision: 1,
            message: Some(Message::assistant("child preview").into()),
            attempt: None,
        },
    );
    assert_eq!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(root_call))
    );
    assert_eq!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(child_call))
    );
    let Some(SessionUpdate::Streams(batch)) = receiver.recv().await else {
        panic!("stream batch")
    };
    assert_eq!(batch.root.unwrap().turn_id, turn_id);
    assert_eq!(batch.subtasks.len(), 1);
    assert_eq!(batch.subtasks[&child_id].turn_id, TurnId::new(1));
}

#[tokio::test]
async fn agent_previews_coalesce_and_lossless_updates_create_boundaries() {
    let (sender, mut receiver) = session_event_channel(8);
    let turn_id = TurnId::new(10);
    let ensemble_run_id = EnsembleRunId::new();
    let agent_run_id = AgentRunId::new();
    for text in ["hello ", "world"] {
        sender
            .send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
                turn_id,
                ensemble_run_id: ensemble_run_id.clone(),
                agent_run_id: agent_run_id.clone(),
                event: Box::new(AgentRunEvent::AgentMessage {
                    text: text.to_string(),
                    message_id: Some("message-1".to_string()),
                }),
            }))
            .await
            .expect("preview publishes");
    }
    let batch = match receiver.recv().await.expect("coalesced preview") {
        SessionUpdate::Streams(batch) => batch,
        update => panic!("expected streams, got {update:?}"),
    };
    assert!(matches!(
        &*batch.agent_runs.first().expect("one worker preview").event,
        AgentRunEvent::AgentMessage { text, .. } if text == "hello world"
    ));

    sender
        .send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            turn_id,
            ensemble_run_id: ensemble_run_id.clone(),
            agent_run_id: agent_run_id.clone(),
            event: Box::new(AgentRunEvent::Status {
                status: AgentRunStatus::Running,
                detail: None,
            }),
        }))
        .await
        .expect("lossless status publishes");
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            event,
            ..
        })))
     if matches!(event.as_ref(), AgentRunEvent::Status { .. })));
    assert_eq!(
        receiver.try_recv(),
        Err(mpsc::error::TryRecvError::Empty),
        "the boundary must not republish the preceding preview"
    );

    sender
        .send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            turn_id,
            ensemble_run_id,
            agent_run_id: agent_run_id.clone(),
            event: Box::new(AgentRunEvent::AgentMessage {
                text: "fresh".to_string(),
                message_id: Some("message-1".to_string()),
            }),
        }))
        .await
        .expect("new segment publishes");
    let batch = match receiver.recv().await.expect("fresh preview") {
        SessionUpdate::Streams(batch) => batch,
        update => panic!("expected streams, got {update:?}"),
    };
    assert!(matches!(
        &*batch.agent_runs.first().expect("one worker preview").event,
        AgentRunEvent::AgentMessage { text, .. } if text == "fresh"
    ));
}

#[test]
fn terminal_subtask_evicts_stream_and_receiver_bookkeeping() {
    let (sender, mut receiver) = session_event_channel(2);
    let id = SubtaskId::new("child");
    let turn_id = TurnId::new(1);
    let status = |status| {
        SessionEvent::Subtask(SubtaskEvent::Status {
            id: id.clone(),
            turn_id,
            status,
        })
    };
    sender.try_send(status(SubtaskStatus::Running)).unwrap();
    receiver.try_recv().unwrap();
    let preview = SessionStreamState {
        revision: 0,
        turn_id,
        message: Some(Message::assistant("child preview").into()),
        attempt: None,
    };
    sender.set_subtask_stream(id.clone(), preview.clone());
    assert!(matches!(receiver.try_recv(), Ok(SessionUpdate::Streams(_))));
    assert!(receiver.subtask_fences.contains_key(&id));
    assert!(receiver.subtask_emitted.contains_key(&id));
    sender.set_subtask_stream(id.clone(), preview);
    sender.try_send(status(SubtaskStatus::Cancelled)).unwrap();
    assert_eq!(
        receiver.try_recv(),
        Ok(SessionUpdate::Lifecycle(status(SubtaskStatus::Cancelled)))
    );
    assert_eq!(receiver.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    assert!(!receiver.subtask_fences.contains_key(&id));
    assert!(!receiver.subtask_emitted.contains_key(&id));
    assert!(!receiver.streams.borrow().subtasks.contains_key(&id));
}

#[test]
fn agent_finish_evicts_old_state_but_preserves_a_new_attempt() {
    for new_attempt in [false, true] {
        let (sender, mut receiver) = session_event_channel(4);
        let turn_id = TurnId::new(1);
        let ensemble_run_id = EnsembleRunId::new();
        let id = AgentRunId::new();
        let preview = |text: &str| {
            sender.agent_run_preview(
                turn_id,
                ensemble_run_id.clone(),
                id.clone(),
                AgentRunEvent::AgentMessage {
                    text: text.into(),
                    message_id: None,
                },
            );
        };
        sender
            .try_send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
                turn_id,
                ensemble_run_id: ensemble_run_id.clone(),
                agent_run_id: id.clone(),
                event: Box::new(AgentRunEvent::Status {
                    status: AgentRunStatus::Running,
                    detail: None,
                }),
            }))
            .unwrap();
        receiver.try_recv().unwrap();
        assert!(
            !receiver.streams.has_changed().unwrap(),
            "a boundary with no preview does not wake the watch"
        );
        preview("first");
        assert!(matches!(receiver.try_recv(), Ok(SessionUpdate::Streams(_))));
        assert!(receiver.agent_run_fences.contains_key(&id));
        assert_eq!(receiver.agent_run_emitted.len(), 1);
        sender
            .try_send(SessionEvent::Ensemble(EnsembleEvent::AgentRunFinished {
                turn_id,
                ensemble_run_id: ensemble_run_id.clone(),
                outcome: Box::new(AgentRunOutcome {
                    descriptor: zevria_workflow::AgentRunDescriptor {
                        id: id.clone(),
                        agent: "worker".into(),
                        label: "Worker".into(),
                        safe_mode: "read-only".into(),
                    },
                    status: AgentRunStatus::Completed,
                    report: String::new(),
                    plan: None,
                    confirmation: None,
                    partial: false,
                    failure: None,
                    usage: None,
                    acp_session_id: None,
                    user_decisions: vec![],
                    decision_ids: vec![],
                    unavailable_decisions: vec![],
                }),
            }))
            .unwrap();
        if new_attempt {
            preview("next");
        }
        assert!(matches!(
            receiver.try_recv(),
            Ok(SessionUpdate::Lifecycle(SessionEvent::Ensemble(
                EnsembleEvent::AgentRunFinished { .. }
            )))
        ));
        assert!(receiver.agent_run_emitted.is_empty());
        assert!(!receiver.agent_run_fences.contains_key(&id));
        let expected = usize::from(new_attempt);
        assert_eq!(receiver.streams.borrow().agent_runs.len(), expected);
        assert_eq!(receiver.streams.borrow().active_agent_runs.len(), expected);
        if new_attempt {
            let Ok(SessionUpdate::Streams(batch)) = receiver.try_recv() else {
                panic!("expected next preview");
            };
            assert!(
                matches!(&*batch.agent_runs[0].event, AgentRunEvent::AgentMessage { text, .. } if text == "next")
            );
        }
        assert_eq!(receiver.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    }
}

#[tokio::test]
async fn protocol_diagnostics_do_not_split_agent_message_previews() {
    let (sender, mut receiver) = session_event_channel(8);
    let turn_id = TurnId::new(11);
    let ensemble_run_id = EnsembleRunId::new();
    let agent_run_id = AgentRunId::new();

    sender
        .send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            turn_id,
            ensemble_run_id: ensemble_run_id.clone(),
            agent_run_id: agent_run_id.clone(),
            event: Box::new(AgentRunEvent::AgentMessage {
                text: "I".to_string(),
                message_id: Some("message-1".to_string()),
            }),
        }))
        .await
        .expect("first token publishes");
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Streams(SessionStreamBatch { agent_runs, .. }))
            if matches!(
                &*agent_runs.first().expect("one worker preview").event,
                AgentRunEvent::AgentMessage { text, .. } if text == "I"
            )
    ));

    sender
        .send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            turn_id,
            ensemble_run_id: ensemble_run_id.clone(),
            agent_run_id: agent_run_id.clone(),
            event: Box::new(AgentRunEvent::Protocol {
                direction: crate::AgentProtocolDirection::AgentToClient,
                json: "token packet".to_string(),
            }),
        }))
        .await
        .expect("protocol diagnostic publishes");
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            event,
            ..
        })))
     if matches!(event.as_ref(), AgentRunEvent::Protocol { .. })));

    sender
        .send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            turn_id,
            ensemble_run_id,
            agent_run_id: agent_run_id.clone(),
            event: Box::new(AgentRunEvent::AgentMessage {
                text: "’ll inspect".to_string(),
                message_id: Some("message-1".to_string()),
            }),
        }))
        .await
        .expect("second token publishes");
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Streams(SessionStreamBatch { agent_runs, .. }))
            if matches!(
                &*agent_runs.first().expect("one worker preview").event,
                AgentRunEvent::AgentMessage { text, .. } if text == "I’ll inspect"
            )
    ));
}

#[tokio::test]
async fn unread_thought_survives_protocol_and_message_preview_burst() {
    let (sender, mut receiver) = session_event_channel(8);
    let turn_id = TurnId::new(12);
    let ensemble_run_id = EnsembleRunId::new();
    let agent_run_id = AgentRunId::new();
    sender
        .send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            turn_id,
            ensemble_run_id: ensemble_run_id.clone(),
            agent_run_id: agent_run_id.clone(),
            event: Box::new(AgentRunEvent::Thought {
                text: "private analysis".to_string(),
                message_id: Some("thought-1".to_string()),
            }),
        }))
        .await
        .expect("thought preview");
    sender
        .send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            turn_id,
            ensemble_run_id: ensemble_run_id.clone(),
            agent_run_id: agent_run_id.clone(),
            event: Box::new(AgentRunEvent::Protocol {
                direction: crate::AgentProtocolDirection::AgentToClient,
                json: "interleaved packet".to_string(),
            }),
        }))
        .await
        .expect("protocol lifecycle");
    sender
        .send(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            turn_id,
            ensemble_run_id,
            agent_run_id,
            event: Box::new(AgentRunEvent::AgentMessage {
                text: "public report".to_string(),
                message_id: Some("message-1".to_string()),
            }),
        }))
        .await
        .expect("message preview");

    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Streams(SessionStreamBatch { agent_runs, .. }))
            if matches!(
                agent_runs.as_slice(),
                [AgentRunStreamState {
                    event, ..
                }] if matches!(event.as_ref(), AgentRunEvent::Thought { text, .. } if text == "private analysis")
            )
    ));
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(SessionEvent::Ensemble(EnsembleEvent::AgentRunUpdated {
            event,
            ..
        })))
     if matches!(event.as_ref(), AgentRunEvent::Protocol { .. })));
    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Streams(SessionStreamBatch { agent_runs, .. }))
            if matches!(
                agent_runs.as_slice(),
                [AgentRunStreamState {
                    event, ..
                }] if matches!(event.as_ref(), AgentRunEvent::AgentMessage { text, .. } if text == "public report")
            )
    ));
}

#[tokio::test]
async fn unread_root_lifecycle_events_fence_older_streams() {
    let turn_id = TurnId::new(12);
    let fencing_events = [
        SessionEvent::Turn(TurnEvent::Intermediate {
            attempt_id: None,
            turn_id,
            message: Message::assistant("committed tool call"),
        }),
        SessionEvent::Turn(TurnEvent::ToolResults {
            turn_id,
            message: Message::user("tool result"),
            metadata: Vec::new(),
        }),
        SessionEvent::Turn(TurnEvent::Completed {
            attempt_id: None,
            turn_id,
            message: Message::assistant("done"),
        }),
        SessionEvent::Turn(TurnEvent::Failed {
            turn_id,
            error: "failed".to_string(),
        }),
        SessionEvent::Turn(TurnEvent::Cancelled { turn_id }),
        SessionEvent::Turn(TurnEvent::Retrying {
            call: 1,
            turn_id,
            attempt: 1,
            retrying_for: std::time::Duration::from_secs(280),
            retry_after: std::time::Duration::from_millis(500),
            error: "disconnected".to_string(),
        }),
    ];

    for event in fencing_events {
        let (sender, mut receiver) = session_event_channel(8);
        sender.stream_updated(turn_id, Message::assistant("stale preview"));
        sender.send(event.clone()).await.expect("lifecycle queues");

        assert_eq!(receiver.try_recv(), Ok(SessionUpdate::Lifecycle(event)));
        assert_eq!(
            receiver.try_recv(),
            Err(mpsc::error::TryRecvError::Empty),
            "an unread lifecycle event must discard its older preview"
        );
    }
}

#[tokio::test]
async fn a_consumed_preview_precedes_and_is_then_cleared_by_lifecycle() {
    let (sender, mut receiver) = session_event_channel(8);
    let turn_id = TurnId::new(13);
    sender.stream_updated(turn_id, Message::assistant("visible draft"));

    assert!(matches!(
        receiver.recv().await,
        Some(SessionUpdate::Streams(SessionStreamBatch {
            root: Some(SessionStreamState {
                message: Some(_),
                ..
            }),
            ..
        }))
    ));

    let committed = SessionEvent::Turn(TurnEvent::Intermediate {
        attempt_id: None,
        turn_id,
        message: Message::assistant("committed"),
    });
    sender
        .send(committed.clone())
        .await
        .expect("lifecycle queues");
    assert_eq!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(committed))
    );
}

#[tokio::test]
async fn a_post_lifecycle_preview_survives_while_the_older_preview_is_discarded() {
    let (sender, mut receiver) = session_event_channel(8);
    let turn_id = TurnId::new(14);
    sender.stream_updated(turn_id, Message::assistant("old preview"));
    let committed = SessionEvent::Turn(TurnEvent::Intermediate {
        attempt_id: None,
        turn_id,
        message: Message::assistant("tool call"),
    });
    sender
        .send(committed.clone())
        .await
        .expect("lifecycle queues");
    sender.stream_updated(turn_id, Message::assistant("new preview"));

    assert_eq!(receiver.try_recv(), Ok(SessionUpdate::Lifecycle(committed)));
    let batch = match receiver.try_recv().expect("new preview remains") {
        SessionUpdate::Streams(batch) => batch,
        update => panic!("expected streams, got {update:?}"),
    };
    assert_eq!(
        batch.root.map(|state| state.message),
        Some(Some(Message::assistant("new preview").into()))
    );
    assert_eq!(receiver.try_recv(), Err(mpsc::error::TryRecvError::Empty));
}

#[tokio::test]
async fn child_forwarding_through_the_parent_fences_an_unread_child_preview() {
    let (child_sender, mut child_receiver) = session_event_channel(8);
    let (parent_sender, mut parent_receiver) = session_event_channel(8);
    let child_id = SubtaskId::new("forwarded-child");
    let turn_id = TurnId::new(16);

    child_sender.stream_updated(turn_id, Message::assistant("child preview"));
    let child_stream = match child_receiver.recv().await.expect("child stream") {
        SessionUpdate::Streams(batch) => batch.root.expect("root child state"),
        update => panic!("expected child streams, got {update:?}"),
    };
    parent_sender.set_subtask_stream(child_id.clone(), child_stream);

    let child_commit = SessionEvent::Turn(TurnEvent::Intermediate {
        attempt_id: None,
        turn_id,
        message: Message::assistant("child commit"),
    });
    child_sender
        .send(child_commit.clone())
        .await
        .expect("child lifecycle queues");
    let forwarded = match child_receiver.recv().await.expect("child lifecycle") {
        SessionUpdate::Lifecycle(event) => SessionEvent::Subtask(SubtaskEvent::Session {
            id: child_id,
            event: Box::new(event),
        }),
        update => panic!("expected child lifecycle, got {update:?}"),
    };
    parent_sender
        .send(forwarded.clone())
        .await
        .expect("parent lifecycle queues");

    assert_eq!(
        parent_receiver.try_recv(),
        Ok(SessionUpdate::Lifecycle(forwarded))
    );
    assert_eq!(
        parent_receiver.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    );
}

#[test]
fn continuing_agent_previews_move_the_growing_text_without_copying_earlier_segments() {
    let (sender, _receiver) = session_event_channel(1);
    let agent = AgentRunId::new();
    let ensemble = EnsembleRunId::new();
    for thought in [false, true] {
        let mut text = String::with_capacity(8192);
        text.push_str("start");
        let allocation = text.as_ptr();
        let event = |text| {
            if thought {
                AgentRunEvent::Thought {
                    text,
                    message_id: Some("message".into()),
                }
            } else {
                AgentRunEvent::AgentMessage {
                    text,
                    message_id: Some("message".into()),
                }
            }
        };
        sender.agent_run_preview(TurnId::new(1), ensemble.clone(), agent.clone(), event(text));
        for sequence in 0..256 {
            sender.agent_run_preview(
                TurnId::new(2),
                ensemble.clone(),
                agent.clone(),
                event(" more".into()),
            );
            let snapshot = sender.streams.borrow();
            let key = &snapshot.active_agent_runs[&agent];
            let current = &snapshot.agent_runs[key];
            let (AgentRunEvent::AgentMessage { text, .. } | AgentRunEvent::Thought { text, .. }) =
                &*current.event
            else {
                panic!("readable preview")
            };
            assert_eq!(
                text.as_ptr(),
                allocation,
                "continuing text must not be cloned"
            );
            assert_eq!(text.len(), 5 + (sequence + 1) * 5);
            assert_eq!(
                current.turn_id,
                TurnId::new(2),
                "latest metadata replaces old metadata"
            );
        }
    }
    let snapshot = sender.streams.borrow();
    assert_eq!(
        snapshot.agent_runs.len(),
        2,
        "thought/message boundaries retain the unread prior row"
    );
    assert!(snapshot.agent_runs.values().any(|state| matches!(&*state.event, AgentRunEvent::AgentMessage { text, .. } if text == &format!("start{}", " more".repeat(256)))));
}

#[tokio::test]
async fn side_chat_turn_fences_are_independent_of_root_and_other_forks() {
    let (sender, mut receiver) = session_event_channel(8);
    let turn_id = TurnId::new(1);
    let first = SideChatId::random();
    let second = SideChatId::random();
    sender.stream_updated(turn_id, Message::assistant("root continues"));
    let state = || SessionStreamState {
        turn_id,
        revision: 0,
        message: Some(Message::assistant("side preview").into()),
        attempt: None,
    };
    sender.set_side_chat_stream(first, state());
    sender.set_side_chat_stream(second, state());
    let cancelled = SessionEvent::SideChat(SideChatEvent::Session {
        id: first,
        event: Box::new(SessionEvent::Turn(TurnEvent::Cancelled { turn_id })),
    });
    sender.send(cancelled.clone()).await.unwrap();
    assert_eq!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(cancelled))
    );
    let Some(SessionUpdate::Streams(batch)) = receiver.recv().await else {
        panic!("expected unrelated previews")
    };
    assert!(batch.root.is_some());
    assert!(batch.subtasks.is_empty());
    assert!(batch.side_chats.contains_key(&second));
    assert!(!batch.side_chats.contains_key(&first));

    sender.set_side_chat_stream(second, state());
    let failed = SessionEvent::SideChat(SideChatEvent::Failed {
        id: second,
        error: "thread stopped".into(),
    });
    sender.send(failed.clone()).await.unwrap();
    assert_eq!(
        receiver.recv().await,
        Some(SessionUpdate::Lifecycle(failed))
    );
    assert!(
        receiver.try_recv().is_err(),
        "failure must fence the stale preview"
    );

    sender.set_side_chat_stream(second, state());
    let Some(SessionUpdate::Streams(batch)) = receiver.recv().await else {
        panic!("expected a new preview after restarting the thread");
    };
    assert!(batch.side_chats.contains_key(&second));
}
