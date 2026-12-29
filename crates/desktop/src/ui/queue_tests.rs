//! Headless regressions for Root and Side Chat follow-up queueing and empty-input recall.
use super::*;
use gpui_kit::{EntityInputHandler as _, Focusable as _};
use zevria_content::PromptImage;
use zevria_foundation::{
    FileSelectionReference, ModelProfileRef, PromptSelections, ReasoningLevel, RequestBehavior,
    SideChatDescriptor, SideChatId, SideChatStatus,
};
use zevria_model::models::ModelSelectionScope;
use zevria_presentation::queue::{MAX_QUEUED_FOLLOW_UPS, QueuePause};
use zevria_session_api::{
    JobEvent, ManagementCommand, ModeSelectionResult, SideChatCommand, SideChatEvent,
};

fn pixel() -> PromptImage {
    PromptImage::from_rgba(1, 1, &[12, 34, 56, 255]).unwrap()
}

fn sample_quote(path: &str, excerpt: &str) -> PromptSelections {
    let mut quotes = PromptSelections::default();
    quotes
        .push_file(FileSelectionReference {
            path: path.into(),
            start_line: 1,
            end_line: 1,
            start_column: None,
            end_column: None,
            excerpt: excerpt.into(),
        })
        .unwrap();
    quotes
}

fn start_root(
    controller: &Entity<SessionController>,
    turn: u64,
    prompt: &str,
    cx: &mut TestAppContext,
) {
    event(
        controller,
        E::Turn(TurnEvent::Started {
            turn_id: TurnId::new(turn),
            mode: SessionMode::Build,
            message: Message::user(prompt),
            selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
}

fn complete_root(
    controller: &Entity<SessionController>,
    turn: u64,
    answer: &str,
    cx: &mut TestAppContext,
) {
    event(
        controller,
        E::Turn(TurnEvent::Completed {
            turn_id: TurnId::new(turn),
            message: Message::assistant(answer),
            attempt_id: None,
        }),
        cx,
    );
}

fn side_created(id: SideChatId, request_id: &str, awaiting_initial_turn: bool) -> E {
    E::SideChat(SideChatEvent::Created {
        request_id: request_id.into(),
        descriptor: Box::new(SideChatDescriptor {
            id,
            short_id: id.short(),
            title: "Side branch".into(),
            forked_mode: SessionMode::Build,
            forked_profile: ModelProfileRef::new("fixture", "model"),
            forked_reasoning: ReasoningLevel::Medium,
            forked_service_tier: None,
            inherited_turn_count: 0,
            turn_count: 0,
            status: SideChatStatus::Idle,
        }),
        quoted_excerpt: None,
        awaiting_initial_turn,
    })
}

fn side_session(id: SideChatId, inner: E) -> E {
    E::SideChat(SideChatEvent::Session {
        id,
        event: Box::new(inner),
    })
}

fn side_status(id: SideChatId, status: SideChatStatus) -> E {
    E::SideChat(SideChatEvent::Status { id, status })
}

pub(super) fn drain_skills_queries(receiver: &mut Receiver) -> Vec<SessionCommand> {
    let mut commands = Vec::new();
    while let Ok(command) = receiver.try_recv() {
        if matches!(
            command,
            SessionCommand::Manage(ManagementCommand::Skills { ref request, .. })
                if !request.is_mutation()
        ) {
            continue;
        }
        commands.push(command);
    }
    commands
}

#[gpui_kit::test]
fn root_queues_prompts_skills_orchestrate_quotes_images_and_side_refs_fifo(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, mut receiver) = setup(cx);
    // Register a skill and a completed Side Chat so queued items can resolve both.
    let side_id = SideChatId::random();
    let short_id = side_id.short();
    event(&controller, side_created(side_id, "seed-side", false), cx);
    event(
        &controller,
        side_session(
            side_id,
            E::Turn(TurnEvent::Started {
                turn_id: TurnId::new(1),
                mode: SessionMode::Build,
                message: Message::user("side question"),
                selections: Default::default(),
                references: Vec::new(),
            }),
        ),
        cx,
    );
    event(
        &controller,
        side_session(
            side_id,
            E::Turn(TurnEvent::Completed {
                turn_id: TurnId::new(1),
                message: Message::assistant("Side branch conclusion."),
                attempt_id: None,
            }),
        ),
        cx,
    );
    event(&controller, side_status(side_id, SideChatStatus::Idle), cx);
    event(&controller, side_session(side_id, E::EngineIdle), cx);
    controller.update(cx, |c, cx| {
        c.close_side_chat_panel(cx);
        c.active_mut()
            .unwrap()
            .model
            .controls
            .registry
            .set_skills(vec![zevria_instructions::skill::SkillMeta {
                name: "review".parse().unwrap(),
                description: "Review the diff".into(),
            }]);
    });

    start_root(&controller, 1, "Initial running turn", cx);
    let _ = drain_skills_queries(&mut receiver);

    // Queue item 1 via Enter with text, image, and file quote.
    controller.update(cx, |c, cx| {
        let slot = c.active_mut().unwrap();
        slot.draft_images.push(pixel());
        slot.selections = sample_quote("src/lib.rs", "fn main() {}");
        cx.notify();
    });
    interact(window, cx, |w, cx| {
        w.input("first follow-up", cx);
        w.press("enter", cx);
    });
    assert!(drain_skills_queries(&mut receiver).is_empty());
    assert_composer(&view, "", cx);
    let composer_focus = view.read_with(cx, |v, cx| v.composer.focus_handle(cx));
    interact(window, cx, |w, _| {
        assert!(composer_focus.is_focused(w));
        assert!(w.find("follow-up-queue").visible());
        assert!(w.find(("queue-row", 0usize)).visible());
    });

    // Queue item 2 via clicking the Queue button with orchestrate toggle and @side: ref.
    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().orchestrate = true;
        cx.notify();
    });
    interact(window, cx, |w, cx| {
        w.input(&format!("orchestrate @side:{short_id}"), cx);
    });
    interact(window, cx, |w, cx| {
        assert_eq!(w.find("send").label(), Some("Queue"));
        w.click("send", cx);
    });
    assert!(drain_skills_queries(&mut receiver).is_empty());
    assert_composer(&view, "", cx);
    assert!(!controller.read_with(cx, |c, _| c.active().unwrap().orchestrate));
    interact(window, cx, |w, _| {
        assert!(composer_focus.is_focused(w));
    });

    // Queue item 3: $review skill invocation.
    interact(window, cx, |w, cx| {
        w.input("$review check diff", cx);
        w.press("enter", cx);
    });
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.len()),
        3
    );

    // Type a newer draft while turn 1 finishes; EngineIdle must NOT clobber it.
    interact(window, cx, |w, cx| w.input("live draft", cx));
    complete_root(&controller, 1, "First answer", cx);
    assert!(
        drain_skills_queries(&mut receiver).is_empty(),
        "must wait for EngineIdle before dispatching queued follow-up"
    );

    // Dispatch item 1 on EngineIdle.
    event(&controller, E::EngineIdle, cx);
    let commands = drain_skills_queries(&mut receiver);
    assert_eq!(commands.len(), 1);
    let SessionCommand::Turn(TurnCommand::Submit {
        text,
        mode,
        behavior,
        references,
    }) = &commands[0]
    else {
        panic!("expected queued message 1, got {:?}", commands[0]);
    };
    assert_eq!(text.text_projection(), "first follow-up");
    assert_eq!(text.images().count(), 1);
    assert_eq!(text.selections().len(), 1);
    assert_eq!(*mode, SessionMode::Build);
    assert_eq!(*behavior, RequestBehavior::Standard);
    assert!(references.is_empty());
    assert_composer(&view, "live draft", cx);

    // Complete item 1 -> EngineIdle dispatches item 2 (Orchestrate + @side: reference).
    start_root(&controller, 2, "first follow-up", cx);
    complete_root(&controller, 2, "Second answer", cx);
    event(&controller, E::EngineIdle, cx);
    let commands = drain_skills_queries(&mut receiver);
    assert_eq!(commands.len(), 1);
    let SessionCommand::Turn(TurnCommand::Submit {
        text,
        behavior,
        references,
        ..
    }) = &commands[0]
    else {
        panic!("expected queued message 2, got {:?}", commands[0]);
    };
    assert_eq!(*behavior, RequestBehavior::Orchestrate);
    assert_eq!(references.len(), 1);
    assert_eq!(references[0].excerpt, "Side branch conclusion.");
    assert_eq!(
        controller.read_with(cx, |c, _| {
            c.active()
                .unwrap()
                .model
                .root
                .pending_prompt()
                .unwrap()
                .references()
                .len()
        }),
        1
    );
    assert_composer(&view, "live draft", cx);

    // Complete item 2 -> EngineIdle dispatches item 3 ($review skill).
    start_root(&controller, 3, &text.text_projection(), cx);
    complete_root(&controller, 3, "Third answer", cx);
    event(&controller, E::EngineIdle, cx);
    let commands = drain_skills_queries(&mut receiver);
    assert_eq!(commands.len(), 1);
    assert!(matches!(
        &commands[0],
        SessionCommand::Turn(TurnCommand::InvokeSkill { name, args, mode })
            if name.as_str() == "review"
                && args.text_projection() == "check diff"
                && *mode == SessionMode::Build
    ));
    assert!(controller.read_with(cx, |c, _| c.active().unwrap().queue.is_empty()));
}

#[gpui_kit::test]
fn root_queue_cap_expand_remove_and_clear_work_through_the_tray(cx: &mut TestAppContext) {
    let (window, view, controller, _receiver) = setup(cx);
    start_root(&controller, 1, "Busy turn", cx);

    for i in 0..MAX_QUEUED_FOLLOW_UPS {
        controller.update(cx, |c, cx| {
            c.edit_draft(format!("queued {i}"), cx);
            c.submit(cx);
        });
    }
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.len()),
        MAX_QUEUED_FOLLOW_UPS
    );

    // 21st item is rejected and its draft is retained.
    controller.update(cx, |c, cx| {
        c.edit_draft("overflow item".into(), cx);
        c.submit(cx);
    });
    assert_composer(&view, "overflow item", cx);
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.len()),
        MAX_QUEUED_FOLLOW_UPS
    );

    // Tray defaults to 5 rows and expands to all 20.
    interact(window, cx, |w, cx| {
        assert!(w.find(("queue-row", 4usize)).visible());
        assert!(w.try_find(("queue-row", 5usize)).is_none());
        let toggle = w.find("queue-toggle-expand");
        assert_eq!(toggle.label(), Some("+15 more queued"));
        w.click("queue-toggle-expand", cx);
    });
    interact(window, cx, |w, cx| {
        assert!(w.find(("queue-row", 5usize)).visible());
        assert!(w.try_find(("queue-row", 19usize)).is_some());
        assert_eq!(w.find("queue-toggle-expand").label(), Some("Show fewer"));
        // Remove the first row directly.
        w.click(("queue-remove", 0usize), cx);
    });
    assert_eq!(
        controller.read_with(cx, |c, _| {
            let q = &c.active().unwrap().queue;
            (q.len(), q.front().unwrap().preview.clone())
        }),
        (19, "queued 1".to_string())
    );

    // Clear removes all remaining items and hides the tray.
    interact(window, cx, |w, cx| w.click("queue-clear", cx));
    interact(window, cx, |w, _| {
        assert!(w.try_find("follow-up-queue").is_none());
    });
    assert!(controller.read_with(cx, |c, _| c.active().unwrap().queue.is_empty()));
}

#[gpui_kit::test]
fn root_queue_pause_resume_local_commands_plan_ready_and_mode_change(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    start_root(&controller, 1, "Active turn", cx);

    // Local commands bypass queueing while busy.
    interact(window, cx, |w, cx| {
        w.input("/shortcuts", cx);
        w.press("enter", cx);
    });
    interact(window, cx, |w, cx| {
        assert!(w.find("shortcuts-sheet").visible());
        w.press(Shortcut::ESCAPE.key(), cx);
    });
    assert!(controller.read_with(cx, |c, _| c.active().unwrap().queue.is_empty()));

    // Stop while queue is empty -> newly queued follow-up is NOT paused.
    interact(window, cx, |w, cx| w.click("stop", cx));
    let cmds = drain_skills_queries(&mut receiver);
    assert!(matches!(
        cmds.as_slice(),
        [SessionCommand::Control(ControlCommand::CancelTurn { .. })]
    ));
    controller.update(cx, |c, cx| {
        c.edit_draft("after empty stop".into(), cx);
        c.submit(cx);
    });
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.paused()),
        None
    );

    // Settle cancelled turn -> auto-dispatches "after empty stop" on EngineIdle.
    event(
        &controller,
        E::Turn(TurnEvent::Cancelled {
            turn_id: TurnId::new(1),
        }),
        cx,
    );
    event(&controller, E::EngineIdle, cx);
    let cmds = drain_skills_queries(&mut receiver);
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        &cmds[0],
        SessionCommand::Turn(TurnCommand::Submit { text, .. })
            if text.text_projection() == "after empty stop"
    ));

    // Start turn 2, queue a follow-up, then Stop -> pauses queue with Cancelled.
    start_root(&controller, 2, "after empty stop", cx);
    controller.update(cx, |c, cx| {
        c.edit_draft("paused follow-up".into(), cx);
        c.submit(cx);
    });
    interact(window, cx, |w, cx| w.click("stop", cx));
    let _ = drain_skills_queries(&mut receiver);
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.paused()),
        Some(QueuePause::Cancelled)
    );
    event(
        &controller,
        E::Turn(TurnEvent::Cancelled {
            turn_id: TurnId::new(2),
        }),
        cx,
    );
    event(&controller, E::EngineIdle, cx);
    assert!(
        drain_skills_queries(&mut receiver).is_empty(),
        "paused queue must not auto-dispatch"
    );

    // Direct prompt while paused runs ahead and resumes the queue.
    interact(window, cx, |w, cx| {
        assert_eq!(w.find("send").label(), Some("Send queued"));
        assert!(w.find("queue-send-next").visible());
        w.input("urgent direct", cx);
        w.press("enter", cx);
    });
    let cmds = drain_skills_queries(&mut receiver);
    assert!(matches!(
        cmds.as_slice(),
        [SessionCommand::Turn(TurnCommand::Submit { text, .. })]
            if text.text_projection() == "urgent direct"
    ));
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.paused()),
        None
    );
    start_root(&controller, 3, "urgent direct", cx);

    // Plan Ready pauses the queue and blocks auto-dispatch until revised.
    let artifact = PlanArtifact {
        version: PlanVersion {
            id: PlanId::new(),
            revision: 1,
        },
        source_turn_id: TurnId::new(3),
        title: "Plan".into(),
        markdown: "# Plan".into(),
    };
    complete_root(&controller, 3, "Drafted plan", cx);
    event(
        &controller,
        E::Plan(PlanEvent::StateChanged {
            state: Box::new(PlanWorkflowState::Ready {
                artifact: artifact.clone(),
            }),
        }),
        cx,
    );
    event(&controller, E::EngineIdle, cx);
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.paused()),
        Some(QueuePause::PlanDecision)
    );
    assert!(drain_skills_queries(&mut receiver).is_empty());

    // Hide the plan review sheet, revise directly -> resumes queue; after revision settles,
    // mode is Plan while queued item was Build -> pauses with ModeChanged!
    interact(window, cx, |w, cx| w.press(Shortcut::ESCAPE.key(), cx));
    interact(window, cx, |w, cx| {
        w.input("tweak plan", cx);
        w.press("enter", cx);
    });
    let cmds = drain_skills_queries(&mut receiver);
    assert!(matches!(
        cmds.as_slice(),
        [SessionCommand::Turn(
            TurnCommand::RevisePlanWithMessage { .. }
        )]
    ));
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id: TurnId::new(4),
            mode: SessionMode::Plan,
            message: Message::user("tweak plan"),
            selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    event(
        &controller,
        E::Plan(PlanEvent::StateChanged {
            state: Box::new(PlanWorkflowState::Planning {
                id: artifact.version.id,
                previous: Some(artifact),
                draft: None,
            }),
        }),
        cx,
    );
    complete_root(&controller, 4, "Revised", cx);
    event(&controller, E::EngineIdle, cx);
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.paused()),
        Some(QueuePause::ModeChanged)
    );
    assert!(drain_skills_queries(&mut receiver).is_empty());

    // Clicking Send next sends the queued Build item in its captured Build mode.
    interact(window, cx, |w, cx| w.click("queue-send-next", cx));
    let cmds = drain_skills_queries(&mut receiver);
    assert!(matches!(
        cmds.as_slice(),
        [SessionCommand::Turn(TurnCommand::Submit { text, mode, .. })]
            if text.text_projection() == "paused follow-up" && *mode == SessionMode::Build
    ));

    // Rejection before acceptance retains the draft in Recover draft when user started typing.
    interact(window, cx, |w, cx| w.input("newer draft", cx));
    event(
        &controller,
        E::Turn(TurnEvent::Rejected {
            turn_id: TurnId::new(5),
            error: "rejected".into(),
        }),
        cx,
    );
    assert_composer(&view, "newer draft", cx);
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().draft_slot.recovery().len()),
        1
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().draft_slot.recovery()[0]
            .text
            .clone()),
        "paused follow-up"
    );
    // Mode switch from Plan back to Build via ManagementEvent doesn't panic.
    event(
        &controller,
        E::Manage(ManagementEvent::ModeResult {
            request_id: "unrelated".into(),
            result: ModeSelectionResult::Accepted {
                mode: SessionMode::Build,
                changed: true,
            },
        }),
        cx,
    );
}

#[gpui_kit::test]
fn side_chat_queueing_draft_slot_background_dispatch_and_isolation(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    let side_id = SideChatId::random();
    event(&controller, side_created(side_id, "side-1", true), cx);

    // Side Chat editor & attachments stay enabled while awaiting_initial_turn.
    interact(window, cx, |w, cx| {
        assert_ne!(w.find("side-attach-image").disabled(), Some(true));
        assert_eq!(w.find("side-stop").label(), Some("Stop Side Chat turn"));
        assert_eq!(w.find("side-send").label(), Some("Queue"));
        assert_eq!(w.find("side-send").disabled(), Some(true));
        w.input("draft before start", cx);
    });

    // TurnEvent::Started must NOT wipe out the in-progress Side Chat draft.
    event(
        &controller,
        side_session(
            side_id,
            E::Turn(TurnEvent::Started {
                turn_id: TurnId::new(1),
                mode: SessionMode::Build,
                message: Message::user("initial side"),
                selections: Default::default(),
                references: Vec::new(),
            }),
        ),
        cx,
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c.model().side_chats[0].draft.clone()),
        "draft before start"
    );

    // Queue an image with both immutable quote types.
    controller.update(cx, |c, cx| {
        let pane = &mut c.active_mut().unwrap().model.side_chats[0];
        pane.draft_images.push(pixel());
        pane.selections = sample_quote("src/side.rs", "let x = 1;");
        pane.selections
            .push_conversation(zevria_foundation::ConversationSelection {
                excerpt: "  中文\ncode  ".into(),
            })
            .unwrap();
        cx.notify();
    });
    interact(window, cx, |w, cx| w.press("enter", cx));
    assert!(drain_skills_queries(&mut receiver).is_empty());

    // Queue Side Chat item 2 by clicking side-send ("Queue").
    interact(window, cx, |w, cx| w.input("side second", cx));
    interact(window, cx, |w, cx| {
        assert!(w.find("side-follow-up-queue").visible());
        assert_eq!(w.find("side-send").label(), Some("Queue"));
        w.click("side-send", cx);
    });
    assert!(
        controller.read_with(cx, |c, _| {
            c.active().unwrap().queue.is_empty() && c.model().side_chats[0].queue.len() == 2
        }),
        "Side Chat queue must be isolated from Root queue"
    );

    // Closing the Side Chat panel keeps the thread alive and dispatches in the background.
    controller.update(cx, |c, cx| c.close_side_chat_panel(cx));
    interact(window, cx, |w, _| {
        assert!(
            w.within("status-side-chat")
                .find("panel-chip-active")
                .visible()
        );
    });
    event(
        &controller,
        side_session(
            side_id,
            E::Turn(TurnEvent::Completed {
                turn_id: TurnId::new(1),
                message: Message::assistant("side answer 1"),
                attempt_id: None,
            }),
        ),
        cx,
    );
    event(&controller, side_status(side_id, SideChatStatus::Idle), cx);
    assert!(
        drain_skills_queries(&mut receiver).is_empty(),
        "Side Chat queue must wait for EngineIdle after Status(Idle)"
    );
    event(&controller, side_session(side_id, E::EngineIdle), cx);
    let cmds = drain_skills_queries(&mut receiver);
    assert_eq!(cmds.len(), 1);
    let SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Submit { id, text })) =
        &cmds[0]
    else {
        panic!("expected Side Chat queued dispatch, got {:?}", cmds[0]);
    };
    assert_eq!(*id, side_id);
    assert_eq!(text.text_projection(), "draft before start");
    assert_eq!(text.images().count(), 1);
    assert_eq!(text.selections().len(), 2);
    assert_eq!(
        text.selections().conversations()[0].excerpt,
        "  中文\ncode  "
    );

    // Reopen Side Chat, start turn 2, and click side-stop -> pauses Side Chat queue.
    controller.update(cx, |c, cx| c.select_side_chat(side_id, cx));
    event(
        &controller,
        side_session(
            side_id,
            E::Turn(TurnEvent::Started {
                turn_id: TurnId::new(2),
                mode: SessionMode::Build,
                message: text.to_message(),
                selections: text.selections().clone(),
                references: Vec::new(),
            }),
        ),
        cx,
    );
    interact(window, cx, |w, cx| w.click("side-stop", cx));
    let cmds = drain_skills_queries(&mut receiver);
    assert!(matches!(
        cmds.as_slice(),
        [SessionCommand::Control(ControlCommand::SideChat(
            SideChatCommand::Cancel { id }
        ))] if *id == side_id
    ));
    assert_eq!(
        controller.read_with(cx, |c, _| c.model().side_chats[0].queue.paused()),
        Some(QueuePause::Cancelled)
    );
    event(
        &controller,
        side_session(
            side_id,
            E::Turn(TurnEvent::Cancelled {
                turn_id: TurnId::new(2),
            }),
        ),
        cx,
    );
    event(&controller, side_status(side_id, SideChatStatus::Idle), cx);
    event(&controller, side_session(side_id, E::EngineIdle), cx);
    assert!(drain_skills_queries(&mut receiver).is_empty());

    // Quote-only drafts cannot accidentally dispatch the paused queue.
    controller.update(cx, |c, cx| {
        let pane = &mut c.active_mut().unwrap().model.side_chats[0];
        pane.selections
            .push_conversation(zevria_foundation::ConversationSelection {
                excerpt: "keep me".into(),
            })
            .unwrap();
        cx.notify();
    });
    interact(window, cx, |w, cx| {
        assert_eq!(w.find("side-send").disabled(), Some(true));
        w.press("enter", cx);
    });
    assert!(drain_skills_queries(&mut receiver).is_empty());
    interact(window, cx, |w, cx| w.click(("remove-quote", 0usize), cx));

    // Clicking side-queue-send-next dispatches "side second".
    interact(window, cx, |w, cx| {
        assert_eq!(w.find("side-send").label(), Some("Send queued"));
        w.click("side-queue-send-next", cx);
    });
    let cmds = drain_skills_queries(&mut receiver);
    assert!(matches!(
        cmds.as_slice(),
        [SessionCommand::Control(ControlCommand::SideChat(
            SideChatCommand::Submit { id, text }
        ))] if *id == side_id && text.text_projection() == "side second"
    ));

    // User starts typing while turn 3 is pending; SubmitRejected retains "side second"
    // in recovery and preserves the user's newer draft.
    interact(window, cx, |w, cx| w.input("new side draft", cx));
    event(
        &controller,
        E::SideChat(SideChatEvent::SubmitRejected {
            id: side_id,
            error: "All Side Chat slots are busy.".into(),
        }),
        cx,
    );
    assert_eq!(
        controller.read_with(cx, |c, _| {
            let p = &c.model().side_chats[0];
            (p.draft.clone(), p.draft_slot.recovery().len())
        }),
        ("new side draft".into(), 1)
    );
    interact(window, cx, |w, _| {
        assert_eq!(w.find("side-recover-draft").disabled(), Some(true));
    });
    controller.update(cx, |c, cx| c.update_side_draft(side_id, String::new(), cx));
    interact(window, cx, |w, cx| w.click("side-recover-draft", cx));
    assert_eq!(
        view.read_with(cx, |v, cx| v
            .side_ui
            .input
            .as_ref()
            .unwrap()
            .read(cx)
            .value()
            .to_string()),
        "side second"
    );

    // Side Chat queue cap of 20 items sets pane.error and retains draft.
    event(
        &controller,
        side_session(
            side_id,
            E::Turn(TurnEvent::Started {
                turn_id: TurnId::new(3),
                mode: SessionMode::Build,
                message: Message::user("running"),
                selections: Default::default(),
                references: Vec::new(),
            }),
        ),
        cx,
    );
    for i in 0..MAX_QUEUED_FOLLOW_UPS {
        controller.update(cx, |c, cx| {
            c.update_side_draft(side_id, format!("side q {i}"), cx);
            c.submit_side_chat(side_id, cx);
        });
    }
    controller.update(cx, |c, cx| {
        c.update_side_draft(side_id, "side overflow".into(), cx);
        c.submit_side_chat(side_id, cx);
    });
    assert_eq!(
        controller.read_with(cx, |c, _| {
            let p = &c.model().side_chats[0];
            (p.queue.len(), p.draft.clone(), p.error.is_some())
        }),
        (MAX_QUEUED_FOLLOW_UPS, "side overflow".into(), true)
    );
}

#[gpui_kit::test]
fn empty_input_up_arrow_recalls_newest_queued_in_root_and_side_chat_without_hijacking(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _receiver) = setup(cx);
    start_root(&controller, 1, "Root running", cx);

    // Enqueue 2 Root items (the second has an image & file quote).
    interact(window, cx, |w, cx| {
        w.input("first root", cx);
        w.press("enter", cx);
    });
    controller.update(cx, |c, cx| {
        let slot = c.active_mut().unwrap();
        slot.draft_images.push(pixel());
        slot.selections = sample_quote("src/root.rs", "struct Root;");
        cx.notify();
    });
    interact(window, cx, |w, cx| {
        w.input("second root", cx);
        w.press("enter", cx);
    });
    assert_composer(&view, "", cx);

    // Press Up in empty Root composer -> recalls newest ("second root") LIFO with attachments.
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    assert_composer(&view, "second root", cx);
    assert_eq!(
        controller.read_with(cx, |c, _| {
            let slot = c.active().unwrap();
            (
                slot.queue.len(),
                slot.draft_images.len(),
                slot.selections.len(),
            )
        }),
        (1, 1, 1)
    );
    assert_eq!(
        view.read_with(cx, |v, cx| v.composer.read(cx).cursor()),
        "second root".len()
    );

    // Non-empty multiline draft: Up moves caret instead of recalling "first root".
    controller.update(cx, |c, cx| {
        let slot = c.active_mut().unwrap();
        slot.draft_images.clear();
        slot.selections = Default::default();
        c.edit_draft("line one\nline two".into(), cx);
    });
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    assert_composer(&view, "line one\nline two", cx);
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.len()),
        1
    );

    // Image-only draft is NOT empty: Up must NOT recall.
    controller.update(cx, |c, cx| {
        c.edit_draft(String::new(), cx);
        c.active_mut().unwrap().draft_images.push(pixel());
        cx.notify();
    });
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.len()),
        1
    );

    // Quote-only draft is NOT empty: Up must NOT recall.
    controller.update(cx, |c, cx| {
        let slot = c.active_mut().unwrap();
        slot.draft_images.clear();
        slot.selections = sample_quote("src/q.rs", "quote");
        cx.notify();
    });
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.len()),
        1
    );

    // IME preedit active: Up must NOT recall.
    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().selections = Default::default();
        cx.notify();
    });
    let root_composer = view.read_with(cx, |v, _| v.composer.clone());
    interact(window, cx, |w, cx| {
        root_composer.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "nihao", Some(5..5), w, cx);
        });
    });
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.len()),
        1
    );
    interact(window, cx, |w, cx| {
        root_composer.update(cx, |input, cx| {
            input.replace_text_in_range(None, "", w, cx);
        });
    });

    // Empty composer again: Up recalls "first root", leaving queue empty.
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    assert_composer(&view, "first root", cx);
    assert!(controller.read_with(cx, |c, _| c.active().unwrap().queue.is_empty()));

    // Re-queue one root item so we can prove Side Chat Up never touches Root's queue.
    interact(window, cx, |w, cx| w.press("enter", cx));
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().queue.len()),
        1
    );

    // Open a running Side Chat, queue 2 items, and test empty-input Up in Side Chat.
    let side_id = SideChatId::random();
    event(&controller, side_created(side_id, "side-up", true), cx);
    interact(window, cx, |w, cx| {
        w.input("side one", cx);
        w.press("enter", cx);
    });
    interact(window, cx, |w, cx| {
        w.input("side two", cx);
        w.press("enter", cx);
    });
    assert_eq!(
        controller.read_with(cx, |c, _| c.model().side_chats[0].queue.len()),
        2
    );

    // Press Up in empty Side Chat composer -> recalls "side two", Root queue untouched!
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    let side_input = view.read_with(cx, |v, _| v.side_ui.input.clone().unwrap());
    assert_eq!(
        side_input.read_with(cx, |input, _| (input.value().to_string(), input.cursor())),
        ("side two".into(), "side two".len())
    );
    assert_eq!(
        controller.read_with(cx, |c, _| (
            c.active().unwrap().queue.len(),
            c.model().side_chats[0].queue.len()
        )),
        (1, 1)
    );

    // Non-empty multiline Side Chat draft: Up does NOT recall "side one".
    controller.update(cx, |c, cx| {
        c.update_side_draft(side_id, "line A\nline B".into(), cx);
    });
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    assert_eq!(
        controller.read_with(cx, |c, _| c.model().side_chats[0].queue.len()),
        1
    );

    // Side Chat IME preedit: Up does NOT recall "side one".
    controller.update(cx, |c, cx| {
        c.update_side_draft(side_id, String::new(), cx);
    });
    interact(window, cx, |w, cx| {
        side_input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "ce", Some(2..2), w, cx);
        });
    });
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    assert_eq!(
        controller.read_with(cx, |c, _| c.model().side_chats[0].queue.len()),
        1
    );
    interact(window, cx, |w, cx| {
        side_input.update(cx, |input, cx| {
            input.replace_text_in_range(None, "", w, cx);
        });
    });

    // Clear Side Chat draft and press Up -> recalls "side one", leaving Root queue untouched.
    interact(window, cx, |w, cx| w.press(Shortcut::UP.key(), cx));
    assert_eq!(
        controller.read_with(cx, |c, _| (
            c.active().unwrap().queue.len(),
            c.model().side_chats[0].queue.len(),
            c.model().side_chats[0].draft.clone(),
        )),
        (1, 0, "side one".into())
    );
}

#[gpui_kit::test]
fn deferred_model_job_continuation_background_slot_and_quit_protection(cx: &mut TestAppContext) {
    let (window, _view, controller, mut receiver1) = setup(cx);

    // 1. User follow-up queue has priority over ContinueAfterJobs.
    start_root(&controller, 1, "Launch job", cx);
    controller.update(cx, |c, cx| {
        c.edit_draft("user queued first".into(), cx);
        c.submit(cx);
    });
    event(
        &controller,
        E::Job(JobEvent::ContinuationChanged {
            mode: Some(SessionMode::Build),
        }),
        cx,
    );
    complete_root(&controller, 1, "Turn finished", cx);
    event(&controller, E::EngineIdle, cx);
    let cmds = drain_skills_queries(&mut receiver1);
    assert!(matches!(
        cmds.as_slice(),
        [SessionCommand::Turn(TurnCommand::Submit { text, .. })]
            if text.text_projection() == "user queued first"
    ));

    // 2. Deferred model change blocks Root queue until settled, then auto-dispatches.
    start_root(&controller, 2, "user queued first", cx);
    controller.update(cx, |c, cx| {
        c.edit_draft("after model settle".into(), cx);
        c.submit(cx);
        let slot = c.active_mut().unwrap();
        let opened = slot
            .model
            .open_model_picker(ModelSelectionScope::SessionOnly);
        assert!(opened);
        slot.model.controls.models.commands.clear();
        cx.notify();
    });
    // Register a deferred model picker during turn 2 and verify turn completion holds the queue.
    complete_root(&controller, 2, "Done before switch", cx);
    event(&controller, E::EngineIdle, cx);
    assert!(
        drain_skills_queries(&mut receiver1).is_empty(),
        "deferred model picker must hold queued Root work until settled"
    );
    // Cancel the deferred picker locally -> settles immediately and auto-dispatches queued item!
    controller.update(cx, |c, cx| {
        c.cancel_model_selection(cx);
    });
    let cmds = drain_skills_queries(&mut receiver1);
    assert!(matches!(
        cmds.as_slice(),
        [SessionCommand::Turn(TurnCommand::Submit { text, .. })]
            if text.text_projection() == "after model settle"
    ));

    // 3. Background slot retention & auto-dispatch for both Root and Side Chat queues.
    let slot1 = controller.read_with(cx, |c, _| c.active_slot_id().unwrap());
    start_root(&controller, 3, "after model settle", cx);
    controller.update(cx, |c, cx| {
        c.edit_draft("background root queued".into(), cx);
        c.submit(cx);
    });
    let side_id = SideChatId::random();
    event(&controller, side_created(side_id, "bg-side", true), cx);
    event(
        &controller,
        side_session(
            side_id,
            E::Turn(TurnEvent::Started {
                turn_id: TurnId::new(1),
                mode: SessionMode::Build,
                message: Message::user("bg side initial"),
                selections: Default::default(),
                references: Vec::new(),
            }),
        ),
        cx,
    );
    controller.update(cx, |c, cx| {
        c.update_side_draft(side_id, "background side queued".into(), cx);
        c.submit_side_chat(side_id, cx);
    });

    // Switch to Slot 2 -> Slot 1 stays retained in Active sessions.
    let (sender2, _receiver2) = tokio::sync::mpsc::unbounded_channel();
    let slot2 = controller.update(cx, |c, cx| {
        let id = c.fixture_add_slot("/tmp/other".into(), sender2, cx);
        assert!(c.activate_slot(id, cx));
        id
    });
    assert_eq!(controller.read_with(cx, |c, _| c.slots().len()), 2);
    assert_eq!(
        controller.read_with(cx, |c, _| c.active_slot_id()),
        Some(slot2)
    );

    // Complete Slot 1's Root & Side Chat turns while Slot 2 is active -> both auto-dispatch!
    controller.update(cx, |c, cx| {
        c.fixture_event_for(
            slot1,
            E::Turn(TurnEvent::Completed {
                turn_id: TurnId::new(3),
                message: Message::assistant("bg root done"),
                attempt_id: None,
            }),
            cx,
        );
        c.fixture_event_for(slot1, E::EngineIdle, cx);
        c.fixture_event_for(
            slot1,
            side_session(
                side_id,
                E::Turn(TurnEvent::Completed {
                    turn_id: TurnId::new(1),
                    message: Message::assistant("bg side done"),
                    attempt_id: None,
                }),
            ),
            cx,
        );
        c.fixture_event_for(slot1, side_status(side_id, SideChatStatus::Idle), cx);
        c.fixture_event_for(slot1, side_session(side_id, E::EngineIdle), cx);
    });
    let bg_cmds = drain_skills_queries(&mut receiver1);
    assert_eq!(bg_cmds.len(), 2);
    assert!(bg_cmds.iter().any(|cmd| matches!(
        cmd,
        SessionCommand::Turn(TurnCommand::Submit { text, .. })
            if text.text_projection() == "background root queued"
    )));
    assert!(bg_cmds.iter().any(|cmd| matches!(
        cmd,
        SessionCommand::Control(ControlCommand::SideChat(SideChatCommand::Submit { id, text }))
            if *id == side_id && text.text_projection() == "background side queued"
    )));

    // 4. Paused-queue-only slot stays retained AND triggers Quit confirmation.
    // Finish Slot 1's turns and leave ONLY a paused Root queued item on Slot 1.
    controller.update(cx, |c, cx| {
        c.fixture_event_for(
            slot1,
            E::Turn(TurnEvent::Started {
                turn_id: TurnId::new(4),
                mode: SessionMode::Build,
                message: Message::user("background root queued"),
                selections: Default::default(),
                references: Vec::new(),
            }),
            cx,
        );
        c.fixture_event_for(
            slot1,
            E::Turn(TurnEvent::Completed {
                turn_id: TurnId::new(4),
                message: Message::assistant("done"),
                attempt_id: None,
            }),
            cx,
        );
        c.fixture_event_for(slot1, E::EngineIdle, cx);
        c.fixture_event_for(
            slot1,
            side_session(
                side_id,
                E::Turn(TurnEvent::Started {
                    turn_id: TurnId::new(2),
                    mode: SessionMode::Build,
                    message: Message::user("background side queued"),
                    selections: Default::default(),
                    references: Vec::new(),
                }),
            ),
            cx,
        );
        c.fixture_event_for(
            slot1,
            side_session(
                side_id,
                E::Turn(TurnEvent::Completed {
                    turn_id: TurnId::new(2),
                    message: Message::assistant("done"),
                    attempt_id: None,
                }),
            ),
            cx,
        );
        c.fixture_event_for(slot1, side_status(side_id, SideChatStatus::Idle), cx);
        c.fixture_event_for(slot1, side_session(side_id, E::EngineIdle), cx);
        // Switch to Slot 1, enqueue and pause an item, clear attention, switch back to Slot 2.
        assert!(c.activate_slot(slot1, cx));
        let slot = c.active_mut().unwrap();
        slot.queue
            .push(zevria_presentation::queue::QueuedFollowUp::new(
                crate::controller::QueuedComposerDraft {
                    draft: crate::session::DraftContent {
                        text: "paused survivor".into(),
                        ..Default::default()
                    },
                    orchestrate: false,
                },
                zevria_presentation::queue::QueuedWork::Message {
                    text: "paused survivor".into(),
                    behavior: RequestBehavior::Standard,
                },
                SessionMode::Build,
            ))
            .unwrap();
        slot.queue.pause(QueuePause::Cancelled);
        let (sender3, _receiver3) = tokio::sync::mpsc::unbounded_channel();
        let slot3 = c.fixture_add_slot("/tmp/third".into(), sender3, cx);
        assert!(c.activate_slot(slot3, cx));
    });
    assert_eq!(controller.read_with(cx, |c, _| c.slots().len()), 2);
    assert!(!controller.read_with(cx, |c, _| c.has_any_active_work()));
    assert!(controller.read_with(cx, |c, _| c.has_any_queued_messages()));

    // Requesting quit shows Quit Zevria? because of the unsent paused queue.
    controller.update(cx, |c, cx| c.request_quit(cx));
    assert!(controller.read_with(cx, |c, _| c.pending_quit()));
    interact(window, cx, |w, _| {
        assert!(w.find("confirm-quit").visible());
    });
    controller.update(cx, |c, cx| c.cancel_quit(cx));
    assert!(!controller.read_with(cx, |c, _| c.pending_quit()));
}
