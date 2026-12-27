use super::*;

#[path = "implementation_routing_tests.rs"]
mod implementation_routing_tests;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
pub(crate) fn config(workspace: &std::path::Path, address: &str) -> Config {
    let source = format!(
        r#"
[providers.test]
base_url = "http://{address}/v1/responses"
api_key = "fixture"
supports_websockets = false
[providers.test.input_token_count]
enabled = false
[providers.test.models.fixture]
context_window_tokens = 272000
retained_user_tokens = 20000
reasoning_levels = ["medium"]
reasoning_summary_level = "detailed"
[modes]
build = {{ provider = "test", model = "fixture", reasoning_level = "medium" }}
plan = {{ provider = "test", model = "fixture", reasoning_level = "medium" }}
review = {{ provider = "test", model = "fixture", reasoning_level = "medium" }}
explore = {{ provider = "test", model = "fixture", reasoning_level = "medium" }}
builder = {{ provider = "test", model = "fixture", reasoning_level = "medium" }}
"#
    );
    zevria_host::test_support::write_fixture(&workspace.join("config.toml"), &source).unwrap()
}
pub(crate) fn until(cx: &mut TestAppContext, mut ready: impl FnMut(&mut TestAppContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        // The pump may yield after startup metadata before conversational
        // work arrives. Real Tokio time does not advance GPUI's test timers.
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        if ready(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "controller transition timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

use tokio::{
    io::{AsyncBufReadExt as _, AsyncWriteExt as _},
    sync::oneshot,
};
use zevria_foundation::SessionMode;
use zevria_foundation::message::Message;
use zevria_model::models::SessionModels;
use zevria_transcript::transcript::{TranscriptItem, TranscriptWriter, sessions_dir};

// A test can release the provider with default prose or specific wire output.
type OutputSender = oneshot::Sender<Option<Vec<serde_json::Value>>>;

struct LocalHost {
    runtime: EngineRuntime,
    address: std::net::SocketAddr,
    requests: std::sync::mpsc::Receiver<OutputSender>,
}

impl LocalHost {
    fn new() -> Self {
        let runtime = EngineRuntime::new().unwrap();
        let listener = runtime
            .0
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted, requests) = std::sync::mpsc::channel::<OutputSender>();
        runtime.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let accepted = accepted.clone();
                tokio::spawn(async move {
                    let mut stream = tokio::io::BufReader::new(stream);
                    let mut headers = String::new();
                    loop {
                        let start = headers.len();
                        if stream.read_line(&mut headers).await.unwrap() == 0 { return; }
                        if &headers[start..] == "\r\n" { break; }
                    }
                    let length: u64 = headers.lines().filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .map(|(_, value)| value.trim().parse().unwrap()).unwrap();
                    let mut request = tokio::io::AsyncReadExt::take(&mut stream, length);
                    tokio::io::copy(&mut request, &mut tokio::io::sink()).await.unwrap();
                    let (finish, release) = oneshot::channel();
                    if accepted.send(finish).is_err() { return; }
                    let Ok(output) = release.await else { return };
                    let output = output.unwrap_or_else(|| vec![serde_json::json!({
                        "type": "message", "id": "answer", "role": "assistant", "status": "completed",
                        "content": [{"type": "output_text", "text": "Work finished independently."}]
                    })]);
                    let response = serde_json::json!({
                        "type": "response.completed", "sequence_number": 2,
                        "response": {"id": "finished", "object": "response", "created_at": 0,
                        "status": "completed", "error": null, "incomplete_details": null,
                        "instructions": null, "model": "fixture", "max_output_tokens": null,
                        "usage": null, "tools": [], "output": output}
                    });
                    let body = format!("data: {response}\n\n");
                    let _ = stream.get_mut().write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                });
            }
        });
        Self {
            runtime,
            address,
            requests,
        }
    }

    fn controller(&self, workspace: &Path, cx: &mut TestAppContext) -> Entity<SessionController> {
        cx.executor().allow_parking(); // This suite deliberately uses real Tokio I/O.
        let config = config(workspace, &self.address.to_string());
        cx.update(|cx| {
            cx.set_global(self.runtime.clone());
            cx.new(|cx| SessionController::new(Ok(config), Some(workspace.to_owned()), cx))
        })
    }

    fn start_turn(
        &self,
        controller: &Entity<SessionController>,
        prompt: &str,
        cx: &mut TestAppContext,
    ) -> OutputSender {
        controller.update(cx, |this, cx| {
            this.edit_draft(prompt.into(), cx);
            this.submit(cx);
        });
        until(cx, |cx| {
            controller.read_with(cx, |this, _| this.model().root.active_turn_id().is_some())
        });
        self.requests.recv_timeout(Duration::from_secs(15)).unwrap()
    }
}

fn workspace() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    (temp, path)
}

fn live(controller: &Entity<SessionController>, cx: &mut TestAppContext) -> (SlotId, PathBuf) {
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            assert!(
                !matches!(this.phase(), Phase::Failed(_)),
                "{:?}",
                this.phase()
            );
            *this.phase() == Phase::Live
        })
    });
    controller.read_with(cx, |this, _| {
        (
            this.active_slot_id().unwrap(),
            this.model().transcript_path.clone(),
        )
    })
}

fn saved_history(
    controller: &Entity<SessionController>,
    workspace: &Path,
    title: &str,
    cx: &TestAppContext,
) -> PathBuf {
    let config = controller.read_with(cx, |this, _| this.config.clone().unwrap());
    let models = SessionModels::new(
        config.modes().build.selection(),
        config.modes().plan.selection(),
    )
    .unwrap();
    let mut writer = TranscriptWriter::create(&sessions_dir(workspace)).unwrap();
    for item in [
        TranscriptItem::SessionModels(Box::new(models)),
        TranscriptItem::SessionMode(SessionMode::Build),
        TranscriptItem::Message(Message::user(title)),
        TranscriptItem::Message(Message::assistant("Saved answer")),
    ] {
        writer.append(&item).unwrap();
    }
    writer.path().to_owned()
}

fn quit_and_wait(controller: &Entity<SessionController>, cx: &mut TestAppContext) {
    controller.update(cx, SessionController::quit);
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            this.quit_done.as_ref().is_none_or(|done| *done.borrow())
        })
    });
}

#[gpui_kit::test]
fn switching_from_running_session_keeps_it_alive_and_retires_when_left_idle(
    cx: &mut TestAppContext,
) {
    let (_temp, workspace) = workspace();
    let host = LocalHost::new();
    let controller = host.controller(&workspace, cx);
    controller.update(cx, |this, cx| this.start_initial(false, cx));
    let (a, path_a) = live(&controller, cx);
    let finish_a = host.start_turn(&controller, "First working session", cx);
    let lock_a = path_a.with_extension("jsonl.lock");
    controller.update(cx, |this, cx| {
        assert!(this.new_session(cx));
        assert!(!this.pending_quit());
    });
    let (b, _) = live(&controller, cx);
    assert_ne!(a, b);
    assert!(lock_a.is_file());
    assert!(controller.read_with(cx, |this, _| {
        this.slot(a).is_some_and(SessionSlot::has_active_work)
    }));
    let _finish_b = host.start_turn(&controller, "Second working session", cx);
    finish_a.send(None).unwrap();
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            this.slot(a)
                .is_some_and(|slot| slot.attention == SessionAttention::Completed)
        })
    });
    controller.update(cx, |this, cx| {
        assert!(this.activate_slot(a, cx));
        assert_eq!(this.active().unwrap().attention, SessionAttention::None);
        assert!(!this.active().unwrap().has_active_work());
        assert!(this.activate_slot(b, cx));
        assert!(this.slot(a).is_none());
    });
    until(cx, |cx| {
        !lock_a.exists()
            && controller.read_with(cx, |this, _| {
                this.sessions.iter().any(|session| session.path == path_a)
            })
    });
    quit_and_wait(&controller, cx);
}

#[gpui_kit::test]
fn cross_workspace_sessions_run_concurrently_and_switch_catalog(cx: &mut TestAppContext) {
    let (_a, first) = workspace();
    let (_b, second) = workspace();
    let host = LocalHost::new();
    let controller = host.controller(&first, cx);
    let earlier_a = saved_history(&controller, &first, "First catalog", cx);
    let earlier_b = saved_history(&controller, &second, "Second catalog", cx);
    controller.update(cx, |this, cx| this.start_initial(false, cx));
    let (a, _) = live(&controller, cx);
    let _finish_a = host.start_turn(&controller, "First workspace turn", cx);
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            this.sessions.iter().any(|s| s.path == earlier_a)
        })
    });
    controller.update(cx, |this, cx| {
        assert!(this.open_workspace(second.clone(), cx));
        assert!(this.sessions.is_empty());
    });
    let (b, _) = live(&controller, cx);
    let _finish_b = host.start_turn(&controller, "Second workspace turn", cx);
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            this.sessions.iter().any(|s| s.path == earlier_b)
        })
    });
    controller.update(cx, |this, cx| {
        assert_eq!(this.active_work_summary().active_sessions, 2);
        assert!(this.activate_slot(a, cx));
        assert!(this.sessions.is_empty());
        assert_eq!(this.workspace(), Some(first.as_path()));
        assert_eq!(this.slot(b).unwrap().workspace, second);
    });
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            this.sessions.len() == 1 && this.sessions[0].path == earlier_a
        })
    });
    quit_and_wait(&controller, cx);
}

#[gpui_kit::test]
fn fast_reopen_waits_for_retiring_lease_before_resuming(cx: &mut TestAppContext) {
    let (_temp, workspace) = workspace();
    let host = LocalHost::new();
    let controller = host.controller(&workspace, cx);
    let path = saved_history(&controller, &workspace, "Earlier work", cx);
    controller.update(cx, |this, cx| this.start_initial(true, cx));
    let (first, _) = live(&controller, cx);
    let reopened = controller.update(cx, |this, cx| {
        assert!(this.new_session(cx));
        assert!(
            this.retiring
                .iter()
                .any(|r| r.id == first && r.transcript_path.as_ref() == Some(&path))
        );
        let request = || SessionRequest {
            workspace: workspace.clone(),
            start: SessionStart::Resume(path.clone()),
        };
        let id = this.open_session(request(), None, true, cx).unwrap();
        assert_eq!(this.open_session(request(), None, true, cx), Some(id));
        id
    });
    let (id, reopened_path) = live(&controller, cx);
    assert_eq!(id, reopened);
    assert_eq!(reopened_path, path);
    assert!(path.with_extension("jsonl.lock").exists());
    quit_and_wait(&controller, cx);
    assert!(!path.with_extension("jsonl.lock").exists());
}

#[gpui_kit::test]
fn switching_away_from_unused_starting_session_cleans_up_without_leaking_files(
    cx: &mut TestAppContext,
) {
    let (_a, first) = workspace();
    let (_b, second) = workspace();
    let host = LocalHost::new();
    let controller = host.controller(&first, cx);
    controller.update(cx, |this, cx| {
        this.start_initial(false, cx);
        assert!(this.open_workspace(second.clone(), cx));
        assert_eq!(this.slots().len(), 1);
    });
    live(&controller, cx);
    until(cx, |cx| {
        controller.read_with(cx, |this, _| this.retiring.is_empty())
    });
    for entry in std::fs::read_dir(sessions_dir(&first))
        .into_iter()
        .flatten()
    {
        let name = entry.unwrap().file_name();
        let name = name.to_string_lossy();
        assert!(
            !name.ends_with(".jsonl") && !name.ends_with(".jsonl.lock"),
            "unused startup leaked {name}"
        );
    }
    quit_and_wait(&controller, cx);
}

#[gpui_kit::test]
fn quit_with_multiple_running_sessions_requires_confirmation_and_releases_all_leases(
    cx: &mut TestAppContext,
) {
    let (_a, first) = workspace();
    let (_b, second) = workspace();
    let host = LocalHost::new();
    let controller = host.controller(&first, cx);
    controller.update(cx, |this, cx| this.start_initial(false, cx));
    let (_, path_a) = live(&controller, cx);
    let _finish_a = host.start_turn(&controller, "First long turn", cx);
    controller.update(cx, |this, cx| {
        assert!(this.open_workspace(second.clone(), cx));
    });
    let (_, path_b) = live(&controller, cx);
    let _finish_b = host.start_turn(&controller, "Second long turn", cx);
    controller.update(cx, |this, cx| {
        // Queue both a retiring startup and the visible startup before quitting.
        assert!(this.new_session(cx));
        assert!(this.new_session(cx));
        assert_eq!(this.retiring.len(), 1);
        this.request_quit(cx);
        assert!(this.pending_quit());
        assert_eq!(this.active_work_summary().active_sessions, 2);
        this.cancel_quit(cx);
        assert!(!this.pending_quit());
        assert_eq!(this.active_work_summary().active_sessions, 2);
        assert!(
            path_a.with_extension("jsonl.lock").is_file()
                && path_b.with_extension("jsonl.lock").is_file()
        );
        this.request_quit(cx);
        this.confirm_quit(cx);
        assert!(this.is_quitting());
        assert!(this.slots().is_empty() && this.retiring.is_empty());
    });
    until(cx, |cx| {
        controller.read_with(cx, |this, _| *this.quit_done.as_ref().unwrap().borrow())
    });
    for path in [path_a, path_b] {
        assert!(path.is_file());
        assert!(!path.with_extension("jsonl.lock").exists());
    }
}

#[gpui_kit::test]
fn concurrent_same_workspace_shutdown_removes_all_lease_sidecars(cx: &mut TestAppContext) {
    let (_temp, workspace) = workspace();
    let host = LocalHost::new();
    let controller = host.controller(&workspace, cx);
    controller.update(cx, |this, cx| this.start_initial(false, cx));
    let (_, path_a) = live(&controller, cx);
    let _finish_a = host.start_turn(&controller, "Same-workspace turn 1", cx);
    controller.update(cx, |this, cx| assert!(this.new_session(cx)));
    let (_, path_b) = live(&controller, cx);
    let _finish_b = host.start_turn(&controller, "Same-workspace turn 2", cx);
    controller.update(cx, |this, cx| assert!(this.new_session(cx)));
    let (_, path_c) = live(&controller, cx);
    controller.update(cx, |this, cx| {
        this.request_quit(cx);
        assert!(this.pending_quit());
        assert_eq!(this.active_work_summary().active_sessions, 2);
        this.confirm_quit(cx);
    });
    until(cx, |cx| {
        controller.read_with(cx, |this, _| this.quit_settled())
    });
    for path in [path_a, path_b, path_c] {
        assert!(
            !path.with_extension("jsonl.lock").exists(),
            "same-workspace concurrent shutdown left sidecar for {}",
            path.display()
        );
    }
}

#[gpui_kit::test]
fn failed_plan_handoff_keeps_retry_available_without_an_active_badge(cx: &mut TestAppContext) {
    use zevria_foundation::TurnId;
    use zevria_workflow::{
        PlanArtifact, PlanHandoff, PlanId, PlanImplementationId, PlanResolution, PlanVersion,
        PlanWorkflowState,
    };

    let version = PlanVersion {
        id: PlanId::new(),
        revision: 1,
    };
    let artifact = PlanArtifact {
        version,
        title: "Test plan".into(),
        markdown: "# Test plan\n".into(),
        source_turn_id: TurnId::new(1),
    };
    let implementation_id = PlanImplementationId::new();
    let handoff = PlanHandoff::new(implementation_id, artifact.clone(), "plan-session");
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let controller = cx.update(|cx| cx.new(|cx| SessionController::fixture(tx, cx)));
    controller.update(cx, |this, cx| {
        // The fixture has no runtime configuration, so open_slot rejects the launch.
        let active = this.active_slot.unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let background = this.fixture_add_slot("/tmp/background-plan".into(), tx, cx);
        for (source, attention) in [
            (active, SessionAttention::None),
            (background, SessionAttention::Failed),
        ] {
            let slot = this.slot_mut(source).unwrap();
            slot.model
                .root
                .apply_plan_snapshot(PlanWorkflowState::Resolved {
                    artifact: artifact.clone(),
                    resolution: PlanResolution::Implemented { implementation_id },
                });
            let request = SessionRequest {
                workspace: slot.workspace.clone(),
                start: SessionStart::FromPlan {
                    handoff: handoff.clone(),
                    inherited_models: None,
                },
            };
            this.open_plan_handoff(source, request, cx);
            let slot = this.slot(source).unwrap();
            assert_eq!(
                slot.model.root.workflow.fresh_retry_version(),
                Some(version)
            );
            assert_eq!(slot.attention, attention);
        }
    });
}

#[gpui_kit::test]
fn implementation_route_reuses_live_slot_and_rejects_busy_or_wrong_mode(cx: &mut TestAppContext) {
    use zevria_foundation::ModelRole;
    use zevria_presentation::{conversation::HistoryEntry, session::OperationKind};
    use zevria_session_api::{
        ImplementationReviewFixState, ImplementationReviewRequest, TurnCommand,
    };
    use zevria_workflow::{PlanImplementationId, PlanReviewId};

    let (build_tx, _build_rx) = tokio::sync::mpsc::unbounded_channel();
    let (plan_tx, mut plan_rx) = tokio::sync::mpsc::unbounded_channel();
    let controller = cx.update(|cx| cx.new(|cx| SessionController::fixture(build_tx, cx)));
    controller.update(cx, |this, cx| {
        let build = this.active_slot.unwrap();
        let target_path: PathBuf = "/tmp/plan.jsonl".into();
        let plan = this.fixture_add_slot("/tmp".into(), plan_tx, cx);
        let request = ImplementationReviewRequest {
            plan_session_id: "plan".into(), plan_transcript_path: target_path.clone(),
            implementation_id: PlanImplementationId::new(),
            build_session_id: "build".into(),
            latest_fix: Some(ImplementationReviewFixState::Incomplete { review_id: PlanReviewId::new() }),
        };
        this.slot_mut(plan).unwrap().model.transcript_path = target_path;
        this.route_implementation_review(build, request.clone(), cx);
        assert_eq!(this.active_slot, Some(build));
        assert!(plan_rx.try_recv().is_err());
        let target = &mut this.slot_mut(plan).unwrap().model.root;
        assert_eq!(target.next_mode(), SessionMode::Build);
        target.apply_selected_mode(SessionMode::Plan);
        assert!(target.begin_operation(OperationKind::Submit, SessionMode::Plan, ModelRole::Plan));
        this.route_implementation_review(build, request.clone(), cx);
        assert_eq!(this.active_slot, Some(build));
        assert!(plan_rx.try_recv().is_err());
        let notices = this.slot(build).unwrap().model.root.conversation.history();
        assert!(notices.iter().any(|entry| matches!(entry, HistoryEntry::Error(error) if error.contains("is in Build mode"))));
        assert!(notices.iter().any(|entry| matches!(entry, HistoryEntry::Error(error) if error.contains("busy"))));

        this.slot_mut(plan).unwrap().model.root.disconnected();
        this.route_implementation_review(build, request.clone(), cx);
        assert_eq!(this.active_slot, Some(plan));
        assert_eq!(this.model().root.session.operation_kind(), Some(OperationKind::AuthoritativeImplementationReview));
        assert_eq!(plan_rx.try_recv().unwrap(), SessionCommand::Turn(TurnCommand::ReviewImplementation {
            implementation_id: request.implementation_id,
            build_session_id: request.build_session_id.clone(),
            latest_fix: request.latest_fix.clone(),
        }));
        assert_eq!(this.slots.iter().filter(|slot| slot.matches_transcript(&request.plan_transcript_path)).count(), 1);
    });
}

#[gpui_kit::test]
fn opening_plan_handoff_work_clears_on_terminal_events_without_duplicate_errors(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::TurnId;
    use zevria_presentation::conversation::HistoryEntry;
    use zevria_session_api::{SessionEvent, TurnEvent};

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let controller = cx.update(|cx| cx.new(|cx| SessionController::fixture(tx, cx)));
    let error_count = |slot: &SessionSlot| {
        slot.model
            .root
            .conversation
            .history()
            .iter()
            .filter(|entry| matches!(entry, HistoryEntry::Error(_)))
            .count()
    };

    let begin_handoff = |slot: &mut SessionSlot| {
        assert!(slot.model.root.begin_operation(
            zevria_presentation::session::OperationKind::AuthoritativePlanHandoff,
            SessionMode::Build,
            zevria_foundation::ModelRole::Build,
        ));
    };
    // Rejection before HandoffStarted is owned by the pending root operation.
    controller.update(cx, |c, cx| {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let bg = c.fixture_add_slot("/tmp/bg-reject".into(), tx, cx);
        begin_handoff(c.slot_mut(bg).unwrap());
        assert!(c.slot(bg).unwrap().has_active_work());
        c.fixture_event_for(
            bg,
            SessionEvent::Turn(TurnEvent::Rejected {
                turn_id: TurnId::new(1),
                error: "handoff rejected".into(),
            }),
            cx,
        );
        let slot = c.slot(bg).unwrap();
        assert!(!slot.has_active_work());
        assert_eq!(slot.attention, SessionAttention::Failed);
        assert_eq!(error_count(slot), 1);
    });

    // An idle barrier cannot steal the pending operation's actual terminal event.
    controller.update(cx, |c, cx| {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let bg = c.fixture_add_slot("/tmp/bg-settle".into(), tx, cx);
        begin_handoff(c.slot_mut(bg).unwrap());
        c.fixture_event_for(bg, SessionEvent::EngineIdle, cx);
        assert!(c.slot(bg).unwrap().has_active_work());
        c.fixture_event_for(
            bg,
            SessionEvent::Turn(TurnEvent::Cancelled {
                turn_id: TurnId::new(2),
            }),
            cx,
        );
        let slot = c.slot(bg).unwrap();
        assert!(!slot.has_active_work());
        assert_eq!(slot.attention, SessionAttention::Completed);
        assert_eq!(error_count(slot), 1);
    });

    // A locally submitted prompt still reports only one error.
    controller.update(cx, |c, cx| {
        c.edit_draft("User prompt".into(), cx);
        c.submit(cx);
        c.fixture_event(
            SessionEvent::Turn(TurnEvent::Rejected {
                turn_id: TurnId::new(3),
                error: "single rejection".into(),
            }),
            cx,
        );
        let active = c.active().unwrap();
        assert!(!active.has_active_work());
        assert_eq!(error_count(active), 1);
    });
}
