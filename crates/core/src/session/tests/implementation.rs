use super::*;
use std::{collections::BTreeMap, future::Future, pin::Pin};
use zevria_foundation::{
    McpManagementRequest, McpManagementResult, McpPromptInfo, McpServerInstruction, McpServerName,
    McpToolAccess, RequestBehavior,
};
use zevria_instructions::ImplementationReviewKind;
use zevria_session_api::{
    ImplementationReviewFixState, ImplementationReviewRequest, PlanEvent,
    mcp::{McpEnsureOutcome, McpSessionService, McpSyncSummary},
};
use zevria_workflow::{
    IMPLEMENTATION_INCOMPLETE_FIX_REVIEW_PROMPT, IMPLEMENTATION_POST_FIX_REVIEW_FALLBACK_PROMPT,
    IMPLEMENTATION_REREVIEW_PROMPT, IMPLEMENTATION_REVIEW_PROMPT, ImplementationReviewRecord,
    POST_FIX_REPLY_PROVENANCE,
};

#[tokio::test]
async fn restoration_only_probes_target_and_cancelled_retry_never_requests_launch() {
    struct Lookup {
        sessions: TestPlanSessions,
        full_checks: AtomicUsize,
        probes: AtomicUsize,
        cancel: CancellationToken,
    }
    impl zevria_session_api::PlanImplementationService for Lookup {
        fn check_handoff(
            &self,
            handoff: &PlanHandoff,
            leased: Option<&str>,
        ) -> anyhow::Result<String> {
            self.full_checks.fetch_add(1, Ordering::SeqCst);
            let target = self.sessions.check_handoff(handoff, leased)?;
            // Cancel from the blocking lookup before its result reaches the engine.
            self.cancel.cancel();
            Ok(target)
        }
        fn build_target_available(&self, id: &str) -> anyhow::Result<bool> {
            self.probes.fetch_add(1, Ordering::SeqCst);
            self.sessions.build_target_available(id)
        }
        fn session_transcript_path(&self, _: &str) -> anyhow::Result<Option<std::path::PathBuf>> {
            panic!("restoration must not look up another transcript")
        }
    }
    let (dir, mut writer) = test_transcript();
    let (artifact, items) = ready_plan_fixture();
    persist_fixture(&mut writer, &items);
    let lookup = Arc::new(Lookup {
        sessions: TestPlanSessions(dir.path().to_owned()),
        full_checks: AtomicUsize::new(0),
        probes: AtomicUsize::new(0),
        cancel: CancellationToken::new(),
    });
    let mut plan = SessionEngine::new(
        ScriptedProvider::new([]),
        fixture_tools(),
        test_policies(),
        writer,
        test_skills(),
    )
    .unwrap()
    .with_implementation_service(lookup.clone());
    let decision = || TurnCommand::ResolvePlan {
        expected: artifact.version,
        decision: PlanDecision::Implement,
    };
    let initial = run(&mut plan, decision()).await;
    assert!(initial.iter().any(|event| matches!(
        event,
        SessionEvent::Plan(PlanEvent::FreshHandoffRequested { .. })
    )));
    let before = std::fs::read(plan.conversation.path()).unwrap();
    assert!(plan.has_pending_fresh_handoff().await);
    assert_eq!(lookup.probes.load(Ordering::SeqCst), 1);
    assert_eq!(lookup.full_checks.load(Ordering::SeqCst), 0);
    let (events, mut receiver) = session_event_channel(16);
    let turn = TurnContext::new(TurnId::new(2), SessionMode::Plan, lookup.cancel.clone());
    plan.handle_turn(decision(), &turn, &events).await.unwrap();
    let updates = collect_events(&mut receiver).await;
    assert_eq!(lookup.full_checks.load(Ordering::SeqCst), 1);
    assert!(
        updates
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Cancelled { .. })))
    );
    assert!(!updates.iter().any(|event| matches!(
        event,
        SessionEvent::Plan(PlanEvent::FreshHandoffRequested { .. })
    )));
    assert_eq!(std::fs::read(plan.conversation.path()).unwrap(), before);
    assert!(plan.has_pending_fresh_handoff().await);
}

// Register both inspection and mutating tools so successful inspection and
// denied mutations are distinguishable from a missing-tool error.
const TOOLS: [&str; 15] = [
    "command",
    "read_image",
    "web_search",
    "skill_read",
    "create_plan",
    "update_plan",
    "read_plan",
    "submit_plan",
    "edit",
    "write",
    "delete",
    "task",
    "question",
    "launch_subtasks",
    "reconcile_reports",
];

const MCP_INSPECT: &str = "mcp__fixture__inspect";
const MCP_MUTATE: &str = "mcp__fixture__mutate";

struct InspectionTool<const INDEX: usize>;
impl<const INDEX: usize> Tool for InspectionTool<INDEX> {
    const NAME: &'static str = match INDEX {
        15 => MCP_INSPECT,
        16 => MCP_MUTATE,
        _ => TOOLS[INDEX],
    };
    type Args = serde_json::Value;
    type Output = String;
    type Error = std::convert::Infallible;
    fn description(&self) -> String {
        "Fixture tool".into()
    }
    fn parameters(&self) -> serde_json::Value {
        json!({"type":"object"})
    }
    async fn call(&self, context: &mut ToolContext, _: Self::Args) -> Result<String, Self::Error> {
        if zevria_foundation::is_mcp_tool_name(Self::NAME) {
            let access = context
                .access
                .as_ref()
                .expect("MCP tool received its runtime scope");
            Ok(format!("fixture MCP dispatch under {access:?}"))
        } else {
            Ok("fixture inspection".into())
        }
    }
}

fn fixture_tools() -> Registry {
    RegistryBuilder::new()
        .tool(InspectionTool::<0>)
        .tool(InspectionTool::<1>)
        .tool(InspectionTool::<2>)
        .tool(InspectionTool::<3>)
        .tool(InspectionTool::<4>)
        .tool(InspectionTool::<5>)
        .tool(InspectionTool::<6>)
        .tool(InspectionTool::<7>)
        .tool(InspectionTool::<8>)
        .tool(InspectionTool::<9>)
        .tool(InspectionTool::<10>)
        .tool(InspectionTool::<11>)
        .tool(InspectionTool::<12>)
        .tool(InspectionTool::<13>)
        .tool(InspectionTool::<14>)
        .tool(InspectionTool::<15>)
        .tool(InspectionTool::<16>)
        .tool(SkillStubTool {
            calls: Arc::default(),
        })
        .build()
}

type McpFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

struct ReviewFixMcp {
    connected: AtomicBool,
    checks: Mutex<Vec<(McpToolAccess, String)>>,
    connections: AtomicUsize,
    changes: tokio::sync::watch::Sender<u64>,
}

impl ReviewFixMcp {
    fn connected() -> Arc<Self> {
        Arc::new(Self {
            connected: AtomicBool::new(true),
            checks: Mutex::default(),
            connections: AtomicUsize::new(0),
            changes: tokio::sync::watch::channel(0).0,
        })
    }
}

impl McpSessionService for ReviewFixMcp {
    fn tool_allowed(&self, access: McpToolAccess, name: &str) -> bool {
        self.checks.lock().unwrap().push((access, name.into()));
        self.connected.load(Ordering::SeqCst)
            && match access {
                McpToolAccess::ReadOnlyPlanScoped => name == MCP_INSPECT,
                // The Plan-scoped connection alone does not make a call read-only.
                McpToolAccess::PlanScoped | McpToolAccess::AllEnabled => {
                    matches!(name, MCP_INSPECT | MCP_MUTATE)
                }
                _ => false,
            }
    }
    fn active_instructions(&self, _: McpToolAccess) -> Vec<McpServerInstruction> {
        McpServerInstruction::from_body(
            "fixture".parse().unwrap(),
            "Inspect with the fixture server.",
        )
        .into_iter()
        .collect()
    }
    fn prompt_catalog(&self) -> Vec<(McpServerName, McpPromptInfo)> {
        Vec::new()
    }
    fn query_view(&self, _: &McpManagementRequest) -> McpManagementResult {
        unreachable!("test only exercises tool dispatch")
    }
    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }
    fn pending_server_count(&self) -> usize {
        usize::from(!self.connected.load(Ordering::SeqCst))
    }
    fn ensure_connected(
        &self,
        _: CancellationToken,
        mark_synced: bool,
    ) -> McpFuture<'_, anyhow::Result<McpEnsureOutcome>> {
        assert!(mark_synced, "root turn must use the normal root warmup");
        self.connected.store(true, Ordering::SeqCst);
        self.connections.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(McpEnsureOutcome::default()) })
    }
    fn sync_pending_updates(&self) -> McpFuture<'_, Option<McpSyncSummary>> {
        Box::pin(async { None })
    }
    fn manage(&self, _: McpManagementRequest) -> McpFuture<'_, McpManagementResult> {
        unreachable!("test only exercises tool dispatch")
    }
    fn get_prompt(
        &self,
        _: McpToolAccess,
        _: McpServerName,
        _: String,
        _: BTreeMap<String, String>,
        _: CancellationToken,
    ) -> McpFuture<'_, anyhow::Result<zevria_content::UserPrompt>> {
        unreachable!("test only exercises tool dispatch")
    }
}

async fn run<P: ModelProvider>(
    engine: &mut SessionEngine<P>,
    command: TurnCommand,
) -> Vec<SessionEvent> {
    let (events, mut receiver) = session_event_channel(256);
    engine
        .handle_command(SessionCommand::Turn(command), &events)
        .await
        .unwrap();
    collect_events(&mut receiver).await
}

fn assert_one_prompt(message: &Message, expected: &str) {
    assert!(
        matches!(message, Message::User { content } if matches!(content.as_slice(), [UserContent::Text(text)] if text.text == expected))
    );
}

fn review_context<'a>(input: &'a [OwnedModelRequestItem], expected: &Message) -> &'a str {
    input
        .iter()
        .rev()
        .find_map(|item| match item {
            OwnedModelRequestItem::ReviewPrompt { context, message } if message == expected => {
                Some(context.as_str())
            }
            _ => None,
        })
        .expect("context paired with the exact user message")
}

fn legacy_prefix<P: ModelProvider>(
    engine: &SessionEngine<P>,
    mode: SessionMode,
    retired: &str,
) -> (zevria_model::ToolDeclarations, String) {
    let live = engine.policies.policy(mode);
    assert!(!live.allows_tool(retired));
    let mut historical = live.clone();
    historical
        .allowed_tool_names
        .as_mut()
        .unwrap()
        .push(retired.into());
    // The previous binary rendered the ordinary policy with the retired tool
    // last. Build the expected bytes from that policy, not the resume path.
    let instructions = engine.instruction_set(&historical).render();
    let mut definitions = engine
        .desired_tool_declarations(live)
        .iter()
        .cloned()
        .collect::<Vec<_>>();
    definitions.push(zevria_model::ToolDeclaration {
        name: retired.into(),
        description: "legacy pinned schema".into(),
        parameters: json!({}),
        strict: None,
    });
    (
        zevria_model::ToolDeclarations::new(definitions).unwrap(),
        instructions,
    )
}

fn initial_declarations(tools: zevria_model::ToolDeclarations) -> TranscriptItem {
    TranscriptItem::ToolDeclarations(Box::new(
        zevria_transcript::ToolDeclarationRecord::new(
            zevria_transcript::ToolDeclarationPlacement::Initial,
            tools,
        )
        .unwrap(),
    ))
}

#[tokio::test]
async fn review_of_failed_build_routes_exact_prompt_and_repeatable_verbatim_fix() {
    let (artifact, mut items) = ready_plan_fixture();
    items.insert(
        0,
        TranscriptItem::Message(Message::user("Plan conversation context")),
    );
    let (workspace, mut writer) = test_transcript();
    let plans_dir = workspace.path().join(".zevria/plans");
    persist_fixture(&mut writer, &items);
    let store = Arc::new(TestPlanSessions(workspace.path().to_owned()));
    const REPLY_HEAD: &str =
        "\n# Review\n\n**First** line\nSecond line\n\n- One\n  continuation\n\n";
    const REPLY_TAIL: &str = "```rust\nlet value = 1;\n```\n  ";
    let reply = format!("{REPLY_HEAD}{REPLY_TAIL}");
    let mut calls = TOOLS
        .iter()
        .enumerate()
        .map(|(index, name)| named_tool_call(&format!("inspect-{index}"), name, json!({})))
        .collect::<Vec<_>>();
    calls.extend([
        named_tool_call("deny-background", "command", json!({"background":true})),
        named_tool_call("deny-skill", "skill", json!({"skill":"review"})),
        named_tool_call("inspect-mcp", MCP_INSPECT, json!({})),
        named_tool_call("deny-mcp", MCP_MUTATE, json!({})),
        named_tool_call("deny-retired", "submit_implementation_review", json!({})),
    ]);
    let provider = ScriptedProvider::new([
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(calls),
        )),
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![
                AssistantContent::text(REPLY_HEAD),
                AssistantContent::text(REPLY_TAIL),
            ]),
        )),
        Ok(Message::assistant(" \n\t ")),
    ]);
    let requests = provider.requests.clone();
    let mut policies = test_policies();
    policies.policy_mut(SessionMode::Plan).allowed_tool_names = Some(
        TOOLS
            .iter()
            .map(|name| (*name).into())
            .chain(["skill".into()])
            .collect(),
    );
    policies.policy_mut(SessionMode::Plan).skills_enabled = true;
    policies.policy_mut(SessionMode::Plan).mcp_access = McpToolAccess::PlanScoped;
    let plan_mcp = ReviewFixMcp::connected();
    let plan = SessionEngine::new(
        provider,
        fixture_tools(),
        policies.clone(),
        writer,
        test_skills(),
    )
    .unwrap()
    .with_fixture(items)
    .unwrap()
    .with_plans_dir(plans_dir.clone())
    .with_incremental_tools(true)
    .with_mcp(plan_mcp.clone())
    .with_implementation_service(store.clone());
    let plan_policy = plan.policies.policy(SessionMode::Plan).clone();
    let (initial, plan_instructions) =
        legacy_prefix(&plan, SessionMode::Plan, "submit_implementation_review");
    assert_ne!(
        &*plan.rendered_instructions(&plan_policy),
        plan_instructions
    );
    let mut saved = plan.conversation.items().to_vec();
    saved.push(initial_declarations(initial.clone()));
    let mut plan = plan.with_fixture(saved).unwrap();
    let plan_id = plan.conversation.session_id().to_owned();
    let plan_path = plan.conversation.path().to_owned();
    let handoff = run(
        &mut plan,
        TurnCommand::ResolvePlan {
            expected: artifact.version,
            decision: PlanDecision::Implement,
        },
    )
    .await
    .into_iter()
    .find_map(|event| match event {
        SessionEvent::Plan(PlanEvent::FreshHandoffRequested { handoff }) => Some(handoff),
        _ => None,
    })
    .expect("Build handoff");
    assert!(plan.has_pending_fresh_handoff().await);

    let build_writer = store.allocate(&handoff);
    let build_provider = ScriptedProvider::new([
        Err(anyhow::anyhow!("initial Build failed")),
        Err(anyhow::anyhow!("first fix failed")),
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![named_tool_call(
                "activate",
                "skill",
                json!({"skill":"review"}),
            )]),
        )),
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![
                named_tool_call("background", "command", json!({"background":true})),
                named_tool_call("edit", "edit", json!({})),
                named_tool_call("write", "write", json!({})),
                named_tool_call("delete", "delete", json!({})),
                named_tool_call("task", "task", json!({})),
                named_tool_call("explore", "launch_subtasks", json!({})),
                named_tool_call("read-mcp", MCP_INSPECT, json!({})),
                named_tool_call("write-mcp", MCP_MUTATE, json!({})),
            ]),
        )),
        Ok(Message::assistant("Fix completed")),
    ]);
    let build_requests = build_provider.requests.clone();
    policies.policy_mut(SessionMode::Build).allowed_tool_names = None;
    policies.policy_mut(SessionMode::Build).mcp_access = McpToolAccess::AllEnabled;
    let build_mcp = ReviewFixMcp::connected();
    let mut build = SessionEngine::new(
        build_provider,
        fixture_tools(),
        policies,
        build_writer,
        test_skills(),
    )
    .unwrap()
    .with_incremental_tools(true)
    .with_mcp(build_mcp.clone())
    .with_implementation_service(store.clone());
    run(
        &mut build,
        TurnCommand::StartFromPlan {
            handoff: handoff.clone(),
        },
    )
    .await;
    let build_id = build.conversation.session_id().to_owned();
    let build_path = build.conversation.path().to_owned();
    assert!(build.conversation.items().iter().any(|item| matches!(item.plan_record(), Some(PlanRecord::Handoff { handoff: saved }) if saved == handoff.as_ref())));
    assert!(!plan.has_pending_fresh_handoff().await);
    let build_prefix = build.conversation.items().to_vec();
    {
        let retry = run(
            &mut plan,
            TurnCommand::ResolvePlan {
                expected: artifact.version,
                decision: PlanDecision::Implement,
            },
        )
        .await;
        assert!(retry.iter().any(|event| matches!(event,
            SessionEvent::Turn(TurnEvent::Rejected { error, .. })
                if error.contains("already linked") && error.contains(&build_id)
        )));
        let route = run(&mut build, TurnCommand::RequestImplementationReview)
            .await
            .into_iter()
            .find_map(|event| match event {
                SessionEvent::Plan(PlanEvent::ImplementationReviewRequested { request }) => {
                    Some(request)
                }
                _ => None,
            })
            .expect("linked review request does not require a completed Build");
        assert_eq!(route.plan_session_id, plan_id);
        assert_eq!(route.plan_transcript_path, plan_path);
        assert_eq!(route.implementation_id, handoff.implementation_id);
        assert_eq!(route.build_session_id, build_id);
        assert_eq!(route.latest_fix, None);
    }
    assert_eq!(build.conversation.items(), build_prefix);

    let review_command = || TurnCommand::ReviewImplementation {
        implementation_id: handoff.implementation_id,
        build_session_id: build_id.clone(),
        latest_fix: None,
    };
    let before = plan.conversation.items().len();
    let state = plan.plan_state().unwrap().clone();
    let updates = run(&mut plan, review_command()).await;
    assert!(updates.iter().any(|event| matches!(event, SessionEvent::Plan(PlanEvent::ImplementationReviewStarted { prompt, .. }) if prompt == IMPLEMENTATION_REVIEW_PROMPT)));
    assert!(updates.iter().any(|event| matches!(event, SessionEvent::Plan(PlanEvent::ImplementationReviewCompleted { review, .. }) if review.reply == reply && review.build_session_id == build_id)));
    assert!(updates.iter().all(|event| !matches!(
        event,
        SessionEvent::Plan(PlanEvent::ImplementationFixRequested { .. })
    )));
    assert_eq!(plan.plan_state().unwrap(), &state);
    let records = plan.conversation.items().range(before..);
    assert!(records.iter().all(|item| !matches!(item, TranscriptItem::ToolDeclarations(_) | TranscriptItem::Plan(_) if !matches!(item.plan_record(), Some(PlanRecord::ImplementationReviewStarted { .. } | PlanRecord::ImplementationReviewCompleted { .. })))));
    let outcomes = records
        .iter()
        .find_map(|item| match item {
            TranscriptItem::ToolResults(results) => Some(results.metadata().collect::<Vec<_>>()),
            _ => None,
        })
        .unwrap();
    for (index, result) in outcomes.iter().enumerate() {
        if index < 4 || result.tool_name == MCP_INSPECT {
            assert!(result.outcome.is_success(), "{result:?}");
        } else {
            assert_eq!(result.outcome, ToolCallOutcome::Denied, "{result:?}");
        }
    }
    for tool in [MCP_INSPECT, MCP_MUTATE] {
        assert!(
            plan_mcp
                .checks
                .lock()
                .unwrap()
                .contains(&(McpToolAccess::ReadOnlyPlanScoped, tool.into()))
        );
    }
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for request in requests.iter() {
            assert_eq!(request.instructions, plan_instructions);
            assert_eq!(request.tools, initial);
        }
        assert!(format!("{:?}", requests[0].input).contains("Plan conversation context"));
        assert_one_prompt(
            &requests[0].prompt,
            "Review the current implementation against your plan",
        );
    }
    let completed = plan
        .conversation
        .replay()
        .unwrap()
        .plan_ledger
        .latest_review
        .clone()
        .unwrap();
    let empty = run(&mut plan, review_command()).await;
    assert!(empty.iter().any(|event| matches!(event,
        SessionEvent::Plan(PlanEvent::ImplementationReviewStarted { prompt, .. }) if prompt == IMPLEMENTATION_REREVIEW_PROMPT
    )));
    assert!(
        empty
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. })))
    );
    assert_eq!(
        plan.conversation
            .replay()
            .unwrap()
            .plan_ledger
            .latest_review
            .as_ref(),
        Some(&completed)
    );

    let items = plan.conversation.items().to_vec();
    // Restore instead of sharing host report or claim state.
    let (_dir, writer) = test_transcript();
    let mut resumed = SessionEngine::new(
        ScriptedProvider::new([]),
        fixture_tools(),
        test_policies(),
        writer,
        test_skills(),
    )
    .unwrap()
    .with_fixture(items)
    .unwrap()
    .with_implementation_service(store.clone());
    for success in [false, true] {
        let updates = run(&mut resumed, TurnCommand::FixImplementation).await;
        let request = updates
            .into_iter()
            .find_map(|event| match event {
                SessionEvent::Plan(PlanEvent::ImplementationFixRequested { request }) => {
                    Some(request)
                }
                _ => None,
            })
            .expect("a repeated fix routes to the same Build even after failure");
        assert_eq!(request.build_transcript_path, build_path);
        assert_eq!(request.build_session_id, build_id);
        assert_eq!(request.review_id, completed.review_id);
        assert_eq!(request.prompt, reply);
        if success {
            // Exercise normal root MCP warmup on the Fix itself.
            build_mcp.connected.store(false, Ordering::SeqCst);
        }
        let updates = run(
            &mut build,
            TurnCommand::ExecuteImplementationFix { request },
        )
        .await;
        assert!(updates.iter().any(|event| matches!(event, SessionEvent::Plan(PlanEvent::ImplementationFixStarted { prompt, .. }) if prompt == &reply)));
        assert_eq!(
            updates.iter().any(|event| matches!(
                event,
                SessionEvent::Plan(PlanEvent::ImplementationFixCompleted { .. })
            )),
            success
        );
        assert_eq!(
            updates
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. }))),
            success
        );
        if success {
            let metadata = updates
                .iter()
                .filter_map(|event| match event {
                    SessionEvent::Turn(TurnEvent::ToolResults { metadata, .. }) => Some(metadata),
                    _ => None,
                })
                .flatten()
                .collect::<Vec<_>>();
            assert_eq!(metadata.len(), 9);
            assert!(
                metadata.iter().all(|result| result.outcome.is_success()),
                "{metadata:?}"
            );
            for tool in ["skill", MCP_INSPECT, MCP_MUTATE] {
                assert!(
                    metadata.iter().any(|result| result.tool_name == tool),
                    "missing {tool}"
                );
            }
            assert_eq!(build_mcp.connections.load(Ordering::SeqCst), 1);
            assert!(
                build
                    .active_skills()
                    .unwrap()
                    .contains(&SkillName::parse("review").unwrap())
            );
        }
    }
    assert_eq!(
        build.conversation.items().range(..build_prefix.len()),
        &build_prefix
    );
    assert!(
        !build
            .conversation
            .items()
            .range(build_prefix.len()..)
            .iter()
            .any(|item| matches!(item, TranscriptItem::ToolDeclarations(_)))
    );
    let requests = build_requests.lock().unwrap();
    for request in &requests[1..] {
        assert_eq!(request.instructions, requests[0].instructions);
        assert_eq!(request.tools, requests[0].tools);
    }
    assert_one_prompt(&requests[1].prompt, &reply);
    assert_one_prompt(&requests[2].prompt, &reply);
    assert!(!plan.has_pending_fresh_handoff().await);
}

type ReviewEngine = SessionEngine<ScriptedProvider>;

struct ReviewSessions {
    plan: ReviewEngine,
    build: ReviewEngine,
    store: Arc<TestPlanSessions>,
    _plan_dir: tempfile::TempDir,
}

impl ReviewSessions {
    async fn new(plan_provider: ScriptedProvider, build_provider: ScriptedProvider) -> Self {
        let (plan_dir, mut writer) = test_transcript();
        let (artifact, items) = ready_plan_fixture();
        persist_fixture(&mut writer, &items);
        let store = Arc::new(TestPlanSessions(plan_dir.path().to_owned()));
        let mut plan = SessionEngine::new(
            plan_provider,
            fixture_tools(),
            test_policies(),
            writer,
            test_skills(),
        )
        .unwrap()
        .with_fixture(items)
        .unwrap()
        .with_plans_dir(plan_dir.path().join(".zevria/plans"))
        .with_implementation_service(store.clone());
        let build = start_linked_build(&mut plan, &store, artifact.version, build_provider).await;
        Self {
            plan,
            build,
            store,
            _plan_dir: plan_dir,
        }
    }

    async fn fix(&mut self) -> Vec<SessionEvent> {
        let request = run(&mut self.plan, TurnCommand::FixImplementation)
            .await
            .into_iter()
            .find_map(|event| match event {
                SessionEvent::Plan(PlanEvent::ImplementationFixRequested { request }) => {
                    Some(request)
                }
                _ => None,
            })
            .expect("Plan routed fix");
        run(
            &mut self.build,
            TurnCommand::ExecuteImplementationFix { request },
        )
        .await
    }
}

async fn start_linked_build(
    plan: &mut ReviewEngine,
    store: &Arc<TestPlanSessions>,
    expected: PlanVersion,
    provider: ScriptedProvider,
) -> ReviewEngine {
    let handoff = run(
        plan,
        TurnCommand::ResolvePlan {
            expected,
            decision: PlanDecision::Implement,
        },
    )
    .await
    .into_iter()
    .find_map(|event| match event {
        SessionEvent::Plan(PlanEvent::FreshHandoffRequested { handoff }) => Some(handoff),
        _ => None,
    })
    .expect("Plan approved Build handoff");
    let writer = store.allocate(&handoff);
    let mut build = SessionEngine::new(
        provider,
        fixture_tools(),
        test_policies(),
        writer,
        test_skills(),
    )
    .unwrap()
    .with_mode_management()
    .with_implementation_service(store.clone());
    let events = run(&mut build, TurnCommand::StartFromPlan { handoff }).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. }))),
        "{events:?}"
    );
    build
}

async fn request_review(build: &mut ReviewEngine) -> ImplementationReviewRequest {
    run(build, TurnCommand::RequestImplementationReview)
        .await
        .into_iter()
        .find_map(|event| match event {
            SessionEvent::Plan(PlanEvent::ImplementationReviewRequested { request }) => {
                Some(*request)
            }
            _ => None,
        })
        .expect("Build routed review")
}

async fn check_review(
    plan: &mut ReviewEngine,
    request: ImplementationReviewRequest,
    expected: &str,
    kind: Option<ImplementationReviewKind>,
) -> Vec<SessionEvent> {
    let before = plan.conversation.items().len();
    let events = run(
        plan,
        TurnCommand::ReviewImplementation {
            implementation_id: request.implementation_id,
            build_session_id: request.build_session_id,
            latest_fix: request.latest_fix,
        },
    )
    .await;
    assert!(events.iter().any(|event| matches!(event,
        SessionEvent::Plan(PlanEvent::ImplementationReviewStarted { prompt, .. }) if prompt == expected
    )), "{events:?}");
    let records = plan.conversation.items().range(before..).to_vec();
    let (prompt, directive) = records
        .windows(2)
        .find_map(|pair| match pair {
            [start, TranscriptItem::RequestDirective(directive)] => match start.plan_record() {
                Some(PlanRecord::ImplementationReviewStarted { prompt, .. }) => {
                    Some((prompt, directive))
                }
                _ => None,
            },
            _ => None,
        })
        .expect("saved review prompt immediately followed by its directive");
    assert_one_prompt(prompt, expected);
    assert_eq!(
        directive.request.behavior,
        RequestBehavior::ReviewImplementation
    );
    assert_eq!(directive.implementation_review, kind);
    events
}

fn completed_review(events: Vec<SessionEvent>) -> ImplementationReviewRecord {
    events
        .into_iter()
        .find_map(|event| match event {
            SessionEvent::Plan(PlanEvent::ImplementationReviewCompleted { review, .. }) => {
                Some(*review)
            }
            _ => None,
        })
        .expect("review completed")
}

#[tokio::test]
async fn review_preserves_the_window_and_checks_live_definitions_after_catalog_drift() {
    use zevria_transcript::{ToolDeclarationPlacement, ToolDeclarationRecord};
    let calls = ["command", "read_image", "web_search", MCP_INSPECT]
        .into_iter()
        .map(|name| named_tool_call(&format!("call-{name}"), name, json!({})))
        .collect();
    let provider = ScriptedProvider::new([
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(calls),
        )),
        Ok(Message::assistant("Reviewed")),
        Ok(Message::assistant("New plan")),
    ]);
    let requests = provider.requests.clone();
    let mut sessions = ReviewSessions::new(
        provider,
        ScriptedProvider::new([Ok(Message::assistant("Built"))]),
    )
    .await;
    let request = request_review(&mut sessions.build).await;
    let plan = &mut sessions.plan;
    let policy = plan.policies.policy_mut(SessionMode::Plan);
    policy.allowed_tool_names = Some(vec![
        "command".into(),
        "read_image".into(),
        "web_search".into(),
    ]);
    policy.mcp_access = McpToolAccess::PlanScoped;
    let registry = plan.tools.snapshot();
    let mut outdated = registry.get("read_image").unwrap().declaration().clone();
    outdated.parameters = json!({"type":"object", "required":["old_field"]});
    let initial = ToolDeclarations::new(vec![outdated]).unwrap();
    let addition = registry.declarations(|tool| tool.name == "command");
    plan.commit(initial_declarations(initial.clone())).unwrap();
    plan.commit(TranscriptItem::ToolDeclarations(Box::new(
        ToolDeclarationRecord::new(ToolDeclarationPlacement::Additional, addition).unwrap(),
    )))
    .unwrap();
    let mcp = ReviewFixMcp::connected();
    mcp.connected.store(false, Ordering::SeqCst);
    plan.capabilities.mcp = Some(mcp.clone());
    plan.invalidate_request_plans();
    // Warm the ordinary request-plan cache before switching to review.
    let policy = plan.policies.policy(SessionMode::Plan).clone();
    let ordinary = plan.request_plan(&policy);
    assert!(ordinary.tool_update.is_some());
    let before = plan.conversation.items().len();
    let prefix = std::fs::read(plan.conversation.path()).unwrap();
    let events = check_review(plan, request, IMPLEMENTATION_REVIEW_PROMPT, None).await;
    assert_eq!(completed_review(events).reply, "Reviewed");
    assert_eq!(mcp.connections.load(Ordering::SeqCst), 1);
    let tail = plan.conversation.items().range(before..);
    assert!(tail.iter().all(|record| !matches!(
        record,
        TranscriptItem::ToolDeclarations(_) | TranscriptItem::Directive(_)
    )));
    let results = tail
        .iter()
        .find_map(|record| match record {
            TranscriptItem::ToolResults(results) => Some(results.metadata().collect::<Vec<_>>()),
            _ => None,
        })
        .unwrap();
    assert_eq!(results.len(), 4);
    assert!(
        results[0].outcome.is_success(),
        "previous Additional remains executable"
    );
    for result in &results[1..] {
        assert_eq!(result.outcome, ToolCallOutcome::Denied, "{result:?}");
    }
    assert!(
        std::fs::read(plan.conversation.path())
            .unwrap()
            .starts_with(&prefix)
    );
    zevria_transcript::transcript::load_report(plan.conversation.path()).unwrap();
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for request in requests.iter() {
            assert_eq!(request.tools, initial);
            assert_eq!(request.instructions, ordinary.instructions.as_ref());
        }
    }
    let after_review = plan.conversation.items().len();
    run(
        plan,
        TurnCommand::Submit {
            text: "Continue planning".into(),
            mode: SessionMode::Plan,
            behavior: RequestBehavior::Standard,
            references: Default::default(),
        },
    )
    .await;
    assert!(plan.conversation.items().range(after_review..).iter().any(|record| matches!(record,
        TranscriptItem::ToolDeclarations(record) if record.placement == ToolDeclarationPlacement::Additional
            && record.tools.iter().any(|tool| tool.name == MCP_INSPECT)
    )));
}

const FIX_REPLY_HEAD: &str = " \n## Fix reply\r\n\r\n- Checked the change";
const FIX_REPLY_TAIL: &str = " against the plan.\n\n```text\nfixture\n```\n  ";

#[tokio::test]
async fn implementation_rereview_routes_verbatim_fix_replies_without_changing_the_prefix() {
    let plan = ScriptedProvider::new([
        Ok(Message::assistant("Initial findings")),
        Err(anyhow::anyhow!("First re-review failed")),
        Ok(Message::assistant("Earlier findings resolved")),
        Ok(Message::assistant("Reviewed manual edits")),
        Ok(Message::assistant("Reviewed the new implementation")),
        Ok(Message::assistant(
            "Reviewed the first implementation again",
        )),
    ]);
    let requests = plan.requests.clone();
    let build = ScriptedProvider::new([
        Ok(Message::assistant("Implemented")),
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![
                AssistantContent::text(FIX_REPLY_HEAD),
                AssistantContent::text(FIX_REPLY_TAIL),
            ]),
        )),
    ]);
    let mut sessions = ReviewSessions::new(plan, build).await;
    let request = request_review(&mut sessions.build).await;
    assert_eq!(request.latest_fix, None);
    let initial = completed_review(
        check_review(
            &mut sessions.plan,
            request,
            IMPLEMENTATION_REVIEW_PROMPT,
            None,
        )
        .await,
    );
    let model_prefix = snapshot_model_input(sessions.plan.conversation.model_input()).unwrap();
    let raw_prefix = std::fs::read(sessions.plan.conversation.path()).unwrap();

    let fix = sessions.fix().await;
    assert!(fix.iter().any(|event| matches!(event,
        SessionEvent::Plan(PlanEvent::ImplementationFixCompleted { review_id, .. }) if *review_id == initial.review_id
    )));
    let reply = format!("{FIX_REPLY_HEAD}{FIX_REPLY_TAIL}");
    let post_fix = Some(ImplementationReviewKind::PostFixReply);
    let mut latest_review = initial.clone();
    for retry in [false, true] {
        let request = request_review(&mut sessions.build).await;
        assert_eq!(
            request.latest_fix,
            Some(ImplementationReviewFixState::Completed {
                review_id: initial.review_id,
                reply: Some(reply.clone()),
            })
        );
        let events = check_review(&mut sessions.plan, request, &reply, post_fix).await;
        if retry {
            latest_review = completed_review(events);
        } else {
            assert!(
                events
                    .iter()
                    .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. })))
            );
        }
        assert_eq!(
            sessions
                .plan
                .conversation
                .replay()
                .unwrap()
                .plan_ledger
                .latest_review_for(initial.implementation_id),
            Some(&latest_review)
        );
    }
    assert_ne!(latest_review.review_id, initial.review_id);
    assert!(
        std::fs::read(sessions.plan.conversation.path())
            .unwrap()
            .starts_with(&raw_prefix)
    );
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_one_prompt(&requests[0].prompt, IMPLEMENTATION_REVIEW_PROMPT);
        let prefix_bytes = serde_json::to_vec(&model_prefix).unwrap();
        for request in &requests[1..] {
            assert_eq!(
                request.instructions.as_bytes(),
                requests[0].instructions.as_bytes()
            );
            assert_eq!(
                serde_json::to_vec(&request.tools).unwrap(),
                serde_json::to_vec(&requests[0].tools).unwrap()
            );
            assert_eq!(
                serde_json::to_vec(&request.input[..model_prefix.len()]).unwrap(),
                prefix_bytes
            );
            assert_eq!(request.prompt, Message::user(&reply));
            assert!(
                review_context(&request.input, &request.prompt).contains(POST_FIX_REPLY_PROVENANCE)
            );
            assert!(matches!(request.input.last().unwrap().as_borrowed(),
                ModelRequestItem::RequestInstruction(directive) if directive.implementation_review == post_fix));
        }
    }

    // The last fix now targets an older review; it must not be sent again.
    let request = request_review(&mut sessions.build).await;
    assert_eq!(
        request.latest_fix.as_ref().unwrap().review_id(),
        initial.review_id
    );
    let prior_for_first = completed_review(
        check_review(
            &mut sessions.plan,
            request,
            IMPLEMENTATION_REREVIEW_PROMPT,
            Some(ImplementationReviewKind::FollowUp),
        )
        .await,
    );
    let approved_for_first = sessions
        .build
        .conversation
        .replay()
        .unwrap()
        .plan_ledger
        .active_handoff
        .as_ref()
        .unwrap()
        .artifact
        .clone();

    // Approve a revised Plan and link a different Build to the same Plan session.
    let (artifact, mut items) = ready_plan_fixture();
    items.push(TranscriptItem::Plan(Box::new(
        PlanRecord::RevisionRequested {
            artifact: artifact.clone(),
        },
    )));
    let artifact = PlanArtifact {
        version: PlanVersion {
            revision: 2,
            ..artifact.version
        },
        ..artifact
    };
    let version = artifact.version;
    items.push(TranscriptItem::Plan(Box::new(PlanRecord::Ready {
        artifact,
    })));
    sessions.plan.commit(items).unwrap();
    let mut build = start_linked_build(
        &mut sessions.plan,
        &sessions.store,
        version,
        ScriptedProvider::new([Ok(Message::assistant("Revised implementation completed"))]),
    )
    .await;
    let request = request_review(&mut build).await;
    assert_ne!(request.implementation_id, initial.implementation_id);
    let second_implementation_review = completed_review(
        check_review(
            &mut sessions.plan,
            request,
            IMPLEMENTATION_REVIEW_PROMPT,
            None,
        )
        .await,
    );

    // Return to A while the most recent visible review is for B.
    let request = request_review(&mut sessions.build).await;
    completed_review(
        check_review(
            &mut sessions.plan,
            request,
            IMPLEMENTATION_REREVIEW_PROMPT,
            Some(ImplementationReviewKind::FollowUp),
        )
        .await,
    );
    let requests = requests.lock().unwrap();
    let request = requests.last().unwrap();
    assert_eq!(
        request.prompt,
        Message::user(IMPLEMENTATION_REREVIEW_PROMPT)
    );
    let context = review_context(&request.input, &request.prompt);
    let reference: serde_json::Value =
        serde_json::from_str(context.lines().nth(1).unwrap()).unwrap();
    assert_eq!(
        reference["implementation_id"],
        json!(initial.implementation_id)
    );
    assert_eq!(
        reference["approved_plan_version"],
        json!(approved_for_first.version)
    );
    assert_eq!(
        reference["previous_review_id"],
        json!(prior_for_first.review_id)
    );
    assert_eq!(reference["previous_review_excerpt"], prior_for_first.reply);
    assert!(!context.contains(&second_implementation_review.reply));
}

#[test]
fn implementation_review_fix_state_requires_the_latest_start_and_matching_completion() {
    use crate::session::workflow::implementation::latest_build_fix_state;
    use zevria_workflow::{PlanFixId, PlanImplementationId, PlanReviewId};

    let implementation_id = PlanImplementationId::new();
    let old_fix = PlanFixId::new();
    let old_review = PlanReviewId::new();
    let fix = PlanFixId::new();
    let review = PlanReviewId::new();
    let other = PlanImplementationId::new();
    let start = |fix_id, review_id| {
        TranscriptItem::Plan(Box::new(PlanRecord::ImplementationFixStarted {
            fix_id,
            review_id,
            implementation_id,
            build_session_id: "build".into(),
            prompt: Message::user("Fix it"),
        }))
    };
    let complete = |fix_id, review_id, implementation_id| {
        TranscriptItem::Plan(Box::new(PlanRecord::ImplementationFixCompleted {
            fix_id,
            review_id,
            implementation_id,
        }))
    };
    let mut items = vec![
        start(old_fix, old_review),
        TranscriptItem::Message(Message::assistant("Old reply")),
        complete(old_fix, old_review, implementation_id),
        start(fix, review),
        TranscriptItem::Message(Message::assistant("New reply")),
        complete(old_fix, review, implementation_id),
        complete(fix, old_review, implementation_id),
        complete(fix, review, other),
    ];
    assert_eq!(latest_build_fix_state(&items, other), None);
    assert_eq!(
        latest_build_fix_state(&items, implementation_id),
        Some(ImplementationReviewFixState::Incomplete { review_id: review })
    );
    items.push(complete(fix, review, implementation_id));
    assert_eq!(
        latest_build_fix_state(&items, implementation_id),
        Some(ImplementationReviewFixState::Completed {
            review_id: review,
            reply: Some("New reply".into()),
        })
    );
    items.push(TranscriptItem::Message(Message::user(
        "An interrupted follow-up",
    )));
    assert_eq!(
        latest_build_fix_state(&items, implementation_id),
        Some(ImplementationReviewFixState::Completed {
            review_id: review,
            reply: None,
        })
    );
}

#[tokio::test]
async fn implementation_rereview_uses_only_a_settled_build_reply_since_the_latest_fix() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum AfterFix {
        OrdinaryReply,
        PlanReply,
        Compact,
        FailedCompact,
        FailedTurn,
        BlankFix,
        InterruptedFix,
    }
    use AfterFix::*;

    const FIX: &str = "\n# Fix\n\n- Original fix reply.\n  ";
    const LATER: &str = " \n# Follow-up\r\n\r\n- Latest Build reply.\n\t";
    const PARTIAL: &str = "Partial fix output, not a completed reply";
    for case in [
        OrdinaryReply,
        PlanReply,
        Compact,
        FailedCompact,
        FailedTurn,
        BlankFix,
        InterruptedFix,
    ] {
        let follow_up = match case {
            OrdinaryReply => vec![Ok(Message::assistant(LATER))],
            PlanReply => vec![Ok(Message::assistant("Advice from Plan mode"))],
            Compact => vec![Ok(Message::assistant("Build compaction summary"))],
            FailedCompact => vec![Err(anyhow::anyhow!("Build compaction failed"))],
            FailedTurn => vec![Err(anyhow::anyhow!("Later Build turn failed"))],
            BlankFix => vec![],
            InterruptedFix => vec![
                Ok(Message::Assistant(
                    zevria_foundation::message::AssistantMessage::new(vec![
                        AssistantContent::text(PARTIAL),
                        named_tool_call("partial", "command", json!({})),
                    ]),
                )),
                Err(anyhow::anyhow!("Second fix was interrupted")),
            ],
        };
        let plan = ScriptedProvider::new([
            Ok(Message::assistant("Initial findings")),
            Ok(Message::assistant("Current findings")),
        ]);
        let build = ScriptedProvider::new(
            [
                Ok(Message::assistant("Implemented")),
                Ok(Message::assistant(if case == BlankFix {
                    " \n\t "
                } else {
                    FIX
                })),
            ]
            .into_iter()
            .chain(follow_up),
        );
        let mut sessions = ReviewSessions::new(plan, build).await;
        let request = request_review(&mut sessions.build).await;
        let review_id = completed_review(
            check_review(
                &mut sessions.plan,
                request,
                IMPLEMENTATION_REVIEW_PROMPT,
                None,
            )
            .await,
        )
        .review_id;
        assert!(
            sessions.fix().await.iter().any(|event| matches!(
                event,
                SessionEvent::Plan(PlanEvent::ImplementationFixCompleted { .. })
            )),
            "{case:?}"
        );

        match case {
            OrdinaryReply | PlanReply | FailedTurn => {
                let mode = if case == PlanReply {
                    SessionMode::Plan
                } else {
                    SessionMode::Build
                };
                let events = run(
                    &mut sessions.build,
                    TurnCommand::Submit {
                        text: "Do another ordinary turn".into(),
                        mode,
                        behavior: RequestBehavior::Standard,
                        references: vec![],
                    },
                )
                .await;
                assert!(
                    events.iter().any(|event| match case {
                        FailedTurn => matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. })),
                        _ => matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })),
                    }),
                    "{case:?}: {events:?}"
                );
                if case == PlanReply {
                    assert_eq!(sessions.build.selected_mode(), SessionMode::Plan);
                    let (events, _receiver) = session_event_channel(16);
                    sessions
                        .build
                        .handle_command(
                            SessionCommand::Manage(
                                zevria_session_api::ManagementCommand::SetMode {
                                    request_id: "back-to-build".into(),
                                    mode: SessionMode::Build,
                                },
                            ),
                            &events,
                        )
                        .await
                        .unwrap();
                    assert_eq!(sessions.build.selected_mode(), SessionMode::Build);
                    // The scanner must derive attribution from persisted mode
                    // boundaries, not the mode last selected on this handle.
                    let items =
                        zevria_transcript::load(sessions.build.conversation.path()).unwrap();
                    assert!(matches!(
                        items.last(),
                        Some(TranscriptItem::SessionMode(SessionMode::Build))
                    ));
                }
            }
            Compact | FailedCompact => {
                let events = run(
                    &mut sessions.build,
                    TurnCommand::Compact {
                        mode: SessionMode::Build,
                    },
                )
                .await;
                let items = zevria_transcript::load(sessions.build.conversation.path()).unwrap();
                if case == FailedCompact {
                    assert!(events.iter().any(|event| matches!(
                        event,
                        SessionEvent::Turn(TurnEvent::Failed { .. })
                    )));
                    assert!(
                        matches!(items.last(), Some(TranscriptItem::CompactionError { error }) if error == "Build compaction failed")
                    );
                } else {
                    assert!(matches!(items.last(), Some(TranscriptItem::Compaction(_))));
                }
            }
            InterruptedFix => {
                let events = sessions.fix().await;
                assert!(
                    events
                        .iter()
                        .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. })))
                );
                assert!(sessions.build.conversation.items().iter().any(|item| matches!(item.message(),
                    Some(Message::Assistant(assistant)) if matches!(&assistant.content[0], AssistantContent::Text(text) if text.text == PARTIAL)
                )));
            }
            BlankFix => {}
        }
        let completed = |reply: Option<&str>| {
            Some(ImplementationReviewFixState::Completed {
                review_id,
                reply: reply.map(str::to_owned),
            })
        };
        let post_fix = Some(ImplementationReviewKind::PostFixReply);
        let follow_up = Some(ImplementationReviewKind::FollowUp);
        let (fix, prompt, directive) = match case {
            OrdinaryReply => (completed(Some(LATER)), LATER, post_fix),
            PlanReply | Compact | FailedCompact => (completed(Some(FIX)), FIX, post_fix),
            FailedTurn | BlankFix => (
                completed(None),
                IMPLEMENTATION_POST_FIX_REVIEW_FALLBACK_PROMPT,
                follow_up,
            ),
            InterruptedFix => (
                Some(ImplementationReviewFixState::Incomplete { review_id }),
                IMPLEMENTATION_INCOMPLETE_FIX_REVIEW_PROMPT,
                follow_up,
            ),
        };
        let request = request_review(&mut sessions.build).await;
        assert_eq!(request.latest_fix, fix, "{case:?}");
        completed_review(check_review(&mut sessions.plan, request, prompt, directive).await);
    }
}

#[tokio::test]
async fn implementation_review_tail_keeps_build_provenance_without_replaying_review_permissions() {
    use zevria_foundation::RequestMetadata;
    use zevria_instructions::RequestDirective;
    use zevria_model::CompactResult;
    use zevria_model::compaction::CompactionBackend;
    use zevria_session_api::provider::CompactFuture;
    use zevria_workflow::{PlanImplementationId, PlanReviewId};

    struct EchoingRemote {
        plan: ScriptedProvider,
        enabled: bool,
        calls: Arc<AtomicUsize>,
    }
    impl ModelProvider for EchoingRemote {
        fn complete<'a>(
            &'a mut self,
            request: ModelRequest<'a>,
            progress: ProgressReporter,
        ) -> ProviderFuture<'a> {
            self.plan.complete(request, progress)
        }
        fn reset(&mut self) {
            self.plan.reset();
        }
        fn compact<'a>(&'a mut self, request: ModelRequest<'a>) -> CompactFuture<'a> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if !self.enabled {
                    return Ok(CompactResult::Unsupported);
                }
                // An endpoint can echo the original user messages verbatim,
                // without the typed boundary that identified the legacy reply.
                Ok(CompactResult::Replacement(
                    request
                        .input
                        .into_iter()
                        .filter_map(ModelRequestItem::message_ref)
                        .filter(|message| matches!(message, Message::User { .. }))
                        .cloned()
                        .map(OwnedModelRequestItem::message)
                        .collect(),
                ))
            })
        }
    }

    let body = format!("{FIX_REPLY_HEAD}{FIX_REPLY_TAIL}");
    for legacy in [false, true] {
        let (_dir, mut writer) = test_transcript();
        let path = writer.path().to_owned();
        let review_id = PlanReviewId::new();
        let implementation_id = PlanImplementationId::new();
        let post_fix = Some(ImplementationReviewKind::PostFixReply);
        let mut directive = RequestDirective::review_boundary(
            RequestMetadata::new(RequestBehavior::ReviewImplementation),
            post_fix,
        );
        if legacy {
            directive.version = 1;
        }
        let items = vec![
            TranscriptItem::SessionMode(SessionMode::Plan),
            TranscriptItem::Message(Message::user("Much older task")),
            TranscriptItem::Message(Message::assistant("Much older answer")),
            TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewStarted {
                review_id,
                implementation_id,
                build_session_id: "build".into(),
                prompt: Message::user(&body),
                review_context: (!legacy).then(|| POST_FIX_REPLY_PROVENANCE.into()),
            })),
            TranscriptItem::RequestDirective(Box::new(directive)),
            TranscriptItem::Message(Message::assistant("Post-fix findings")),
            TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewCompleted {
                review: Box::new(ImplementationReviewRecord {
                    review_id,
                    implementation_id,
                    build_session_id: "build".into(),
                    plan_session_id: writer.session_id().to_owned(),
                    reply: "Post-fix findings".into(),
                    completed_at_unix_ms: 1,
                }),
            })),
        ];
        persist_fixture(&mut writer, &items);
        let oversized = || {
            zevria_model::ModelInputTooLarge::pre_execution(anyhow::anyhow!(
                "summarize fewer items"
            ))
            .into()
        };
        let plan = ScriptedProvider::new([
            Err(oversized()), // Whole history
            Err(oversized()), // Still includes the forwarded reply
            Ok(Message::assistant("Summary of older conversation")),
            Ok(Message::assistant("Answer to the next request")),
        ]);
        let requests = plan.requests.clone();
        let remote_calls = Arc::new(AtomicUsize::new(0));
        let mut engine = SessionEngine::new(
            EchoingRemote {
                plan,
                enabled: legacy,
                calls: remote_calls.clone(),
            },
            fixture_tools(),
            test_policies(),
            writer,
            test_skills(),
        )
        .unwrap()
        .with_fixture(items)
        .unwrap();
        let original_input = snapshot_model_input(engine.conversation.model_input()).unwrap();
        let events = run(
            &mut engine,
            TurnCommand::Compact {
                mode: SessionMode::Plan,
            },
        )
        .await;
        assert!(
            events.iter().any(|event| matches!(
                event,
                SessionEvent::Turn(TurnEvent::CompactionCompleted {
                    backend: CompactionBackend::LocalSummary,
                    ..
                })
            )),
            "{events:?}"
        );
        assert_eq!(remote_calls.load(Ordering::SeqCst), usize::from(!legacy));
        let restored = zevria_transcript::load(&path).unwrap();
        let policy = engine.policies.policy(SessionMode::Plan);
        assert!(
            !engine
                .compaction_source(&restored, policy)
                .unwrap()
                .requires_local_summary,
            "an already attributed reply does not permanently disable remote compaction"
        );
        let input = zevria_transcript::model_input(&restored);
        assert!(
            !input
                .iter()
                .any(|item| matches!(item, ModelRequestItem::RequestInstruction(_)))
        );
        let retained_reply = Message::user(&body);
        assert!(
            input.iter().any(|item| matches!(item,
                ModelRequestItem::ReviewPrompt { context, message }
                if *context == POST_FIX_REPLY_PROVENANCE && *message == &retained_reply
            )),
            "checkpoint tail lost the exact reply or its provenance: {input:?}"
        );

        let mut engine = engine.with_fixture(restored.clone()).unwrap();
        run(
            &mut engine,
            TurnCommand::Submit {
                text: "A new Plan request".into(),
                mode: SessionMode::Plan,
                behavior: RequestBehavior::Standard,
                references: vec![],
            },
        )
        .await;
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(
            requests[0].input.starts_with(&original_input),
            "local summary preserves the unmodified request prefix"
        );
        let next = &requests[3];
        assert!(next.history.contains(&retained_reply));
        assert_eq!(
            review_context(&next.input, &retained_reply),
            POST_FIX_REPLY_PROVENANCE
        );
        assert!(!next.input.iter().any(|item| matches!(item.as_borrowed(), ModelRequestItem::RequestInstruction(d) if d.request.behavior == RequestBehavior::ReviewImplementation)));
    }
}

#[tokio::test]
async fn implementation_second_local_checkpoint_does_not_attribute_restored_plan_context_to_build()
{
    use zevria_foundation::RequestMetadata;
    use zevria_instructions::RequestDirective;
    use zevria_model::compaction::{CompactionBackend, CompactionCheckpoint, CompactionTrigger};
    use zevria_workflow::{PlanImplementationId, PlanReviewId, PlanWorkflowState};

    let snapshot = Message::user(
        PlanWorkflowState::Ready {
            artifact: ready_plan_fixture().0,
        }
        .checkpoint_context()
        .unwrap(),
    );
    for legacy in [false, true] {
        let (_dir, mut writer) = test_transcript();
        let mut boundary = RequestDirective::review_boundary(
            RequestMetadata::new(RequestBehavior::ReviewImplementation),
            Some(ImplementationReviewKind::PostFixReply),
        );
        if legacy {
            boundary.version = 1;
        }
        let items = vec![
            TranscriptItem::SessionMode(SessionMode::Plan),
            TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewStarted {
                implementation_id: PlanImplementationId::new(),
                review_id: PlanReviewId::new(),
                build_session_id: "linked-build".into(),
                prompt: Message::user("The real Build reply"),
                review_context: (!legacy).then(|| POST_FIX_REPLY_PROVENANCE.into()),
            })),
            TranscriptItem::RequestDirective(Box::new(boundary.clone())),
            TranscriptItem::Compaction(Box::new(
                CompactionCheckpoint::new(
                    CompactionTrigger::AutomaticMidTurn,
                    CompactionBackend::LocalSummary,
                    vec![
                        OwnedModelRequestItem::message(Message::user("First summary")),
                        OwnedModelRequestItem::message(snapshot.clone()),
                    ],
                    vec![],
                )
                .unwrap(),
            )),
        ];
        // The effective directive after the checkpoint is adjacent to restored
        // Plan data, not the raw start whose scope it reprojects.
        let input = zevria_transcript::model_input(&items);
        assert!(
            matches!(input.as_slice(), [ModelRequestItem::Message(_), ModelRequestItem::Message(restored), ModelRequestItem::RequestInstruction(directive)] if *restored == &snapshot && *directive == &boundary)
        );
        persist_fixture(&mut writer, &items);
        let provider = ScriptedProvider::new([
            Err(
                zevria_model::ModelInputTooLarge::pre_execution(anyhow::anyhow!(
                    "Keep the restored Plan in the tail"
                ))
                .into(),
            ),
            Ok(Message::assistant("Second summary")),
        ]);
        let mut engine = SessionEngine::new(
            provider,
            fixture_tools(),
            test_policies(),
            writer,
            test_skills(),
        )
        .unwrap()
        .with_fixture(items)
        .unwrap();
        run(
            &mut engine,
            TurnCommand::Compact {
                mode: SessionMode::Plan,
            },
        )
        .await;
        let saved = zevria_transcript::load(engine.conversation.path()).unwrap();
        assert_eq!(
            saved
                .iter()
                .filter(|item| matches!(item, TranscriptItem::Compaction(_)))
                .count(),
            2
        );
        let Some(TranscriptItem::Compaction(checkpoint)) = saved.last() else {
            panic!("expected second checkpoint: {saved:?}");
        };
        assert_eq!(checkpoint.replacement_history.len(), 2);
        assert_eq!(
            checkpoint.replacement_history[1],
            OwnedModelRequestItem::message(snapshot.clone())
        );
        assert_eq!(
            zevria_transcript::model_input(&saved).last(),
            Some(&ModelRequestItem::RequestInstruction(&boundary))
        );
    }
}

#[tokio::test]
async fn implementation_post_fix_attribution_survives_compaction_after_inspection() {
    use zevria_model::compaction::CompactionTrigger;

    let plan = ScriptedProvider::new([
        Ok(Message::assistant("Check the fixture")),
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![named_tool_call(
                "inspect",
                "command",
                json!({"command":"rtk read fixture.txt"}),
            )]),
        )),
        Err(
            zevria_model::ModelInputTooLarge::pre_execution(anyhow::anyhow!(
                "Compact after inspection"
            ))
            .into(),
        ),
        Ok(Message::assistant(
            "Summary of the review and the inspection result",
        )),
        Ok(Message::assistant(
            "Inspection confirmed the expected change",
        )),
    ]);
    let requests = plan.requests.clone();
    let reply = format!("{FIX_REPLY_HEAD}{FIX_REPLY_TAIL}");
    let build = ScriptedProvider::new([
        Ok(Message::assistant("Implemented")),
        Ok(Message::assistant(&reply)),
    ]);
    let mut sessions = ReviewSessions::new(plan, build).await;
    let request = request_review(&mut sessions.build).await;
    completed_review(
        check_review(
            &mut sessions.plan,
            request,
            IMPLEMENTATION_REVIEW_PROMPT,
            None,
        )
        .await,
    );
    sessions.fix().await;
    // An eligible tool added between reviews must not slip through when the
    // compactor resets the declaration window halfway through the next review.
    sessions
        .plan
        .policies
        .policy_mut(SessionMode::Plan)
        .allowed_tool_names
        .as_mut()
        .unwrap()
        .push("web_search".into());
    let request = request_review(&mut sessions.build).await;
    let events = check_review(
        &mut sessions.plan,
        request,
        &reply,
        Some(ImplementationReviewKind::PostFixReply),
    )
    .await;
    let inspected = events.iter().position(|event| matches!(event,
        SessionEvent::Turn(TurnEvent::ToolResults { metadata, .. }) if metadata.iter().any(|result| result.tool_name == "command" && result.outcome.is_success())
    )).expect("the read-only inspection completed");
    assert!(events[inspected + 1..].iter().any(|event| matches!(
        event,
        SessionEvent::Turn(TurnEvent::CompactionCompleted {
            trigger: CompactionTrigger::AutomaticMidTurn,
            ..
        })
    )));
    completed_review(events);

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    let exact = Message::user(&reply);
    assert_eq!(requests[1].prompt, exact);
    assert!(
        requests[3].history.contains(&exact),
        "the compactor sees the exact original reply"
    );
    let resumed = &requests[4];
    assert_eq!(resumed.tools, requests[0].tools);
    assert!(!resumed.tools.iter().any(|tool| tool.name == "web_search"));
    let Some(OwnedModelRequestItem::RequestInstruction(boundary)) = resumed.input.last() else {
        panic!("expected the review directive after the checkpoint");
    };
    assert_eq!(
        boundary.implementation_review,
        Some(ImplementationReviewKind::PostFixReply)
    );
    assert!(
        boundary
            .render()
            .contains("The Build reply forwarded at the start of this review")
    );
    assert!(!boundary.render().contains("The preceding message"));
    assert_ne!(resumed.prompt, exact);
    assert!(
        resumed
            .allowed_tool_names
            .as_ref()
            .unwrap()
            .contains(&"command".into())
    );
}

#[tokio::test]
async fn resumed_fix_keeps_historical_prefix_and_delivers_job_notices_after_its_first_round() {
    use std::time::Duration;
    use zevria_foundation::{CommandJobMode, CommandJobNoticeKind, CommandJobStatus};
    use zevria_session_api::{
        CommandJobLimits, CommandJobs, CommandStream, ImplementationFixRequest, JobEvent,
    };
    use zevria_workflow::{PlanHandoff, PlanImplementationId, PlanReviewId};

    async fn finish_job(jobs: &CommandJobs, name: &str, turn: TurnId, output: &[u8]) {
        let job = jobs
            .register(name.into(), None, CommandJobMode::Background, Some(turn))
            .await
            .unwrap();
        job.append(CommandStream::Stdout, output);
        job.finish(CommandJobStatus::Exited {
            code: Some(1),
            success: false,
            signal: None,
        })
        .await;
    }

    // Finish synchronously inside the tool call so the completion lands
    // between the two requests without spawning a process or racing a timer.
    struct CompletingCommand(CommandJobs);
    impl Tool for CompletingCommand {
        const NAME: &'static str = "command";
        type Args = serde_json::Value;
        type Output = String;
        type Error = std::convert::Infallible;
        fn description(&self) -> String {
            "Simulate a background test".into()
        }
        fn parameters(&self) -> serde_json::Value {
            json!({"type":"object"})
        }
        async fn call(
            &self,
            context: &mut ToolContext,
            args: Self::Args,
        ) -> Result<String, Self::Error> {
            assert_eq!(args["background"], true);
            let turn = context.turn.as_ref().expect("typed turn context").id;
            finish_job(&self.0, "Fix test job", turn, b"fix test result marker").await;
            Ok("started background test".into())
        }
    }

    let (_directory, writer) = test_transcript();
    let build_session_id = writer.session_id().to_owned();
    let path = writer.path().to_owned();
    let jobs = CommandJobs::new(
        CommandJobLimits {
            max_running_background: 4,
            retained_finished: 4,
            capture_bytes: 256 * 1024,
            foreground_timeout: Duration::from_secs(30),
            background_timeout: None,
        },
        None,
    );
    finish_job(
        &jobs,
        "previous Build job",
        TurnId::new(0),
        b"earlier job output",
    )
    .await;
    let retired = "submit_fix_result";
    let provider = ScriptedProvider::new([
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![
                named_tool_call("test", "command", json!({"background": true})),
                named_tool_call("retired", retired, json!({})),
            ]),
        )),
        Ok(Message::assistant("Fix complete")),
    ]);
    let requests = provider.requests.clone();
    let mut policies = test_policies();
    policies.policy_mut(SessionMode::Build).allowed_tool_names =
        Some(vec!["command".into(), "command_status".into()]);
    let mut build = SessionEngine::new(
        provider,
        RegistryBuilder::new()
            .tool(CompletingCommand(jobs.clone()))
            .build(),
        policies,
        writer,
        test_skills(),
    )
    .unwrap()
    .with_command_jobs(jobs.clone())
    .with_incremental_tools(true);
    let (tools, instructions) = legacy_prefix(&build, SessionMode::Build, retired);
    assert!(
        !build
            .rendered_instructions(build.policies.policy(SessionMode::Build))
            .contains(retired)
    );
    let implementation_id = PlanImplementationId::new();
    let handoff = PlanHandoff::new(implementation_id, ready_plan_fixture().0, "plan");
    build
        .commit(vec![
            TranscriptItem::Plan(Box::new(PlanRecord::Handoff { handoff })),
            initial_declarations(tools.clone()),
        ])
        .unwrap();
    let mut build = build
        .with_fixture(zevria_transcript::load(&path).unwrap())
        .unwrap();
    let prompt = "\n## Follow up\nCheck the **test** output.\n  ";
    let updates = run(
        &mut build,
        TurnCommand::ExecuteImplementationFix {
            request: Box::new(ImplementationFixRequest {
                review_id: PlanReviewId::new(),
                implementation_id,
                plan_session_id: "plan".into(),
                build_session_id,
                build_transcript_path: path.clone(),
                prompt: prompt.into(),
            }),
        },
    )
    .await;
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for request in requests.iter() {
            assert_eq!(request.instructions, instructions);
            assert_eq!(request.tools, tools);
        }
        assert_one_prompt(&requests[0].prompt, prompt);
        let has_notice = |request: &CapturedRequest| {
            request.input.iter().any(|item| {
                item.as_borrowed().message_ref().is_some_and(|message| {
                    zevria_workflow::plan::prompt_message_text(message)
                        .contains("earlier job output")
                })
            })
        };
        assert!(!has_notice(&requests[0]));
        assert!(has_notice(&requests[1]));
        assert!(requests[1].input.starts_with(&requests[0].input));
    }
    assert!(updates.iter().any(|event| matches!(event,
        SessionEvent::Job(JobEvent::Reported { notice, .. })
            if notice.kind() == CommandJobNoticeKind::Update && notice.text().contains("fix test result marker") && notice.text().contains("earlier job output")
    )));
    assert!(updates.iter().any(|event| matches!(event,
        SessionEvent::Turn(TurnEvent::ToolResults { metadata, .. })
            if metadata.iter().any(|result| result.tool_name == retired && result.outcome == ToolCallOutcome::Denied)
    )));
    assert!(jobs.pending_completions().is_empty());
    let items = zevria_transcript::load(&path).unwrap();
    let notices = items
        .iter()
        .enumerate()
        .filter(|(_, item)| matches!(item, TranscriptItem::CommandJobNotice(_)))
        .collect::<Vec<_>>();
    assert_eq!(notices.len(), 1);
    assert!(matches!(
        items[notices[0].0 - 1],
        TranscriptItem::ToolResults(_)
    ));
    assert_eq!(
        items
            .iter()
            .filter(|item| matches!(item, TranscriptItem::ToolDeclarations(_)))
            .count(),
        1
    );
}

#[tokio::test]
async fn implementation_checkpoint_keeps_the_exact_pending_task_and_legacy_policy() {
    use zevria_foundation::{FileMutationScope, RequestMetadata};
    use zevria_instructions::RequestDirective;
    use zevria_model::compaction::{
        CompactionBackend, CompactionTrigger, SUMMARIZATION_PROMPT, summary_request_message,
    };
    use zevria_session_api::ImplementationFixRequest;
    use zevria_workflow::{PlanHandoff, PlanImplementationId, PlanReviewId};

    for (mode, retry, oversized, post_fix) in [
        (SessionMode::Plan, false, false, false),
        (SessionMode::Plan, true, false, false),
        (SessionMode::Plan, false, false, true),
        (SessionMode::Build, false, false, false),
        (SessionMode::Build, true, false, false),
        (SessionMode::Build, false, true, false),
    ] {
        let (_dir, writer) = test_transcript();
        let path = writer.path().to_owned();
        let build_session_id = writer.session_id().to_owned();
        let retry_error =
            || zevria_model::ModelInputTooLarge::pre_execution(anyhow::anyhow!("test token limit"));
        let mut responses = Vec::new();
        if retry {
            responses.push(Err(retry_error().into()));
        }
        responses.push(Ok(Message::assistant("Condensed earlier conversation")));
        if !oversized {
            responses.push(Ok(Message::assistant("Implementation task answered")));
        }
        let provider = ScriptedProvider::new(responses);
        let requests = provider.requests.clone();
        let mut policies = test_policies();
        policies.policy_mut(mode).allowed_tool_names = Some(vec!["command".into()]);
        policies.policy_mut(SessionMode::Build).file_mutation_scope =
            FileMutationScope::ProcessFilesystem;
        let mut engine = SessionEngine::new(
            provider,
            RegistryBuilder::new().tool(InspectionTool::<0>).build(),
            policies,
            writer,
            test_skills(),
        )
        .unwrap()
        .with_incremental_tools(true)
        .with_compaction_policy(test_compaction_policy(16_000, 25, 0));
        let retired = if mode == SessionMode::Plan {
            "submit_implementation_review"
        } else {
            "submit_fix_result"
        };
        let (initial_tools, historical_instructions) = legacy_prefix(&engine, mode, retired);
        let implementation_id = PlanImplementationId::new();
        let mut prefix = vec![TranscriptItem::SessionMode(mode)];
        if mode == SessionMode::Build {
            prefix.push(TranscriptItem::Plan(Box::new(PlanRecord::Handoff {
                handoff: PlanHandoff::new(implementation_id, ready_plan_fixture().0, "plan"),
            })));
        }
        let old_prompt = Message::user(if retry {
            "Previous context".into()
        } else {
            "Previous context. ".repeat(1800)
        });
        prefix.extend([
            TranscriptItem::Message(old_prompt.clone()),
            TranscriptItem::Message(Message::assistant("Previous reply")),
            initial_declarations(initial_tools.clone()),
        ]);
        let review_id = PlanReviewId::new();
        if post_fix {
            // The approved plan alone is bigger than this model's budget. A
            // compacted request must not duplicate it in the pending review.
            let (mut artifact, _) = ready_plan_fixture();
            artifact
                .markdown
                .push_str("\n\nFull approved plan marker\n");
            artifact
                .markdown
                .push_str(&"x".repeat(MAX_PLAN_ARTIFACT_BYTES - artifact.markdown.len()));
            prefix.extend([
                TranscriptItem::Plan(Box::new(PlanRecord::Started {
                    id: artifact.version.id,
                })),
                TranscriptItem::Plan(Box::new(PlanRecord::Ready {
                    artifact: artifact.clone(),
                })),
                TranscriptItem::Plan(Box::new(PlanRecord::Resolved {
                    build_session_id: None,
                    id: artifact.version.id,
                    artifact: Some(artifact),
                    resolution: PlanResolution::Implemented { implementation_id },
                })),
            ]);
            let previous = format!(
                "Earlier review findings\n{}\nTail of prior review",
                "先前的审查内容。".repeat(4_000)
            );
            prefix.extend([
                TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewStarted {
                    review_id,
                    implementation_id,
                    build_session_id: "linked-build".into(),
                    prompt: Message::user(IMPLEMENTATION_REVIEW_PROMPT),
                    review_context: None,
                })),
                TranscriptItem::RequestDirective(Box::new(RequestDirective::review_boundary(
                    RequestMetadata::new(RequestBehavior::ReviewImplementation),
                    None,
                ))),
                TranscriptItem::Message(Message::assistant(&previous)),
                TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewCompleted {
                    review: Box::new(ImplementationReviewRecord {
                        review_id,
                        implementation_id,
                        plan_session_id: engine.conversation.session_id().to_owned(),
                        build_session_id: "linked-build".into(),
                        reply: previous,
                        completed_at_unix_ms: 1,
                    }),
                })),
            ]);
        }
        engine.commit(prefix).unwrap();
        let mut engine = engine
            .with_fixture(zevria_transcript::load(&path).unwrap())
            .unwrap();

        let task_text = match mode {
            SessionMode::Plan if post_fix => format!("{FIX_REPLY_HEAD}{FIX_REPLY_TAIL}"),
            SessionMode::Plan => IMPLEMENTATION_REVIEW_PROMPT.to_owned(),
            SessionMode::Build if oversized => "too large to retain in context\n".repeat(3000),
            SessionMode::Build => " \n## Review reply\r\n\r\n- Fix **the behavior**\n  without changing this text.\n\n```rust\nlet x = 1;\n```\n  ".into(),
        };
        let command = match mode {
            SessionMode::Plan => TurnCommand::ReviewImplementation {
                implementation_id,
                build_session_id: "linked-build".into(),
                latest_fix: post_fix.then(|| ImplementationReviewFixState::Completed {
                    review_id,
                    reply: Some(task_text.clone()),
                }),
            },
            SessionMode::Build => TurnCommand::ExecuteImplementationFix {
                request: Box::new(ImplementationFixRequest {
                    review_id: PlanReviewId::new(),
                    implementation_id,
                    plan_session_id: "plan".into(),
                    build_session_id,
                    build_transcript_path: path.clone(),
                    prompt: task_text.clone(),
                }),
            },
        };
        let updates = run(&mut engine, command).await;
        let items = zevria_transcript::load(&path).unwrap();
        let saved_prompt = items
            .iter()
            .rev()
            .find_map(|item| match item.plan_record() {
                Some(
                    PlanRecord::ImplementationReviewStarted { prompt, .. }
                    | PlanRecord::ImplementationFixStarted { prompt, .. },
                ) => Some(prompt),
                _ => None,
            })
            .unwrap();
        assert_one_prompt(saved_prompt, &task_text);
        let checkpoints = items
            .iter()
            .filter_map(|item| match item {
                TranscriptItem::Compaction(checkpoint) => Some(checkpoint),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(checkpoints.len(), 1, "{mode:?} retry={retry}: {updates:?}");
        assert_eq!(checkpoints[0].backend, CompactionBackend::LocalSummary);
        assert_eq!(checkpoints[0].trigger, CompactionTrigger::AutomaticPreTurn);
        {
            let requests = requests.lock().unwrap();
            assert_eq!(
                requests.len(),
                1 + usize::from(retry) + usize::from(!oversized)
            );
            let summary_index = usize::from(retry);
            let summary = &requests[summary_index];
            assert_eq!(
                summary.prompt,
                summary_request_message(SUMMARIZATION_PROMPT)
            );
            assert!(summary.history.contains(&old_prompt));
            assert!(
                !summary.history.contains(saved_prompt),
                "the pending task must not reach the compactor"
            );
            assert_eq!(summary.tools, initial_tools);
            for (index, request) in requests.iter().enumerate() {
                assert_eq!(request.instructions, historical_instructions);
                if index != summary_index {
                    assert_eq!(&request.prompt, saved_prompt);
                    if post_fix {
                        assert_eq!(request.prompt, Message::user(&task_text));
                        let context = review_context(&request.input, &request.prompt);
                        assert!(context.contains(POST_FIX_REPLY_PROVENANCE));
                        assert!(context.contains("Earlier review findings"));
                        assert!(context.contains("\"excerpt_truncated\":true"));
                        assert!(!context.contains("Tail of prior review"));
                        assert!(!context.contains("Full approved plan marker"));
                        assert!(context.len() <= zevria_model::request::MAX_REVIEW_CONTEXT_BYTES);
                    }
                    assert_eq!(
                        request
                            .input
                            .iter()
                            .filter(|item| item.as_borrowed().message_ref() == Some(&request.prompt))
                            .count(),
                        1
                    );
                    assert!(
                        matches!(request.input.last().unwrap().as_borrowed(), ModelRequestItem::RequestInstruction(directive)
                            if directive.request.behavior == match mode {
                                SessionMode::Plan => RequestBehavior::ReviewImplementation,
                                SessionMode::Build => RequestBehavior::Standard,
                            } && directive.implementation_review == post_fix.then_some(ImplementationReviewKind::PostFixReply)
                        )
                    );
                }
            }
            if !oversized {
                assert!(
                    !requests
                        .last()
                        .unwrap()
                        .tools
                        .iter()
                        .any(|tool| tool.name == retired)
                );
            }
        }
        if oversized {
            assert!(
                updates
                    .iter()
                    .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. })))
            );
        } else {
            assert!(
                updates
                    .iter()
                    .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
            );
        }
        // Reopen the checkpointed transcript with an empty request-plan cache.
        let restored = engine.with_fixture(items).unwrap();
        assert_eq!(
            &*restored.rendered_instructions(restored.policies.policy(mode)),
            historical_instructions
        );
    }
}
