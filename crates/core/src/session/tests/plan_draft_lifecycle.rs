use super::*;
use zevria_session_api::{PlanEvent, TurnEvent};

fn synthesized_plan(
    provider: ScriptedProvider,
    tools: Registry,
) -> (
    tempfile::TempDir,
    SessionEngine<ScriptedProvider>,
    PlanArtifact,
    PathBuf,
) {
    let artifact = PlanCandidate::from_markdown(
        valid_plan_markdown("Original synthesized plan", "Original goal.  "),
        MAX_PLAN_ARTIFACT_BYTES,
    )
    .unwrap()
    .into_artifact(
        PlanVersion {
            id: PlanId::new(),
            revision: 1,
        },
        TurnId::new(1),
    );
    let (directory, mut writer) = test_transcript();
    persist_fixture(
        &mut writer,
        &super::super::mode::published_history(&artifact),
    );
    let engine = SessionEngine::new(
        provider,
        tools,
        plan_submission_policies(),
        writer,
        test_skills(),
    )
    .unwrap()
    .with_plans_dir(directory.path().join("plans"));
    engine.project_plan(&artifact).unwrap();
    let mirror = engine
        .plan_projection_path(artifact.version.id, &artifact.title)
        .unwrap();
    (directory, engine, artifact, mirror)
}

#[tokio::test]
async fn synthesized_plan_review_reload_and_ordered_revision_keep_the_same_id() {
    let provider =
        ScriptedProvider::new([Ok(read_plan_call()), Ok(Message::assistant("Reviewed."))]);
    let (_directory, mut engine, artifact, mirror) = synthesized_plan(provider, draft_tools());
    let published = engine.conversation.items().to_vec();
    let previous_bytes = std::fs::read(&mirror).unwrap();
    let (events, mut receiver) = session_event_channel(128);
    prompt(&mut engine, &events, "review the synthesized plan").await;
    assert_eq!(std::fs::read(&mirror).unwrap(), previous_bytes);
    let reviewed = validated_durable_items(&engine);
    let tail = reviewed.strip_prefix(&published[..]).unwrap();
    assert!(!tail.iter().any(|item| item.plan_record().is_some()));
    assert_read_plan_results(
        tail.iter()
            .find(|item| matches!(item, TranscriptItem::ToolResults(_)))
            .unwrap(),
        &[&artifact.markdown],
    );
    assert_eq!(
        engine.plan_state().unwrap(),
        &PlanWorkflowState::Published {
            artifact: artifact.clone()
        }
    );
    collect_events(&mut receiver).await;

    let path = engine.conversation.path().to_owned();
    let plans = mirror.parent().unwrap().parent().unwrap().to_owned();
    drop(engine);
    let revised_title = "Revised synthesized plan title";
    let first = artifact.markdown.replace(&artifact.title, revised_title);
    let second = first.replace("Original goal.", "Updated goal.") + "\n";
    let provider = ScriptedProvider::new([
        Ok(batch(vec![
            read_plan_call(),
            update_plan_call(&artifact.title, revised_title),
            read_plan_call(),
            update_plan_call(&first, &second),
            update_plan_call("missing", "not saved"),
        ])),
        Ok(Message::assistant("Saved changes.")),
        Ok(submit_plan_call()),
        Ok(Message::assistant("Submitted.")),
    ]);
    let requests = provider.requests.clone();
    let mut engine = SessionEngine::new(
        provider,
        draft_tools(),
        plan_submission_policies(),
        TranscriptWriter::append_to(path.clone()).unwrap(),
        test_skills(),
    )
    .unwrap()
    .with_plans_dir(plans);
    assert_eq!(engine.conversation.items(), reviewed);
    assert_eq!(
        engine.plan_state().unwrap(),
        &PlanWorkflowState::Published {
            artifact: artifact.clone()
        }
    );
    prompt(&mut engine, &events, "update the synthesized plan").await;
    let editing = validated_durable_items(&engine);
    let tail = editing.strip_prefix(&reviewed[..]).unwrap();
    let result = tail
        .iter()
        .position(|item| matches!(item, TranscriptItem::ToolResults(_)))
        .unwrap();
    assert_read_plan_results(&tail[result], &[&artifact.markdown, &first]);
    let TranscriptItem::ToolResults(batch) = &tail[result] else {
        unreachable!()
    };
    let metadata = batch.metadata().collect::<Vec<_>>();
    assert_eq!(
        metadata.iter().map(|meta| meta.outcome).collect::<Vec<_>>(),
        [
            ToolCallOutcome::Success,
            ToolCallOutcome::Success,
            ToolCallOutcome::Success,
            ToolCallOutcome::Success,
            ToolCallOutcome::Error,
        ]
    );
    let version = PlanVersion {
        revision: 2,
        ..artifact.version
    };
    let plan_records = tail
        .iter()
        .filter_map(TranscriptItem::plan_record)
        .collect::<Vec<_>>();
    assert_eq!(plan_records.len(), 3);
    assert_eq!(
        tail[result + 1].plan_record(),
        Some(&PlanRecord::RevisionRequested {
            artifact: artifact.clone()
        })
    );
    for (index, markdown) in [first, second.clone()].iter().enumerate() {
        assert!(
            matches!(tail[result + 2 + index].plan_record(), Some(PlanRecord::DraftSaved { draft })
            if draft.target == version && draft.sequence == (index as u32 + 1) && &draft.markdown == markdown)
        );
    }
    assert!(
        matches!(engine.plan_state().unwrap(), PlanWorkflowState::Planning { previous: Some(previous), draft: Some(draft), .. }
        if previous == &artifact && draft.markdown == second)
    );
    assert_eq!(std::fs::read_to_string(&mirror).unwrap(), second);
    let updates = collect_events(&mut receiver).await;
    let result = updates
        .iter()
        .position(|event| matches!(event, SessionEvent::Turn(TurnEvent::ToolResults { .. })))
        .unwrap();
    let plan_events = updates
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(event, SessionEvent::Plan(PlanEvent::StateChanged { .. })))
        .collect::<Vec<_>>();
    assert_eq!(plan_events.len(), 1);
    assert_eq!(plan_events[0].0, result + 1);
    {
        let requests = requests.lock().unwrap();
        let (before, after) = (&requests[0], &requests[1]);
        assert_eq!(before.instructions, after.instructions);
        assert_eq!(before.tools, after.tools);
        assert!(after.input.starts_with(&before.input));
        assert_eq!(after.input.len(), before.input.len() + 2);
    }
    prompt(&mut engine, &events, "submit the synthesized revision").await;
    assert!(
        matches!(engine.plan_state().unwrap(), PlanWorkflowState::Ready { artifact }
        if artifact.version == version && artifact.title == revised_title && artifact.markdown == second)
    );
    assert_eq!(std::fs::read_to_string(&mirror).unwrap(), second);
    assert_eq!(
        std::fs::read_dir(mirror.parent().unwrap()).unwrap().count(),
        1
    );
    let ready = validated_durable_items(&engine);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::ResolvePlan {
                expected: artifact.version,
                decision: PlanDecision::Implement,
            }),
            &events,
        )
        .await
        .unwrap();
    assert_eq!(
        validated_durable_items(&engine),
        ready,
        "stale implementation cannot commit"
    );
    let restored = SessionEngine::new(
        ScriptedProvider::new([]),
        draft_tools(),
        plan_submission_policies(),
        TranscriptWriter::append_to(path).unwrap(),
        test_skills(),
    )
    .unwrap();
    assert_eq!(restored.plan_state().unwrap(), engine.plan_state().unwrap());
}

#[tokio::test]
async fn read_then_create_always_starts_fresh_from_publication() {
    for same_response in [false, true] {
        for replace in [false, true] {
            let new = valid_plan_markdown("Independent task", "Plan something else.");
            let create = create_plan_call_with_replace(&new, replace);
            let mut responses = if same_response {
                vec![Ok(batch(vec![read_plan_call(), create]))]
            } else {
                vec![
                    Ok(read_plan_call()),
                    Ok(Message::assistant("Reviewed.")),
                    Ok(create),
                ]
            };
            responses.push(Ok(Message::assistant("Drafted a new plan.")));
            let (_directory, mut engine, artifact, mirror) =
                synthesized_plan(ScriptedProvider::new(responses), draft_tools());
            let before = engine.conversation.items().to_vec();
            let bytes = std::fs::read(&mirror).unwrap();
            let (events, _receiver) = session_event_channel(128);
            prompt(&mut engine, &events, "read the plan").await;
            if !same_response {
                assert!(matches!(
                    engine.plan_state().unwrap(),
                    PlanWorkflowState::Published { .. }
                ));
                prompt(&mut engine, &events, "new work").await;
            }
            let PlanWorkflowState::Planning {
                id,
                previous: None,
                draft: Some(draft),
            } = engine.plan_state().unwrap()
            else {
                panic!("expected a fresh draft")
            };
            assert_ne!(*id, artifact.version.id);
            assert_eq!(
                draft.target,
                PlanVersion {
                    id: *id,
                    revision: 1
                }
            );
            assert_eq!((draft.sequence, draft.markdown.as_str()), (1, new.as_str()));
            let items = validated_durable_items(&engine);
            let tail = items.strip_prefix(&before[..]).unwrap();
            let records = tail
                .iter()
                .filter_map(TranscriptItem::plan_record)
                .collect::<Vec<_>>();
            assert_eq!(
                records,
                [
                    &PlanRecord::Started { id: *id },
                    &PlanRecord::DraftSaved {
                        draft: draft.clone()
                    }
                ]
            );
            let start = tail
                .iter()
                .position(|item| item.plan_record() == Some(records[0]))
                .unwrap();
            assert!(
                matches!(&tail[start - 1], TranscriptItem::ToolResults(results)
                if results.metadata().last().is_some_and(|meta| meta.tool_name == CREATE_PLAN_TOOL_NAME && meta.outcome.is_success()))
            );
            assert_read_plan_results(
                tail.iter()
                    .find(|item| matches!(item, TranscriptItem::ToolResults(_)))
                    .unwrap(),
                &[&artifact.markdown],
            );
            assert_eq!(std::fs::read(&mirror).unwrap(), bytes);
            assert_eq!(
                std::fs::read_dir(mirror.parent().unwrap()).unwrap().count(),
                2
            );
            assert_eq!(
                std::fs::read_to_string(
                    engine
                        .plan_projection_path(*id, "Independent task")
                        .unwrap()
                )
                .unwrap(),
                format!("{new}\n")
            );
        }
    }
}

#[tokio::test]
async fn unchanged_publication_submission_commits_no_draft_and_can_retry_after_failed_confirmation()
{
    for confirmation_fails in [false, true] {
        let provider = ScriptedProvider::new([
            Ok(batch(vec![
                submit_plan_call(),
                update_plan_call("Original goal.", "Do not save."),
                submit_plan_call(),
            ])),
            if confirmation_fails {
                Err(anyhow::anyhow!("confirmation failed"))
            } else {
                Ok(Message::assistant("Submitted."))
            },
        ]);
        let (_directory, mut engine, artifact, mirror) = synthesized_plan(provider, draft_tools());
        let (events, mut receiver) = session_event_channel(128);
        let length = engine.conversation.items().len();
        prompt(&mut engine, &events, "resubmit the existing plan").await;
        let items = validated_durable_items(&engine);
        let results = items[length..]
            .iter()
            .position(|item| matches!(item, TranscriptItem::ToolResults(_)))
            .unwrap()
            + length;
        let TranscriptItem::ToolResults(batch) = &items[results] else {
            unreachable!()
        };
        let metadata = batch.metadata().collect::<Vec<_>>();
        assert_eq!(
            metadata.iter().map(|meta| meta.outcome).collect::<Vec<_>>(),
            [
                ToolCallOutcome::Success,
                ToolCallOutcome::Denied,
                ToolCallOutcome::Denied
            ]
        );
        assert_eq!(
            items[results + 1].plan_record(),
            Some(&PlanRecord::RevisionRequested {
                artifact: artifact.clone()
            })
        );
        assert!(!items[length..].iter().any(|item| matches!(
            item.plan_record(),
            Some(
                PlanRecord::DraftSaved { .. }
                    | PlanRecord::Resolved { .. }
                    | PlanRecord::Handoff { .. }
            )
        )));
        if confirmation_fails {
            assert!(
                matches!(engine.plan_state().unwrap(), PlanWorkflowState::Planning { previous: Some(previous), draft: None, .. } if previous == &artifact)
            );
            assert!(
                collect_events(&mut receiver)
                    .await
                    .iter()
                    .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. })))
            );
            let path = engine.conversation.path().to_owned();
            drop(engine);
            let provider = ScriptedProvider::new([
                Ok(submit_plan_call()),
                Ok(Message::assistant("Submitted after retry.")),
            ]);
            engine = SessionEngine::new(
                provider,
                draft_tools(),
                plan_submission_policies(),
                TranscriptWriter::append_to(path).unwrap(),
                test_skills(),
            )
            .unwrap();
            assert_eq!(engine.conversation.items(), items);
            prompt(&mut engine, &events, "retry the unchanged submission").await;
        }
        assert!(
            matches!(engine.plan_state().unwrap(), PlanWorkflowState::Ready { artifact: ready }
            if ready.version == (PlanVersion { revision: 2, ..artifact.version }) && ready.markdown == artifact.markdown)
        );
        let ready = validated_durable_items(&engine);
        assert_eq!(
            ready[length..]
                .iter()
                .filter_map(TranscriptItem::plan_record)
                .count(),
            2
        );
        assert_eq!(
            std::fs::read_to_string(mirror).unwrap(),
            format!("{}\n", artifact.markdown)
        );
    }
}

#[tokio::test]
async fn rejected_plan_calls_cannot_open_a_published_plan() {
    let provider = ScriptedProvider::new([
        Ok(batch(vec![
            create_plan_call("## Not a title"),
            read_plan_call(),
        ])),
        Ok(batch(vec![
            update_plan_call("# Original synthesized plan", "## Invalid"),
            submit_plan_call(),
        ])),
        Ok(Message::assistant("No changes saved.")),
    ]);
    let (_directory, mut engine, artifact, mirror) = synthesized_plan(provider, draft_tools());
    let before = engine.conversation.items().len();
    std::fs::remove_file(&mirror).unwrap();
    let (events, _receiver) = session_event_channel(128);
    prompt(&mut engine, &events, "attempt invalid edits").await;
    let items = validated_durable_items(&engine);
    let tail = &items[before..];
    assert!(!tail.iter().any(|item| item.plan_record().is_some()));
    let results = tail
        .iter()
        .filter(|item| matches!(item, TranscriptItem::ToolResults(_)))
        .collect::<Vec<_>>();
    assert_read_plan_results(results[0], &[&artifact.markdown]);
    for (result, expected) in results.into_iter().zip([
        [ToolCallOutcome::Error, ToolCallOutcome::Success],
        [ToolCallOutcome::Error, ToolCallOutcome::Denied],
    ]) {
        let TranscriptItem::ToolResults(batch) = result else {
            unreachable!()
        };
        let metadata = batch.metadata().collect::<Vec<_>>();
        assert_eq!(
            metadata.iter().map(|meta| meta.outcome).collect::<Vec<_>>(),
            expected
        );
    }
    assert_eq!(
        engine.plan_state().unwrap(),
        &PlanWorkflowState::Published { artifact }
    );
    assert!(!mirror.exists());
}

#[derive(Clone, Copy)]
enum BadOpeningEffect {
    Missing,
    WrongTarget,
    Cancelled,
}
impl Tool for BadOpeningEffect {
    const NAME: &'static str = CREATE_PLAN_TOOL_NAME;
    type Args = CreatePlanStubArgs;
    type Error = zevria_workflow::PlanValidationError;
    type Output = String;
    fn description(&self) -> String {
        "test invalid opening effects".into()
    }
    fn parameters(&self) -> serde_json::Value {
        json!({"type":"object"})
    }
    async fn call(
        &self,
        context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<String, Self::Error> {
        let scope = test_plan_scope(context)?;
        match self {
            Self::Missing => {}
            Self::WrongTarget => {
                let mut scope = scope;
                scope.target.id = PlanId::new();
                test_save_draft(context, &scope, args.markdown);
            }
            Self::Cancelled => {
                context.turn.as_ref().unwrap().cancellation().cancel();
                test_save_draft(context, &scope, args.markdown);
            }
        }
        Ok("purported save".into())
    }
}

#[tokio::test]
async fn speculative_create_requires_a_valid_uncancelled_effect() {
    for effect in [
        BadOpeningEffect::Missing,
        BadOpeningEffect::WrongTarget,
        BadOpeningEffect::Cancelled,
    ] {
        let provider = ScriptedProvider::new([
            Ok(create_plan_call(&valid_plan_markdown(
                "Discarded plan",
                "Do not save.",
            ))),
            Ok(Message::assistant("No changes saved.")),
        ]);
        let tools = RegistryBuilder::new().tool(effect).build();
        let (_directory, mut engine, artifact, mirror) = synthesized_plan(provider, tools);
        let before = engine.conversation.items().len();
        let original = std::fs::read(&mirror).unwrap();
        let (events, _receiver) = session_event_channel(128);
        prompt(&mut engine, &events, "start a new plan").await;
        let items = validated_durable_items(&engine);
        let tail = &items[before..];
        assert!(!tail.iter().any(|item| item.plan_record().is_some()));
        let metadata = tail
            .iter()
            .find_map(|item| match item {
                TranscriptItem::ToolResults(results) => {
                    Some(results.metadata().collect::<Vec<_>>())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            metadata[0].outcome,
            if matches!(effect, BadOpeningEffect::Cancelled) {
                ToolCallOutcome::Cancelled
            } else {
                ToolCallOutcome::Error
            }
        );
        assert_eq!(std::fs::read(&mirror).unwrap(), original);
        assert_eq!(
            std::fs::read_dir(mirror.parent().unwrap()).unwrap().count(),
            1
        );
        assert_eq!(
            engine.plan_state().unwrap(),
            &PlanWorkflowState::Published { artifact }
        );
    }
}

#[tokio::test]
async fn review_preserves_explicit_implementation_authority_and_drafts_are_never_handed_off() {
    for after in ["review", "build", "edit"] {
        let mut responses = vec![Ok(read_plan_call()), Ok(Message::assistant("Reviewed."))];
        match after {
            "build" => responses.extend([
                Ok(read_plan_call()),
                Ok(Message::assistant("Build discussion only.")),
            ]),
            "edit" => responses.extend([
                Ok(batch(vec![
                    update_plan_call("Original goal.", "Draft only."),
                    create_plan_call("# Replacement denied"),
                ])),
                Ok(Message::assistant("Saved revision draft.")),
            ]),
            _ => {}
        }
        let (_directory, mut engine, artifact, _) =
            synthesized_plan(ScriptedProvider::new(responses), draft_tools());
        engine = engine.with_mode_management();
        let requests = engine.provider.requests.clone();
        let (events, mut receiver) = session_event_channel(128);
        prompt(&mut engine, &events, "review this plan").await;
        assert_eq!(
            engine.plan_state().unwrap(),
            &PlanWorkflowState::Published {
                artifact: artifact.clone()
            }
        );
        match after {
            "build" => {
                engine
                    .handle_command(
                        SessionCommand::Manage(ManagementCommand::SetMode {
                            request_id: "mode-build".into(),
                            mode: SessionMode::Build,
                        }),
                        &events,
                    )
                    .await
                    .unwrap();
                assert_eq!(engine.selected_mode(), SessionMode::Build);
                assert!(matches!(
                    engine.plan_state().unwrap(),
                    PlanWorkflowState::Published { .. }
                ));
                engine
                    .handle_command(
                        SessionCommand::Turn(TurnCommand::Submit {
                            behavior: zevria_foundation::RequestBehavior::Standard,
                            text: "discuss implementation without a handoff".into(),
                            mode: SessionMode::Build,
                            references: Vec::new(),
                        }),
                        &events,
                    )
                    .await
                    .unwrap();
                let requests = requests.lock().unwrap();
                assert_eq!(requests[2].model_role, ModelRole::Build);
                assert!(
                    requests[2]
                        .allowed_tool_names
                        .as_ref()
                        .unwrap()
                        .iter()
                        .all(|name| !PLAN_AUTHORING_TOOL_NAMES.contains(&name.as_str()))
                );
                assert_eq!(
                    engine.plan_state().unwrap(),
                    &PlanWorkflowState::Published {
                        artifact: artifact.clone()
                    }
                );
            }
            "edit" => {
                prompt(&mut engine, &events, "edit without submitting").await;
                assert!(
                    matches!(engine.plan_state().unwrap(), PlanWorkflowState::Planning { previous: Some(previous), draft: Some(draft), .. }
                    if previous == &artifact && draft.sequence == 1 && draft.markdown.contains("Draft only."))
                );
            }
            _ => {}
        }
        let emitted = collect_events(&mut receiver).await;
        let latest = emitted
            .iter()
            .filter_map(|event| match event {
                SessionEvent::Turn(TurnEvent::ToolResults { metadata, .. }) => Some(metadata),
                _ => None,
            })
            .next_back()
            .unwrap();
        match after {
            "build" => assert_eq!(latest[0].outcome, ToolCallOutcome::Denied),
            "edit" => assert_eq!(
                latest[1].outcome,
                ToolCallOutcome::Error,
                "replacement protection once Planning"
            ),
            _ => {}
        }
        assert!(!emitted.iter().any(|event| matches!(
            event,
            SessionEvent::Plan(PlanEvent::FreshHandoffRequested { .. })
        )));
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::ResolvePlan {
                    expected: artifact.version,
                    decision: PlanDecision::Implement,
                }),
                &events,
            )
            .await
            .unwrap();
        assert!(collect_events(&mut receiver).await.iter().any(|event| matches!(event,
            SessionEvent::Plan(PlanEvent::FreshHandoffRequested { handoff }) if handoff.artifact == artifact)));
        assert!(
            matches!(engine.plan_state().unwrap(), PlanWorkflowState::Resolved { artifact: resolved, .. } if resolved == &artifact)
        );
        validated_durable_items(&engine);
    }
}

fn new_ensemble_command(prompt: &str) -> SessionCommand {
    SessionCommand::Turn(TurnCommand::RunEnsemble {
        workflow: EnsembleWorkflow::Plan,
        prompt: prompt.into(),
    })
}

#[tokio::test]
async fn another_synthesis_gets_a_fresh_working_copy_before_or_after_review() {
    for review in [false, true] {
        let new = valid_plan_markdown(
            "Separate synthesized task",
            "Start without the published plan.",
        );
        let mut responses = if review {
            vec![Ok(read_plan_call()), Ok(Message::assistant("Reviewed."))]
        } else {
            Vec::new()
        };
        responses.extend([
            Ok(read_plan_call()),
            Ok(command_call("inspect-new-task", "inspect")),
            Ok(reconciliation_call(
                "reconcile-new-task",
                no_disagreement_reconciliation(),
            )),
            Ok(batch(vec![create_plan_call(&new), submit_plan_call()])),
            Ok(Message::assistant("Published a different plan.")),
        ]);
        let tools = RegistryBuilder::new()
            .tool(CommandTestTool {
                calls: Default::default(),
            })
            .tool(ReconcileReportsStubTool)
            .tool(CreatePlanStubTool)
            .tool(ReadPlanStubTool)
            .tool(SubmitPlanStubTool)
            .build();
        let (_directory, mut engine, original, mirror) =
            synthesized_plan(ScriptedProvider::new(responses), tools);
        engine = engine.with_ensemble_launcher(Arc::new(StubEnsembleLauncher::successful([
            "first worker",
            "second worker",
        ])));
        let bytes = std::fs::read(&mirror).unwrap();
        let (events, mut receiver) = session_event_channel(128);
        if review {
            prompt(&mut engine, &events, "review the original plan").await;
            assert!(
                matches!(engine.plan_state().unwrap(), PlanWorkflowState::Published { artifact } if artifact == &original)
            );
        }
        collect_events(&mut receiver).await;
        let before = engine.conversation.items().len();
        explicitly_review_proposals(
            &mut engine,
            new_ensemble_command("plan a separate task"),
            &events,
            false,
        )
        .await
        .unwrap();
        let PlanWorkflowState::Published { artifact } = engine.plan_state().unwrap() else {
            panic!("new plan not published")
        };
        assert_ne!(artifact.version.id, original.version.id);
        assert_eq!(
            (artifact.version.revision, artifact.markdown.as_str()),
            (1, new.as_str())
        );
        let items = validated_durable_items(&engine);
        let tail = &items[before..];
        assert!(
            matches!(tail.iter().filter_map(TranscriptItem::plan_record).collect::<Vec<_>>().as_slice(), [
            PlanRecord::Started { id }, PlanRecord::DraftSaved { draft }, PlanRecord::Published { provenance: PlanPublicationProvenance::Synthesized, .. }
        ] if *id == artifact.version.id && draft.target == artifact.version && draft.sequence == 1)
        );
        let outcomes = tail
            .iter()
            .find_map(|item| match item {
                TranscriptItem::ToolResults(results) => {
                    Some(results.metadata().collect::<Vec<_>>())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(outcomes[0].tool_name, READ_PLAN_TOOL_NAME);
        assert_eq!(
            outcomes[0].outcome,
            ToolCallOutcome::Error,
            "synthesis sees no inherited working copy"
        );
        assert_eq!(std::fs::read(&mirror).unwrap(), bytes);
        assert_eq!(
            std::fs::read_dir(mirror.parent().unwrap()).unwrap().count(),
            2
        );
    }
}

#[tokio::test]
async fn replacing_review_or_edit_uses_only_the_retained_published_prefix() {
    for initial_edit in [false, true] {
        for replacement in ["plan", "build", "ensemble"] {
            let first = if initial_edit {
                update_plan_call("Original goal.", "Discarded draft.")
            } else {
                read_plan_call()
            };
            let mut responses = vec![
                Ok(first),
                Ok(Message::assistant("Discard this assistant message.")),
            ];
            responses.extend(match replacement {
                "plan" => vec![
                    Ok(read_plan_call()),
                    Ok(Message::assistant("Reviewed again.")),
                ],
                "build" => vec![Ok(Message::assistant("Build discussion."))],
                _ => Vec::new(),
            });
            let (_directory, mut engine, artifact, mirror) =
                synthesized_plan(ScriptedProvider::new(responses), draft_tools());
            engine = engine.with_ensemble_launcher(Arc::new(StubEnsembleLauncher::successful([
                "one new proposal",
            ])));
            let (events, mut receiver) = session_event_channel(128);
            prompt(&mut engine, &events, "replace this prompt").await;
            let index = engine.conversation.prompt_position(0).unwrap();
            let before = engine.conversation.items().range(..index).to_vec();
            let command = match replacement {
                "plan" => prompt_message_edit(0, "review instead", SessionMode::Plan),
                "build" => prompt_message_edit(0, "discuss Build instead", SessionMode::Build),
                _ => SessionCommand::Turn(TurnCommand::EditTranscript(TranscriptEdit {
                    target: TranscriptEditTarget::PromptOrdinal(0),
                    replacement: TranscriptEditReplacement::Ensemble {
                        workflow: EnsembleWorkflow::Plan,
                        prompt: "plan a different task".into(),
                    },
                })),
            };
            let bytes = std::fs::read(&mirror).unwrap();
            collect_events(&mut receiver).await;
            if replacement == "ensemble" {
                explicitly_review_proposals(&mut engine, command, &events, false)
                    .await
                    .unwrap();
            } else {
                engine.handle_command(command, &events).await.unwrap();
            }
            let items = validated_durable_items(&engine);
            let tail = items.strip_prefix(&before[..]).unwrap();
            let records = tail
                .iter()
                .filter_map(TranscriptItem::plan_record)
                .collect::<Vec<_>>();
            assert!(!tail.iter().any(|item| item.message()
                == Some(&Message::assistant("Discard this assistant message."))));
            if replacement == "ensemble" {
                let PlanWorkflowState::Published { artifact: new } = engine.plan_state().unwrap()
                else {
                    panic!("replacement ensemble did not publish")
                };
                assert_ne!(new.version.id, artifact.version.id);
                assert_eq!(new.version.revision, 1);
                assert!(
                    matches!(records.as_slice(), [PlanRecord::Started { id }, PlanRecord::Published { artifact, .. }]
                    if *id == new.version.id && artifact == new)
                );
            } else {
                assert!(records.is_empty());
                assert_eq!(
                    engine.plan_state().unwrap(),
                    &PlanWorkflowState::Published {
                        artifact: artifact.clone()
                    }
                );
                if replacement == "plan" {
                    assert_read_plan_results(
                        tail.iter()
                            .find(|item| matches!(item, TranscriptItem::ToolResults(_)))
                            .unwrap(),
                        &[&artifact.markdown],
                    );
                }
            }
            assert_eq!(
                std::fs::read(&mirror).unwrap(),
                bytes,
                "replacing transcript history does not repair the write-only mirror"
            );
        }
    }
}

#[tokio::test]
async fn failed_confirmation_keeps_a_durable_draft_that_can_be_resubmitted_without_text() {
    let text = valid_plan_markdown("Recoverable stored plan submission", "Do not regenerate.");
    let provider = ScriptedProvider::new([
        Ok(batch(vec![create_plan_call(&text), submit_plan_call()])),
        Err(anyhow::anyhow!("confirmation provider failed")),
        Ok(submit_plan_call()),
        Ok(Message::assistant("Submitted.")),
    ]);
    let (_directory, writer) = test_transcript();
    let path = writer.path().to_owned();
    let mut engine = SessionEngine::new(
        provider,
        draft_tools(),
        plan_submission_policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    let (events, mut receiver) = session_event_channel(128);
    prompt(&mut engine, &events, "draft").await;
    assert_eq!(
        engine
            .plan_state()
            .unwrap()
            .working_copy()
            .unwrap()
            .markdown(),
        text
    );
    let durable = zevria_transcript::transcript::load(&path).unwrap();
    assert!(
        durable
            .iter()
            .any(|item| matches!(item.plan_record(), Some(PlanRecord::DraftSaved { .. })))
    );
    assert!(
        !durable
            .iter()
            .any(|item| matches!(item.plan_record(), Some(PlanRecord::Ready { .. })))
    );
    assert!(
        collect_events(&mut receiver)
            .await
            .iter()
            .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::Failed { .. })))
    );
    prompt(&mut engine, &events, "resubmit").await;
    assert_eq!(
        engine.plan_state().unwrap().artifact().unwrap().markdown,
        text
    );
    assert_eq!(
        engine
            .conversation()
            .items()
            .iter()
            .filter(|item| matches!(item.plan_record(), Some(PlanRecord::DraftSaved { .. })))
            .count(),
        1
    );
}
#[tokio::test]
async fn revision_edits_restart_sequence_and_unchanged_resubmission_is_allowed() {
    for changed in [false, true] {
        let text = valid_plan_markdown("Revision based plan drafting", "Original.");
        let provider = ScriptedProvider::new([
            Ok(batch(vec![create_plan_call(&text), submit_plan_call()])),
            Ok(Message::assistant("Ready.")),
            Ok(if changed {
                batch(vec![
                    update_plan_call("Original.", "Revised."),
                    submit_plan_call(),
                ])
            } else {
                submit_plan_call()
            }),
            Ok(Message::assistant("Ready again.")),
        ]);
        let (_directory, writer) = test_transcript();
        let mut engine = SessionEngine::new(
            provider,
            draft_tools(),
            plan_submission_policies(),
            writer,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap();
        let (events, _receiver) = session_event_channel(128);
        prompt(&mut engine, &events, "draft").await;
        let version = engine.plan_state().unwrap().version().unwrap();
        engine
            .handle_command(
                SessionCommand::Turn(TurnCommand::ResolvePlan {
                    expected: version,
                    decision: PlanDecision::Revise,
                }),
                &events,
            )
            .await
            .unwrap();
        assert!(matches!(
            engine.plan_state().unwrap().working_copy(),
            Some(zevria_workflow::PlanWorkingCopy::Submitted(_))
        ));
        prompt(&mut engine, &events, "revise").await;
        let artifact = engine.plan_state().unwrap().artifact().unwrap();
        assert_eq!(
            artifact.version,
            PlanVersion {
                revision: 2,
                ..version
            }
        );
        assert_eq!(
            artifact.markdown,
            if changed {
                text.replace("Original.", "Revised.")
            } else {
                text.clone()
            }
        );
        if changed {
            let last = engine
                .conversation()
                .items()
                .iter()
                .filter_map(|item| match item.plan_record() {
                    Some(PlanRecord::DraftSaved { draft }) => Some(draft),
                    _ => None,
                })
                .next_back()
                .unwrap();
            assert_eq!((last.target.revision, last.sequence), (2, 1));
        }
    }
}
#[tokio::test]
async fn registered_plan_tools_fail_cleanly_in_build_even_under_an_unrestricted_policy() {
    let text = valid_plan_markdown("Scope gated plan authoring", "No Build drafts.");
    let provider = ScriptedProvider::new([
        Ok(batch(vec![
            create_plan_call(&text),
            update_plan_call("No Build drafts.", "No."),
            Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
                named_tool_call("read", READ_PLAN_TOOL_NAME, json!({})),
            ])),
            submit_plan_call(),
        ])),
        Ok(Message::assistant("No Plan state changed.")),
    ]);
    let policies = SessionPolicies::new(
        TurnPolicy::new("unrestricted Build", None, ModelRole::Build, false),
        plan_submission_policies().policy(SessionMode::Plan).clone(),
    );
    let (_directory, writer) = test_transcript();
    let mut engine = SessionEngine::new(
        provider,
        draft_tools(),
        policies,
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap();
    let (events, mut receiver) = session_event_channel(128);
    engine
        .handle_command(
            SessionCommand::Turn(TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                text: "build".into(),
                mode: SessionMode::Build,
                references: Vec::new(),
            }),
            &events,
        )
        .await
        .unwrap();
    assert_eq!(engine.plan_state().unwrap(), &PlanWorkflowState::Idle);
    let lifecycle = collect_events(&mut receiver).await;
    let results = lifecycle
        .iter()
        .find_map(|event| match event {
            SessionEvent::Turn(TurnEvent::ToolResults { metadata, .. }) => Some(metadata),
            _ => None,
        })
        .unwrap();
    assert!(results.iter().all(|result| !result.outcome.is_success()));
}
#[tokio::test]
async fn draft_mirror_warnings_are_deduplicated_until_the_next_successful_write() {
    let text = valid_plan_markdown("Stable draft mirror warnings", "One.");
    let provider = ScriptedProvider::new([
        Ok(create_plan_call(&text)),
        Ok(Message::assistant("Draft.")),
        Ok(update_plan_call("One.", "Two.")),
        Ok(Message::assistant("Draft.")),
        Ok(update_plan_call("Two.", "Three.")),
        Ok(Message::assistant("Draft.")),
        Ok(update_plan_call("Three.", "Four.")),
        Ok(Message::assistant("Draft.")),
    ]);
    let (_directory, writer) = test_transcript();
    let workspace = tempfile::tempdir().unwrap();
    let plans = workspace.path().join("blocked-plans");
    std::fs::write(&plans, "obstruction").unwrap();
    let mut engine = SessionEngine::new(
        provider,
        draft_tools(),
        plan_submission_policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_plans_dir(plans.clone());
    let (events, mut receiver) = session_event_channel(128);
    for (index, expected_warnings) in [1, 0, 0, 1].into_iter().enumerate() {
        if index == 2 {
            std::fs::remove_file(&plans).unwrap();
        }
        if index == 3 {
            std::fs::remove_dir_all(&plans).unwrap();
            std::fs::write(&plans, "obstruction again").unwrap();
        }
        prompt(&mut engine, &events, "keep drafting").await;
        let lifecycle = collect_events(&mut receiver).await;
        let warnings = lifecycle
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    SessionEvent::Plan(PlanEvent::ProjectionWarning { draft: Some(_), .. })
                )
            })
            .count();
        assert_eq!(warnings, expected_warnings, "save {}", index + 1);
    }
}
#[tokio::test]
async fn edited_prefix_compaction_preserves_its_working_copy_not_the_discarded_tail() {
    let first = valid_plan_markdown("Retained prefix draft context", "Retained goal.");
    let second = first.replace("Retained goal.", "Discarded goal.");
    let id = PlanId::new();
    let items = vec![
        TranscriptItem::Message(Message::user("first")),
        TranscriptItem::Plan(Box::new(PlanRecord::Started { id })),
        saved_plan_record(id, &first),
        TranscriptItem::Message(Message::user("editable later prompt")),
        TranscriptItem::Plan(Box::new(PlanRecord::DraftSaved {
            draft: PlanDraft {
                target: PlanVersion { id, revision: 1 },
                sequence: 2,
                markdown: second,
                source_turn_id: TurnId::new(2),
            },
        })),
    ];
    let provider = ScriptedProvider::new([Ok(Message::assistant("prefix summary"))]);
    let (_directory, writer) = test_transcript();
    let mut engine = SessionEngine::new(
        provider,
        draft_tools(),
        plan_submission_policies(),
        writer,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_fixture(items)
    .unwrap();
    let index = engine
        .conversation()
        .items()
        .iter()
        .position(|item| item.message() == Some(&Message::user("editable later prompt")))
        .unwrap();
    let expected = replay_plan_state(
        engine
            .conversation()
            .items()
            .range(..index)
            .iter()
            .filter_map(TranscriptItem::plan_record),
    )
    .unwrap()
    .checkpoint_context()
    .unwrap();
    let (events, _receiver) = session_event_channel(128);
    let turn = TurnContext::new(TurnId::new(3), SessionMode::Plan, CancellationToken::new());
    let placement = engine
        .automatic_checkpoint_for_prompt(
            TurnAnchor::ReplaceFrom(index),
            &plan_submission_policies().policy(SessionMode::Plan).clone(),
            true,
            &events,
            &turn,
        )
        .await
        .unwrap()
        .unwrap();
    let CheckpointPlacement::FoldedIntoCommit(checkpoint) = placement else {
        panic!("prefix checkpoint")
    };
    assert_eq!(
        checkpoint
            .replacement_history
            .last()
            .unwrap()
            .as_borrowed()
            .message_ref(),
        Some(&Message::user(expected))
    );
    assert!(
        engine
            .plan_state()
            .unwrap()
            .working_copy()
            .unwrap()
            .markdown()
            .contains("Discarded goal.")
    );
}

#[tokio::test]
async fn checkpoints_preserve_ready_and_published_but_not_idle_or_resolved_plans() {
    for phase in ["idle", "ready", "published", "resolved"] {
        let markdown = valid_plan_markdown(
            "Preserved submitted plan context",
            "Exact submitted bytes.  ",
        );
        let id = PlanId::new();
        let artifact = PlanCandidate::from_markdown(markdown.clone(), MAX_PLAN_ARTIFACT_BYTES)
            .unwrap()
            .into_artifact(PlanVersion { id, revision: 1 }, TurnId::new(1));
        let mut items = vec![TranscriptItem::Message(Message::user("original request"))];
        if phase == "published" {
            items.extend(super::super::mode::published_history(&artifact));
        } else if phase != "idle" {
            items.push(TranscriptItem::Plan(Box::new(PlanRecord::Started { id })));
            items.push(TranscriptItem::Plan(Box::new(PlanRecord::Ready {
                artifact: artifact.clone(),
            })));
            if phase == "resolved" {
                items.push(TranscriptItem::Plan(Box::new(PlanRecord::Resolved {
                    build_session_id: None,
                    id,
                    artifact: Some(artifact),
                    resolution: PlanResolution::Implemented {
                        implementation_id: zevria_workflow::PlanImplementationId::new(),
                    },
                })));
            }
        }
        let mut responses = vec![Ok(Message::assistant("summary"))];
        if phase == "published" {
            responses.extend([
                Ok(read_plan_call()),
                Ok(Message::assistant("Reviewed after compaction.")),
            ]);
        }
        let provider = ScriptedProvider::new(responses);
        let (directory, mut writer) = test_transcript();
        persist_fixture(&mut writer, &items);
        let plans = directory.path().join("missing-plans");
        let mut engine = SessionEngine::new(
            provider,
            draft_tools(),
            plan_submission_policies(),
            writer,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_plans_dir(plans.clone());
        let (events, _receiver) = session_event_channel(128);
        let turn = TurnContext::new(TurnId::new(2), SessionMode::Plan, CancellationToken::new());
        engine
            .compact_context(
                CompactionTrigger::Manual,
                &plan_submission_policies().policy(SessionMode::Plan).clone(),
                &events,
                &turn,
            )
            .await
            .unwrap();
        let checkpoint = engine
            .conversation()
            .items()
            .iter()
            .find_map(|item| match item {
                TranscriptItem::Compaction(checkpoint) => Some(checkpoint),
                _ => None,
            })
            .unwrap();
        let expected = Message::user(format!(
            "{} (revision 1):\n\n{}",
            zevria_workflow::PLAN_ARTIFACT_CONTEXT_PREFIX,
            markdown
        ));
        assert_eq!(
            checkpoint
                .replacement_history
                .last()
                .unwrap()
                .as_borrowed()
                .message_ref()
                == Some(&expected),
            matches!(phase, "ready" | "published"),
            "{phase}"
        );
        if phase == "published" {
            prompt(&mut engine, &events, "review after compaction").await;
            let items = validated_durable_items(&engine);
            assert_read_plan_results(
                items
                    .iter()
                    .find(|item| matches!(item, TranscriptItem::ToolResults(_)))
                    .unwrap(),
                &[&markdown],
            );
            assert!(
                matches!(engine.plan_state().unwrap(), PlanWorkflowState::Published { artifact } if artifact.markdown == markdown)
            );
            assert!(!plans.exists());
        }
    }
}

#[tokio::test]
async fn a_legacy_started_record_after_publication_keeps_its_own_plan_id() {
    let (_directory, mut engine, artifact, _) =
        synthesized_plan(ScriptedProvider::new([]), draft_tools());
    let legacy_id = PlanId::new();
    engine
        .commit(TranscriptItem::Plan(Box::new(PlanRecord::Started {
            id: legacy_id,
        })))
        .unwrap();
    let items = validated_durable_items(&engine);
    let path = engine.conversation.path().to_owned();
    drop(engine);
    let restored = SessionEngine::new(
        ScriptedProvider::new([]),
        draft_tools(),
        plan_submission_policies(),
        TranscriptWriter::append_to(path).unwrap(),
        test_skills(),
    )
    .unwrap();
    assert_eq!(restored.conversation.items(), items);
    assert!(
        matches!(restored.plan_state().unwrap(), PlanWorkflowState::Planning { id, previous: None, draft: None } if *id == legacy_id && *id != artifact.version.id)
    );
}

#[cfg(all(unix, feature = "test-support"))]
mod failed_persistence {
    use super::*;
    use zevria_transcript::test_support::TranscriptRewriteBlocker;
    struct BlockedCreate {
        path: PathBuf,
        blocker: Arc<Mutex<Option<TranscriptRewriteBlocker>>>,
    }
    impl Tool for BlockedCreate {
        const NAME: &'static str = CREATE_PLAN_TOOL_NAME;
        type Args = CreatePlanStubArgs;
        type Error = zevria_workflow::PlanValidationError;
        type Output = String;
        fn description(&self) -> String {
            "save with blocked persistence".into()
        }
        fn parameters(&self) -> serde_json::Value {
            json!({"type":"object"})
        }
        async fn call(
            &self,
            context: &mut ToolContext,
            args: Self::Args,
        ) -> Result<String, Self::Error> {
            let output = CreatePlanStubTool.call(context, args).await?;
            *self.blocker.lock().unwrap() =
                Some(TranscriptRewriteBlocker::new(&self.path).unwrap());
            Ok(output)
        }
    }
    #[tokio::test]
    async fn a_failed_batch_rewrite_never_projects_or_splits_opening_results_and_drafts() {
        let text = valid_plan_markdown("Atomic durable draft storage", "All or none.");
        let provider = ScriptedProvider::new([Ok(create_plan_call(&text))]);
        let (_directory, mut writer) = test_transcript();
        let (artifact, _) = ready_plan_fixture();
        persist_fixture(
            &mut writer,
            &super::super::super::mode::published_history(&artifact),
        );
        let workspace = tempfile::tempdir().unwrap();
        let plans = workspace.path().join("plans");
        let blocker = Arc::new(Mutex::new(None));
        let tools = RegistryBuilder::new()
            .tool(BlockedCreate {
                path: writer.path().to_owned(),
                blocker: blocker.clone(),
            })
            .build();
        let mut engine = SessionEngine::new(
            provider,
            tools,
            plan_submission_policies(),
            writer,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_plans_dir(plans.clone());
        let (events, mut receiver) = session_event_channel(128);
        prompt(&mut engine, &events, "draft").await;
        assert!(!plans.exists());
        let mut blocker = blocker.lock().unwrap().take().unwrap();
        let durable = zevria_transcript::transcript::load(blocker.backup_path()).unwrap();
        zevria_transcript::validate_session_replay(&durable).unwrap();
        assert_eq!(
            replay_plan_state(durable.iter().filter_map(TranscriptItem::plan_record)).unwrap(),
            PlanWorkflowState::Published { artifact }
        );
        assert!(
            !durable
                .iter()
                .any(|item| matches!(item, TranscriptItem::ToolResults(_)))
        );
        let all = engine.conversation.items().to_vec();
        let live = all.strip_prefix(&durable[..]).unwrap();
        // Degradation retains the complete result batch, then records the turn failure.
        assert!(
            matches!(live, [TranscriptItem::ToolResults(_), opening, saved, TranscriptItem::Error { .. }]
                if matches!((opening.plan_record(), saved.plan_record()),
                    (Some(PlanRecord::Started { id }), Some(PlanRecord::DraftSaved { draft })) if *id == draft.target.id)),
            "unexpected degraded tail: {live:?}"
        );
        assert!(engine.conversation.persistence_error().is_some());
        assert!(
            !collect_events(&mut receiver)
                .await
                .iter()
                .any(|event| matches!(event, SessionEvent::Turn(TurnEvent::ToolResults { .. })))
        );
        blocker.restore().unwrap();
        assert!(engine.conversation.ensure_durable().unwrap());
        validated_durable_items(&engine);
        assert!(!plans.exists());
    }
}
