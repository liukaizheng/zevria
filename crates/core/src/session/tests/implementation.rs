use super::*;
use std::{collections::BTreeMap, future::Future, pin::Pin};
use zevria_foundation::{
    McpManagementRequest, McpManagementResult, McpPromptInfo, McpServerInstruction, McpServerName,
    McpToolAccess,
};
use zevria_session_api::{
    LoadedImplementation, PlanEvent, PlanImplementationService,
    mcp::{McpEnsureOutcome, McpSessionService, McpSyncSummary},
};
use zevria_workflow::{
    IMPLEMENTATION_REVIEW_PROMPT, ImplementationStatus, PlanImplementationRecord,
};

#[derive(Default)]
struct ImplementationStore {
    records: Mutex<Vec<PlanImplementationRecord>>,
    transcripts: Mutex<std::collections::HashMap<String, std::path::PathBuf>>,
}

impl PlanImplementationService for ImplementationStore {
    fn record_approved(&self, record: PlanImplementationRecord) -> anyhow::Result<()> {
        self.save_implementation(record)
    }
    fn save_implementation(&self, record: PlanImplementationRecord) -> anyhow::Result<()> {
        let mut records = self.records.lock().unwrap();
        records.retain(|old| old.implementation_id != record.implementation_id);
        records.push(record);
        Ok(())
    }
    fn load_for_plan_session(&self, id: &str) -> anyhow::Result<Vec<LoadedImplementation>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|record| record.plan_session_id == id)
            .map(|record| LoadedImplementation {
                record: record.clone(),
                build_session_active: false,
            })
            .collect())
    }
    fn session_transcript_path(&self, id: &str) -> anyhow::Result<Option<std::path::PathBuf>> {
        Ok(self.transcripts.lock().unwrap().get(id).cloned())
    }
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
                .scope::<McpToolAccess>()
                .expect("MCP tool received its runtime scope");
            Ok(format!("fixture MCP dispatch under {access:?}"))
        } else {
            Ok("fixture inspection".into())
        }
    }
}

fn fixture_tools() -> ToolServerHandle {
    ToolServer::new()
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
        .run()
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
        Vec::new()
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
    let store = Arc::new(ImplementationStore::default());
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
            rig_core::message::AssistantMessage::new(calls),
        )),
        Ok(Message::Assistant(
            rig_core::message::AssistantMessage::new(vec![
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
    assert!(plan.has_pending_fresh_handoff());

    let (_dir, build_writer) = test_transcript();
    let build_provider = ScriptedProvider::new([
        Err(anyhow::anyhow!("initial Build failed")),
        Err(anyhow::anyhow!("first fix failed")),
        Ok(Message::Assistant(
            rig_core::message::AssistantMessage::new(vec![named_tool_call(
                "activate",
                "skill",
                json!({"skill":"review"}),
            )]),
        )),
        Ok(Message::Assistant(
            rig_core::message::AssistantMessage::new(vec![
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
    let saved = store.records.lock().unwrap()[0].clone();
    assert!(matches!(saved.status, ImplementationStatus::Failed { .. }));
    assert!(saved.result.is_none());
    store.transcripts.lock().unwrap().extend([
        (plan_id.clone(), plan_path.clone()),
        (build_id.clone(), build_path.clone()),
    ]);
    let build_prefix = build.conversation.items().to_vec();
    for status in [
        saved.status.clone(),
        ImplementationStatus::Cancelled {
            cancelled_at_unix_ms: 1,
        },
        ImplementationStatus::Started {
            started_at_unix_ms: 1,
        },
    ] {
        store.records.lock().unwrap()[0].status = status;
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
                if error.contains("run /review-implementation from the linked Build session when it is idle")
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
    }
    assert_eq!(build.conversation.items(), build_prefix);
    store.records.lock().unwrap()[0] = saved.clone();

    let review_command = || TurnCommand::ReviewImplementation {
        implementation_id: handoff.implementation_id,
        build_session_id: build_id.clone(),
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
    let records = &plan.conversation.items()[before..];
    assert!(records.iter().all(|item| !matches!(item, TranscriptItem::ToolDeclarations(_) | TranscriptItem::Plan(_) if !matches!(item.plan_record(), Some(PlanRecord::ImplementationReviewStarted { .. } | PlanRecord::ImplementationReviewCompleted { .. })))));
    let outcomes = records
        .iter()
        .find_map(|item| match item {
            TranscriptItem::ToolResults { metadata, .. } => Some(metadata),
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
        &build.conversation.items()[..build_prefix.len()],
        &build_prefix
    );
    assert!(
        !build.conversation.items()[build_prefix.len()..]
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
    assert_eq!(store.records.lock().unwrap()[0], saved);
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
            let turn = context
                .scope::<TurnContext>()
                .expect("typed turn context")
                .id;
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
            rig_core::message::AssistantMessage::new(vec![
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
        ToolServer::new()
            .tool(CompletingCommand(jobs.clone()))
            .run(),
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
        TranscriptItem::ToolResults { .. }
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
    use zevria_foundation::{FileMutationScope, RequestBehavior};
    use zevria_model::compaction::{
        CompactionBackend, CompactionTrigger, SUMMARIZATION_PROMPT, summary_request_message,
    };
    use zevria_session_api::ImplementationFixRequest;
    use zevria_workflow::{PlanHandoff, PlanImplementationId, PlanReviewId};

    for (mode, retry, oversized) in [
        (SessionMode::Plan, false, false),
        (SessionMode::Plan, true, false),
        (SessionMode::Build, false, false),
        (SessionMode::Build, true, false),
        (SessionMode::Build, false, true),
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
            ToolServer::new().tool(InspectionTool::<0>).run(),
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
        engine.commit(prefix).unwrap();
        let mut engine = engine
            .with_fixture(zevria_transcript::load(&path).unwrap())
            .unwrap();

        let task_text = match mode {
            SessionMode::Plan => IMPLEMENTATION_REVIEW_PROMPT.to_owned(),
            SessionMode::Build if oversized => "too large to retain in context\n".repeat(3000),
            SessionMode::Build => " \n## Review reply\r\n\r\n- Fix **the behavior**\n  without changing this text.\n\n```rust\nlet x = 1;\n```\n  ".into(),
        };
        let command = match mode {
            SessionMode::Plan => TurnCommand::ReviewImplementation {
                implementation_id,
                build_session_id: "linked-build".into(),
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
                    assert_eq!(
                        request
                            .input
                            .iter()
                            .filter(|item| item.as_borrowed().message_ref() == Some(saved_prompt))
                            .count(),
                        1
                    );
                    assert!(request.input.iter().any(|item| matches!(item.as_borrowed(), ModelRequestItem::RequestInstruction(directive)
                        if directive.request.behavior == match mode {
                            SessionMode::Plan => RequestBehavior::ReviewImplementation,
                            SessionMode::Build => RequestBehavior::Standard,
                        }
                    )));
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
