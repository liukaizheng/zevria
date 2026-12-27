use super::*;
use zevria_foundation::{
    CommandJobMode, CommandJobNoticeKind, CommandJobStatus, TerminationOrigin,
};
use zevria_session_api::{
    CommandControl, CommandControlAction, CommandControlResult, CommandJobLimits, CommandJobs,
    CommandStream, JobHandle,
};
use zevria_session_api::{JobEvent, TurnEvent};

fn jobs() -> CommandJobs {
    CommandJobs::new(
        CommandJobLimits {
            max_running_background: 8,
            retained_finished: 8,
            capture_bytes: 256 * 1024,
            foreground_timeout: Duration::from_secs(30),
            background_timeout: None,
        },
        None,
    )
}
fn job_engine<P: ModelProvider>(
    provider: P,
    transcript: TranscriptWriter,
    jobs: &CommandJobs,
    limit: u32,
) -> SessionEngine<P> {
    let mut policies = test_policies();
    policies.policy_mut(SessionMode::Plan).allowed_tool_names = Some(vec![
        "command_status".into(),
        "echo".into(),
        "create_plan".into(),
        "submit_plan".into(),
        "update_plan".into(),
        "read_plan".into(),
    ]);
    SessionEngine::new(
        provider,
        RegistryBuilder::new()
            .tool(EchoTool {
                calls: Arc::default(),
            })
            .tool(CreatePlanStubTool)
            .tool(UpdatePlanStubTool)
            .tool(ReadPlanStubTool)
            .tool(SubmitPlanStubTool)
            .build(),
        policies,
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_command_jobs(jobs.clone())
    .with_job_continuations(limit)
    .with_subtask_concurrency(2)
    .with_mode_management()
    .with_idle_notifications()
}
async fn job(jobs: &CommandJobs, origin: u64, output: &[u8]) -> JobHandle {
    let job = jobs
        .register(
            "synthetic background".into(),
            None,
            CommandJobMode::Background,
            Some(TurnId::new(origin)),
        )
        .await
        .unwrap();
    job.append(CommandStream::Stdout, output);
    job
}
async fn finish(job: &JobHandle) {
    job.finish(CommandJobStatus::Exited {
        code: Some(1),
        success: false,
        signal: None,
    })
    .await;
}
fn continue_jobs(mode: SessionMode) -> SessionCommand {
    SessionCommand::Turn(TurnCommand::ContinueAfterJobs { mode })
}
fn notice_in(request: &CapturedRequest) -> String {
    request
        .input
        .iter()
        .filter_map(|i| i.as_borrowed().message_ref().cloned())
        .map(|m| serde_json::to_string(&m).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn job_updates_rearm_compaction_but_continuation_inputs_do_not() {
    let jobs = jobs();
    let job = job(&jobs, 1, b"output").await;
    finish(&job).await;
    let mut context = ContextAccounting::default();
    let mut history = vec![saved_checkpoint()];
    context.recompute_arming(&history);
    for kind in [
        CommandJobNoticeKind::Continuation,
        CommandJobNoticeKind::Update,
    ] {
        let notice = zevria_foundation::CommandJobNotice::new(
            kind,
            vec![job.snapshot()],
            vec![],
            "finished".into(),
        );
        let item = TranscriptItem::CommandJobNotice(Box::new(notice));
        context.on_committed(std::slice::from_ref(&item), |_| true);
        history.push(item);
        let mut restored = ContextAccounting::default();
        restored.recompute_arming(&history);
        for state in [&context, &restored] {
            assert_eq!(
                state.is_armed(ModelRole::Build),
                kind == CommandJobNoticeKind::Update
            );
        }
    }
}

#[tokio::test]
async fn listed_job_with_detached_output_still_delivers_its_note_and_unread_output() {
    let (_directory, transcript) = test_transcript();
    let path = transcript.path().to_path_buf();
    let jobs = jobs();
    let completed = job(&jobs, 1, b"probe-output-line").await;
    completed.mark_output_detached();
    finish(&completed).await;
    assert!(jobs.prepare_listing(&completed.snapshot().id).is_none());
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, &jobs, 3);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(engine, [submit("receive result")], events, receiver);
    let next = run.call(&mut calls).await;
    let notice = run
        .lifecycle
        .iter()
        .find_map(|event| match event {
            SessionEvent::Job(JobEvent::Reported { notice, .. }) => Some(notice),
            _ => None,
        })
        .expect("listed completion was not delivered");
    assert_eq!(
        notice.text(),
        format!(
            "Command job update: these background jobs finished.\n\n{}\nnote: {}\n<stdout>\nprobe-output-line\n</stdout>",
            zevria_session_api::command_render::job_line(&completed.snapshot()),
            zevria_session_api::command_render::DETACHED_OUTPUT_NOTE,
        )
    );
    let expected = notice.text().to_owned();
    assert!(notice_in(&next.request).contains("probe-output-line"));
    assert!(jobs.pending_completions().is_empty());
    answer(next, "done");
    run.completed(TurnId::new(1)).await;
    run.shutdown().await;
    assert!(
        zevria_transcript::load(&path)
            .unwrap()
            .iter()
            .any(|item| matches!(
                item, TranscriptItem::CommandJobNotice(notice) if notice.text() == expected
            ))
    );
}

#[tokio::test]
async fn dispatch_boundary_delivers_once_after_complete_tool_batch_with_static_prefix() {
    let (_directory, transcript) = test_transcript();
    let path = transcript.path().to_path_buf();
    let jobs = jobs();
    let job = job(&jobs, 1, b"boundary-output").await;
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, &jobs, 3);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(engine, [submit("work")], events, receiver);
    let first = run.call(&mut calls).await;
    let first_request = first.request.clone();
    finish(&job).await;
    first
        .response
        .send(Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![tool_call(
                "echo-1",
                "tool-batch",
            )]),
        )))
        .unwrap();
    let second = run.call(&mut calls).await;
    assert!(notice_in(&second.request).contains("boundary-output"));
    assert!(second.request.input.starts_with(&first_request.input));
    assert_eq!(second.request.instructions, first_request.instructions);
    assert_eq!(
        second.request.allowed_tool_names,
        first_request.allowed_tool_names
    );
    assert!(jobs.take_unread(&job.snapshot().id).unwrap().0.is_empty());
    assert!(run.lifecycle.iter().any(|e| matches!(e, SessionEvent::Job(JobEvent::Reported { notice, .. }) if notice.kind() == CommandJobNoticeKind::Update)));
    answer(second, "done");
    run.completed(TurnId::new(1)).await;
    run.shutdown().await;
    let items = zevria_transcript::load(&path).unwrap();
    let index = items
        .iter()
        .position(|i| matches!(i, TranscriptItem::CommandJobNotice(_)))
        .unwrap();
    assert!(matches!(
        items[index - 1],
        TranscriptItem::ToolResults { .. }
    ));
    assert_eq!(
        items
            .iter()
            .filter(|i| matches!(i, TranscriptItem::CommandJobNotice(_)))
            .count(),
        1
    );
}

#[tokio::test]
async fn idle_completion_advertises_then_continues_as_a_standard_append_only_request() {
    let (_directory, transcript) = test_transcript();
    let path = transcript.path().to_path_buf();
    let jobs = jobs();
    let job = job(&jobs, 1, b"idle-output").await;
    let (provider, mut calls) = GatedProvider::new();
    let mut engine = job_engine(provider, transcript, &jobs, 3);
    engine
        .policies
        .policy_mut(SessionMode::Build)
        .file_mutation_scope = zevria_foundation::FileMutationScope::ProcessFilesystem;
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(engine, [submit("start")], events, receiver);
    let first = run.call(&mut calls).await;
    let previous = first.request.clone();
    answer(first, "waiting on job");
    run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
    finish(&job).await;
    run.until(|e| {
        matches!(
            e,
            SessionEvent::Job(JobEvent::ContinuationChanged {
                mode: Some(SessionMode::Build)
            })
        )
    })
    .await;
    assert!(
        calls.try_recv().is_err(),
        "the engine never starts unsolicited work"
    );
    run.send(continue_jobs(SessionMode::Build));
    let resumed = run.call(&mut calls).await;
    assert!(!resumed.turn.build_subtasks);
    assert!(has_external_mutation_notice(&resumed.request.input));
    assert!(resumed.request.input.starts_with(&previous.input));
    assert_eq!(resumed.request.instructions, previous.instructions);
    assert_eq!(
        resumed.request.allowed_tool_names,
        previous.allowed_tool_names
    );
    assert!(
        matches!(resumed.request.input.last().unwrap().as_borrowed(), ModelRequestItem::RequestInstruction(d) if d.request.behavior == zevria_foundation::RequestBehavior::Standard)
    );
    assert!(notice_in(&resumed.request).contains("no new user message was sent"));
    assert!(notice_in(&resumed.request).contains("idle-output"));
    assert!(
        run.lifecycle
            .iter()
            .any(|e| matches!(e, SessionEvent::Job(JobEvent::ContinuationStarted { .. })))
    );
    answer(resumed, "job failed");
    run.completed(TurnId::new(2)).await;
    run.shutdown().await;
    let items = zevria_transcript::load(&path).unwrap();
    let index = items
        .iter()
        .position(|i| matches!(i, TranscriptItem::CommandJobNotice(_)))
        .unwrap();
    assert!(matches!(
        items[index + 1],
        TranscriptItem::RequestDirective(_)
    ));
}

fn inspect_jobs(id: &str) -> SessionCommand {
    SessionCommand::Control(ControlCommand::Command(CommandControl {
        request_id: id.into(),
        action: CommandControlAction::Inspect { id: None },
    }))
}

fn list_skills(id: &str) -> SessionCommand {
    SessionCommand::Manage(ManagementCommand::Skills {
        request_id: id.into(),
        request: SkillManagementRequest::List {
            query: String::new(),
        },
    })
}

fn query_reply(event: &SessionEvent) -> Option<&str> {
    match event {
        SessionEvent::Job(JobEvent::ControlResult { request_id, result }) => {
            assert!(matches!(
                result.as_ref(),
                CommandControlResult::Inspected(_)
            ));
            Some(request_id)
        }
        SessionEvent::Manage(ManagementEvent::SkillsResult { request_id, result }) => {
            assert!(matches!(
                result.as_ref(),
                SkillManagementResult::View { .. }
            ));
            Some(request_id)
        }
        SessionEvent::Manage(ManagementEvent::McpResult { request_id, result }) => {
            // This engine has no MCP service; the query still gets its normal reply.
            assert!(
                matches!(result.as_ref(), zevria_foundation::McpManagementResult::Error { code, .. } if code == "inactive")
            );
            Some(request_id)
        }
        _ => None,
    }
}

fn build_offer(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::Job(JobEvent::ContinuationChanged {
            mode: Some(SessionMode::Build)
        })
    )
}

fn assert_rejection(events: &[SessionEvent], turn: u64, reason: &str) {
    let mut rejected = events.iter().filter_map(|event| match event {
        SessionEvent::Turn(TurnEvent::Rejected { turn_id, error }) => Some((*turn_id, error)),
        _ => None,
    });
    let (id, error) = rejected.next().expect("continuation rejected");
    assert_eq!(id, TurnId::new(turn));
    assert!(error.starts_with(reason), "{error}");
    assert!(rejected.next().is_none());
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SessionEvent::Job(JobEvent::ContinuationStarted { .. })))
    );
}

async fn first_offer(
    transcript: TranscriptWriter,
    jobs: &CommandJobs,
    first_job: &JobHandle,
) -> (
    RunningSession,
    mpsc::UnboundedReceiver<GatedCall>,
    CapturedRequest,
) {
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, jobs, 3);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(engine, [submit("start")], events, receiver);
    let first = run.call(&mut calls).await;
    let previous = first.request.clone();
    answer(first, "waiting on jobs");
    run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
    finish(first_job).await;
    run.until(build_offer).await;
    (run, calls, previous)
}

#[tokio::test]
async fn continuation_queries_preserve_both_jobs_and_the_request_prefix() {
    let resume = || continue_jobs(SessionMode::Build);
    for (commands, mut replies) in [
        (vec![resume()], vec![]),
        (vec![inspect_jobs("before"), resume()], vec!["before"]),
        (vec![list_skills("before"), resume()], vec!["before"]),
        (vec![resume(), inspect_jobs("after")], vec!["after"]),
        (vec![resume(), list_skills("skills")], vec!["skills"]),
        (
            vec![
                resume(),
                inspect_jobs("jobs"),
                list_skills("list"),
                SessionCommand::Manage(ManagementCommand::Mcp {
                    request_id: "mcp".into(),
                    request: zevria_foundation::McpManagementRequest::List,
                }),
            ],
            vec!["jobs", "list", "mcp"],
        ),
    ] {
        let (_directory, transcript) = test_transcript();
        let jobs = jobs();
        let a = job(&jobs, 1, b"output-A").await;
        let b = job(&jobs, 1, b"output-B").await;
        let (mut run, mut calls, previous) = first_offer(transcript, &jobs, &a).await;
        assert_eq!(
            jobs.pending_completions()[0].peek_unread().0.head,
            "output-A"
        );
        // On the current-thread runtime this entire batch precedes dispatch.
        for command in commands {
            run.send(command);
        }
        let admission = run
            .until(|e| {
                matches!(
                    e,
                    SessionEvent::Job(JobEvent::ContinuationStarted { .. })
                        | SessionEvent::Turn(TurnEvent::Rejected { .. })
                )
            })
            .await;
        assert!(
            matches!(
                admission,
                SessionEvent::Job(JobEvent::ContinuationStarted { .. })
            ),
            "{replies:?}: {admission:?}"
        );
        let resumed = run.call(&mut calls).await;
        assert_eq!(resumed.turn.id, TurnId::new(2));
        assert!(resumed.request.input.starts_with(&previous.input));
        assert_eq!(resumed.request.instructions, previous.instructions);
        assert_eq!(
            resumed.request.allowed_tool_names,
            previous.allowed_tool_names
        );
        assert!(notice_in(&resumed.request).contains("output-A"));
        assert!(jobs.take_unread(&a.snapshot().id).unwrap().0.is_empty());
        run.send(inspect_jobs("active"));
        run.until(|e| query_reply(e) == Some("active")).await;
        replies.push("active");
        answer(resumed, "handled A");
        run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;

        finish(&b).await;
        run.until(build_offer).await;
        assert!(calls.try_recv().is_err());
        run.send(submit("check both"));
        let next = run.call(&mut calls).await;
        assert_eq!(next.turn.id, TurnId::new(3));
        let input = notice_in(&next.request);
        for text in ["check both", "output-A", "output-B"] {
            assert_eq!(input.matches(text).count(), 1, "{input}");
        }
        assert!(jobs.take_unread(&b.snapshot().id).unwrap().0.is_empty());
        answer(next, "done");
        run.completed(TurnId::new(3)).await;
        let events = run.shutdown().await;
        assert_eq!(
            events.iter().filter_map(query_reply).collect::<Vec<_>>(),
            replies
        );
        assert_eq!(events.iter().filter(|e| build_offer(e)).count(), 2);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, SessionEvent::Job(JobEvent::ContinuationStarted { .. })))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn continuation_yields_to_user_work_even_behind_queries() {
    for (commands, replies) in [
        (vec![submit("interrupt")], vec![]),
        (
            vec![inspect_jobs("before"), submit("interrupt")],
            vec!["before"],
        ),
        (
            vec![
                inspect_jobs("one"),
                list_skills("two"),
                submit("interrupt"),
                inspect_jobs("three"),
            ],
            vec!["one", "two", "three"],
        ),
    ] {
        let (_directory, transcript) = test_transcript();
        let jobs = jobs();
        let a = job(&jobs, 1, b"output-A").await;
        let b = job(&jobs, 1, b"output-B").await;
        let (mut run, mut calls, _) = first_offer(transcript, &jobs, &a).await;
        run.send(continue_jobs(SessionMode::Build));
        for command in commands {
            run.send(command);
        }
        let user = run.call(&mut calls).await;
        assert_eq!(user.turn.id, TurnId::new(3));
        assert!(notice_in(&user.request).contains("interrupt"));
        assert!(!notice_in(&user.request).contains("output-A"));
        answer(user, "handled user work");
        run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
        finish(&b).await;
        run.idle_fence("after-b").await;
        run.send(submit("check both"));
        let next = run.call(&mut calls).await;
        assert_eq!(next.turn.id, TurnId::new(4));
        let input = notice_in(&next.request);
        assert!(input.contains("Command job update:"));
        for (job, text) in [(&a, "output-A"), (&b, "output-B")] {
            assert!(!input.contains(text));
            assert_eq!(jobs.take_unread(&job.snapshot().id).unwrap().0.head, text);
        }
        answer(next, "done");
        run.completed(TurnId::new(4)).await;
        let events = run.shutdown().await;
        assert_eq!(
            events.iter().filter_map(query_reply).collect::<Vec<_>>(),
            [replies, vec!["after-b"]].concat()
        );
        assert_eq!(events.iter().filter(|e| build_offer(e)).count(), 1);
        assert_rejection(&events, 2, "newer queued work");
    }
}

#[tokio::test]
async fn already_queued_turn_preempts_continuation_without_an_intermediate_idle() {
    let (_directory, transcript) = test_transcript();
    let jobs = jobs();
    let completed = job(&jobs, 1, b"queued-output").await;
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, &jobs, 3);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(engine, [submit("start")], events, receiver);
    let first = run.call(&mut calls).await;
    run.send(continue_jobs(SessionMode::Build));
    run.send(submit("already queued"));
    run.idle_fence("both-queued").await;
    finish(&completed).await;
    answer(first, "done");
    let user = run.call(&mut calls).await;
    assert_eq!(user.turn.id, TurnId::new(3));
    assert!(notice_in(&user.request).contains("already queued"));
    assert!(!notice_in(&user.request).contains("queued-output"));
    assert!(!run.lifecycle.contains(&SessionEvent::EngineIdle));
    answer(user, "done");
    run.completed(TurnId::new(3)).await;
    assert_rejection(&run.shutdown().await, 2, "newer queued work");
}

#[tokio::test]
async fn queries_do_not_hide_cancellation_or_management_changes() {
    for command in [
        SessionCommand::Control(ControlCommand::CancelTurn { turn_id: None }),
        SessionCommand::Manage(ManagementCommand::SetMode {
            request_id: "change".into(),
            mode: SessionMode::Plan,
        }),
        SessionCommand::Manage(ManagementCommand::Models {
            request_id: "change".into(),
            request: ModelManagementRequest::Select {
                scope: Scope::SessionOnly,
                mode: SessionMode::Build,
                target: zevria_model::models::ModelSelection::new(
                    test_profile(),
                    zevria_foundation::ReasoningLevel::Medium,
                ),
                revision: "test".into(),
            },
        }),
        SessionCommand::Manage(ManagementCommand::Skills {
            request_id: "change".into(),
            request: SkillManagementRequest::Reload {
                expected_revision: "test".into(),
            },
        }),
        SessionCommand::Manage(ManagementCommand::Mcp {
            request_id: "change".into(),
            request: zevria_foundation::McpManagementRequest::Reload,
        }),
    ] {
        let (_directory, transcript) = test_transcript();
        let jobs = jobs();
        let a = job(&jobs, 1, b"output-A").await;
        let b = job(&jobs, 1, b"output-B").await;
        let (mut run, mut calls, _) = first_offer(transcript, &jobs, &a).await;
        let management = matches!(command, SessionCommand::Manage(_));
        run.send(continue_jobs(SessionMode::Build));
        run.send(inspect_jobs("one"));
        run.send(list_skills("two"));
        run.send(command);
        run.idle_fence("after").await;
        finish(&b).await;
        run.idle_fence("after-b").await;
        let events = run.shutdown().await;
        assert_rejection(&events, 2, "newer queued work");
        assert!(calls.try_recv().is_err());
        assert_eq!(events.iter().filter(|e| build_offer(e)).count(), 1);
        let replies: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::Job(JobEvent::ControlResult { request_id, .. })
                | SessionEvent::Manage(
                    ManagementEvent::SkillsResult { request_id, .. }
                    | ManagementEvent::ModeResult { request_id, .. }
                    | ManagementEvent::ModelsResult { request_id, .. }
                    | ManagementEvent::McpResult { request_id, .. },
                ) => Some(request_id.as_str()),
                _ => None,
            })
            .collect();
        if management {
            assert_eq!(replies, ["one", "two", "change", "after", "after-b"]);
        } else {
            assert_eq!(replies, ["one", "two", "after", "after-b"]);
        }
        let pending = jobs.pending_completions();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].peek_unread().0.head, "output-A");
        assert_eq!(pending[1].peek_unread().0.head, "output-B");
    }
}

#[tokio::test]
async fn shutdown_and_disconnect_behind_queries_never_start_a_continuation() {
    for disconnect in [false, true] {
        let (_directory, transcript) = test_transcript();
        let jobs = jobs();
        let a = job(&jobs, 1, b"unread").await;
        let (mut run, mut calls, _) = first_offer(transcript, &jobs, &a).await;
        run.send(continue_jobs(SessionMode::Build));
        run.send(inspect_jobs("one"));
        run.send(list_skills("two"));
        if disconnect {
            drop(run.commands.take());
        } else {
            run.send(SessionCommand::Control(ControlCommand::Shutdown));
        }
        let events = run.finish().await;
        assert_rejection(&events, 2, "newer queued work");
        assert!(calls.try_recv().is_err());
        assert_eq!(
            events.iter().filter_map(query_reply).collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_eq!(jobs.pending_completions()[0].peek_unread().0.head, "unread");
    }
}

#[tokio::test]
async fn buffered_queries_do_not_bypass_continuation_eligibility_or_commit() {
    for (limit, mode, block_commit) in [
        (1, SessionMode::Build, false), // exhausted by the first continuation
        (2, SessionMode::Plan, false),  // stale mode
        (2, SessionMode::Build, true),  // eligible, but cannot commit
    ] {
        let (_directory, transcript) = test_transcript();
        let path = transcript.path().to_path_buf();
        let jobs = jobs();
        let initial = job(&jobs, 0, b"initial").await;
        finish(&initial).await;
        let (provider, mut calls) = GatedProvider::new();
        let engine = job_engine(provider, transcript, &jobs, limit);
        let (events, receiver) = session_event_channel(64);
        let mut run = RunningSession::start(
            engine,
            [continue_jobs(SessionMode::Build)],
            events,
            receiver,
        );
        answer(run.call(&mut calls).await, "first continuation");
        run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
        let boundary = run.lifecycle.len();
        let original = zevria_transcript::load(&path).unwrap();
        let completed = job(&jobs, 1, b"uncommitted").await;
        finish(&completed).await;
        let blocker = block_commit.then(|| TranscriptRewriteBlocker::new(&path).unwrap());
        run.send(continue_jobs(mode));
        run.send(inspect_jobs("check"));
        run.send(list_skills("list"));
        run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
        let reason = if let Some(mut blocker) = blocker {
            blocker.restore().unwrap();
            "failed to persist the background job continuation"
        } else {
            "background job continuation is no longer eligible"
        };
        let events = run.shutdown().await;
        assert_rejection(&events[boundary..], 2, reason);
        assert!(calls.try_recv().is_err());
        assert_eq!(
            events.iter().filter_map(query_reply).collect::<Vec<_>>(),
            ["check", "list"]
        );
        assert_eq!(
            jobs.pending_completions()[0].peek_unread().0.head,
            "uncommitted"
        );
        assert_eq!(zevria_transcript::load(&path).unwrap(), original);
    }
}

#[tokio::test]
async fn cancelled_and_failed_origins_are_passive_status_only_and_keep_output_unread() {
    for cancelled in [true, false] {
        let (_directory, transcript) = test_transcript();
        let jobs = jobs();
        let job = job(&jobs, 1, b"abandoned-output").await;
        let (provider, mut calls) = GatedProvider::new();
        let engine = job_engine(provider, transcript, &jobs, 3);
        let (events, receiver) = session_event_channel(64);
        let mut run = RunningSession::start(engine, [submit("old work")], events, receiver);
        let first = run.call(&mut calls).await;
        if cancelled {
            run.send(SessionCommand::Control(ControlCommand::CancelTurn {
                turn_id: None,
            }));
            run.until(|e| matches!(e, SessionEvent::Turn(TurnEvent::Cancelled { .. })))
                .await;
        } else {
            first
                .response
                .send(Err(anyhow::anyhow!("provider failed")))
                .unwrap();
            run.until(|e| matches!(e, SessionEvent::Turn(TurnEvent::Failed { .. })))
                .await;
        }
        run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
        finish(&job).await;
        run.idle_fence("after-finish").await;
        assert!(!run.lifecycle.iter().any(|e| matches!(
            e,
            SessionEvent::Job(JobEvent::ContinuationChanged { mode: Some(_) })
        )));
        run.send(submit("new work"));
        let next = run.call(&mut calls).await;
        let input = notice_in(&next.request);
        assert!(input.contains("Command job update:"));
        assert!(!input.contains("abandoned-output"));
        assert_eq!(
            jobs.take_unread(&job.snapshot().id).unwrap().0.head,
            "abandoned-output"
        );
        answer(next, "new work done");
        run.completed(TurnId::new(2)).await;
        run.shutdown().await;
    }
}

#[tokio::test]
async fn user_termination_does_not_offer_and_delivers_only_status() {
    let (_directory, transcript) = test_transcript();
    let jobs = jobs();
    let stopped = job(&jobs, 0, b"stopped-output").await;
    stopped
        .finish(CommandJobStatus::Terminated {
            origin: TerminationOrigin::User,
        })
        .await;
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, &jobs, 3);
    assert_eq!(engine.continuation_offer(), None);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(engine, [submit("next")], events, receiver);
    let next = run.call(&mut calls).await;
    assert!(notice_in(&next.request).contains("terminated by the user"));
    assert!(!notice_in(&next.request).contains("stopped-output"));
    answer(next, "done");
    run.completed(TurnId::new(1)).await;
    run.shutdown().await;
}

#[tokio::test]
async fn plan_job_results_are_not_sent_through_fresh_implementation_approval() {
    let (_directory, transcript) = test_transcript();
    let jobs = jobs();
    let completed = job(&jobs, 0, b"plan-held-output").await;
    finish(&completed).await;
    let (artifact, items) = ready_plan_fixture();
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, &jobs, 3)
        .with_transcript_items(items)
        .unwrap();
    assert_eq!(engine.continuation_offer(), None);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(engine, [], events, receiver);
    run.idle_fence("ready").await;
    assert_eq!(jobs.pending_completions().len(), 1);
    assert!(!run.lifecycle.iter().any(|e| matches!(
        e,
        SessionEvent::Job(JobEvent::Reported { .. })
            | SessionEvent::Job(JobEvent::ContinuationChanged { mode: Some(_) })
    )));
    run.send(SessionCommand::Turn(TurnCommand::ResolvePlan {
        expected: artifact.version,
        decision: PlanDecision::Implement,
    }));
    run.idle_fence("approved").await;
    assert!(
        calls.try_recv().is_err(),
        "approval must not dispatch a model request in the Plan session"
    );
    assert_eq!(jobs.pending_completions().len(), 1);
    assert!(run.lifecycle.iter().any(|event| matches!(
        event,
        SessionEvent::Plan(zevria_session_api::PlanEvent::FreshHandoffRequested { .. })
    )));
    run.shutdown().await;
}

#[tokio::test]
async fn mode_selection_cannot_implicitly_change_plan_workflow() {
    for phase in ["planning", "idle", "published"] {
        let (_directory, transcript) = test_transcript();
        let jobs = jobs();
        let completed = job(&jobs, 0, b"mode-output").await;
        finish(&completed).await;
        let (provider, _) = GatedProvider::new();
        let mut engine = job_engine(provider, transcript, &jobs, 3);
        match phase {
            "planning" => {
                engine
                    .commit(TranscriptItem::Plan(Box::new(PlanRecord::Started {
                        id: PlanId::new(),
                    })))
                    .unwrap();
            }
            "published" => {
                let (artifact, _) = ready_plan_fixture();
                engine = engine
                    .with_fixture(super::mode::published_history(&artifact))
                    .unwrap();
            }
            _ => {}
        }
        let mode = if phase == "planning" {
            SessionMode::Build
        } else {
            SessionMode::Plan
        };
        let (events, mut receiver) = session_event_channel(32);
        engine
            .handle_command(
                SessionCommand::Manage(ManagementCommand::SetMode {
                    request_id: "mode".into(),
                    mode,
                }),
                &events,
            )
            .await
            .unwrap();
        assert_eq!(engine.continuation_offer(), None);
        assert!(
            !collect_events(&mut receiver).await.iter().any(|e| matches!(
                e,
                SessionEvent::Job(JobEvent::ContinuationChanged { mode: Some(_) })
            ))
        );
    }
}

#[tokio::test]
async fn cap_resets_on_user_work_and_stale_rejection_loses_no_completion() {
    let (_directory, transcript) = test_transcript();
    let jobs = jobs();
    let completed = job(&jobs, 0, b"first").await;
    finish(&completed).await;
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, &jobs, 1);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(
        engine,
        [continue_jobs(SessionMode::Build)],
        events,
        receiver,
    );
    let first = run.call(&mut calls).await;
    answer(first, "done");
    run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
    let second_job = job(&jobs, 1, b"second").await;
    finish(&second_job).await;
    run.idle_fence("cap").await;
    assert!(
        !run.lifecycle
            .iter()
            .rev()
            .take_while(|e| !matches!(e, SessionEvent::EngineIdle))
            .any(|e| matches!(
                e,
                SessionEvent::Job(JobEvent::ContinuationChanged { mode: Some(_) })
            ))
    );
    run.send(submit("user reset"));
    let user = run.call(&mut calls).await;
    assert!(notice_in(&user.request).contains("second"));
    let third_job = job(&jobs, 2, b"third").await;
    finish(&third_job).await;
    answer(user, "done again");
    run.until(|e| {
        matches!(
            e,
            SessionEvent::Job(JobEvent::ContinuationChanged {
                mode: Some(SessionMode::Build)
            })
        )
    })
    .await;
    run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
    run.send(continue_jobs(SessionMode::Plan));
    run.until(|e| matches!(e, SessionEvent::Turn(TurnEvent::Rejected { .. })))
        .await;
    run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
    assert_eq!(jobs.pending_completions().len(), 1);
    run.send(submit("after stale"));
    let next = run.call(&mut calls).await;
    assert!(!notice_in(&next.request).contains("<stdout>\\nthird"));
    assert_eq!(
        jobs.take_unread(&third_job.snapshot().id).unwrap().0.head,
        "third"
    );
    answer(next, "done");
    run.completed(TurnId::new(4)).await;
    run.shutdown().await;
}

#[tokio::test]
async fn accepted_edit_unfollows_older_jobs_and_rejected_continuation_does_not_commit() {
    let (_directory, transcript) = test_transcript();
    let jobs = jobs();
    let old = job(&jobs, 1, b"edit-abandoned-output").await;
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, &jobs, 3);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(engine, [submit("old prompt")], events, receiver);
    let first = run.call(&mut calls).await;
    answer(first, "old answer");
    run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
    finish(&old).await;
    run.send(SessionCommand::Turn(TurnCommand::EditTranscript(
        TranscriptEdit {
            target: TranscriptEditTarget::PromptOrdinal(0),
            replacement: TranscriptEditReplacement::Message {
                text: "edited prompt".into(),
                mode: SessionMode::Build,
                behavior: zevria_foundation::RequestBehavior::Standard,
                references: Vec::new(),
            },
        },
    )));
    let edit = run.call(&mut calls).await;
    assert!(!notice_in(&edit.request).contains("edit-abandoned-output"));
    answer(edit, "new answer");
    run.completed(TurnId::new(2)).await;
    run.shutdown().await;

    let (_directory, transcript) = test_transcript();
    let (provider, _) = GatedProvider::new();
    let mut engine = job_engine(provider, transcript, &jobs, 3);
    let before = engine.conversation.items().to_vec();
    let (events, _) = session_event_channel(64);
    engine
        .handle_command(continue_jobs(SessionMode::Build), &events)
        .await
        .unwrap();
    assert_eq!(engine.conversation.items(), before);
}

#[tokio::test]
async fn accepted_submit_plan_never_delivers_completions_before_approval() {
    let (_directory, transcript) = test_transcript();
    let jobs = jobs();
    let completed = job(&jobs, 1, b"approval-held-output").await;
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, &jobs, 3);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(
        engine,
        [SessionCommand::Turn(TurnCommand::Submit {
            text: "plan work".into(),
            mode: SessionMode::Plan,
            behavior: zevria_foundation::RequestBehavior::Standard,
            references: Vec::new(),
        })],
        events,
        receiver,
    );
    let create = run.call(&mut calls).await;
    create
        .response
        .send(Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![named_tool_call(
                "create",
                "create_plan",
                json!({"markdown": valid_plan_markdown("Test completion handoff", "Implement it safely."), "replace": false}),
            )]),
        )))
        .unwrap();
    let submit = run.call(&mut calls).await;
    finish(&completed).await;
    submit
        .response
        .send(Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![named_tool_call(
                "submit",
                "submit_plan",
                json!({}),
            )]),
        )))
        .unwrap();
    let final_call = run.call(&mut calls).await;
    assert!(
        !notice_in(&final_call.request).contains("approval-held-output"),
        "{}",
        notice_in(&final_call.request)
    );
    assert!(!notice_in(&final_call.request).contains("Command job update:"));
    answer(final_call, "Ready for approval");
    run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
    assert_eq!(jobs.pending_completions().len(), 1);
    assert!(!run.lifecycle.iter().any(|e| matches!(
        e,
        SessionEvent::Job(JobEvent::ContinuationChanged { mode: Some(_) })
            | SessionEvent::Job(JobEvent::Reported { .. })
    )));
    run.shutdown().await;
}

#[tokio::test]
async fn failed_continuation_commit_preserves_pending_output_and_transcript() {
    let (_directory, transcript) = test_transcript();
    let path = transcript.path().to_path_buf();
    let jobs = jobs();
    let completed = job(&jobs, 0, b"not-acknowledged").await;
    finish(&completed).await;
    let mut engine = job_engine(ScriptedProvider::new([]), transcript, &jobs, 3);
    engine
        .commit(TranscriptItem::Message(Message::user("durable user")))
        .unwrap();
    let original = engine.conversation.items().to_vec();
    let mut blocker = TranscriptRewriteBlocker::new(&path).unwrap();
    let (events, mut receiver) = session_event_channel(64);
    engine
        .handle_command(continue_jobs(SessionMode::Build), &events)
        .await
        .unwrap();
    assert_eq!(engine.conversation.items(), original);
    assert_eq!(jobs.pending_completions().len(), 1);
    assert_eq!(
        jobs.pending_completions()[0].peek_unread().0.head,
        "not-acknowledged"
    );
    assert_eq!(engine.continuation_offer(), None);
    assert!(
        collect_events(&mut receiver)
            .await
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { .. })))
    );
    blocker.restore().unwrap();
}

#[tokio::test]
async fn zero_limit_and_closed_registry_disable_only_idle_work() {
    let (_directory, transcript) = test_transcript();
    let jobs = jobs();
    let completed = job(&jobs, 0, b"passive-output").await;
    finish(&completed).await;
    let engine = job_engine(ScriptedProvider::new([]), transcript, &jobs, 0);
    assert_eq!(engine.continuation_offer(), None);
    let engine = engine.with_job_continuations(3);
    assert_eq!(engine.continuation_offer(), Some(SessionMode::Build));
    jobs.close();
    assert_eq!(engine.continuation_offer(), None);
    assert_eq!(
        jobs.pending_completions()[0].peek_unread().0.head,
        "passive-output"
    );
}

#[tokio::test]
async fn burst_output_budget_omits_later_streams_without_consuming_or_evicting_them() {
    let (_directory, transcript) = test_transcript();
    let jobs = jobs();
    let first = job(&jobs, 0, &vec![b'a'; 64 * 1024]).await;
    first.append(CommandStream::Stderr, &vec![b'e'; 64 * 1024]);
    finish(&first).await;
    let later = job(&jobs, 0, b"later-output-still-readable").await;
    finish(&later).await;
    let (provider, mut calls) = GatedProvider::new();
    let engine = job_engine(provider, transcript, &jobs, 3);
    let (events, receiver) = session_event_channel(64);
    let mut run = RunningSession::start(engine, [submit("receive burst")], events, receiver);
    let next = run.call(&mut calls).await;
    let input = notice_in(&next.request);
    assert!(input.contains("output not included; use command_status to read it"));
    assert!(!input.contains("later-output-still-readable"));
    use zevria_session_api::JobOutputDelivery::{BudgetOmitted, Included};
    assert!(run.lifecycle.iter().any(|event| matches!(event,
        SessionEvent::Job(JobEvent::Reported { delivery, notice, .. })
        if delivery == &[Included, BudgetOmitted] && !notice.text().contains("BudgetOmitted")
    )));
    assert!(jobs.take_unread(&first.snapshot().id).unwrap().0.is_empty());
    assert_eq!(
        jobs.take_unread(&later.snapshot().id).unwrap().0.head,
        "later-output-still-readable"
    );
    answer(next, "received");
    run.completed(TurnId::new(1)).await;
    run.shutdown().await;
}
