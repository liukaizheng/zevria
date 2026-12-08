//! Exercise the Desktop route, host lease and engine together using a scripted provider.
use super::*;
use serde_json::{Value, json};
use zevria_foundation::TurnId;
use zevria_host::{implementations::preflight_session_target, test_support::RootSessionLease};
use zevria_presentation::conversation::{
    HistoryEntry, ImplementationActivity, ImplementationFixHistory,
};
use zevria_session_api::TurnCommand;
use zevria_workflow::{
    IMPLEMENTATION_REVIEW_PROMPT, PlanArtifact, PlanDecision, PlanId, PlanImplementationId,
    PlanRecord, PlanReviewId, PlanVersion,
};

fn wire_call(id: &str, name: &str, args: Value) -> Value {
    json!({"type":"function_call", "id":format!("function_{id}"), "call_id":id,
        "name":name, "arguments":args.to_string(), "status":"completed"})
}

fn wire_reply(id: &str, text: &str) -> Value {
    json!({"type":"message", "id":id, "role":"assistant", "status":"completed",
        "content":[{"type":"output_text", "text":text}]})
}

fn reply(host: &LocalHost, output: Vec<Value>) {
    host.requests
        .recv_timeout(Duration::from_secs(15))
        .expect("expected provider round")
        .send(Some(output))
        .expect("provider still waiting for reply");
}

fn fix_card(history: &[HistoryEntry]) -> Option<&ImplementationFixHistory> {
    history.iter().find_map(|entry| match entry {
        HistoryEntry::ImplementationFix(card) => Some(card),
        _ => None,
    })
}

#[gpui_kit::test]
fn linked_startup_that_loses_its_lease_race_keeps_the_source_live(cx: &mut TestAppContext) {
    let host = LocalHost::new();
    let (_directory, workspace) = workspace();
    let controller = host.controller(&workspace, cx);
    controller.update(cx, |this, cx| this.start_initial(false, cx));
    let (source, source_path) = live(&controller, cx);
    host.start_turn(&controller, "Record original Build history", cx)
        .send(None)
        .unwrap();
    until(cx, |cx| {
        controller.read_with(cx, |this, _| !this.active().unwrap().has_active_work())
    });
    let source_before = std::fs::read(&source_path).unwrap();

    let mut target =
        TranscriptWriter::create_with_id(&sessions_dir(&workspace), "closed-plan").unwrap();
    target
        .append(&TranscriptItem::SessionMode(SessionMode::Plan))
        .unwrap();
    target
        .append(&TranscriptItem::Message(Message::user(
            "Saved Plan session",
        )))
        .unwrap();
    let target_path = target.path().to_owned();
    drop(target);
    let target_before = std::fs::read(&target_path).unwrap();
    let probe = preflight_session_target(&workspace, &target_path, SessionMode::Plan);
    assert!(
        probe.is_ok(),
        "the route must have passed preflight: {probe:?}"
    );
    // Deliver the successful probe to the real Desktop callback only after
    // another owner has acquired the lease that host startup will need.
    let competing = RootSessionLease::acquire(&target_path).unwrap();
    let draft = "Keep working in the original Build pane";
    let switch_generation = controller.update(cx, |this, cx| {
        assert!(!this.active().unwrap().should_retain_in_background());
        this.edit_draft(draft.into(), cx);
        let generation = this.active_switch_generation;
        this.complete_linked_preflight(
            source,
            target_path.clone(),
            TurnCommand::ReviewImplementation {
                implementation_id: PlanImplementationId::new(),
                build_session_id: "source".into(),
                latest_fix: None,
            },
            probe,
            cx,
        );
        assert_eq!(this.active_slot_id(), Some(source));
        let target = this
            .slots
            .iter()
            .find(|slot| slot.matches_transcript(&target_path))
            .unwrap();
        assert_eq!(target.phase, Phase::Starting);
        assert!(!this.activate_slot(target.id, cx));
        generation
    });
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            assert_eq!(this.active_slot_id(), Some(source));
            this.model().root.conversation.history().iter().any(|entry| {
                matches!(entry, HistoryEntry::Error(error) if error.contains("closed-plan") && error.contains("held by another runtime"))
            })
        })
    });
    controller.read_with(cx, |this, _| {
        assert_eq!(this.active_switch_generation, switch_generation);
        assert_eq!(*this.phase(), Phase::Live);
        let slot = this.slot(source).unwrap();
        assert_eq!(slot.transcript_path(), Some(source_path.as_path()));
        assert_eq!(slot.draft, draft);
        assert_eq!(this.slots.len(), 1, "do not retain a failed target slot");
    });
    assert!(RootSessionLease::acquire(&source_path).is_err());
    assert_eq!(std::fs::read(&source_path).unwrap(), source_before);
    assert_eq!(std::fs::read(&target_path).unwrap(), target_before);
    assert!(
        host.requests.try_recv().is_err(),
        "startup failure must not dispatch a turn"
    );
    assert_eq!(
        zevria_transcript::transcript::list_sessions(&sessions_dir(&workspace))
            .unwrap()
            .len(),
        2
    );
    drop(competing);

    host.start_turn(&controller, draft, cx).send(None).unwrap();
    until(cx, |cx| {
        controller.read_with(cx, |this, _| !this.active().unwrap().has_active_work())
    });
    assert_eq!(live(&controller, cx), (source, source_path));
    quit_and_wait(&controller, cx);
}

#[gpui_kit::test]
fn implementation_round_trip_reopens_both_roots_and_projects_the_fix_live_and_on_restore(
    cx: &mut TestAppContext,
) {
    let host = LocalHost::new();
    let (_directory, workspace) = workspace();
    let controller = host.controller(&workspace, cx);
    let models = controller.read_with(cx, |this, _| {
        let config = this.config.as_ref().unwrap();
        SessionModels::new(
            config.modes().build.selection(),
            config.modes().plan.selection(),
        )
        .unwrap()
    });
    let artifact = PlanArtifact {
        version: PlanVersion { id: PlanId::new(), revision: 1 },
        title: "Round trip".into(),
        markdown: "# Round trip\n\n## Goal\nImplement the invariant.\n\n## Decisions\nUse a fixture.\n\n## Implementation\nWrite the fixture.\n\n## Validation\nCheck the invariant.\n\n## Risks\nNone.".into(),
        source_turn_id: TurnId::new(1),
    };
    let plans_dir = workspace.join(".zevria/plans");
    let projection_dir = plans_dir.join("round-trip-plan");
    let projection = projection_dir.join(format!("{}-round-trip.md", artifact.version.id));
    std::fs::create_dir_all(&projection_dir).unwrap();
    std::fs::write(&projection, &artifact.markdown).unwrap();
    let mut writer =
        TranscriptWriter::create_with_id(&sessions_dir(&workspace), "round-trip-plan").unwrap();
    writer
        .rewrite(&[
            TranscriptItem::SessionModels(Box::new(models)),
            TranscriptItem::SessionMode(SessionMode::Plan),
            TranscriptItem::Message(Message::user("Prepare the plan")),
            TranscriptItem::Plan(Box::new(PlanRecord::Started {
                id: artifact.version.id,
            })),
            TranscriptItem::Plan(Box::new(PlanRecord::Ready { artifact })),
        ])
        .unwrap();
    let plan_path = writer.path().to_path_buf();
    drop(writer);
    let open_plan = |cx: &mut TestAppContext| {
        controller.update(cx, |this, cx| {
            this.open_session(
                SessionRequest {
                    workspace: workspace.clone(),
                    start: SessionStart::Resume(plan_path.clone()),
                },
                None,
                true,
                cx,
            )
            .unwrap()
        })
    };
    let initial_plan = open_plan(cx);
    assert_eq!(live(&controller, cx).0, initial_plan);
    controller.update(cx, |this, cx| {
        // Park the source until we explicitly retire it, to exercise the route
        // as its shutdown and lease release may still be in flight.
        this.slot_mut(initial_plan).unwrap().attention = SessionAttention::Completed;
        this.plan_decision(PlanDecision::Implement, cx);
    });
    until(cx, |cx| {
        controller.read_with(cx, |this, _| this.active_slot_id() != Some(initial_plan))
    });
    let (initial_build, build_path) = live(&controller, cx);
    let build_id = controller.read_with(cx, |this, _| this.model().session_id.clone());
    reply(
        &host,
        vec![wire_reply(
            "initial_build",
            "Original implementation completed.",
        )],
    );
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            !this.slot(initial_build).unwrap().has_active_work()
        })
    });
    controller.update(cx, |this, cx| {
        assert!(this.close_background_slot(initial_plan, cx));
        let with_argument = "/review-implementation extra";
        this.edit_draft(with_argument.into(), cx);
        this.submit(cx);
        assert_eq!(this.active_slot_id(), Some(initial_build));
        let build = this.slot(initial_build).unwrap();
        assert!(!build.has_active_work());
        assert_eq!(build.draft, with_argument);
        assert!(build.model.root.conversation.history().iter().any(|entry| {
            matches!(entry, HistoryEntry::Error(error) if error.contains("Unknown command: /review-implementation extra"))
        }));
        this.edit_draft("/review-implementation".into(), cx);
        this.submit(cx);
    });

    until(cx, |cx| {
        controller.read_with(cx, |this, _| this.active_slot_id() != Some(initial_build))
    });
    let (reopened_plan, review_path) = live(&controller, cx);
    assert_ne!(reopened_plan, initial_plan);
    assert_eq!(review_path, plan_path);
    const REVIEW_REPLY: &str = "
# Add the fixture
First line
Second line

- Keep the invariant
  check its value

```text
verified fixture
```
  ";
    reply(&host, vec![wire_reply("review_reply", REVIEW_REPLY)]);
    let mut review_id: Option<PlanReviewId> = None;
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            review_id =
                this.model()
                    .root
                    .conversation
                    .history()
                    .iter()
                    .find_map(|entry| match entry {
                        HistoryEntry::ImplementationReviewStart(review)
                            if review.status == ImplementationActivity::Completed =>
                        {
                            assert_eq!(review.prompt, IMPLEMENTATION_REVIEW_PROMPT);
                            Some(review.review_id)
                        }
                        _ => None,
                    });
            review_id.is_some() && !this.slot(reopened_plan).unwrap().has_active_work()
        })
    });
    let review_id = review_id.unwrap();
    // A workspace edit after review does not block the fix.
    let fixture_path = workspace.join("invariant.txt");
    std::fs::write(&fixture_path, "unverified placeholder\n").unwrap();
    // Editing the Plan projection must not block the fix or trigger a repair.
    let edited_projection = "# Later draft\n\nHand-edited; not the approved version.\n";
    std::fs::write(&projection, edited_projection).unwrap();
    controller.update(cx, |this, cx| {
        assert_eq!(this.model().session_id, "round-trip-plan");
        assert_eq!(
            this.slots
                .iter()
                .filter(|slot| slot.matches_transcript(&plan_path))
                .count(),
            1
        );
        if this.slot(initial_build).is_some() {
            assert!(this.close_background_slot(initial_build, cx));
        }
        this.slot_mut(reopened_plan).unwrap().attention = SessionAttention::Completed;
        this.edit_draft("/fix-implementation".into(), cx);
        this.submit(cx);
    });

    until(cx, |cx| {
        controller.read_with(cx, |this, _| this.active_slot_id() != Some(reopened_plan))
    });
    let (reopened_build, fix_path) = live(&controller, cx);
    assert_ne!(reopened_build, initial_build);
    assert_eq!(fix_path, build_path);
    reply(
        &host,
        vec![wire_call(
            "write",
            "write",
            json!({"file_path":"invariant.txt", "content":"verified fixture
"}),
        )],
    );
    const FIX_REPLY: &str = "\n## Fix summary\r\n\r\n- The invariant fixture is in place.\n  ";
    reply(&host, vec![wire_reply("fix_summary", FIX_REPLY)]);
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            !this.slot(reopened_build).unwrap().has_active_work()
        })
    });
    let fix_id = controller.read_with(cx, |this, _| {
        assert_eq!(this.active_slot_id(), Some(reopened_build));
        assert_eq!(this.model().session_id, build_id);
        assert_eq!(
            this.slots
                .iter()
                .filter(|slot| slot.matches_transcript(&build_path))
                .count(),
            1
        );
        assert!(
            fix_card(
                this.slot(reopened_plan)
                    .unwrap()
                    .model
                    .root
                    .conversation
                    .history()
            )
            .is_none()
        );
        let fix = fix_card(this.model().root.conversation.history()).unwrap();
        assert_eq!(fix.review_id, review_id);
        assert_eq!(fix.status, ImplementationActivity::Completed);
        assert_eq!(fix.prompt, REVIEW_REPLY);
        fix.fix_id
    });
    assert_eq!(
        std::fs::read_to_string(&fixture_path).unwrap(),
        "verified fixture\n"
    );
    assert_eq!(
        std::fs::read_to_string(&projection).unwrap(),
        edited_projection
    );
    let children = |directory| {
        std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        children(&plans_dir).as_slice(),
        std::slice::from_ref(&projection_dir)
    );
    assert_eq!(children(&projection_dir), [projection]);
    let items = zevria_transcript::load(&build_path).unwrap();
    assert!(items.iter().any(|item| matches!(item.plan_record(), Some(PlanRecord::ImplementationFixStarted { fix_id: saved, prompt, .. }) if *saved == fix_id && zevria_workflow::plan::prompt_message_text(prompt) == REVIEW_REPLY)));
    assert!(items.iter().any(|item| matches!(item.plan_record(), Some(PlanRecord::ImplementationFixCompleted { fix_id: saved, .. }) if *saved == fix_id)));
    let mut restored = zevria_presentation::conversation::ConversationState::default();
    restored.restore(items.clone());
    let fix = fix_card(restored.history()).unwrap();
    assert_eq!(fix.prompt, REVIEW_REPLY);
    assert_eq!(fix.status, ImplementationActivity::Completed);
    assert!(
        items.iter().any(|item| item.message()
            == Some(&Message::assistant("Original implementation completed.")))
    );

    controller.update(cx, |this, cx| {
        this.slot_mut(reopened_build).unwrap().attention = SessionAttention::Completed;
        this.edit_draft("/review-implementation".into(), cx);
        this.submit(cx);
    });
    until(cx, |cx| {
        controller.read_with(cx, |this, _| this.active_slot_id() == Some(reopened_plan))
    });
    reply(
        &host,
        vec![wire_reply(
            "review_follow_up",
            "The fixture matches the plan.",
        )],
    );
    until(cx, |cx| {
        controller.read_with(cx, |this, _| !this.active().unwrap().has_active_work())
    });
    controller.update(cx, |this, cx| {
        assert!(this.model().root.conversation.history().iter().any(|entry| matches!(entry,
            HistoryEntry::ImplementationReviewStart(review) if review.review_id != review_id
                && review.prompt == FIX_REPLY && review.status == ImplementationActivity::Completed
        )));
        this.slot_mut(reopened_plan).unwrap().attention = SessionAttention::Completed;
        assert!(this.activate_slot(reopened_build, cx));
        assert!(this.close_background_slot(reopened_plan, cx));
    });
    let restored_plan = open_plan(cx);
    assert_ne!(restored_plan, reopened_plan);
    assert_eq!(live(&controller, cx).0, restored_plan);
    controller.read_with(cx, |this, _| {
        let history = this.model().root.conversation.history();
        assert!(history.iter().any(|entry| matches!(entry, HistoryEntry::ImplementationReviewStart(review) if review.review_id == review_id && review.prompt == IMPLEMENTATION_REVIEW_PROMPT && review.status == ImplementationActivity::Completed)));
        assert!(history.iter().any(|entry| matches!(entry, HistoryEntry::ImplementationReviewStart(review) if review.review_id != review_id && review.prompt == FIX_REPLY && review.status == ImplementationActivity::Completed)));
        assert!(fix_card(history).is_none(), "Fix belongs only to Build");
        assert_eq!(this.slots.iter().filter(|slot| slot.matches_transcript(&plan_path)).count(), 1);
    });
    assert_eq!(
        zevria_transcript::transcript::list_sessions(&sessions_dir(&workspace))
            .unwrap()
            .len(),
        2
    );
    controller.update(cx, |this, cx| this.request_quit(cx));
    until(cx, |cx| {
        controller.read_with(cx, |this, _| this.quit_settled())
    });
}
