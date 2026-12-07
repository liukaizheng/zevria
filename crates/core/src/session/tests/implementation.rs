use super::*;

#[path = "implementation_outcome_tests.rs"]
mod implementation_outcome_tests;
use zevria_foundation::SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME;
use zevria_session_api::{LoadedImplementation, PlanEvent, PlanImplementationService};
use zevria_workflow::{
    CodeDriftReport, ImplementationFixRecord, ImplementationReviewScope,
    ImplementationReviewSubmission, ImplementationStatus, PendingImplementationFix,
    PlanImplementationId, PlanImplementationRecord, WorkspaceCodeState, WorkspaceSnapshot,
};

#[derive(Default)]
struct ImplementationStore {
    records: Mutex<Vec<PlanImplementationRecord>>,
    drifted: AtomicBool,
    reject_next_review_save: AtomicBool,
    transcripts: Mutex<std::collections::HashMap<String, std::path::PathBuf>>,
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
    fn session_transcript_path(&self, id: &str) -> anyhow::Result<Option<std::path::PathBuf>> {
        Ok(self.transcripts.lock().unwrap().get(id).cloned())
    }
    fn claim_fix(
        &self,
        plan_session_id: &str,
        implementation_id: PlanImplementationId,
        pending: PendingImplementationFix,
    ) -> anyhow::Result<()> {
        let mut records = self.records.lock().unwrap();
        let record = records
            .iter_mut()
            .find(|record| {
                record.plan_session_id == plan_session_id
                    && record.implementation_id == implementation_id
            })
            .unwrap();
        anyhow::ensure!(
            !record.has_fix_for_review(pending.review_id) && !record.has_fix_id(pending.fix_id),
            "already claimed"
        );
        anyhow::ensure!(
            record
                .reviews
                .last()
                .is_some_and(|review| review.review_id == pending.review_id),
            "this is no longer the latest completed review"
        );
        record.pending_fixes.push(pending);
        Ok(())
    }
    fn finish_fix(&self, fix: ImplementationFixRecord) -> anyhow::Result<()> {
        let mut records = self.records.lock().unwrap();
        let record = records
            .iter_mut()
            .find(|record| record.implementation_id == fix.implementation_id)
            .unwrap();
        let index = record
            .pending_fixes
            .iter()
            .position(|pending| pending.fix_id == fix.fix_id)
            .expect("claimed fix");
        record.pending_fixes.remove(index);
        record.fixes.push(fix);
        Ok(())
    }
    fn changed_paths(
        &self,
        edits: &[String],
        _: &WorkspaceCodeState,
        _: &WorkspaceCodeState,
    ) -> Vec<String> {
        edits.to_vec()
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
async fn implementation_review_and_fix_round_trip_preserves_both_prompt_prefixes() {
    let (artifact, mut items) = ready_plan_fixture();
    // This root was originally created as Build. Its incoming handoff does
    // not change its ownership of this new outgoing Plan approval.
    let incoming = zevria_workflow::PlanHandoff::new(
        PlanImplementationId::new(),
        ready_plan_fixture().0,
        "earlier-plan",
    );
    let earlier = incoming.implementation_id;
    items.insert(
        0,
        TranscriptItem::Plan(Box::new(zevria_workflow::PlanRecord::Handoff {
            handoff: incoming,
        })),
    );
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
    let plan_id = plan.conversation.session_id().to_owned();
    let plan_path = plan.conversation.path().to_path_buf();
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
        SessionCommand::Turn(TurnCommand::ReviewImplementation {
            target: Some(earlier.to_string()),
        }),
        &events,
    )
    .await
    .unwrap();
    assert!(collect_events(&mut receiver).await.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { error, .. }) if error.contains("No implementation matches"))));
    plan.handle_command(
        SessionCommand::Turn(TurnCommand::ReviewImplementation { target: None }),
        &events,
    )
    .await
    .unwrap();
    assert!(collect_events(&mut receiver).await.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { error, .. }) if error.contains("not started"))));
    assert!(requests.lock().unwrap().is_empty());

    let (_build_dir, build_writer) = test_transcript();
    let build_provider = ScriptedProvider::new([
        Ok(Message::assistant("Original Build history")),
        Ok(Message::Assistant(
            rig_core::message::AssistantMessage::new(vec![
                named_tool_call(
                    "background",
                    "command",
                    json!({"command":"true", "background":true}),
                ),
                named_tool_call("subtasks", "launch_subtasks", json!({})),
                named_tool_call("skill", "skill", json!({})),
                named_tool_call("mcp", "mcp__test__inspect", json!({})),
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
    let build_requests = build_provider.requests.clone();
    let mut build = SessionEngine::new(
        build_provider,
        ToolServer::new().tool(FixSubmissionFixture).run(),
        test_policies(),
        build_writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_incremental_tools(true)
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
    let build_id = build.conversation.session_id().to_owned();
    let build_path = build.conversation.path().to_path_buf();
    let build_prefix = build.conversation.items().to_vec();
    collect_events(&mut receiver).await;
    for target in [None, Some("wrong-target".into())] {
        build
            .handle_command(
                SessionCommand::Turn(TurnCommand::RequestImplementationReview { target }),
                &events,
            )
            .await
            .unwrap();
        assert!(
            collect_events(&mut receiver)
                .await
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { .. })))
        );
    }
    store
        .transcripts
        .lock()
        .unwrap()
        .insert(plan_id.clone(), plan_path.clone());
    build
        .handle_command(
            SessionCommand::Turn(TurnCommand::RequestImplementationReview {
                target: Some(build_id.clone()),
            }),
            &events,
        )
        .await
        .unwrap();
    let updates = collect_events(&mut receiver).await;
    let review_request = updates
        .iter()
        .find_map(|event| match event {
            SessionEvent::Plan(PlanEvent::ImplementationReviewRequested { request }) => {
                Some(request)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(review_request.plan_session_id, plan_id);
    assert_eq!(review_request.plan_transcript_path, plan_path);
    assert_eq!(build.conversation.items(), build_prefix);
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
            target: Some(review_request.implementation_id.to_string()),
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
    store.drifted.store(false, Ordering::SeqCst);
    let plan_prefix = plan.conversation.items().to_vec();
    let authorize = || {
        SessionCommand::Turn(TurnCommand::FixImplementation {
            scope: Some("F1: test only".into()),
        })
    };
    plan.handle_command(authorize(), &events).await.unwrap();
    assert!(collect_events(&mut receiver).await.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { error, .. }) if error.contains("original Build session"))));
    store
        .transcripts
        .lock()
        .unwrap()
        .insert(build_id.clone(), build_path.clone());
    plan.handle_command(authorize(), &events).await.unwrap();
    let request = collect_events(&mut receiver)
        .await
        .into_iter()
        .find_map(|event| match event {
            SessionEvent::Plan(PlanEvent::ImplementationFixRequested { request }) => Some(request),
            _ => None,
        })
        .expect("typed route to B");
    assert_eq!(plan.conversation.items(), plan_prefix);
    assert_eq!(request.build_session_id, build_id);
    let original_record = store.records.lock().unwrap()[0].clone();
    assert!(!original_record.has_fix_for_review(saved_review_id));
    let execute = || {
        SessionCommand::Turn(TurnCommand::ExecuteImplementationFix {
            request: request.clone(),
        })
    };
    store.drifted.store(true, Ordering::SeqCst);
    build.handle_command(execute(), &events).await.unwrap();
    assert!(collect_events(&mut receiver).await.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { error, .. }) if error.contains("src/lib.rs"))));
    assert_eq!(build.conversation.items(), build_prefix);
    assert!(!store.records.lock().unwrap()[0].has_fix_for_review(saved_review_id));
    store.drifted.store(false, Ordering::SeqCst);
    build.handle_command(execute(), &events).await.unwrap();
    assert!(
        collect_events(&mut receiver)
            .await
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
    );
    assert_eq!(build.conversation.session_id(), build_id);
    assert_eq!(
        &build.conversation.items()[..build_prefix.len()],
        build_prefix
    );
    assert!(build.conversation.items().iter().any(|item| matches!(item, TranscriptItem::ToolResults { metadata, .. } if metadata.iter().filter(|result| result.outcome == ToolCallOutcome::Denied).count() == 4)));
    {
        let requests = build_requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].instructions, requests[1].instructions);
        assert_eq!(requests[0].tools, requests[1].tools);
        assert!(format!("{:?}", requests[1].input).contains("Original Build history"));
    }
    {
        let records = store.records.lock().unwrap();
        let record = &records[0];
        assert_eq!(record.status, original_record.status);
        assert_eq!(record.result, original_record.result);
        assert!(record.pending_fixes.is_empty());
        assert_eq!(record.fixes[0].addressed_finding_ids, ["F1"]);
        assert_eq!(record.fixes[0].build_session_id, build_id);
    }
    build.handle_command(execute(), &events).await.unwrap();
    assert!(collect_events(&mut receiver).await.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { error, .. }) if error.contains("already been attempted"))));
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
    assert!(format!("{:?}", requests.lock().unwrap()[4].prompt).contains("Verified F1"));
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
            .expect("typed fix authorization");
        let validated = submission
            .validate(&scope)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        context.insert_result(validated).unwrap();
        Ok("accepted".into())
    }
}
