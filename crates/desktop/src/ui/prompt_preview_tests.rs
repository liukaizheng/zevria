use super::*;
use crate::engine::EngineRuntime;
use std::time::{Duration, Instant};
use zevria_host::test_support::BlockedPromptCount;

const PROMPT: &str = "Show the draft before durable admission";

fn until(cx: &mut TestAppContext, ready: impl Fn(&TestAppContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        if ready(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "session transition timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[gpui_kit::test]
fn first_frame_echoes_the_prompt_while_provider_count_is_blocked(cx: &mut TestAppContext) {
    echo_during_prompt_count_and_switch(true, cx);
}

#[gpui_kit::test]
fn switching_and_quitting_during_blocked_prompt_count_does_not_create_a_transcript(
    cx: &mut TestAppContext,
) {
    echo_during_prompt_count_and_switch(false, cx);
}

fn echo_during_prompt_count_and_switch(admit: bool, cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let runtime = EngineRuntime::new().unwrap();
    let mut provider = runtime.0.block_on(BlockedPromptCount::start());
    let config = provider.config(&workspace);
    let (window, view, controller) = cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(zevria_theme::ZEVRIA_GRAPHITE, cx);
        actions::install(cx);
        cx.set_global(runtime.clone());
        let controller = cx.new(|cx| SessionController::new(Ok(config), Some(workspace), cx));
        let (window, view) = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| DesktopWindow::new(controller.clone(), window, cx))
        })
        .unwrap();
        (
            window.downcast::<gpui_kit::base::Root>().unwrap(),
            view,
            controller,
        )
    });
    controller.update(cx, |this, cx| this.start_initial(false, cx));
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            assert!(
                !matches!(this.phase(), crate::controller::Phase::Failed(_)),
                "{:?}",
                this.phase()
            );
            this.active().unwrap().phase == crate::controller::Phase::Live
        })
    });
    let path = controller.read_with(cx, |this, _| {
        this.active().unwrap().model.transcript_path.clone()
    });
    // Measure the idle tip before sending, just as in a live window.
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
        .unwrap();
    controller.update(cx, |this, cx| {
        this.active_mut().unwrap().draft = PROMPT.into();
        this.submit(cx);
    });
    runtime.0.block_on(async {
        tokio::time::timeout(Duration::from_secs(15), &mut provider.count_started)
            .await
            .unwrap()
            .unwrap();
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("prompt-preparing").bounds().size.height > px(0.));
        assert!(window.find("prompt-text").bounds().size.height > px(0.));
    })
    .unwrap();
    let data = view.read_with(cx, |view, cx| view.transcript.read(cx).test_data(cx));
    assert_eq!(data.iter().filter(|b| &*b.data.body == PROMPT).count(), 1);
    assert!(
        data.iter()
            .filter(|b| &*b.data.body == PROMPT)
            .all(|b| b.data.source.is_none()
                && b.turn_start
                && matches!(
                    b.data.kind,
                    crate::timeline::BlockKind::Prompt {
                        preparing: true,
                        ..
                    }
                ))
    );
    assert!(controller.read_with(cx, |this, _| {
        this.active()
            .unwrap()
            .model
            .root
            .conversation
            .history()
            .is_empty()
    }));
    assert!(!path.exists());
    assert!(matches!(
        provider.completion_started.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));

    if admit {
        provider.release_count.take().unwrap().send(()).unwrap();
        runtime.0.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), &mut provider.completion_started)
                .await
                .unwrap()
                .unwrap();
        });
        until(cx, |cx| {
            controller.read_with(cx, |this, _| {
                this.active().unwrap().model.root.active_turn_id().is_some()
            })
        });
        let data = view.read_with(cx, |view, cx| view.transcript.read(cx).test_data(cx));
        let mut prompts = data.iter().filter(|b| &*b.data.body == PROMPT);
        let canonical = prompts.next().expect("canonical prompt in projection");
        assert!(canonical.data.source.is_some() && canonical.turn_start);
        assert!(prompts.next().is_none());
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("prompt-preparing").is_none());
            assert!(window.find(canonical.data.key.clone()).bounds().size.height > px(0.));
        })
        .unwrap();
        assert_eq!(
            zevria_transcript::transcript::load(&path)
                .unwrap()
                .iter()
                .filter(|item| item.display_message() == Some(Message::user(PROMPT)))
                .count(),
            1
        );
    }

    let source = controller.read_with(cx, |this, _| this.active_slot_id().unwrap());
    controller.update(cx, |this, cx| {
        assert!(this.new_session(cx));
        assert_eq!(*this.phase(), crate::controller::Phase::Starting);
        let source = this
            .slot(source)
            .expect("pending admission or accepted turn keeps the slot live");
        assert_eq!(source.model.root.pending_prompt().is_some(), !admit);
        assert!(source.draft.is_empty() && source.draft_slot.recovery().is_empty());
    });
    until(cx, |cx| {
        controller.read_with(cx, |this, _| {
            assert!(
                !matches!(this.phase(), crate::controller::Phase::Failed(_)),
                "{:?}",
                this.phase()
            );
            *this.phase() == crate::controller::Phase::Live && this.model().transcript_path != path
        })
    });
    interact(window, cx, |window, _| {
        assert!(window.try_find("prompt-preparing").is_none());
    });
    assert!(controller.read_with(cx, |this, _| {
        this.model().root.conversation.history().is_empty()
    }));
    assert_eq!(path.exists(), admit);
    let active_path = controller.read_with(cx, |this, _| this.model().transcript_path.clone());
    controller.update(cx, |this, cx| {
        this.request_quit(cx);
        assert!(this.pending_quit());
        this.confirm_quit(cx);
    });
    until(cx, |cx| {
        controller.read_with(cx, |this, _| this.quit_settled())
    });
    for lease_path in [path.as_path(), active_path.as_path()] {
        assert!(
            !lease_path.with_extension("jsonl.lock").exists(),
            "lease sidecar remained after quit: {}",
            lease_path.display()
        );
    }
    assert_eq!(
        path.exists(),
        admit,
        "quit must not materialize the blocked draft"
    );
}

#[gpui_kit::test]
fn failed_submit_send_clears_preview_and_retains_the_draft(cx: &mut TestAppContext) {
    let (window, _, controller, receiver) = setup(cx);
    drop(receiver);
    controller.update(cx, |this, cx| {
        this.active_mut().unwrap().draft = PROMPT.into();
        this.submit(cx);
    });
    assert!(controller.read_with(cx, |this, _| {
        this.active().unwrap().draft == PROMPT
            && this.active().unwrap().model.root.pending_prompt().is_none()
            && matches!(this.active().unwrap().model.root.conversation.history(), [zevria_presentation::conversation::HistoryEntry::Error(error)] if error.contains("engine stopped"))
    }));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("prompt-preparing").is_none());
    })
    .unwrap();
}
