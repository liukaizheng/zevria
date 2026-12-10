use super::*;
use zevria_session_api::worker::EnsembleReviewExecution;
use zevria_workflow::ANTIGRAVITY_PLAN_HANDOFF_PLAN_ID;

const AGY_INITIAL_PLAN: &str = "# First proposal\r\n\r\n- Preserve these bytes.  \r\n";

struct AgyFixture {
    directory: tempfile::TempDir,
    supervisor: EnsembleSupervisor,
    logs: PathBuf,
}

impl AgyFixture {
    fn new(scenario: &str) -> Self {
        Self::with_questions(scenario, test_questions())
    }

    fn with_questions(scenario: &str, questions: QuestionRequester) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let script = directory.path().join("agy-fixture.py");
        std::fs::write(
            &script,
            python_fixture_script(include_str!("fixtures/antigravity_acp.py")),
        )
        .unwrap();
        let mut agent = fake_stdio_agent(
            &script,
            BTreeMap::from([
                ("FIXTURE".into(), directory.path().display().to_string()),
                ("SCENARIO".into(), scenario.into()),
            ]),
        );
        let defaults = EnsembleConfig::default();
        let agy = &defaults.agents["agy"];
        agent.label.clone_from(&agy.label);
        agent.plan_handoff_transport = agy.plan_handoff_transport;
        agent.review_system_prompt_transport = agy.review_system_prompt_transport;
        agent.plan_mode.clone_from(&agy.plan_mode);
        agent.review_mode.clone_from(&agy.review_mode);
        agent.args.extend([
            "--app-data-dir".into(),
            directory.path().join("app-data").display().to_string(),
        ]);
        let logs = directory.path().join("worker-logs");
        let supervisor = EnsembleSupervisor::new(
            named_single_agent_config("agy", agent),
            &workspace,
            logs.clone(),
            questions,
        )
        .unwrap();
        Self {
            directory,
            supervisor,
            logs,
        }
    }

    fn artifact(&self) -> PathBuf {
        self.directory
            .path()
            .join("app-data/brain/agy-fixture-session/implementation_plan.md")
    }

    async fn run(
        &self,
        workflow: EnsembleWorkflow,
    ) -> (AgentRunOutcome, Vec<AgentRunTranscriptRecord>) {
        let (_, outcome, records) = launch_fake_worker(
            &self.supervisor,
            &self.logs,
            workflow,
            "inspect the fixture",
        )
        .await;
        (outcome, records)
    }

    fn plan_start(&self) -> zevria_workflow::EnsembleStart {
        zevria_workflow::EnsembleStart {
            run_id: EnsembleRunId::new(),
            workflow: EnsembleWorkflow::Plan,
            prompt: "inspect the fixture".into(),
            agents: self.supervisor.workers(EnsembleWorkflow::Plan).unwrap(),
        }
    }

    fn plan(
        &self,
        start: &zevria_workflow::EnsembleStart,
        previous: Option<WorkerReviewState>,
    ) -> AgyPlanDriver {
        let resume = previous.is_some();
        let mut state = previous.unwrap_or_else(|| WorkerReviewState::new(start.agents[0].clone()));
        if !resume {
            state
                .apply(&WorkerReviewEvent::InputAccepted {
                    input: WorkerInput {
                        generation: 1,
                        request_id: WorkerControlId::new(),
                        kind: WorkerPromptKind::Initial,
                        text: start.prompt.clone(),
                    },
                })
                .unwrap();
        }
        let (events, mut receiver) = session_event_channel(256);
        let drain = tokio::spawn(async move { while receiver.recv().await.is_some() {} });
        let execution = self
            .supervisor
            .start_review(
                EnsembleLaunchRequest {
                    start: start.clone(),
                    resume,
                },
                vec![state.clone()],
                events,
                TurnContext::new(TurnId::new(94), SessionMode::Plan, CancellationToken::new()),
            )
            .unwrap();
        AgyPlanDriver {
            execution,
            state,
            drain,
        }
    }

    fn records(&self, start: &zevria_workflow::EnsembleStart) -> Vec<AgentRunTranscriptRecord> {
        load_agent_run(&agent_run_path(
            &self.logs,
            &start.run_id,
            &start.agents[0].id,
        ))
        .unwrap()
    }

    fn trace(&self) -> String {
        std::fs::read_to_string(self.directory.path().join("trace")).unwrap()
    }
}

struct AgyPlanDriver {
    execution: EnsembleReviewExecution,
    state: WorkerReviewState,
    drain: tokio::task::JoinHandle<()>,
}

impl AgyPlanDriver {
    async fn wait(&mut self, generation: u64) {
        self.wait_for_settlement(generation).await;
        assert!(self.state.evidence.failure.is_none(), "{:#?}", self.state);
    }

    async fn wait_for_settlement(&mut self, generation: u64) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.state.inputs.settled_generation < generation {
                let update = self
                    .execution
                    .updates
                    .recv()
                    .await
                    .expect("Antigravity actor update");
                self.state.apply(&update.event).unwrap();
            }
        })
        .await
        .unwrap_or_else(|error| {
            panic!(
                "Antigravity generation {generation}: {error}; {:?}",
                self.state
            )
        });
        assert!(self.state.proposals.confirmation.is_none());
    }

    async fn feedback(&mut self, generation: u64, text: &str) {
        self.send_feedback(generation, text);
        self.wait(generation).await;
    }

    fn send_feedback(&mut self, generation: u64, text: &str) {
        let input = WorkerInput {
            generation,
            request_id: WorkerControlId::new(),
            kind: WorkerPromptKind::UserFeedback,
            text: text.into(),
        };
        self.state
            .apply(&WorkerReviewEvent::InputAccepted {
                input: input.clone(),
            })
            .unwrap();
        self.execution.commands[&self.state.descriptor.id]
            .send(WorkerActorCommand::Prompt(input))
            .unwrap();
    }

    async fn stop(self) -> WorkerReviewState {
        self.execution.cancellation.cancel();
        for sender in self.execution.commands.values() {
            sender.closed().await;
        }
        self.drain.abort();
        self.state
    }
}

fn captures(
    records: &[AgentRunTranscriptRecord],
) -> Vec<(&zevria_workflow::AgentStructuredPlan, &NativePlanCapture)> {
    records
        .iter()
        .filter_map(|record| match record {
            AgentRunTranscriptRecord::Event {
                event: AgentRunEvent::NativePlanCaptured { plan, capture },
            } => Some((plan, capture)),
            _ => None,
        })
        .collect()
}

fn assert_initial_capture(records: &[AgentRunTranscriptRecord], tool_id: &str, artifact: &Path) {
    let entries = captures(records);
    let [(plan, capture)] = entries.as_slice() else {
        panic!("expected one capture for {tool_id}: {entries:?}");
    };
    assert_eq!(
        plan.plan_id.as_deref(),
        Some(ANTIGRAVITY_PLAN_HANDOFF_PLAN_ID)
    );
    assert_eq!(
        plan.markdown.as_deref().map(str::as_bytes),
        Some(AGY_INITIAL_PLAN.as_bytes())
    );
    assert_eq!(capture.generation, 1);
    assert!(capture.exit_tool_id.is_none());
    let NativePlanSource::Artifact {
        artifact_tool_id,
        path,
        content_digest,
    } = &capture.source
    else {
        panic!("expected artifact source: {:?}", capture.source);
    };
    assert_eq!(artifact_tool_id, tool_id);
    assert_eq!(
        *content_digest,
        NativePlanCapture::content_digest(AGY_INITIAL_PLAN.as_bytes())
    );
    #[cfg(windows)]
    {
        use std::fs::File;
        use zevria_foundation::contained_read::file_identity;

        let actual = File::open(path).expect("captured artifact");
        let expected = File::open(artifact).expect("fixture artifact");
        assert_eq!(
            file_identity(&actual).unwrap(),
            file_identity(&expected).unwrap()
        );
    }
    #[cfg(not(windows))]
    assert_eq!(path, &artifact.canonicalize().unwrap());
    capture.validate(plan).unwrap();
}

#[test]
fn antigravity_review_append_is_namespaced_and_review_only() {
    let transport = Some(ReviewSystemPromptTransport::AntigravityAppend);
    assert!(worker_session_meta(transport, EnsembleWorkflow::Plan).is_none());
    let meta = worker_session_meta(transport, EnsembleWorkflow::Review).unwrap();
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta["antigravity"]["systemPrompt"]["append"],
        REVIEW_WORKER_INSTRUCTION
    );
}

#[tokio::test]
async fn antigravity_folds_ask_question_captures_notes_and_continues_to_plan_artifact() {
    use zevria_foundation::QuestionAnswer;
    use zevria_session_api::SessionUpdate;

    let (events, mut receiver) = session_event_channel(8);
    let channels = question_channels(events);
    let fixture = AgyFixture::with_questions("ask-question", channels.requester);
    let start = fixture.plan_start();
    let mut driver = fixture.plan(&start, None);
    let Some(SessionUpdate::Lifecycle(SessionEvent::Question(QuestionEvent::Asked {
        request,
        ..
    }))) = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
        .await
        .unwrap()
    else {
        panic!("expected an Antigravity question request");
    };
    assert_eq!(request.source_label.as_deref(), Some("Antigravity CLI"));
    assert_eq!(request.questions.len(), 4);
    for (index, prompt) in request.questions.iter().enumerate() {
        assert_eq!(prompt.id, format!("q{}", index + 1));
        assert!(!prompt.required);
        assert_eq!(
            prompt.kind,
            if index == 2 {
                QuestionPromptKind::MultiSelect {
                    min_selections: None,
                    max_selections: None,
                    allow_other: true,
                }
            } else {
                QuestionPromptKind::SingleSelect {
                    allow_other: true,
                    allow_note: true,
                }
            }
        );
    }
    let note = "  Only for the first release\r\n— café  ";
    let answers = [
        (
            Some(QuestionAnswerValue::String("(Recommended) Focused".into())),
            None,
        ),
        (
            Some(QuestionAnswerValue::String("Core".into())),
            Some(note.into()),
        ),
        (
            Some(QuestionAnswerValue::Strings(vec![
                "TUI".into(),
                "Custom target".into(),
            ])),
            None,
        ),
        (None, None),
    ];
    assert!(
        channels.responder.respond(
            &request.id,
            QuestionResponse::Answered {
                answers: request
                    .questions
                    .iter()
                    .zip(answers)
                    .map(|(q, (answer, note))| QuestionAnswer {
                        id: q.id.clone(),
                        answer,
                        note,
                    })
                    .collect()
            }
        )
    );
    driver.wait(1).await;
    driver.stop().await;

    let records = fixture.records(&start);
    let decisions = records
        .iter()
        .filter_map(|record| match record {
            AgentRunTranscriptRecord::Event {
                event:
                    AgentRunEvent::Elicitation {
                        outcome: AgentElicitationOutcome::Accepted,
                        field_count: 4,
                        decision: Some(decision),
                        decision_unavailable: None,
                    },
            } => Some(decision),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [decision] = decisions.as_slice() else {
        panic!("expected one accepted four-question decision batch: {decisions:?}");
    };
    assert_eq!(decision.request_id, request.id);
    assert_eq!(decision.answers.len(), 4);
    assert_eq!(decision.answers[1].question_id, "q2");
    assert_eq!(
        decision.answers[1].answer,
        AgentUserDecisionValue::String {
            value: "Core".into()
        }
    );
    assert_eq!(decision.answers[1].note.as_deref(), Some(note));
    assert_eq!(decision.answers[3].answer, AgentUserDecisionValue::Skipped);
    assert!(
        decision
            .answers
            .iter()
            .enumerate()
            .all(|(i, a)| i == 1 || a.note.is_none())
    );
    assert!(fixture.trace().contains("ask-question-accepted"));
    assert_initial_capture(&records, "after-question", &fixture.artifact());
}

#[tokio::test]
async fn antigravity_captures_single_step_and_two_step_writes_with_exact_provenance() {
    for (scenario, tool_id) in [
        ("single", "write-1"),
        ("two-step", "write-1"),
        ("artifact-granted", "granted"),
        #[cfg(windows)]
        ("windows-artifact-granted", "granted"),
        ("repair", "repaired"),
    ] {
        let fixture = AgyFixture::new(scenario);
        let (outcome, records) = fixture.run(EnsembleWorkflow::Plan).await;
        assert_eq!(
            outcome.status,
            AgentRunStatus::AwaitingConfirmation,
            "{scenario}: {}",
            fixture_diagnostics(&outcome, &records)
        );
        assert_initial_capture(&records, tool_id, &fixture.artifact());
        if tool_id == "granted" {
            assert!(records.iter().any(
                |record| matches!(record, AgentRunTranscriptRecord::Event {
                event: AgentRunEvent::Permission { decision, option_id: Some(id), .. },
            } if decision == "allow_once" && id == "allow")
            ));
        }
    }
}

#[cfg(windows)]
#[tokio::test]
async fn antigravity_windows_mixed_path_completion_captures_a_proposal() {
    let fixture = AgyFixture::new("windows-mixed-completion");
    let start = fixture.plan_start();
    let mut plan = fixture.plan(&start, None);
    plan.wait_for_settlement(1).await;
    let state = plan.stop().await;
    let records = fixture.records(&start);
    assert!(
        state.evidence.failure.is_none(),
        "generation 1 failure: {:?}; captures: {}",
        state.evidence.failure,
        captures(&records).len()
    );
    assert!(state.eligible_snapshot().is_some(), "{state:#?}");
    assert_initial_capture(&records, "mixed-write", &fixture.artifact());
}

#[tokio::test]
async fn antigravity_denied_artifact_input_leaves_the_mutation_ledger_unchanged() {
    for scenario in ["denied-malformed-input", "denied-conflicting-input"] {
        let fixture = AgyFixture::new(scenario);
        let (outcome, records) = fixture.run(EnsembleWorkflow::Plan).await;
        assert_eq!(
            outcome.status,
            AgentRunStatus::AwaitingConfirmation,
            "{scenario}: {}",
            fixture_diagnostics(&outcome, &records)
        );
        assert!(
            records
                .iter()
                .any(|record| matches!(record, AgentRunTranscriptRecord::Event {
            event: AgentRunEvent::Permission { decision, option_id: Some(id), .. },
        } if decision == "reject_once" && id == "deny"))
        );
        let captured = captures(&records);
        let [(plan, capture)] = captured.as_slice() else {
            panic!("{scenario}: {captured:?}")
        };
        assert!(
            matches!(&capture.source, NativePlanSource::Artifact { artifact_tool_id, .. } if artifact_tool_id == "valid")
        );
        assert_eq!(plan.markdown.as_deref(), Some(AGY_INITIAL_PLAN));
    }
}

#[tokio::test]
async fn antigravity_append_captures_the_entire_artifact_not_just_the_appended_text() {
    let fixture = AgyFixture::new("append");
    let (outcome, records) = fixture.run(EnsembleWorkflow::Plan).await;
    assert_eq!(
        outcome.status,
        AgentRunStatus::AwaitingConfirmation,
        "{}",
        fixture_diagnostics(&outcome, &records)
    );
    let captured = captures(&records);
    let [(plan, capture)] = captured.as_slice() else {
        panic!("{captured:?}")
    };
    assert_eq!(
        plan.markdown.as_deref().unwrap(),
        format!("{AGY_INITIAL_PLAN}\n- Appended verification.\n")
    );
    capture.validate(plan).unwrap();
}

#[tokio::test]
async fn antigravity_artifact_selection_and_feedback_are_generation_local() {
    let fixture = AgyFixture::new("multi");
    let start = fixture.plan_start();
    let mut plan = fixture.plan(&start, None);
    plan.wait(1).await;
    assert!(plan.state.eligible_snapshot().is_some());
    plan.feedback(2, "Discuss only; no new proposal").await;
    assert!(plan.state.eligible_snapshot().is_none());
    plan.feedback(3, "Revise with metadata").await;
    assert!(plan.state.eligible_snapshot().is_some());
    plan.feedback(4, "Revise without metadata").await;
    assert!(plan.state.eligible_snapshot().is_some());
    plan.stop().await;
    let records = fixture.records(&start);
    let evidence: Vec<_> = captures(&records)
        .into_iter()
        .map(|(plan, capture)| (capture.generation, plan.markdown.as_deref().unwrap()))
        .collect();
    assert_eq!(
        evidence,
        [
            (1, AGY_INITIAL_PLAN),
            (3, "# Revised with metadata\n"),
            (4, "# Revised without metadata\n"),
        ]
    );
    assert_eq!(fixture.trace(), "session/new\n");
}

#[tokio::test]
async fn antigravity_load_replay_is_not_a_publication_and_resume_seeds_edits() {
    for scenario in ["load-replay", "resume"] {
        let fixture = AgyFixture::new(scenario);
        let start = fixture.plan_start();
        let mut initial = fixture.plan(&start, None);
        initial.wait(1).await;
        let state = initial.stop().await;
        assert_eq!(captures(&fixture.records(&start)).len(), 1);
        let mut restarted = fixture.plan(&start, Some(state));
        restarted
            .feedback(2, "Discuss only; do not republish")
            .await;
        assert!(restarted.state.eligible_snapshot().is_none());
        assert_eq!(captures(&fixture.records(&start)).len(), 1);
        restarted.feedback(3, "Revise without metadata").await;
        assert!(restarted.state.eligible_snapshot().is_some());
        if scenario == "resume" {
            restarted
                .feedback(4, "Crash before completing the edit")
                .await;
            assert!(restarted.state.eligible_snapshot().is_some());
        }
        restarted.stop().await;
        let records = fixture.records(&start);
        let evidence = captures(&records);
        assert_eq!(evidence[1].1.generation, 3);
        assert_eq!(
            evidence[1].0.markdown.as_deref(),
            Some("# Revised without metadata\n")
        );
        if scenario == "resume" {
            assert_eq!(evidence.len(), 3);
            assert_eq!(evidence[2].1.generation, 4);
            assert_eq!(
                evidence[2].0.markdown.as_deref(),
                Some("# Recovered edit\n")
            );
            assert_eq!(
                fixture.trace(),
                "session/new\nsession/resume\nsession/resume\n"
            );
        } else {
            assert_eq!(evidence.len(), 2);
            assert_eq!(fixture.trace(), "session/new\nsession/load\n");
            assert!(records.iter().any(
                |record| matches!(record, AgentRunTranscriptRecord::Event {
                event: AgentRunEvent::ToolCall { id, .. },
            } if id == "historical-write")
            ));
        }
    }
}

#[tokio::test]
async fn antigravity_rejects_a_delayed_update_that_redirects_a_retired_mutation() {
    let fixture = AgyFixture::new("retired-redirect");
    let start = fixture.plan_start();
    let mut plan = fixture.plan(&start, None);
    plan.wait(1).await;
    plan.send_feedback(2, "Discuss only; no new proposal");
    plan.wait_for_settlement(2).await;
    assert!(
        plan.state
            .evidence
            .failure
            .as_deref()
            .is_some_and(|error| error.contains("outside its session artifact directory")),
        "{:#?}",
        plan.state
    );
    assert!(!plan.state.connection.connected);
    plan.stop().await;
    assert_eq!(captures(&fixture.records(&start)).len(), 1);
}

#[tokio::test]
async fn antigravity_does_not_repair_an_early_stop_with_an_unresolved_mutation() {
    let fixture = AgyFixture::new("early-stop-unresolved");
    let (outcome, records) = fixture.run(EnsembleWorkflow::Plan).await;
    assert!(
        outcome
            .failure
            .as_deref()
            .is_some_and(|error| error.contains("stalled-write")
                && error.contains("did not reach a terminal state")),
        "{}",
        fixture_diagnostics(&outcome, &records)
    );
    assert_eq!(recorded_prompts(&records).len(), 1);
    assert!(captures(&records).is_empty());
}

#[tokio::test]
async fn antigravity_invalid_artifact_evidence_fails_closed() {
    for (scenario, diagnostic) in [
        ("ambiguous", "multiple completed plan artifacts"),
        ("latest-failed", "no completed latest"),
        ("failed-plan-not-known", "no completed latest"),
        ("resume-interrupted-latest", "no completed latest"),
        ("nonterminal", "did not reach a terminal state"),
        ("conflicting-append", "changed its Append setting"),
        (
            "conflicting-content",
            "changed its complete-content evidence",
        ),
        ("conflicting-metadata", "changed its plan metadata"),
        (
            "workspace-observed",
            "outside its session artifact directory",
        ),
        ("mismatched-path", "conflicting target paths"),
        ("mismatched-diff", "outside its session artifact directory"),
        #[cfg(windows)]
        ("windows-conflicting-location", "conflicting target paths"),
        #[cfg(windows)]
        (
            "windows-foreign-diff",
            "outside its session artifact directory",
        ),
        #[cfg(windows)]
        (
            "windows-workspace-diff",
            "outside its session artifact directory",
        ),
        ("hardlink", "one hard link"),
        #[cfg(unix)]
        ("symlink", "unsafe Antigravity artifact"),
        ("oversized", "131072-byte cap"),
        (
            "content-mismatch",
            "disagrees with the latest complete-content evidence",
        ),
        ("invalid-session", "invalid Antigravity ACP session ID"),
    ] {
        let fixture = AgyFixture::new(scenario);
        let (outcome, records) = fixture.run(EnsembleWorkflow::Plan).await;
        assert!(
            outcome
                .failure
                .as_ref()
                .is_some_and(|error| error.contains(diagnostic)),
            "{scenario}: {}",
            fixture_diagnostics(&outcome, &records)
        );
        assert!(captures(&records).is_empty(), "{scenario}");
        assert!(outcome.plan.is_none(), "{scenario}");
        assert!(
            !fixture
                .directory
                .path()
                .join("workspace/source.md")
                .exists()
        );
    }
}

#[tokio::test]
async fn antigravity_denies_workspace_edits_and_returns_a_read_only_review() {
    for (scenario, workflow) in [
        ("workspace-denied", EnsembleWorkflow::Plan),
        #[cfg(windows)]
        ("windows-workspace-denied", EnsembleWorkflow::Plan),
        ("review", EnsembleWorkflow::Review),
    ] {
        let fixture = AgyFixture::new(scenario);
        let (outcome, records) = fixture.run(workflow).await;
        assert!(
            outcome.failure.is_none(),
            "{scenario}: {}",
            fixture_diagnostics(&outcome, &records)
        );
        assert!(
            records
                .iter()
                .any(|record| matches!(record, AgentRunTranscriptRecord::Event {
            event: AgentRunEvent::Permission { decision, option_id: Some(id), .. },
        } if decision == "reject_once" && id == "deny"))
        );
        assert!(captures(&records).is_empty());
        if workflow == EnsembleWorkflow::Review {
            assert_eq!(outcome.status, AgentRunStatus::Completed);
            assert!(outcome.report.contains("[P1] source.md:1"));
        }
    }
}
