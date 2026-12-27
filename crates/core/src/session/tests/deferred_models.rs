use super::*;
use std::sync::atomic::AtomicBool;
use zevria_foundation::{ReasoningLevel, ServiceTier};
use zevria_model::models::{
    DeferredModelSelection, ModelCandidate, ModelSelection, ModelSettingsService, SessionModels,
};

type Request = ModelManagementRequest;
type Reply = ModelManagementResult;

#[derive(Default)]
struct Settings {
    stale: AtomicBool,
    saved: Mutex<Vec<(ModelRole, ModelSelection)>>,
    obstruct_header_after_save: Mutex<Option<std::path::PathBuf>>,
    blocked_header: Mutex<Option<TranscriptRewriteBlocker>>,
}
impl ModelSettingsService for Settings {
    fn validate(&self, revision: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.stale.load(Ordering::SeqCst),
            "configuration changed externally"
        );
        anyhow::ensure!(matches!(revision, "before" | "saved"), "stale revision");
        Ok(())
    }

    fn save(
        &self,
        revision: &str,
        role: ModelRole,
        target: &ModelSelection,
    ) -> anyhow::Result<String> {
        self.validate(revision)?;
        self.saved.lock().unwrap().push((role, target.clone()));
        if let Some(path) = self.obstruct_header_after_save.lock().unwrap().take() {
            *self.blocked_header.lock().unwrap() = Some(TranscriptRewriteBlocker::new(path)?);
        }
        Ok("saved".into())
    }
}

struct RoutingProvider {
    inner: GatedProvider,
    profiles: Vec<ModelCandidate>,
    build: ModelSelection,
    plan: ModelSelection,
    routes: Arc<Mutex<Vec<(ModelRole, ModelSelection)>>>,
    summaries: Arc<AtomicUsize>,
}

impl ModelProvider for RoutingProvider {
    fn model_catalog(&self) -> Vec<ModelCandidate> {
        self.profiles.clone()
    }
    fn model_selection(&self, role: ModelRole) -> Option<ModelSelection> {
        match role {
            ModelRole::Build => Some(self.build.clone()),
            ModelRole::Plan => Some(self.plan.clone()),
            _ => None,
        }
    }
    fn install_model_update(&mut self, role: ModelRole, target: &ModelSelection) {
        match role {
            ModelRole::Build => self.build = target.clone(),
            ModelRole::Plan => self.plan = target.clone(),
            _ => panic!("only root roles change"),
        }
    }
    fn complete<'a>(
        &'a mut self,
        request: ModelRequest<'a>,
        progress: ProgressReporter,
    ) -> ProviderFuture<'a> {
        let role = request.model_role;
        self.routes
            .lock()
            .unwrap()
            .push((role, self.model_selection(role).unwrap()));
        self.inner.complete(request, progress)
    }
    fn complete_profile<'a>(
        &'a mut self,
        _: &'a ModelSelection,
        _: ModelRequest<'a>,
        _: ProgressReporter,
    ) -> ProviderFuture<'a> {
        self.summaries.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { ModelResponse::plain(Message::assistant("Portable summary.")) })
    }
    fn reset(&mut self) {}
    fn cancel(&mut self) {
        self.inner.cancel();
    }
}

struct TestRun {
    _directory: tempfile::TempDir,
    path: std::path::PathBuf,
    run: RunningSession,
    calls: mpsc::UnboundedReceiver<GatedCall>,
    current: ModelSelection,
    target: ModelSelection,
    settings: Arc<Settings>,
    routes: Arc<Mutex<Vec<(ModelRole, ModelSelection)>>>,
    summaries: Arc<AtomicUsize>,
    questions: QuestionRequester,
}

fn start(mode: SessionMode, target_limit: u64, plan_tools: bool) -> TestRun {
    let (directory, transcript) = test_transcript();
    let path = transcript.path().to_path_buf();
    let (inner, calls) = GatedProvider::new();
    let routes = Arc::new(Mutex::new(Vec::new()));
    let summaries = Arc::new(AtomicUsize::new(0));
    let settings = Arc::new(Settings::default());
    let compaction = test_compaction_policy(100_000, 80, 0);
    let a = compaction.for_role(ModelRole::Build).clone();
    let b = ModelContextPolicy {
        profile: ModelProfileRef::new("test-provider", "destination"),
        context_window_tokens: target_limit,
        input_token_limit: target_limit,
        ..a.clone()
    };
    let current = ModelSelection::new(a.profile.clone(), ReasoningLevel::Medium);
    let target = ModelSelection::new(b.profile.clone(), ReasoningLevel::High)
        .with_service_tier(Some(ServiceTier::Priority));
    let provider = RoutingProvider {
        inner,
        profiles: [a, b]
            .into_iter()
            .map(|context| ModelCandidate {
                context,
                reasoning_levels: vec![ReasoningLevel::Medium, ReasoningLevel::High],
                service_tiers: vec![ServiceTier::Priority],
            })
            .collect(),
        build: current.clone(),
        plan: current.clone(),
        routes: routes.clone(),
        summaries: summaries.clone(),
    };
    let (tools, policies) = if plan_tools {
        (
            RegistryBuilder::new()
                .tool(CreatePlanStubTool)
                .tool(UpdatePlanStubTool)
                .tool(ReadPlanStubTool)
                .tool(SubmitPlanStubTool)
                .tool(SkillStubTool {
                    calls: Arc::default(),
                })
                .build(),
            plan_submission_policies(),
        )
    } else {
        let mut policies = test_policies_for_tools(&["echo"]);
        policies.policy_mut(SessionMode::Plan).allowed_tool_names = Some(vec!["echo".into()]);
        (
            RegistryBuilder::new()
                .tool(EchoTool {
                    calls: Arc::default(),
                })
                .build(),
            policies,
        )
    };
    let (events, receiver) = session_event_channel(1);
    let questions = question_channels(events.clone());
    let mut engine = SessionEngine::new(
        provider,
        tools,
        policies,
        transcript,
        if plan_tools {
            test_skills()
        } else {
            Arc::new(SkillCatalog::default())
        },
    )
    .unwrap()
    .with_compaction_policy(compaction)
    .with_model_management(settings.clone(), "before".into())
    .with_plans_dir(directory.path().join("plans"))
    .with_question_responder(questions.responder)
    .with_idle_notifications();
    if plan_tools {
        let policy = engine.policies.policy_mut(SessionMode::Plan);
        policy.skills_enabled = true;
        policy
            .allowed_tool_names
            .as_mut()
            .unwrap()
            .push("skill".into());
    }
    engine
        .conversation
        .replace_session_models(SessionModels::new(current.clone(), current.clone()).unwrap())
        .unwrap();
    engine.replay_changed().unwrap();
    let run = RunningSession::start(engine, [prompt(mode, "first")], events, receiver);
    TestRun {
        _directory: directory,
        path,
        run,
        calls,
        current,
        target,
        settings,
        routes,
        summaries,
        questions: questions.requester,
    }
}

fn prompt(mode: SessionMode, text: &str) -> SessionCommand {
    SessionCommand::Turn(TurnCommand::Submit {
        mode,
        text: text.into(),
        behavior: zevria_foundation::RequestBehavior::Standard,
        references: Vec::new(),
    })
}

impl TestRun {
    fn send(&self, id: &str, request: Request) {
        self.run
            .send(SessionCommand::Manage(ManagementCommand::Models {
                request_id: id.into(),
                request,
            }));
    }
    async fn reply(&mut self, id: &str) -> Reply {
        let SessionEvent::Manage(ManagementEvent::ModelsResult { result, .. }) = self.run.until(|event| matches!(event, SessionEvent::Manage(ManagementEvent::ModelsResult { request_id, .. }) if request_id == id)).await else { unreachable!() };
        *result
    }
    async fn list(&mut self, mode: SessionMode, scope: Scope) -> DeferredModelSelection {
        self.send("switch", Request::List { mode, scope });
        let Reply::Catalog {
            current,
            revision,
            session_generation,
            profiles,
            ..
        } = self.reply("switch").await
        else {
            panic!("live catalog")
        };
        assert_eq!(current, self.current);
        assert!(
            profiles
                .iter()
                .any(|p| p.context.profile == self.target.profile)
        );
        DeferredModelSelection {
            turn_id: TurnId::new(1),
            session_generation,
            mode,
            scope,
            target: self.target.clone(),
            revision,
        }
    }
    async fn register(&mut self, selection: &DeferredModelSelection) {
        self.send("switch", Request::SelectAfterTurn(selection.clone()));
        assert_eq!(
            self.reply("switch").await,
            Reply::Registered(selection.clone())
        );
    }
    async fn call(&mut self) -> GatedCall {
        self.run.call(&mut self.calls).await
    }
    fn routes(&self) -> Vec<(ModelRole, ModelSelection)> {
        self.routes.lock().unwrap().clone()
    }
}

fn echo(call: GatedCall, value: &str) {
    call.response
        .send(Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![named_tool_call(
                "echo-id",
                "echo",
                json!({"value": value}),
            )]),
        )))
        .unwrap();
}

#[tokio::test]
async fn deferred_selection_holds_fifo_until_the_full_tool_turn_finishes() {
    for (mode, scope) in [
        (SessionMode::Build, Scope::SessionOnly),
        (SessionMode::Plan, Scope::SessionAndDefault),
    ] {
        let mut t = start(mode, 100_000, false);
        let role = zevria_model::models::mode_role(mode);
        let first = t.call().await;
        let before = std::fs::read(&t.path).unwrap();
        if scope == Scope::SessionOnly {
            t.run.send(prompt(mode, "second"));
        }
        let selection = t.list(mode, scope).await;
        let mut foreign = selection.clone();
        foreign.session_generation.push_str(".different");
        t.send("foreign", Request::SelectAfterTurn(foreign));
        assert!(
            matches!(t.reply("foreign").await, Reply::Rejected { code, queue_paused: false, .. } if code == "stale_selection")
        );
        t.register(&selection).await;
        if scope == Scope::SessionAndDefault {
            t.run.send(prompt(mode, "second"));
        }
        t.run.send(prompt(mode, "third"));
        t.run.idle_fence("both queued").await;
        t.send("duplicate", Request::SelectAfterTurn(selection));
        assert!(
            matches!(t.reply("duplicate").await, Reply::Rejected { code, .. } if code == "already_registered")
        );
        assert_eq!(std::fs::read(&t.path).unwrap(), before);
        assert!(t.settings.saved.lock().unwrap().is_empty());
        assert_eq!(t.routes(), vec![(role, t.current.clone())]);
        echo(first, "A tool result");
        let follow_up = t.call().await;
        assert_eq!(t.routes(), vec![(role, t.current.clone()); 2]);
        assert_eq!(follow_up.turn.id, TurnId::new(1));
        answer(follow_up, "first done");
        assert!(
            matches!(t.reply("switch").await, Reply::Changed { role: changed, scope: actual, .. } if changed == role && actual == scope)
        );
        for (id, text) in [(2, "second"), (3, "third")] {
            let call = t.call().await;
            assert_call(&call, id, text);
            answer(call, "done");
        }
        t.run
            .until(|event| matches!(event, SessionEvent::EngineIdle))
            .await;
        let routes = t.routes();
        assert_eq!(
            routes,
            [
                vec![(role, t.current.clone()); 2],
                vec![(role, t.target.clone()); 2]
            ]
            .concat()
        );
        let saved = t.settings.saved.lock().unwrap().clone();
        assert_eq!(
            saved,
            if scope == Scope::SessionOnly {
                Vec::new()
            } else {
                vec![(role, t.target.clone())]
            }
        );
        let other = if mode == SessionMode::Plan {
            SessionMode::Build
        } else {
            SessionMode::Plan
        };
        t.send("other role", Request::List { mode: other, scope });
        assert!(
            matches!(t.reply("other role").await, Reply::Catalog { current, .. } if current == t.current)
        );
        let lifecycle = t.run.shutdown().await;
        let changed = lifecycle.iter().position(|e| matches!(e, SessionEvent::Manage(ManagementEvent::ModelsResult { result, .. }) if matches!(result.as_ref(), Reply::Changed { .. }))).unwrap();
        let second = lifecycle.iter().position(|e| matches!(e, SessionEvent::Turn(TurnEvent::Started { turn_id, .. }) if *turn_id == TurnId::new(2))).unwrap();
        assert!(changed < second);
        assert_eq!(
            lifecycle
                .iter()
                .filter(|e| matches!(e, SessionEvent::EngineIdle))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn late_selection_applies_at_the_boundary_without_a_follow_up() {
    let mut t = start(SessionMode::Build, 100_000, false);
    let first = t.call().await;
    let selection = t.list(SessionMode::Build, Scope::SessionAndDefault).await;
    answer(first, "done");
    t.run.until(|e| matches!(e, SessionEvent::EngineIdle)).await;
    t.send("switch", Request::SelectAfterTurn(selection.clone()));
    assert!(matches!(t.reply("switch").await, Reply::Changed { .. }));
    assert_eq!(
        *t.settings.saved.lock().unwrap(),
        vec![(ModelRole::Build, t.target.clone())]
    );
    t.send("late duplicate", Request::SelectAfterTurn(selection));
    assert!(
        matches!(t.reply("late duplicate").await, Reply::Rejected { code, queue_paused: false, .. } if code == "stale_selection")
    );
    let events = t.run.shutdown().await;
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, SessionEvent::EngineIdle))
            .count(),
        1
    );
}

#[tokio::test]
async fn withdrawing_a_registration_does_not_cancel_the_turn_or_change_the_route() {
    let mut t = start(SessionMode::Build, 100_000, false);
    let first = t.call().await;
    let selection = t.list(SessionMode::Build, Scope::SessionAndDefault).await;
    t.register(&selection).await;
    t.run.send(submit("second"));
    t.send("switch", Request::Cancel);
    assert_eq!(t.reply("switch").await, Reply::Cancelled);
    assert!(!first.turn.is_cancelled());
    answer(first, "first done");
    let second = t.call().await;
    assert_call(&second, 2, "second");
    assert_eq!(t.routes(), vec![(ModelRole::Build, t.current.clone()); 2]);
    assert!(t.settings.saved.lock().unwrap().is_empty());
    answer(second, "done");
    t.run.completed(TurnId::new(2)).await;
    t.run.shutdown().await;
}

#[tokio::test]
async fn tool_results_can_require_conversion_and_declining_preserves_the_fifo() {
    let mut t = start(SessionMode::Build, 1_500, false);
    let first = t.call().await;
    let selection = t.list(SessionMode::Build, Scope::SessionOnly).await;
    t.register(&selection).await;
    t.run.send(submit("second"));
    echo(first, &"result detail ".repeat(4_000));
    answer(t.call().await, "first done");
    let Reply::ConfirmationRequired(preview) = t.reply("switch").await else {
        panic!("final tool output exceeds destination limit")
    };
    assert!(preview.reason.contains("exceeds"));
    t.run.send(submit("third"));
    t.send("switch", Request::Cancel);
    assert!(matches!(
        t.reply("switch").await,
        Reply::Rejected {
            queue_paused: true,
            ..
        }
    ));
    t.run.idle_fence("paused with both queued").await;
    assert!(t.calls.try_recv().is_err());
    assert_eq!(t.summaries.load(Ordering::SeqCst), 0);
    t.send("switch", Request::ContinueWithCurrent);
    assert_eq!(t.reply("switch").await, Reply::ContinuedWithCurrent);
    for (id, text) in [(2, "second"), (3, "third")] {
        let call = t.call().await;
        assert_call(&call, id, text);
        answer(call, "done");
    }
    t.run.completed(TurnId::new(3)).await;
    assert_eq!(t.routes(), vec![(ModelRole::Build, t.current.clone()); 4]);
    t.run.shutdown().await;
}

#[tokio::test]
async fn stale_configuration_holds_work_and_a_retry_releases_it_once() {
    let mut t = start(SessionMode::Build, 100_000, false);
    let first = t.call().await;
    let selection = t.list(SessionMode::Build, Scope::SessionAndDefault).await;
    t.register(&selection).await;
    t.run.send(submit("second"));
    t.settings.stale.store(true, Ordering::SeqCst);
    // Stop the actual turn, not the registered model change.
    t.run
        .send(SessionCommand::Control(ControlCommand::CancelTurn {
            turn_id: Some(first.turn.id),
        }));
    assert!(
        matches!(t.reply("switch").await, Reply::Rejected { queue_paused: true, message, .. } if message.contains("configuration changed"))
    );
    assert!(first.response.is_closed());
    assert!(t.calls.try_recv().is_err());
    assert!(t.settings.saved.lock().unwrap().is_empty());
    t.settings.stale.store(false, Ordering::SeqCst);
    t.send("switch", Request::SelectAfterTurn(selection));
    assert!(matches!(t.reply("switch").await, Reply::Changed { .. }));
    let second = t.call().await;
    assert_call(&second, 2, "second");
    answer(second, "done");
    t.run.completed(TurnId::new(2)).await;
    assert_eq!(
        t.routes(),
        [
            (ModelRole::Build, t.current.clone()),
            (ModelRole::Build, t.target.clone())
        ]
    );
    t.run.shutdown().await;
}

#[tokio::test]
async fn checkpoint_and_default_survive_header_failure_but_fifo_waits_for_route_install() {
    let mut t = start(SessionMode::Build, 1_500, false);
    let first = t.call().await;
    let mut selection = t.list(SessionMode::Build, Scope::SessionAndDefault).await;
    t.register(&selection).await;
    t.run.send(submit("second"));
    echo(first, &"result detail ".repeat(4_000));
    answer(t.call().await, "first done");
    let Reply::ConfirmationRequired(preview) = t.reply("switch").await else {
        panic!("conversion preview")
    };
    assert_eq!(t.summaries.load(Ordering::SeqCst), 0);
    *t.settings.obstruct_header_after_save.lock().unwrap() = Some(t.path.clone());
    t.send("switch", Request::Confirm { preview });
    let Reply::Rejected {
        code,
        checkpoint_installed: true,
        current_revision: Some(revision),
        queue_paused: true,
        ..
    } = t.reply("switch").await
    else {
        panic!("partial save must retain the dispatch barrier")
    };
    assert_eq!(code, "session_save_failed");
    assert_eq!(revision, "saved");
    assert_eq!(t.summaries.load(Ordering::SeqCst), 1);
    assert!(t.calls.try_recv().is_err());
    assert_eq!(t.routes(), vec![(ModelRole::Build, t.current.clone()); 2]);
    t.settings
        .blocked_header
        .lock()
        .unwrap()
        .take()
        .unwrap()
        .restore()
        .unwrap();
    selection.revision = revision;
    t.send("switch", Request::SelectAfterTurn(selection));
    assert!(matches!(t.reply("switch").await, Reply::Changed { .. }));
    assert_eq!(
        t.summaries.load(Ordering::SeqCst),
        1,
        "reuse the durable checkpoint"
    );
    let second = t.call().await;
    assert_call(&second, 2, "second");
    assert_eq!(
        t.routes().last(),
        Some(&(ModelRole::Build, t.target.clone()))
    );
    answer(second, "done");
    t.run.completed(TurnId::new(2)).await;
    t.run.shutdown().await;
}

#[tokio::test]
async fn ready_plan_rejects_at_the_boundary_but_keeps_explicit_current_model_exit() {
    let mut t = start(SessionMode::Plan, 100_000, true);
    let first = t.call().await;
    let selection = t.list(SessionMode::Plan, Scope::SessionAndDefault).await;
    t.register(&selection).await;
    first
        .response
        .send(Ok(create_and_submit_plan_call(
            "Plan",
            &valid_plan_markdown("Plan", "Finish before applying model selection."),
        )))
        .unwrap();
    answer(t.call().await, "Ready.");
    assert!(
        matches!(t.reply("switch").await, Reply::Rejected { queue_paused: true, message, .. } if message.contains("Plan approval"))
    );
    t.send("switch", Request::ContinueWithCurrent);
    assert_eq!(t.reply("switch").await, Reply::ContinuedWithCurrent);
    t.send(
        "list",
        Request::List {
            mode: SessionMode::Plan,
            scope: Scope::SessionOnly,
        },
    );
    assert!(
        matches!(t.reply("list").await, Reply::Rejected { queue_paused: false, message, .. } if message.contains("Plan approval"))
    );
    assert!(t.settings.saved.lock().unwrap().is_empty());
    t.run.shutdown().await;
}

#[tokio::test]
async fn registration_rejected_by_concurrent_question_keeps_queue_paused() {
    for retry in [false, true] {
        let mut t = start(SessionMode::Build, 100_000, false);
        let first = t.call().await;
        let selection = t.list(SessionMode::Build, Scope::SessionAndDefault).await;
        t.run.send(submit("second"));
        let turn = first.turn.clone();
        let request_id = QuestionRequestId::new("concurrent-question");
        let question = QuestionRequest {
            id: request_id.clone(),
            questions: Vec::new(),
            source_label: None,
            dismissible: true,
        };
        let requester = t.questions.clone();
        let waiter = tokio::spawn(async move { requester.ask_request(question, turn).await });
        t.run
            .until(|event| matches!(event, SessionEvent::Question(QuestionEvent::Asked { .. })))
            .await;

        t.send(
            "browse",
            Request::List {
                mode: SessionMode::Build,
                scope: Scope::SessionOnly,
            },
        );
        assert!(
            matches!(t.reply("browse").await, Reply::Rejected { code, queue_paused: false, .. } if code == "question_pending")
        );
        t.send("switch", Request::SelectAfterTurn(selection.clone()));
        let refusal = t.reply("switch").await;
        assert!(
            matches!(&refusal, Reply::Rejected { code, queue_paused: true, .. } if code == "question_pending")
        );
        t.send("switch", Request::Cancel);
        assert_eq!(
            t.reply("switch").await,
            refusal,
            "withdrawal racing the rejection must not release the FIFO"
        );
        t.run
            .send(SessionCommand::Control(ControlCommand::AnswerQuestion {
                request_id,
                response: QuestionResponse::Dismissed,
            }));
        t.run
            .until(|event| matches!(event, SessionEvent::Question(QuestionEvent::Closed { .. })))
            .await;
        assert_eq!(waiter.await.unwrap().unwrap(), QuestionResponse::Dismissed);
        answer(first, "first done on A");
        t.run.completed(TurnId::new(1)).await;
        t.send("switch", Request::Cancel);
        assert!(matches!(
            t.reply("switch").await,
            Reply::Rejected {
                queue_paused: true,
                ..
            }
        ));
        assert!(
            t.calls.try_recv().is_err(),
            "answering the question and ending the turn must not dispatch turn 2"
        );
        assert_eq!(t.routes(), [(ModelRole::Build, t.current.clone())]);
        assert!(t.settings.saved.lock().unwrap().is_empty());

        if retry {
            t.send("switch", Request::SelectAfterTurn(selection));
            let mut result = t.reply("switch").await;
            if matches!(result, Reply::Registered(_)) {
                // Recovery can arrive as the accepted turn is leaving supervision.
                result = t.reply("switch").await;
            }
            assert!(matches!(result, Reply::Changed { .. }));
        } else {
            t.send("switch", Request::ContinueWithCurrent);
            assert_eq!(t.reply("switch").await, Reply::ContinuedWithCurrent);
        }
        let second = t.call().await;
        assert_call(&second, 2, "second");
        let expected = if retry {
            t.target.clone()
        } else {
            t.current.clone()
        };
        assert_eq!(t.routes().last(), Some(&(ModelRole::Build, expected)));
        answer(second, "done");
        t.run.completed(TurnId::new(2)).await;
        t.run.shutdown().await;
    }
}

#[tokio::test]
async fn accepted_plan_revision_supports_deferred_model_selection() {
    for with_skill in [false, true] {
        let mode = SessionMode::Plan;
        let mut t = start(mode, 100_000, true);
        let first = t.call().await;
        first
            .response
            .send(Ok(create_and_submit_plan_call(
                "Plan",
                &valid_plan_markdown("Plan", "Ready before revision."),
            )))
            .unwrap();
        answer(t.call().await, "Ready.");
        t.run
            .until(|event| matches!(event, SessionEvent::EngineIdle))
            .await;
        let expected = t
            .run
            .lifecycle
            .iter()
            .find_map(|event| match event {
                SessionEvent::Plan(PlanEvent::StateChanged { state }) => match state.as_ref() {
                    PlanWorkflowState::Ready { artifact } => Some(artifact.version),
                    _ => None,
                },
                _ => None,
            })
            .expect("revision starts from a Ready Plan");
        t.send(
            "before-revision",
            Request::List {
                mode,
                scope: Scope::SessionOnly,
            },
        );
        assert!(
            matches!(t.reply("before-revision").await, Reply::Rejected { queue_paused: false, message, .. } if message.contains("Plan approval"))
        );
        t.run.send(SessionCommand::Turn(if with_skill {
            TurnCommand::RevisePlanWithSkill {
                expected,
                name: "review".parse().unwrap(),
                args: "feedback".into(),
            }
        } else {
            TurnCommand::RevisePlanWithMessage {
                expected,
                text: "feedback".into(),
            }
        }));
        let revision = t.call().await;
        assert_eq!(revision.turn.id, TurnId::new(2));
        let mut selection = t.list(mode, Scope::SessionOnly).await;
        selection.turn_id = revision.turn.id;
        t.register(&selection).await;
        t.run.send(prompt(mode, "after revision"));
        assert_eq!(
            t.routes().last(),
            Some(&(ModelRole::Plan, t.current.clone()))
        );
        answer(revision, "Revised using A.");
        assert!(matches!(
            t.reply("switch").await,
            Reply::Changed {
                role: ModelRole::Plan,
                ..
            }
        ));
        let third = t.call().await;
        assert_call(&third, 3, "after revision");
        assert_eq!(
            t.routes().last(),
            Some(&(ModelRole::Plan, t.target.clone()))
        );
        answer(third, "done");
        t.run.completed(TurnId::new(3)).await;
        t.run.shutdown().await;
    }
}

#[tokio::test]
async fn shutdown_or_command_disconnect_discards_an_unapplied_registration() {
    for disconnect in [false, true] {
        let mut t = start(SessionMode::Build, 100_000, false);
        let first = t.call().await;
        let selection = t.list(SessionMode::Build, Scope::SessionAndDefault).await;
        t.register(&selection).await;
        t.run.send(submit("discard this"));
        if disconnect {
            t.run.commands.take();
        } else {
            t.run
                .send(SessionCommand::Control(ControlCommand::Shutdown));
        }
        let events = t.run.finish().await;
        assert!(first.response.is_closed());
        assert!(t.settings.saved.lock().unwrap().is_empty());
        assert!(!events.iter().any(|e| matches!(e, SessionEvent::Manage(ManagementEvent::ModelsResult { result, .. }) if matches!(result.as_ref(), Reply::Changed { .. }))));
        assert_eq!(t.routes.lock().unwrap().len(), 1);
    }
}
