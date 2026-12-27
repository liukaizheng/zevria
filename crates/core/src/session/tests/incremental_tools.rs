use super::*;
use zevria_model::ToolDeclaration;
use zevria_session_api::TurnEvent;

struct DescribedCommand(&'static str);
impl Tool for DescribedCommand {
    const NAME: &'static str = "command";
    type Error = std::convert::Infallible;
    type Args = EchoArgs;
    type Output = String;
    fn description(&self) -> String {
        self.0.into()
    }
    fn parameters(&self) -> serde_json::Value {
        json!({"type":"object"})
    }
    async fn call(&self, _: &mut ToolContext, args: EchoArgs) -> Result<String, Self::Error> {
        Ok(args.value)
    }
}
fn registry(description: &'static str, writes: Arc<Mutex<Vec<String>>>) -> Registry {
    RegistryBuilder::new()
        .tool(WriteTestTool { calls: writes })
        .tool(DescribedCommand(description))
        .build()
}
fn policies() -> SessionPolicies {
    SessionPolicies::new(
        TurnPolicy::new(
            "Build policy",
            Some(vec!["command".into(), "write".into()]),
            ModelRole::Build,
            false,
        ),
        TurnPolicy::new(
            "Plan policy",
            Some(vec!["command".into()]),
            ModelRole::Plan,
            false,
        ),
    )
}
async fn submit(engine: &mut SessionEngine<ScriptedProvider>, mode: SessionMode, text: &str) {
    let (events, mut receiver) = session_event_channel(128);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                text: text.into(),
                mode,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    let events = collect_events(&mut receiver).await;
    assert!(
        !events.iter().any(|event| matches!(
            event,
            SessionEvent::Turn(TurnEvent::Failed { .. })
                | SessionEvent::Turn(TurnEvent::Rejected { .. })
        )),
        "{events:?}"
    );
}
fn names(tools: &[ToolDeclaration]) -> Vec<&str> {
    tools.iter().map(|tool| tool.name.as_str()).collect()
}
fn records(engine: &SessionEngine<ScriptedProvider>) -> Vec<&ToolDeclarationRecord> {
    engine
        .conversation
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::ToolDeclarations(record) => Some(record.as_ref()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn mode_changes_append_once_in_registry_order_and_forbidden_declared_calls_are_denied() {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let provider = ScriptedProvider::new([
        Ok(Message::assistant("plan one")),
        Ok(Message::assistant("plan two")),
        Ok(Message::assistant("build one")),
        Ok(Message::assistant("build two")),
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![named_tool_call(
                "denied",
                "write",
                json!({"value":"must not execute"}),
            )]),
        )),
        Ok(Message::assistant("plan complete")),
    ]);
    let (_directory, transcript) = test_transcript();
    let mut policies = policies();
    policies.policy_mut(SessionMode::Build).file_mutation_scope =
        zevria_foundation::FileMutationScope::ProcessFilesystem;
    let mut engine = SessionEngine::new(
        provider,
        registry("command v1", writes.clone()),
        policies,
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    submit(&mut engine, SessionMode::Plan, "first").await;
    assert_eq!(records(&engine).len(), 1);
    assert_eq!(
        records(&engine)[0].placement,
        ToolDeclarationPlacement::Initial
    );
    assert_eq!(names(&records(&engine)[0].tools), ["command"]);
    submit(&mut engine, SessionMode::Plan, "second").await;
    assert_eq!(records(&engine).len(), 1);
    submit(&mut engine, SessionMode::Build, "build").await;
    assert_eq!(records(&engine).len(), 2);
    assert_eq!(
        records(&engine)[1].placement,
        ToolDeclarationPlacement::Additional
    );
    assert_eq!(names(&records(&engine)[1].tools), ["write"]);
    submit(&mut engine, SessionMode::Build, "more build").await;
    submit(&mut engine, SessionMode::Plan, "return to plan").await;
    assert_eq!(records(&engine).len(), 2);
    assert!(writes.lock().unwrap().is_empty());
    let requests = engine.provider.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .all(|request| names(&request.tools) == ["command"])
    );
    assert!(requests[1].input.starts_with(&requests[0].input));
    assert!(requests[2].input.starts_with(&requests[1].input));
    assert!(
        matches!(requests[2].input.last(), Some(OwnedModelRequestItem::AdditionalTools(tools)) if names(tools) == ["write"])
    );
    let position = requests[2].input.len() - 1;
    assert!(
        requests[3..]
            .iter()
            .all(|request| request.input[position] == requests[2].input[position])
    );
    assert!(format!("{:?}", requests.last().unwrap().input).contains("unavailable in Plan mode"));
    for (index, request) in requests.iter().enumerate().skip(2) {
        let boundary = request
            .input
            .iter()
            .rev()
            .find_map(|item| match item {
                OwnedModelRequestItem::RequestInstruction(boundary) => Some(boundary),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            boundary.file_mutation_scope,
            (index < 4).then_some(zevria_foundation::FileMutationScope::ProcessFilesystem)
        );
        assert!(!request.instructions.contains("Root Build file tools:"));
    }
    assert_eq!(
        zevria_transcript::transcript::load(engine.conversation.path()).unwrap(),
        engine.conversation.items()
    );
}

#[tokio::test]
async fn flag_is_window_latched_and_disabled_windows_follow_policy_without_records() {
    for latched in [false, true] {
        let (_directory, writer) = test_transcript();
        let mut engine = SessionEngine::new(
            ScriptedProvider::new((0..4).map(|_| Ok(Message::assistant("reply")))),
            registry("command", Arc::new(Mutex::new(Vec::new()))),
            policies(),
            writer,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_incremental_tools(latched);
        submit(&mut engine, SessionMode::Plan, "plan").await;
        engine.incremental_tools = false;
        submit(&mut engine, SessionMode::Build, "build").await;
        let source = engine
            .compaction_source(
                engine.conversation.items(),
                engine.policies.policy(SessionMode::Build),
            )
            .unwrap();
        let (events, _) = session_event_channel(128);
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::Compact {
                    mode: SessionMode::Build,
                }),
                &events,
            )
            .await
            .unwrap();
        let requests = engine.provider.requests.lock().unwrap();
        assert_eq!(requests[2].instructions, requests[1].instructions);
        assert_eq!(requests[2].tools, requests[1].tools);
        assert_eq!(
            &requests[2].input[..source.request.input.len()],
            &source.request.input
        );
        assert_eq!(
            requests[2].allowed_tool_names,
            requests[1].allowed_tool_names
        );
        if latched {
            assert_eq!(names(&requests[1].tools), ["command"]);
            assert_eq!(records(&engine).len(), 2);
        } else {
            assert_eq!(names(&requests[1].tools), ["write", "command"]);
            assert!(records(&engine).is_empty());
        }
    }
}

#[tokio::test]
async fn resume_redefines_only_changed_tools_without_rewriting_initial_or_addition_positions() {
    let (_directory, writer) = test_transcript();
    let writes = Arc::new(Mutex::new(Vec::new()));
    let mut engine = SessionEngine::new(
        ScriptedProvider::new([Ok(Message::assistant("before resume"))]),
        registry("old description", writes.clone()),
        policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    submit(&mut engine, SessionMode::Build, "first").await;
    let path = engine.conversation.path().to_path_buf();
    let initial = records(&engine)[0].clone();
    let prefix_bytes = std::fs::read(&path).unwrap();
    let prefix_input = snapshot_model_input(engine.conversation.model_input()).unwrap();
    drop(engine);
    let mut resumed = SessionEngine::new(
        ScriptedProvider::new([
            Ok(Message::assistant("after resume")),
            Ok(Message::assistant("stable")),
        ]),
        registry("new description", writes),
        policies(),
        TranscriptWriter::append_to(path.clone()).unwrap(),
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    submit(&mut resumed, SessionMode::Build, "second").await;
    submit(&mut resumed, SessionMode::Build, "third").await;
    let declarations = records(&resumed);
    assert_eq!(declarations.len(), 2);
    assert_eq!(declarations[0], &initial);
    assert_eq!(names(&declarations[1].tools), ["command"]);
    assert_eq!(declarations[1].tools[0].description, "new description");
    assert_eq!(
        declarations[1].placement,
        ToolDeclarationPlacement::Additional
    );
    assert!(std::fs::read(&path).unwrap().starts_with(&prefix_bytes));
    let requests = resumed.provider.requests.lock().unwrap();
    assert_eq!(requests[0].tools, initial.tools);
    assert!(requests[0].input.starts_with(&prefix_input));
    let position = requests[0]
        .input
        .iter()
        .position(|item| matches!(item, OwnedModelRequestItem::AdditionalTools(_)))
        .unwrap();
    assert_eq!(requests[0].input[position], requests[1].input[position]);
    let loaded = zevria_transcript::transcript::load(&path).unwrap();
    assert_eq!(
        snapshot_model_input(zevria_transcript::transcript::model_input(&loaded)).unwrap(),
        snapshot_model_input(resumed.conversation.model_input()).unwrap()
    );
}

#[tokio::test]
async fn summary_keeps_full_prefix_including_skill_and_request_directives_then_freshens_window() {
    let (_directory, writer) = test_transcript();
    let writes = Arc::new(Mutex::new(Vec::new()));
    let tools = RegistryBuilder::new()
        .tool(WriteTestTool { calls: writes })
        .tool(DescribedCommand("command"))
        .tool(SkillStubTool {
            calls: Arc::new(Mutex::new(Vec::new())),
        })
        .build();
    let mut policies = policies();
    policies
        .policy_mut(SessionMode::Build)
        .allowed_tool_names
        .as_mut()
        .unwrap()
        .push("skill".into());
    policies.policy_mut(SessionMode::Build).skills_enabled = true;
    let mut engine = SessionEngine::new(
        ScriptedProvider::new((0..4).map(|_| Ok(Message::assistant("reply")))),
        tools,
        policies,
        writer,
        test_skills(),
    )
    .unwrap()
    .with_subtask_concurrency(2);
    submit(&mut engine, SessionMode::Plan, "plan").await;
    let (events, _) = session_event_channel(128);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::InvokeSkill {
                name: "review".parse().unwrap(),
                args: "review".into(),
                mode: SessionMode::Build,
            }),
            &events,
        )
        .await
        .unwrap();
    let policy = engine.policies.policy(SessionMode::Build).clone();
    let source = engine
        .compaction_source(engine.conversation.items(), &policy)
        .unwrap();
    assert!(
        source
            .request
            .input
            .iter()
            .any(|item| matches!(item, OwnedModelRequestItem::AdditionalTools(_)))
    );
    assert!(
        source
            .request
            .input
            .iter()
            .any(|item| matches!(item, OwnedModelRequestItem::DeveloperInstruction(_)))
    );
    assert!(
        source
            .request
            .input
            .iter()
            .any(|item| matches!(item, OwnedModelRequestItem::RequestInstruction(_)))
    );
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Compact {
                mode: SessionMode::Build,
            }),
            &events,
        )
        .await
        .unwrap();
    {
        let requests = engine.provider.requests.lock().unwrap();
        let summary = &requests[2];
        assert_eq!(summary.instructions, requests[1].instructions);
        assert_eq!(summary.tools, requests[1].tools);
        assert_eq!(summary.model_role, requests[1].model_role);
        assert_eq!(summary.allowed_tool_names, requests[1].allowed_tool_names);
        assert_eq!(
            &summary.input[..source.request.input.len()],
            &source.request.input
        );
        assert_eq!(summary.input.len(), source.request.input.len() + 1);
        assert_eq!(
            summary.prompt,
            zevria_model::compaction::summary_request_message(engine.compaction.summary_prompt())
        );
    }
    assert!(tool_window(engine.conversation.items()).initial.is_none());
    let checkpoint = engine.conversation.latest_compaction().unwrap().1;
    assert!(checkpoint.replacement_history.iter().all(|item| !matches!(
        item,
        OwnedModelRequestItem::AdditionalTools(_)
            | OwnedModelRequestItem::DeveloperInstruction(_)
            | OwnedModelRequestItem::RequestInstruction(_)
    )));
    submit(&mut engine, SessionMode::Build, "after").await;
    let requests = engine.provider.requests.lock().unwrap();
    assert_eq!(names(&requests[3].tools), ["write", "command", "skill"]);
    assert!(
        !requests[3]
            .input
            .iter()
            .any(|item| matches!(item, OwnedModelRequestItem::AdditionalTools(_)))
    );
    assert_eq!(
        records(&engine)
            .iter()
            .filter(|record| record.placement == ToolDeclarationPlacement::Initial)
            .count(),
        2
    );
}

#[tokio::test]
async fn synthetic_tool_calls_retry_once_with_identical_prefix_and_never_execute() {
    for repeated in [false, true] {
        let (_directory, writer) = test_transcript();
        let writes = Arc::new(Mutex::new(Vec::new()));
        let call = Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
            named_tool_call("synthetic", "write", json!({"value":"never"})),
        ]));
        let provider = ScriptedProvider::new([
            Ok(call.clone()),
            Ok(if repeated {
                call
            } else {
                Message::assistant("summary")
            }),
        ]);
        let mut engine = SessionEngine::new(
            provider,
            registry("command", writes.clone()),
            policies(),
            writer,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_history(vec![Message::user("task")])
        .unwrap();
        let (events, _) = session_event_channel(128);
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::Compact {
                    mode: SessionMode::Build,
                }),
                &events,
            )
            .await
            .unwrap();
        assert!(writes.lock().unwrap().is_empty());
        let requests = engine.provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(!requests[0].forbid_tool_calls);
        assert!(requests[1].forbid_tool_calls);
        let mut expected = requests[0].clone();
        expected.forbid_tool_calls = true;
        assert_eq!(expected, requests[1]);
        assert_eq!(engine.conversation.latest_compaction().is_some(), !repeated);
    }
}

#[tokio::test]
async fn prospective_addition_is_in_the_exact_counted_request_and_reuses_its_count() {
    let (_directory, writer) = test_transcript();
    let mut engine = SessionEngine::new(
        ScriptedProvider::new([
            Ok(Message::assistant("plan")),
            Ok(Message::assistant("build")),
        ]),
        registry("command", Arc::new(Mutex::new(Vec::new()))),
        policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    submit(&mut engine, SessionMode::Plan, "plan").await;
    engine
        .provider
        .input_counts
        .push_back(Ok(InputTokenCount::Exact(42)));
    let image = zevria_content::PromptImage::from_rgba(1, 1, &[1, 2, 3, 255]).unwrap();
    let prompt = zevria_content::UserPrompt::new(vec![
        zevria_content::PromptBlock::Text("build".into()),
        zevria_content::PromptBlock::Image(image),
    ])
    .unwrap();
    let (events, _) = session_event_channel(128);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                text: prompt,
                mode: SessionMode::Build,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    let counted = engine.provider.counted_requests.lock().unwrap();
    let dispatched = engine.provider.requests.lock().unwrap();
    assert_eq!(counted.len(), 1);
    assert_eq!(counted[0], dispatched[1]);
    assert!(matches!(
        counted[0].input.last(),
        Some(OwnedModelRequestItem::AdditionalTools(_))
    ));
}

#[tokio::test]
async fn obsolete_window_declarations_can_be_compacted_instead_of_falsely_irreducible() {
    let (_directory, writer) = test_transcript();
    let writes = Arc::new(Mutex::new(Vec::new()));
    let old_description: &'static str =
        Box::leak("old schema documentation ".repeat(1000).into_boxed_str());
    let new_description: &'static str =
        Box::leak("new schema documentation ".repeat(1000).into_boxed_str());
    let mut original = SessionEngine::new(
        ScriptedProvider::new([Ok(Message::assistant("original reply"))]),
        registry(old_description, writes.clone()),
        policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    let policy = original.policies.policy(SessionMode::Build).clone();
    let limit = original.fixed_input_tokens(&policy) + 1500;
    original = original.with_compaction_policy(test_compaction_policy(limit, 90, 0));
    submit(&mut original, SessionMode::Build, "original task").await;
    let initial = records(&original)[0].tools.clone();
    let path = original.conversation.path().to_path_buf();
    drop(original);
    let mut resumed = SessionEngine::new(
        ScriptedProvider::new([
            Ok(Message::assistant("compacted")),
            Ok(Message::assistant("continued")),
        ]),
        registry(new_description, writes),
        policies(),
        TranscriptWriter::append_to(path).unwrap(),
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_compaction_policy(test_compaction_policy(limit, 90, 0));
    assert!(resumed.fixed_input_tokens(&policy) > limit);
    assert!(
        resumed.irreducible_input_tokens(&resumed.rendered_instructions(&policy), &policy) + 500
            < limit
    );
    submit(&mut resumed, SessionMode::Build, "continue").await;
    assert!(resumed.conversation.latest_compaction().is_some());
    assert!(
        records(&resumed)
            .iter()
            .all(|record| record.placement == ToolDeclarationPlacement::Initial)
    );
    assert_eq!(records(&resumed).len(), 2);
    let requests = resumed.provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].tools, initial);
    assert_eq!(requests[1].tools[1].description, new_description);
    assert_eq!(requests[0].instructions, requests[1].instructions);
}

#[test]
fn empty_initial_still_latches_the_window_when_the_flag_is_disabled() {
    let (_directory, writer) = test_transcript();
    let mut engine = SessionEngine::new(
        ScriptedProvider::new([]),
        RegistryBuilder::new().build(),
        policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    let policy = engine.policies.policy(SessionMode::Build).clone();
    engine.reconcile_before_dispatch(&policy).unwrap();
    assert!(
        tool_window(engine.conversation.items())
            .initial
            .unwrap()
            .is_empty()
    );
    engine.incremental_tools = false;
    engine.tools = registry("command", Arc::new(Mutex::new(Vec::new())));
    // Production registries are frozen; this test deliberately replaces one.
    engine.invalidate_request_plans();
    engine.reconcile_before_dispatch(&policy).unwrap();
    assert!(
        engine
            .request_tools(HistoryView::Committed, &policy)
            .is_empty()
    );
    assert_eq!(records(&engine).len(), 2);
    assert_eq!(
        records(&engine)[1].placement,
        ToolDeclarationPlacement::Additional
    );
    assert_eq!(names(&records(&engine)[1].tools), ["write", "command"]);
}

#[test]
fn prospective_additions_become_input_without_changing_shape_or_double_counting() {
    let (_directory, writer) = test_transcript();
    let mut engine = SessionEngine::new(
        ScriptedProvider::new([]),
        registry("command", Arc::new(Mutex::new(Vec::new()))),
        policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    let plan = engine.policies.policy(SessionMode::Plan).clone();
    engine.reconcile_before_dispatch(&plan).unwrap();
    let build = engine.policies.policy(SessionMode::Build).clone();
    let shape = engine.request_shape(&build).unwrap();
    let fixed = engine.fixed_input_tokens(&build);
    let before = estimate_model_input(&engine.conversation.model_input()).estimated_tokens + fixed;
    engine.reconcile_before_dispatch(&build).unwrap();
    let after = estimate_model_input(&engine.conversation.model_input()).estimated_tokens
        + engine.fixed_input_tokens(&build);
    assert_eq!(shape, engine.request_shape(&build).unwrap());
    assert!(fixed > engine.fixed_input_tokens(&build));
    assert_eq!(before, after);
}

struct McpFixture {
    connected: std::sync::atomic::AtomicBool,
    changed: std::sync::atomic::AtomicBool,
    changes: tokio::sync::watch::Sender<u64>,
}

impl zevria_session_api::mcp::McpSessionService for McpFixture {
    fn tool_allowed(&self, access: zevria_foundation::McpToolAccess, name: &str) -> bool {
        use zevria_foundation::McpToolAccess::*;
        self.connected.load(std::sync::atomic::Ordering::Relaxed)
            && matches!(
                (access, name),
                (AllEnabled, _) | (PlanScoped, "mcp__fixture__read")
            )
    }

    fn active_instructions(
        &self,
        access: zevria_foundation::McpToolAccess,
    ) -> Vec<zevria_foundation::McpServerInstruction> {
        if self.tool_allowed(access, "mcp__fixture__read") {
            vec![
                zevria_foundation::McpServerInstruction::from_body(
                    "fixture".parse().unwrap(),
                    "Read the fixture catalog first.",
                )
                .unwrap(),
            ]
        } else {
            vec![]
        }
    }

    fn prompt_catalog(
        &self,
    ) -> Vec<(
        zevria_foundation::McpServerName,
        zevria_foundation::McpPromptInfo,
    )> {
        vec![]
    }

    fn query_view(
        &self,
        _: &zevria_foundation::McpManagementRequest,
    ) -> zevria_foundation::McpManagementResult {
        zevria_foundation::McpManagementResult::error("fixture", "not queried")
    }

    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn pending_server_count(&self) -> usize {
        0
    }

    fn ensure_connected(
        &self,
        _: CancellationToken,
        _: bool,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = anyhow::Result<zevria_session_api::mcp::McpEnsureOutcome>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async { Ok(zevria_session_api::mcp::McpEnsureOutcome::default()) })
    }

    fn sync_pending_updates(
        &self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Option<zevria_session_api::mcp::McpSyncSummary>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async {
            self.changed
                .swap(false, std::sync::atomic::Ordering::Relaxed)
                .then(|| zevria_session_api::mcp::McpSyncSummary {
                    revision: "fixture".into(),
                    connected: 1,
                    total: 1,
                    tool_count: 1,
                    diagnostics: Vec::new(),
                })
        })
    }

    fn manage(
        &self,
        request: zevria_foundation::McpManagementRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = zevria_foundation::McpManagementResult> + Send + '_>,
    > {
        Box::pin(async move { self.query_view(&request) })
    }

    fn get_prompt(
        &self,
        _: zevria_foundation::McpToolAccess,
        server: zevria_foundation::McpServerName,
        prompt: String,
        _: std::collections::BTreeMap<String, String>,
        _: CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = anyhow::Result<zevria_content::UserPrompt>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            Ok(format!("[MCP prompt: {server}:{prompt}]\nExample user message").into())
        })
    }
}

#[tokio::test]
async fn management_only_mcp_keeps_both_provider_prefixes_byte_identical() {
    let (_dir, transcript) = test_transcript();
    let policies = policies();
    let engine = SessionEngine::builder(
        ScriptedProvider::new([Ok(Message::assistant("unused"))]),
        registry("command", Arc::new(Mutex::new(vec![]))),
        policies.clone(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_incremental_tools(false)
    .build()
    .unwrap();
    let modes = [SessionMode::Plan, SessionMode::Build];
    let baseline = modes.map(|mode| engine.request_plan(policies.policy(mode)));
    let engine = engine.with_mcp(Arc::new(McpFixture {
        connected: false.into(),
        changed: false.into(),
        changes: tokio::sync::watch::channel(0).0,
    }));
    for (mode, before) in modes.into_iter().zip(baseline) {
        let after = engine.request_plan(policies.policy(mode));
        assert_eq!(
            before.instructions.as_bytes(),
            after.instructions.as_bytes()
        );
        assert_eq!(before.tool_bytes, after.tool_bytes);
        assert!(!after.mcp_pending && after.mcp_instructions.is_empty());
        assert!(after.policy.mcp_access.is_none());
    }
}

#[tokio::test]
async fn mcp_additions_preserve_prefix_and_stale_tools_are_denied() {
    use std::sync::atomic::Ordering::Relaxed;
    use zevria_foundation::McpToolAccess;
    use zevria_tool_runtime::{Registration, ToolOutput};

    let provider = ScriptedProvider::new([
        Ok(Message::assistant("first")),
        Ok(Message::assistant("after refresh")),
        Ok(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(vec![named_tool_call(
                "disallowed",
                "mcp__fixture__write",
                json!({}),
            )]),
        )),
        Ok(Message::assistant("denial handled")),
        Ok(Message::assistant("after disconnect")),
        Ok(Message::assistant("after prompt expansion")),
    ]);
    let mut policies = policies();
    policies.policy_mut(SessionMode::Build).mcp_access = McpToolAccess::AllEnabled;
    policies.policy_mut(SessionMode::Plan).mcp_access = McpToolAccess::PlanScoped;
    let tools = registry("command", Arc::new(Mutex::new(vec![])));
    let make_tool = |name| {
        Registration::dynamic(
            zevria_foundation::message::ToolName::new(name).unwrap(),
            "fixture",
            json!({"type":"object","properties":{"maybe":{"type":"string"}}}),
            |_, _| Box::pin(async { Ok(ToolOutput::text("MCP write unexpectedly ran")) }),
        )
    };
    tools
        .publish(None, vec![make_tool("mcp__fixture__read")])
        .unwrap();
    let fixture = Arc::new(McpFixture {
        connected: true.into(),
        changed: false.into(),
        changes: tokio::sync::watch::channel(0).0,
    });
    let (_dir, transcript) = test_transcript();
    let mut engine = SessionEngine::builder(
        provider,
        tools.clone(),
        policies,
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_mcp(fixture.clone())
    .build()
    .unwrap();
    submit(&mut engine, SessionMode::Build, "first").await;
    tools
        .publish(None, vec![make_tool("mcp__fixture__write")])
        .unwrap();
    fixture.changed.store(true, Relaxed);
    submit(&mut engine, SessionMode::Build, "new catalog").await;
    submit(&mut engine, SessionMode::Plan, "try stale declaration").await;
    fixture.connected.store(false, Relaxed);
    fixture.changed.store(true, Relaxed);
    submit(&mut engine, SessionMode::Build, "disconnected").await;
    fixture.connected.store(true, Relaxed);
    fixture.changed.store(true, Relaxed);
    let (events, mut receiver) = session_event_channel(128);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::InvokeMcpPrompt {
                server: "fixture".parse().unwrap(),
                prompt: "summarize".into(),
                arguments: Default::default(),
                mode: SessionMode::Build,
            }),
            &events,
        )
        .await
        .unwrap();
    assert!(
        collect_events(&mut receiver)
            .await
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
    );
    let requests = engine.provider.requests.lock().unwrap();
    assert_eq!(requests[0].instructions, requests[1].instructions);
    assert!(!requests[0].instructions.contains("fixture"));
    assert_eq!(requests[0].tools, requests[1].tools);
    assert_eq!(requests[0].tools.last().unwrap().strict, Some(false));
    assert!(requests[1].input.starts_with(&requests[0].input));
    assert!(requests[1].input.iter().any(|item| matches!(item, OwnedModelRequestItem::AdditionalTools(tools) if names(tools) == ["mcp__fixture__write"])));
    assert!(
        format!("{:?}", requests[3].input)
            .contains("MCP tool is disabled, disconnected, or not allowed in this mode")
    );
    assert!(!format!("{:?}", requests[3].input).contains("MCP write unexpectedly ran"));
    assert!(requests[4].input.iter().any(|item| matches!(item, OwnedModelRequestItem::DeveloperInstruction(d) if d.text.contains("revoke \"fixture\""))));
    assert!(format!("{:?}", requests[5].prompt).contains("[MCP prompt: fixture:summarize]"));
    assert!(
        zevria_transcript::InstructionReplayState::replay(engine.conversation().items()).is_ok()
    );
}

struct LazyMcpFixture {
    tools: zevria_tool_runtime::Registry,
    pending: std::sync::atomic::AtomicUsize,
    connected: std::sync::atomic::AtomicBool,
    connect_calls: std::sync::atomic::AtomicUsize,
    side_chat_calls: std::sync::atomic::AtomicUsize,
    required_fail: std::sync::atomic::AtomicBool,
    park_connect: std::sync::atomic::AtomicBool,
    connect_entered: tokio::sync::Notify,
    changes: tokio::sync::watch::Sender<u64>,
}

impl LazyMcpFixture {
    fn new(tools: zevria_tool_runtime::Registry) -> Self {
        Self {
            tools,
            pending: 1.into(),
            connected: false.into(),
            connect_calls: 0.into(),
            side_chat_calls: 0.into(),
            required_fail: false.into(),
            park_connect: false.into(),
            connect_entered: tokio::sync::Notify::new(),
            changes: tokio::sync::watch::channel(0).0,
        }
    }
}

impl zevria_session_api::mcp::McpSessionService for LazyMcpFixture {
    fn tool_allowed(&self, access: zevria_foundation::McpToolAccess, name: &str) -> bool {
        use zevria_foundation::McpToolAccess::*;
        self.connected.load(std::sync::atomic::Ordering::Relaxed)
            && matches!(
                (access, name),
                (AllEnabled, _) | (PlanScoped | ReadOnlyPlanScoped, "mcp__lazy__read")
            )
    }

    fn active_instructions(
        &self,
        access: zevria_foundation::McpToolAccess,
    ) -> Vec<zevria_foundation::McpServerInstruction> {
        if self.tool_allowed(access, "mcp__lazy__read") {
            vec![
                zevria_foundation::McpServerInstruction::from_body(
                    "lazy".parse().unwrap(),
                    "Use the lazy MCP server.",
                )
                .unwrap(),
            ]
        } else {
            vec![]
        }
    }

    fn prompt_catalog(
        &self,
    ) -> Vec<(
        zevria_foundation::McpServerName,
        zevria_foundation::McpPromptInfo,
    )> {
        vec![]
    }

    fn query_view(
        &self,
        _: &zevria_foundation::McpManagementRequest,
    ) -> zevria_foundation::McpManagementResult {
        zevria_foundation::McpManagementResult::error("fixture", "not queried")
    }

    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn pending_server_count(&self) -> usize {
        self.pending.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn ensure_connected(
        &self,
        cancellation: CancellationToken,
        mark_synced: bool,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = anyhow::Result<zevria_session_api::mcp::McpEnsureOutcome>,
                > + Send
                + '_,
        >,
    > {
        use std::sync::atomic::Ordering::Relaxed;
        use zevria_tool_runtime::{Registration, ToolOutput};
        Box::pin(async move {
            if self.pending.load(Relaxed) == 0 {
                return Ok(zevria_session_api::mcp::McpEnsureOutcome::default());
            }
            self.connect_calls.fetch_add(1, Relaxed);
            if !mark_synced {
                self.side_chat_calls.fetch_add(1, Relaxed);
            }
            if self.park_connect.load(Relaxed) {
                self.connect_entered.notify_one();
                cancellation.cancelled().await;
                anyhow::bail!("MCP startup cancelled.");
            }
            if self.required_fail.load(Relaxed) {
                return Ok(zevria_session_api::mcp::McpEnsureOutcome {
                    summary: Some(zevria_session_api::mcp::McpSyncSummary {
                        revision: "lazy:failed".into(),
                        connected: 0,
                        total: 1,
                        tool_count: 0,
                        diagnostics: vec![],
                    }),
                    required_failures: vec!["lazy".into()],
                });
            }
            self.tools
                .publish(
                    None,
                    vec![Registration::dynamic(
                        zevria_foundation::message::ToolName::new("mcp__lazy__read").unwrap(),
                        "lazy read tool",
                        json!({"type":"object","properties":{}}),
                        |_, _| Box::pin(async { Ok(ToolOutput::text("lazy ok")) }),
                    )],
                )
                .unwrap();
            self.connected.store(true, Relaxed);
            self.pending.store(0, Relaxed);
            Ok(zevria_session_api::mcp::McpEnsureOutcome {
                summary: mark_synced.then(|| zevria_session_api::mcp::McpSyncSummary {
                    revision: "lazy:1".into(),
                    connected: 1,
                    total: 1,
                    tool_count: 1,
                    diagnostics: vec!["MCP 'optional': offline".into()],
                }),
                required_failures: vec![],
            })
        })
    }

    fn sync_pending_updates(
        &self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Option<zevria_session_api::mcp::McpSyncSummary>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async { None })
    }

    fn manage(
        &self,
        request: zevria_foundation::McpManagementRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = zevria_foundation::McpManagementResult> + Send + '_>,
    > {
        Box::pin(async move { self.query_view(&request) })
    }

    fn get_prompt(
        &self,
        _: zevria_foundation::McpToolAccess,
        server: zevria_foundation::McpServerName,
        prompt: String,
        _: std::collections::BTreeMap<String, String>,
        _: CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = anyhow::Result<zevria_content::UserPrompt>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            anyhow::ensure!(
                self.connected.load(std::sync::atomic::Ordering::Relaxed),
                "MCP server not connected"
            );
            Ok(format!("[MCP prompt: {server}:{prompt}]\nExpanded lazily").into())
        })
    }
}

#[tokio::test]
async fn lazy_mcp_connects_on_first_prompt_and_preserves_prefix_across_fresh_and_resumed() {
    use std::sync::atomic::Ordering::Relaxed;
    use zevria_foundation::McpToolAccess;
    use zevria_session_api::ManagementEvent;

    let mut session_policies = policies();
    session_policies.policy_mut(SessionMode::Build).mcp_access = McpToolAccess::AllEnabled;
    session_policies.policy_mut(SessionMode::Plan).mcp_access = McpToolAccess::PlanScoped;
    let tools = registry("command", Arc::new(Mutex::new(vec![])));
    let fixture = Arc::new(LazyMcpFixture::new(tools.clone()));
    let provider = ScriptedProvider::new([
        Ok(Message::assistant("first")),
        Ok(Message::assistant("second")),
    ]);
    let (_dir, transcript) = test_transcript();
    let mut engine = SessionEngine::builder(
        provider,
        tools.clone(),
        session_policies.clone(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_mcp(fixture.clone())
    .build()
    .unwrap();

    // Construction and startup context snapshots never connect MCP.
    assert!(engine.restored_model_contexts().is_ok());
    assert_eq!(fixture.connect_calls.load(Relaxed), 0);

    // Non-MCP commands (e.g. Compact before a prompt) never connect MCP.
    let (events, mut rx) = session_event_channel(64);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Compact {
                mode: SessionMode::Build,
            }),
            &events,
        )
        .await
        .unwrap();
    let _ = collect_events(&mut rx).await;
    assert_eq!(fixture.connect_calls.load(Relaxed), 0);

    // First prompt lazily connects MCP before pinning Initial tools and instructions.
    let (events, mut rx) = session_event_channel(64);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                text: "first prompt".into(),
                mode: SessionMode::Build,
                behavior: zevria_foundation::RequestBehavior::Standard,
                references: vec![],
            }),
            &events,
        )
        .await
        .unwrap();
    let first_events = collect_events(&mut rx).await;
    assert_eq!(fixture.connect_calls.load(Relaxed), 1);
    let loading_true = first_events
        .iter()
        .position(|e| {
            matches!(
                e,
                SessionEvent::Manage(ManagementEvent::McpLoading {
                    loading: true,
                    pending: 1
                })
            )
        })
        .expect("McpLoading(true)");
    let loading_false = first_events
        .iter()
        .position(|e| {
            matches!(
                e,
                SessionEvent::Manage(ManagementEvent::McpLoading {
                    loading: false,
                    pending: 0
                })
            )
        })
        .expect("McpLoading(false)");
    let changed = first_events
        .iter()
        .position(|e| {
            matches!(
                e,
                SessionEvent::Manage(ManagementEvent::McpChanged { diagnostics, .. })
                    if diagnostics == &["MCP 'optional': offline"]
            )
        })
        .expect("McpChanged with diagnostics");
    let started = first_events
        .iter()
        .position(|e| matches!(e, SessionEvent::Turn(TurnEvent::Started { .. })))
        .expect("TurnStarted");
    assert!(loading_true < loading_false && loading_false < changed && changed < started);

    // Second prompt takes the fast path (no reconnect) and extends the exact prefix.
    submit(&mut engine, SessionMode::Build, "second prompt").await;
    assert_eq!(fixture.connect_calls.load(Relaxed), 1);
    {
        let requests = engine.provider.requests.lock().unwrap();
        assert_eq!(requests[0].instructions, requests[1].instructions);
        assert_eq!(requests[0].tools, requests[1].tools);
        assert!(
            names(&requests[0].tools).contains(&"mcp__lazy__read"),
            "Initial tool window must already include lazily connected MCP tools"
        );
        assert!(requests[1].input.starts_with(&requests[0].input));
        assert!(
            !requests[0]
                .input
                .iter()
                .any(|item| matches!(item, OwnedModelRequestItem::AdditionalTools(_))),
            "fresh session must pin MCP tools in Initial, not AdditionalTools"
        );
    }

    // Resumed session with a fresh lazy MCP manager must not connect on restore,
    // must not compute phantom revocations, and must preserve the exact prefix on first turn.
    let saved_items = engine.conversation().items().to_vec();
    let first_saved_input = engine.provider.requests.lock().unwrap()[1].input.clone();
    let resumed_tools = registry("command", Arc::new(Mutex::new(vec![])));
    let resumed_fixture = Arc::new(LazyMcpFixture::new(resumed_tools.clone()));
    let (_dir2, transcript2) = test_transcript();
    let mut resumed = SessionEngine::builder(
        ScriptedProvider::new([Ok(Message::assistant("resumed reply"))]),
        resumed_tools,
        session_policies,
        transcript2,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_transcript_items(saved_items)
    .unwrap()
    .with_mcp(resumed_fixture.clone())
    .build()
    .unwrap();
    assert!(resumed.restored_model_contexts().is_ok());
    assert_eq!(resumed_fixture.connect_calls.load(Relaxed), 0);

    submit(&mut resumed, SessionMode::Build, "third prompt").await;
    assert_eq!(resumed_fixture.connect_calls.load(Relaxed), 1);
    let resumed_requests = resumed.provider.requests.lock().unwrap();
    assert!(
        resumed_requests[0].input.starts_with(&first_saved_input),
        "resumed lazy MCP turn must extend the exact prior prefix"
    );
    assert!(
        !resumed_requests[0].input.iter().any(|item| matches!(
            item,
            OwnedModelRequestItem::DeveloperInstruction(d) if d.text.contains("revoke \"lazy\"")
        )),
        "resumed lazy MCP turn must emit zero spurious revocations"
    );
    assert!(
        !resumed_requests[0]
            .input
            .iter()
            .any(|item| matches!(item, OwnedModelRequestItem::AdditionalTools(_))),
        "resumed lazy MCP turn must emit zero spurious AdditionalTools"
    );
}

#[tokio::test]
async fn lazy_mcp_handles_required_failure_retry_cancellation_and_side_chat() {
    use std::sync::atomic::Ordering::Relaxed;
    use zevria_foundation::McpToolAccess;

    let mut session_policies = policies();
    session_policies.policy_mut(SessionMode::Build).mcp_access = McpToolAccess::AllEnabled;
    let tools = registry("command", Arc::new(Mutex::new(vec![])));
    let fixture = Arc::new(LazyMcpFixture::new(tools.clone()));
    fixture.required_fail.store(true, Relaxed);
    let (_dir, transcript) = test_transcript();
    let mut engine = SessionEngine::builder(
        ScriptedProvider::new([Ok(Message::assistant("after retry"))]),
        tools.clone(),
        session_policies.clone(),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_mcp(fixture.clone())
    .build()
    .unwrap();

    // Required failure rejects before committing the prompt.
    let (events, mut rx) = session_event_channel(64);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                text: "blocked by required mcp".into(),
                mode: SessionMode::Build,
                behavior: zevria_foundation::RequestBehavior::Standard,
                references: vec![],
            }),
            &events,
        )
        .await
        .unwrap();
    let rejected = collect_events(&mut rx).await;
    assert!(rejected.iter().any(|event| matches!(
        event,
        SessionEvent::Turn(TurnEvent::Rejected { error, .. })
            if error.contains("required MCP servers failed: lazy")
    )));
    assert!(engine.history().is_empty());

    // Cancellation during lazy MCP startup emits Cancelled without committing.
    fixture.required_fail.store(false, Relaxed);
    fixture.park_connect.store(true, Relaxed);
    let (events, mut rx) = session_event_channel(64);
    let cancel = CancellationToken::new();
    let turn = zevria_session_api::TurnContext::new(
        zevria_foundation::TurnId::new(9),
        SessionMode::Build,
        cancel.clone(),
    );
    let handle = {
        let fixture = fixture.clone();
        async move {
            fixture.connect_entered.notified().await;
            cancel.cancel();
        }
    };
    let (turn_result, ()) = tokio::join!(
        engine.handle_turn(
            TurnCommand::Submit {
                text: "cancelled during mcp".into(),
                mode: SessionMode::Build,
                behavior: zevria_foundation::RequestBehavior::Standard,
                references: vec![],
            },
            &turn,
            &events,
        ),
        handle
    );
    turn_result.unwrap();
    let cancelled = collect_events(&mut rx).await;
    assert!(
        cancelled
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Cancelled { .. })))
    );
    assert!(engine.history().is_empty());

    // After unblocking, InvokeMcpPrompt as the very first committed turn connects MCP and succeeds.
    fixture.park_connect.store(false, Relaxed);
    let (events, mut rx) = session_event_channel(64);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::InvokeMcpPrompt {
                server: "lazy".parse().unwrap(),
                prompt: "hello".into(),
                arguments: Default::default(),
                mode: SessionMode::Build,
            }),
            &events,
        )
        .await
        .unwrap();
    let completed = collect_events(&mut rx).await;
    assert!(
        completed
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
    );
    assert!(
        format!("{:?}", engine.provider.requests.lock().unwrap()[0].prompt)
            .contains("[MCP prompt: lazy:hello]")
    );

    // Side Chat connects lazy MCP only when its frozen/inherited tools include an MCP tool.
    for with_mcp_tool in [false, true] {
        let side_tools = registry("command", Arc::new(Mutex::new(vec![])));
        let side_fixture = Arc::new(LazyMcpFixture::new(side_tools.clone()));
        let mut frozen = vec![zevria_model::ToolDeclaration {
            name: "command".into(),
            description: "cmd".into(),
            parameters: json!({"type":"object","properties":{}}),
            strict: None,
        }];
        if with_mcp_tool {
            frozen.push(zevria_model::ToolDeclaration {
                name: "mcp__lazy__read".into(),
                description: "lazy".into(),
                parameters: json!({"type":"object","properties":{}}),
                strict: Some(false),
            });
        }
        let (_dir, transcript) = test_transcript();
        let mut side = SessionEngine::builder(
            ScriptedProvider::new([Ok(Message::assistant("side answer"))]),
            side_tools.clone(),
            session_policies.clone(),
            transcript,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_read_only_side_chat(crate::session::SideChatReadOnlyConfig {
            quoted_excerpt: None,
            skills_enabled: false,
            mode: SessionMode::Build,
            instructions: Arc::from("side instructions"),
            frozen_tools: Arc::new(zevria_model::ToolDeclarations::new(frozen).unwrap()),
            mcp_tools: Some(side_tools),
            mcp: Some(side_fixture.clone()),
        })
        .build()
        .unwrap();
        let (events, _rx) = session_event_channel(32);
        side.handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                text: "side question".into(),
                mode: SessionMode::Build,
                behavior: zevria_foundation::RequestBehavior::SideChat,
                references: vec![],
            }),
            &events,
        )
        .await
        .unwrap();
        assert_eq!(
            side_fixture.side_chat_calls.load(Relaxed),
            usize::from(with_mcp_tool)
        );
    }
}
