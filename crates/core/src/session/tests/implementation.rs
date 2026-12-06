use super::*;
use zevria_foundation::SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME;
use zevria_session_api::{
    ImplementationFixOutcome, ImplementationFixRequest, LoadedImplementation,
    PlanImplementationService,
};
use zevria_workflow::{
    CodeDriftReport, ImplementationReviewScope, ImplementationReviewSubmission,
    ImplementationStatus, PlanImplementationRecord, WorkspaceCodeState, WorkspaceSnapshot,
};

#[derive(Default)]
struct ImplementationStore {
    records: Mutex<Vec<PlanImplementationRecord>>,
    drifted: AtomicBool,
    reject_next_review_save: AtomicBool,
}

impl PlanImplementationService for ImplementationStore {
    fn record_approved(&self, record: PlanImplementationRecord) -> anyhow::Result<()> {
        self.save_implementation(record)
    }
    fn save_implementation(&self, record: PlanImplementationRecord) -> anyhow::Result<()> {
        if !record.reviews.is_empty() && self.reject_next_review_save.swap(false, Ordering::SeqCst)
        {
            anyhow::bail!("Build changed while the review was being saved");
        }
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
    fn capture_workspace_snapshot(
        &self,
        _: &[String],
        _: Option<&str>,
    ) -> anyhow::Result<(WorkspaceSnapshot, WorkspaceCodeState)> {
        Ok(Default::default())
    }
    fn check_code_drift(&self, _: &WorkspaceCodeState) -> anyhow::Result<Option<CodeDriftReport>> {
        Ok(self
            .drifted
            .load(Ordering::SeqCst)
            .then(|| CodeDriftReport {
                changed_files: vec!["src/lib.rs".into()],
                ..Default::default()
            }))
    }
    fn run_fix<'a>(
        &'a self,
        _: ImplementationFixRequest,
        _: SessionEventSender,
        _: TurnContext,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = anyhow::Result<ImplementationFixOutcome>> + Send + 'a>,
    > {
        panic!("stale review must not launch a fixer")
    }
}

struct ReviewSubmissionFixture;
impl Tool for ReviewSubmissionFixture {
    const NAME: &'static str = SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME;
    type Args = ImplementationReviewSubmission;
    type Output = String;
    type Error = std::io::Error;

    fn description(&self) -> String {
        "Review submission fixture".into()
    }
    fn parameters(&self) -> serde_json::Value {
        json!({"type":"object"})
    }
    async fn call(
        &self,
        context: &mut ToolContext,
        submission: Self::Args,
    ) -> Result<String, Self::Error> {
        assert!(context.scope::<ImplementationReviewScope>().is_some());
        let validated = submission
            .validate()
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        context.insert_result(validated).unwrap();
        Ok("accepted".into())
    }
}

#[tokio::test]
async fn review_reuses_plan_policy_and_history_and_stale_fix_never_dispatches() {
    let (artifact, items) = ready_plan_fixture();
    let (plan_dir, mut plan_writer) = test_transcript();
    persist_fixture(&mut plan_writer, &items);
    let report = json!({"verdict":"needs_fixes", "summary":"Missing invariant test", "inspected_files":["src/lib.rs"],
        "validation_evidence":[], "findings":[{"id":"F1", "category":"validation_gap", "title":"Add invariant test",
        "details":"The negative case is missing", "plan_reference":"Validation", "files":["src/lib.rs"], "evidence":"No negative case in the test module."}]});
    let final_response = ModelResponse::from_replay(ProviderReplay::openai_responses(
        test_profile(),
        vec![json!({
            "type":"message", "id":"msg_review", "role":"assistant", "status":"completed",
            "content":[{"type":"output_text", "text":"Review complete"}]
        })],
    ))
    .unwrap();
    let review_summary = final_response.message().clone();
    let rejected_summary = Message::assistant("This review lost the Build race");
    let provider = ScriptedProvider::with_model_responses([
        ModelResponse::plain(Message::assistant(
            "Draft discussion, not an approved artifact",
        )),
        ModelResponse::plain(Message::assistant("Premature review prose")),
        ModelResponse::plain(Message::Assistant(
            rig_core::message::AssistantMessage::new(vec![
                named_tool_call(
                    "edit-denied",
                    "write",
                    json!({"file_path":"src/lib.rs", "content":"mutated"}),
                ),
                named_tool_call("plan-denied", "submit_plan", json!({})),
                named_tool_call(
                    "review",
                    SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME,
                    report.clone(),
                ),
                named_tool_call("later-tool-denied", "command", json!({"command":"true"})),
            ]),
        )),
        Ok(final_response),
        ModelResponse::plain(Message::Assistant(
            rig_core::message::AssistantMessage::new(vec![named_tool_call(
                "racing-review",
                SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME,
                report,
            )]),
        )),
        ModelResponse::plain(rejected_summary.clone()),
    ]);
    let requests = Arc::clone(&provider.requests);
    let mut policies = test_policies();
    policies.policy_mut(SessionMode::Plan).allowed_tool_names =
        Some(vec![SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME.into()]);
    let store = Arc::new(ImplementationStore::default());
    let mut plan = SessionEngine::new(
        provider,
        ToolServer::new().tool(ReviewSubmissionFixture).run(),
        policies,
        plan_writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_fixture(items)
    .unwrap()
    .with_incremental_tools(true)
    .with_implementation_service(store.clone());
    let (events, mut receiver) = session_event_channel(256);
    plan.handle_command(
        SessionCommand::Turn(TurnCommand::ResolvePlan {
            expected: artifact.version,
            decision: PlanDecision::Implement,
        }),
        &events,
    )
    .await
    .unwrap();
    assert_eq!(plan.selected_mode(), SessionMode::Plan);
    let handoff = collect_events(&mut receiver)
        .await
        .into_iter()
        .find_map(|event| match event {
            SessionEvent::Plan(zevria_session_api::PlanEvent::FreshHandoffRequested {
                handoff,
            }) => Some(handoff),
            _ => None,
        })
        .expect("typed handoff");
    assert!(plan.has_pending_fresh_handoff());
    plan.handle_command(
        SessionCommand::Turn(TurnCommand::ReviewImplementation { target: None }),
        &events,
    )
    .await
    .unwrap();
    assert!(collect_events(&mut receiver).await.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { error, .. }) if error.contains("not started"))));
    assert!(requests.lock().unwrap().is_empty());

    let (_build_dir, build_writer) = test_transcript();
    let mut build = SessionEngine::new(
        ScriptedProvider::new([Ok(Message::assistant("Implemented"))]),
        ToolServer::new().run(),
        test_policies(),
        build_writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_implementation_service(store.clone());
    build
        .handle_command(
            SessionCommand::Turn(TurnCommand::StartFromPlan {
                handoff: handoff.clone(),
            }),
            &events,
        )
        .await
        .unwrap();
    assert!(matches!(
        store.records.lock().unwrap()[0].status,
        ImplementationStatus::Completed { .. }
    ));
    assert!(!plan.has_pending_fresh_handoff());
    plan.handle_command(
        SessionCommand::Turn(TurnCommand::Submit {
            text: "A new draft conversation".into(),
            mode: SessionMode::Plan,
            behavior: zevria_foundation::RequestBehavior::Standard,
            references: vec![],
        }),
        &events,
    )
    .await
    .unwrap();
    let state_before = plan.plan_state().unwrap().clone();
    let declarations_before = plan
        .conversation
        .items()
        .iter()
        .filter(|item| matches!(item, TranscriptItem::ToolDeclarations(_)))
        .count();
    plan.handle_command(
        SessionCommand::Turn(TurnCommand::ReviewImplementation {
            target: Some(handoff.implementation_id.short_id()),
        }),
        &events,
    )
    .await
    .unwrap();
    assert_eq!(&state_before, plan.plan_state().unwrap());
    let updates = collect_events(&mut receiver).await;
    let live_report = updates
        .iter()
        .position(|item| {
            matches!(
                item,
                SessionEvent::Plan(
                    zevria_session_api::PlanEvent::ImplementationReviewCompleted { .. }
                )
            )
        })
        .unwrap();
    let live_summary = updates.iter().position(|item| matches!(item, SessionEvent::Turn(TurnEvent::Completed { message, .. }) if message == &review_summary)).unwrap();
    let live_preview = updates
        .iter()
        .position(|item| {
            matches!(
                item,
                SessionEvent::Turn(TurnEvent::ResponseAttemptUpdated { .. })
            )
        })
        .unwrap();
    assert!(live_report < live_preview && live_preview < live_summary);
    let transcript = plan.conversation.items();
    let saved_report = transcript
        .iter()
        .position(|item| {
            matches!(
                item.plan_record(),
                Some(zevria_workflow::PlanRecord::ImplementationReviewCompleted { .. })
            )
        })
        .unwrap();
    let saved_summary = transcript
        .iter()
        .position(|item| item.message() == Some(&review_summary))
        .unwrap();
    assert!(saved_report < saved_summary);
    assert_eq!(
        transcript
            .iter()
            .filter(|item| matches!(item, TranscriptItem::ToolDeclarations(_)))
            .count(),
        declarations_before
    );
    assert_eq!(transcript.iter().filter(|item| matches!(item, TranscriptItem::RequestDirective(directive) if directive.kind == zevria_instructions::RequestDirectiveKind::Correction)).count(), 1);
    assert!(transcript.iter().any(|item| matches!(item, TranscriptItem::ToolResults { metadata, .. } if metadata.iter().filter(|result| result.outcome == ToolCallOutcome::Denied).count() == 3)));
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0].instructions, requests[1].instructions);
        assert_eq!(requests[0].tools, requests[1].tools);
        assert_eq!(requests[1].model_role, ModelRole::Plan);
        assert!(format!("{:?}", requests[1].prompt).contains("Approved plan (verbatim)"));
    }
    let restored = zevria_transcript::validate_session_replay(transcript).unwrap();
    assert_eq!(
        restored.plan_ledger.reviews[0].plan_version,
        artifact.version
    );
    assert_eq!(restored.plan_ledger.reviews[0].findings[0].id, "F1");
    let saved_review_id = restored.plan_ledger.reviews[0].review_id;
    store.drifted.store(true, Ordering::SeqCst);
    plan.handle_command(
        SessionCommand::Turn(TurnCommand::FixImplementation {
            scope: Some("F1: test only".into()),
        }),
        &events,
    )
    .await
    .unwrap();
    assert!(collect_events(&mut receiver).await.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { error, .. }) if error.contains("src/lib.rs") && error.matches("/review-implementation").count() == 1)));
    assert!(
        plan.conversation
            .replay()
            .unwrap()
            .plan_ledger
            .fixes
            .is_empty()
    );
    // Simulate the store's update lock rejecting a newer review after the
    // initial Build snapshot check succeeded.
    store.reject_next_review_save.store(true, Ordering::SeqCst);
    plan.handle_command(
        SessionCommand::Turn(TurnCommand::ReviewImplementation { target: None }),
        &events,
    )
    .await
    .unwrap();
    let updates = collect_events(&mut receiver).await;
    assert!(updates.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { error, .. }) if error.contains("Build changed while the review was being saved"))));
    assert!(!updates.iter().any(|event| matches!(
        event,
        SessionEvent::Plan(zevria_session_api::PlanEvent::ImplementationReviewCompleted { .. })
            | SessionEvent::Turn(TurnEvent::Completed { .. })
    )));
    let reloaded = zevria_transcript::load(plan.conversation.path()).unwrap();
    assert!(
        !reloaded
            .iter()
            .any(|item| item.message() == Some(&rejected_summary))
    );
    let replay = zevria_transcript::validate_session_replay(&reloaded).unwrap();
    assert_eq!(replay.plan_ledger.reviews.len(), 1);
    assert_eq!(replay.plan_ledger.reviews[0].review_id, saved_review_id);
    drop(plan_dir);
}

struct FixSubmissionFixture;
impl Tool for FixSubmissionFixture {
    const NAME: &'static str = zevria_foundation::SUBMIT_FIX_RESULT_TOOL_NAME;
    type Args = zevria_workflow::ImplementationFixSubmission;
    type Output = String;
    type Error = std::io::Error;

    fn description(&self) -> String {
        "Fix submission fixture".into()
    }
    fn parameters(&self) -> serde_json::Value {
        json!({"type":"object"})
    }
    async fn call(
        &self,
        context: &mut ToolContext,
        submission: Self::Args,
    ) -> Result<String, Self::Error> {
        let scope = context
            .scope::<zevria_workflow::ImplementationFixScope>()
            .expect("private authorization");
        let validated = submission
            .validate(&scope)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        context.insert_result(validated).unwrap();
        Ok("accepted".into())
    }
}

#[tokio::test]
async fn isolated_fix_dispatch_has_only_authorized_input_and_a_private_result_tool() {
    let (artifact, _) = ready_plan_fixture();
    let (directory, writer) = test_transcript();
    let provider = ScriptedProvider::new([
        Ok(Message::assistant("Premature fix")),
        Ok(Message::Assistant(
            rig_core::message::AssistantMessage::new(vec![
                named_tool_call(
                    "unauthorized",
                    FixSubmissionFixture::NAME,
                    json!({"status":"applied", "summary":"Invalid", "addressed_finding_ids":["F2"], "stale_finding_ids":[]}),
                ),
                named_tool_call(
                    "authorized",
                    FixSubmissionFixture::NAME,
                    json!({"status":"applied", "summary":"Verified F1", "addressed_finding_ids":["F1"], "stale_finding_ids":[]}),
                ),
            ]),
        )),
        Ok(Message::assistant("Fix complete")),
    ]);
    let requests = provider.requests.clone();
    let mut engine = SessionEngine::new(
        provider,
        ToolServer::new().tool(FixSubmissionFixture).run(),
        test_policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    let request = zevria_session_api::ImplementationFixRequest {
        fix_id: zevria_workflow::PlanFixId::new(),
        plan_session_id: "ORIGINAL_SESSION_PRIVATE".into(),
        implementation_id: zevria_workflow::PlanImplementationId::new(),
        review_id: zevria_workflow::PlanReviewId::new(),
        plan_artifact: artifact,
        authorized_findings: vec![zevria_workflow::ImplementationFinding {
            id: "F1".into(),
            category: zevria_workflow::ImplementationFindingCategory::ValidationGap,
            title: "Add an invariant test".into(),
            details: "The negative case needs a test".into(),
            plan_reference: "Validation".into(),
            files: vec!["src/lib.rs".into()],
            evidence: "Missing negative case".into(),
        }],
        authorized_scope: "tests only".into(),
        reviewed_code_state: WorkspaceCodeState::default(),
        build_model: zevria_model::models::ModelSelection::new(
            test_profile(),
            zevria_foundation::ReasoningLevel::Medium,
        ),
    };
    let (events, _receiver) = session_event_channel(128);
    let turn = TurnContext::new(
        TurnId::new(1),
        SessionMode::Build,
        tokio_util::sync::CancellationToken::new(),
    );
    let result = engine
        .execute_isolated_implementation_fix(&request, &events, &turn)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.addressed_finding_ids, ["F1"]);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].model_role, ModelRole::Build);
    let input = format!("{:?}", requests[0].input);
    assert!(input.contains(&request.plan_artifact.version.to_string()));
    assert!(input.contains("tests only"));
    assert!(!input.contains("ORIGINAL_SESSION_PRIVATE"));
    assert!(!input.contains("F2"));
    drop(directory);
}
