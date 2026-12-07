use super::*;
use zevria_session_api::ImplementationFixRequest;
use zevria_workflow::{
    ImplementationFinding, ImplementationFindingCategory, ImplementationFixStatus,
    ImplementationReviewRecord, ImplementationReviewVerdict, PlanFixId, PlanHandoff, PlanRecord,
    PlanReviewId,
};

struct LinkedBuild<P: ModelProvider> {
    _directory: tempfile::TempDir,
    engine: SessionEngine<P>,
    store: Arc<ImplementationStore>,
    request: ImplementationFixRequest,
    original: PlanImplementationRecord,
}

impl<P: ModelProvider> LinkedBuild<P> {
    async fn start(provider: P) -> Self {
        let (directory, writer) = test_transcript();
        let handoff = PlanHandoff::new(PlanImplementationId::new(), ready_plan_fixture().0, "plan");
        let store = Arc::new(ImplementationStore::default());
        store
            .record_approved(PlanImplementationRecord::approved(&handoff, 1))
            .unwrap();
        let mut engine = SessionEngine::new(
            provider,
            ToolServer::new().tool(FixSubmissionFixture).run(),
            test_policies(),
            writer,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_implementation_service(store.clone());
        let (events, mut updates) = session_event_channel(128);
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::StartFromPlan {
                    handoff: Box::new(handoff.clone()),
                }),
                &events,
            )
            .await
            .unwrap();
        assert!(
            collect_events(&mut updates)
                .await
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Completed { .. })))
        );
        let build_session_id = engine.conversation.session_id().to_owned();
        let mut original = store.records.lock().unwrap()[0].clone();
        let ImplementationStatus::Completed {
            completed_at_unix_ms,
        } = original.status
        else {
            panic!("Build completed")
        };
        assert!(original.result.is_some());
        let review = ImplementationReviewRecord {
            review_id: PlanReviewId::new(),
            implementation_id: handoff.implementation_id,
            plan_session_id: handoff.source_session_id.clone(),
            build_session_id: build_session_id.clone(),
            plan_version: handoff.artifact.version,
            verdict: ImplementationReviewVerdict::NeedsFixes,
            summary: "Missing invariant".into(),
            findings: vec![ImplementationFinding {
                id: "F1".into(),
                category: ImplementationFindingCategory::ValidationGap,
                title: "Check invariant".into(),
                details: "Add the missing negative case".into(),
                plan_reference: "Validation".into(),
                files: vec!["src/lib.rs".into()],
                evidence: "No negative test".into(),
            }],
            inspected_files: vec!["src/lib.rs".into()],
            validation_evidence: vec![],
            completed_at_unix_ms,
        };
        let request = ImplementationFixRequest {
            fix_id: PlanFixId::new(),
            plan_session_id: handoff.source_session_id.clone(),
            build_session_id,
            build_transcript_path: engine.conversation.path().to_owned(),
            implementation_id: handoff.implementation_id,
            review_id: review.review_id,
            plan_version: handoff.artifact.version,
            plan_digest: original.plan_digest.clone(),
            plan_markdown_path: format!(
                ".zevria/plans/{}/{}-durable-approval-workflow.md",
                handoff.source_session_id, handoff.artifact.version.id
            ),
            authorized_findings: review.findings.clone(),
            authorized_scope: "tests only".into(),
        };
        original.reviews.push(review);
        store.save_implementation(original.clone()).unwrap();
        Self {
            _directory: directory,
            engine,
            store,
            request,
            original,
        }
    }

    async fn execute(&mut self) -> Vec<SessionEvent> {
        let (events, mut updates) = session_event_channel(128);
        self.engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::ExecuteImplementationFix {
                    request: Box::new(self.request.clone()),
                }),
                &events,
            )
            .await
            .unwrap();
        collect_events(&mut updates).await
    }

    fn assert_fix_settled(&self, updates: &[SessionEvent], status: ImplementationFixStatus) {
        let records = self.store.records.lock().unwrap();
        let saved = &records[0];
        assert!(saved.pending_fixes.is_empty());
        assert!(saved.has_fix_for_review(self.request.review_id));
        assert_eq!(saved.status, self.original.status);
        assert_eq!(saved.result, self.original.result);
        let [fix] = saved.fixes.as_slice() else {
            panic!("one stored fix, got {:?}", saved.fixes)
        };
        assert_eq!(fix.status, status);
        assert_eq!(fix.review_id, self.request.review_id);
        assert_eq!(fix.build_session_id, self.request.build_session_id);
        assert_eq!(fix.fix_id, self.request.fix_id);
        let start = updates.iter().position(|event| matches!(event, SessionEvent::Plan(PlanEvent::ImplementationFixStarted { fix_id, .. }) if *fix_id == fix.fix_id)).expect("fix accepted");
        let completed = updates.iter().position(|event| matches!(event, SessionEvent::Plan(PlanEvent::ImplementationFixCompleted { fix: result, .. }) if result.as_ref() == fix)).expect("typed completion");
        let terminal = updates
            .iter()
            .position(|event| {
                if status == ImplementationFixStatus::Cancelled {
                    matches!(event, SessionEvent::Turn(TurnEvent::Cancelled { .. }))
                } else {
                    matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. }))
                }
            })
            .expect("terminal turn event");
        assert!(start < completed && completed < terminal);
        let items = zevria_transcript::load(self.engine.conversation.path()).unwrap();
        let replay = zevria_transcript::validate_session_replay(&items).unwrap();
        assert_eq!(
            replay.plan_ledger.fixes.as_slice(),
            std::slice::from_ref(fix)
        );
        assert!(!replay.instructions.is_implementation_fix());
        assert!(items.iter().any(|item| matches!(item.plan_record(), Some(PlanRecord::ImplementationFixStarted { build_session_id, .. }) if build_session_id == &fix.build_session_id)));
    }
}

#[tokio::test]
async fn implementation_fix_rejects_wrong_plan_metadata_and_malformed_paths() {
    let provider = ScriptedProvider::new([Ok(Message::assistant("Original Build"))]);
    let requests = provider.requests.clone();
    let mut build = LinkedBuild::start(provider).await;
    let before = build.engine.conversation.items().to_vec();
    let transcript = build.engine.conversation.path().to_owned();
    let on_disk = std::fs::read(&transcript).unwrap();
    let valid = build.request.clone();
    let link_error = "does not match this Build session and its approved plan";
    let invalid_links = [
        (
            ImplementationFixRequest {
                plan_digest: plan_markdown_digest("# A different Plan"),
                ..valid.clone()
            },
            link_error,
        ),
        (
            ImplementationFixRequest {
                plan_version: PlanVersion {
                    revision: valid.plan_version.revision + 1,
                    ..valid.plan_version
                },
                ..valid.clone()
            },
            link_error,
        ),
    ];
    let id = valid.plan_version.id;
    let prefix = format!(".zevria/plans/{}/{id}-", valid.plan_session_id);
    let malformed_paths = [
        format!("/{}", valid.plan_markdown_path),
        format!(
            ".zevria/plans/{}/{id}-other-session.md",
            valid.build_session_id
        ),
        format!(
            ".zevria/plans/{}/{}-other-plan.md",
            valid.plan_session_id,
            PlanId::new(),
        ),
        format!("{prefix}.md"),
        format!("{prefix}no-extension"),
        format!("{prefix}nested/slug.md"),
        format!("{prefix}nested\\slug.md"),
        format!("{prefix}nul\0slug.md"),
    ];
    let invalid_paths = malformed_paths.into_iter().map(|plan_markdown_path| {
        (
            ImplementationFixRequest {
                plan_markdown_path,
                ..valid.clone()
            },
            "no longer matches this fix authorization",
        )
    });
    for (invalid, reason) in invalid_links.into_iter().chain(invalid_paths) {
        build.request = invalid;
        let events = build.execute().await;
        assert!(events.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { error, .. }) if error.contains(reason))), "{events:?}");
    }
    assert_eq!(build.engine.conversation.items(), before);
    assert_eq!(std::fs::read(&transcript).unwrap(), on_disk);
    assert_eq!(requests.lock().unwrap().len(), 1, "no fix model call");
    assert_eq!(
        build.store.records.lock().unwrap().as_slice(),
        [build.original]
    );
}

#[tokio::test]
async fn implementation_fix_rejects_delayed_authorization_after_an_aligned_review() {
    let provider = ScriptedProvider::new([Ok(Message::assistant("Original Build"))]);
    let requests = provider.requests.clone();
    let mut build = LinkedBuild::start(provider).await;
    let before = build.engine.conversation.items().to_vec();
    let mut updated = build.original.clone();
    // Same reviewed bytes and even the same millisecond, but saved later.
    updated.reviews.push(ImplementationReviewRecord {
        review_id: PlanReviewId::new(),
        verdict: ImplementationReviewVerdict::Aligned,
        summary: "The implementation is aligned".into(),
        findings: vec![],
        ..updated.reviews[0].clone()
    });
    build.store.save_implementation(updated.clone()).unwrap();
    let events = build.execute().await;
    assert!(events.iter().any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Rejected { error, .. }) if error.contains("latest completed review"))));
    assert_eq!(build.engine.conversation.items(), before);
    assert_eq!(requests.lock().unwrap().len(), 1, "no fix model call");
    assert_eq!(build.store.records.lock().unwrap().as_slice(), [updated]);
}

#[tokio::test]
async fn implementation_fix_settles_blocked_stale_and_failed_without_changing_build_result() {
    use ImplementationFixStatus::{Blocked, Failed, StaleNeedsReReview};
    for (status, submission, stale) in [
        (Blocked, Some("blocked"), vec![]),
        (StaleNeedsReReview, Some("stale_needs_rereview"), vec!["F1"]),
        (Failed, None, vec![]),
    ] {
        let mut responses = vec![Ok(Message::assistant("Original Build"))];
        if let Some(submission) = submission {
            responses.extend([
                Ok(Message::Assistant(rig_core::message::AssistantMessage::new(vec![named_tool_call("result", FixSubmissionFixture::NAME, json!({
                    "status": submission, "summary":"The fix could not be applied", "addressed_finding_ids":[], "stale_finding_ids":stale,
                }))]))),
                Ok(Message::assistant("No speculative repair was made.")),
            ]);
        } else {
            responses.push(Err(anyhow::anyhow!("fixture model failure")));
        }
        let mut build = LinkedBuild::start(ScriptedProvider::new(responses)).await;
        let events = build.execute().await;
        build.assert_fix_settled(&events, status);
    }
}

#[tokio::test]
async fn implementation_fix_settles_cancellation_after_dispatch_without_changing_build_result() {
    let mut build = LinkedBuild::start(FirstResponseThenPendingProvider {
        first: Some(Message::assistant("Original Build")),
        cancelled: Arc::new(AtomicBool::new(false)),
    })
    .await;
    let (events, mut updates) = session_event_channel(128);
    let token = tokio_util::sync::CancellationToken::new();
    let turn = TurnContext::new(TurnId::new(2), SessionMode::Build, token.clone());
    let mut observed = Vec::new();
    let cancel = async {
        loop {
            if let SessionUpdate::Lifecycle(event) =
                updates.recv().await.expect("fix dispatch event")
            {
                let dispatched = matches!(
                    event,
                    SessionEvent::Turn(TurnEvent::ModelCallStarted { .. })
                );
                observed.push(event);
                if dispatched {
                    token.cancel();
                    break;
                }
            }
        }
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(
            build
                .engine
                .execute_implementation_fix(build.request.clone(), &events, &turn),
            cancel
        )
    })
    .await
    .expect("cancel the accepted fix");
    result.unwrap();
    observed.extend(collect_events(&mut updates).await);
    build.assert_fix_settled(&observed, ImplementationFixStatus::Cancelled);
}
