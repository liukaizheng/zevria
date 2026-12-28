//! Headless tests exercise real native controls and production window content.
#[path = "draft_tests.rs"]
mod drafts;
#[path = "edit_tests.rs"]
mod edits;
#[path = "file_explorer_tests.rs"]
mod file_explorer;
#[path = "git_diff_tests.rs"]
mod git_diff;
#[path = "git_graph_tests.rs"]
mod git_graph;
#[path = "job_tests.rs"]
mod jobs;
#[path = "model_tests.rs"]
mod models;
#[path = "prompt_preview_tests.rs"]
mod prompt_preview;
#[path = "queue_tests.rs"]
mod queue;
#[path = "quick_open_tests.rs"]
mod quick_open;
#[path = "session_switch_tests.rs"]
mod session_switch;
#[path = "shortcuts_tests.rs"]
mod shortcuts;
#[path = "side_chat_tests.rs"]
mod side_chats;
#[path = "subtask_tests.rs"]
mod subtasks;
#[path = "turn_tests.rs"]
mod turns;
#[path = "web_tests.rs"]
mod web;
#[cfg(windows)]
#[path = "windows_tests.rs"]
mod windows;
#[path = "thread_tests.rs"]
mod working_thread;
use super::{
    style::{self, COPY_FEEDBACK_DURATION},
    theme,
    window::DesktopWindow,
};
use crate::{
    actions::{self, Shortcut},
    controller::SessionController,
};
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, ElementId, Entity, Pixels, Point, TestAppContext,
    Window as NativeWindow, WindowBounds, WindowHandle, WindowOptions, base::test_support, px,
    size,
};
use std::{cell::RefCell, rc::Rc};
use zevria_foundation::message::Message;
use zevria_foundation::{
    QuestionAnswer, QuestionOption, QuestionPrompt, QuestionPromptKind, QuestionRequest,
    QuestionRequestId, QuestionResponse, SessionMode, TurnId,
};
use zevria_session_api::{ControlCommand, SessionCommand, SessionEvent as E, TurnCommand};
use zevria_session_api::{ManagementEvent, PlanEvent, QuestionEvent, TurnEvent};
use zevria_workflow::{PlanArtifact, PlanDecision, PlanId, PlanVersion, PlanWorkflowState};
type Window = WindowHandle<gpui_kit::base::Root>;
type Receiver = tokio::sync::mpsc::UnboundedReceiver<SessionCommand>;
fn setup(
    cx: &mut TestAppContext,
) -> (
    Window,
    Entity<DesktopWindow>,
    Entity<SessionController>,
    Receiver,
) {
    setup_at_size(cx, 1240., 840.)
}
pub(super) fn open_test_window<V: gpui_kit::Render>(
    cx: &mut TestAppContext,
    options: WindowOptions,
    build: impl FnOnce(&mut NativeWindow, &mut App) -> Entity<V> + 'static,
) -> (gpui_kit::AnyWindowHandle, Entity<V>) {
    use std::future::Future as _;
    let opening = cx.update(|cx| gpui_kit::open_window(options, cx, build));
    cx.run_until_parked();
    let mut opening = std::pin::pin!(opening);
    match opening
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(result) => result.unwrap(),
        std::task::Poll::Pending => panic!("open_window did not finish after run_until_parked"),
    }
}
fn setup_at_size(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
) -> (
    Window,
    Entity<DesktopWindow>,
    Entity<SessionController>,
    Receiver,
) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let controller = cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(zevria_theme::ZEVRIA_GRAPHITE, cx);
        actions::install(cx);
        cx.new(|cx| SessionController::fixture(sender, cx))
    });
    let (window, view) = open_test_window(
        cx,
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(width), px(height)),
            })),
            ..Default::default()
        },
        {
            let controller = controller.clone();
            move |window, cx| cx.new(|cx| DesktopWindow::new(controller, window, cx))
        },
    );
    (
        window.downcast::<gpui_kit::base::Root>().unwrap(),
        view,
        controller,
        receiver,
    )
}
#[gpui_kit::test]
fn quick_open_quotes_only_on_explicit_action(cx: &mut TestAppContext) {
    let (window, view, controller, mut rx) = setup_at_size(cx, 720., 520.);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sample.rs"), "fn example() {}\n").unwrap();
    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().workspace = dir.path().into();
        cx.notify();
    });
    interact(window, cx, |w, cx| w.input("Explain this", cx));
    interact(window, cx, |w, cx| w.press(Shortcut::QUICK_OPEN.key(), cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.files.picker.is_some()));
    interact(window, cx, |w, cx| w.press("enter", cx));
    cx.run_until_parked();
    let editor = view.read_with(cx, |v, _| v.file_editor().expect("opened editor"));
    editor.update(cx, |e, cx| e.set_selected_range(3..10, cx));
    cx.run_until_parked();
    assert!(controller.read_with(cx, |c, _| c.active().unwrap().file_selections.is_empty()));
    std::fs::write(dir.path().join("sample.rs"), "changed").unwrap();
    interact(window, cx, |w, cx| w.press(Shortcut::QUOTE_FILE.key(), cx));
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().file_selections.len()),
        1
    );
    interact(window, cx, |w, cx| w.press("escape", cx));
    assert_composer(&view, "Explain this", cx);
    interact(window, cx, |w, cx| w.press("enter", cx));
    let SessionCommand::Turn(TurnCommand::Submit { text, .. }) = rx.try_recv().unwrap() else {
        panic!("expected question")
    };
    assert_eq!(text.text_projection(), "Explain this");
    assert_eq!(text.file_selections()[0].excerpt, "example");
}
#[gpui_kit::test]
fn empty_transcript_offers_the_latest_and_three_other_sessions(cx: &mut TestAppContext) {
    use crate::{
        controller::{
            Phase,
            tests::{config, until},
        },
        engine::EngineRuntime,
    };
    use std::time::{Duration, SystemTime};
    use zevria_host::sessions::SessionSummary;
    use zevria_model::models::SessionModels;
    use zevria_transcript::transcript::{TranscriptItem, TranscriptWriter, sessions_dir};

    cx.executor().allow_parking(); // Resuming opens a real local transcript on Tokio.
    let (window, _, controller, _) = setup(cx);
    let directory = tempfile::tempdir().unwrap();
    let workspace = std::fs::canonicalize(directory.path()).unwrap();
    let config = config(&workspace, "127.0.0.1:1");
    let latest = {
        let mut writer = TranscriptWriter::create(&sessions_dir(&workspace)).unwrap();
        let models = SessionModels::new(
            config.modes().build.selection(),
            config.modes().plan.selection(),
        )
        .unwrap();
        for item in [
            TranscriptItem::SessionModels(Box::new(models)),
            TranscriptItem::SessionMode(SessionMode::Build),
            TranscriptItem::Message(Message::user("Earlier work 0")),
            TranscriptItem::Message(Message::assistant("Saved answer")),
        ] {
            writer.append(&item).unwrap();
        }
        writer.path().to_owned()
    };
    cx.update(|cx| cx.set_global(EngineRuntime::new().unwrap()));
    interact(window, cx, |window, _| {
        assert!(window.try_find("resume-last-session").is_none());
        assert!(window.try_find("earlier-sessions-heading").is_none());
    });
    controller.update(cx, |c, cx| {
        c.show_sessions = true;
        cx.notify();
    });
    interact(window, cx, |window, _| {
        let heading = window.find("earlier-sessions-heading");
        assert!(test_support::texts(window).iter().any(|text| {
            text.visible()
                && text.path().starts_with(heading.path())
                && text.text() == "Choose a session to resume"
        }));
        assert!(window.try_find("resume-last-session").is_none());
    });
    controller.update(cx, |c, cx| {
        c.config = Some(config.into());
        c.active_mut().unwrap().workspace = workspace.clone();
        c.show_sessions = false;
        let now = SystemTime::now();
        c.sessions = (0..5)
            .map(|i| SessionSummary {
                id: format!("session-{i}"),
                path: if i == 0 {
                    latest.clone()
                } else {
                    workspace.join(format!("session-{i}.jsonl"))
                },
                preview: Some(format!("Earlier work {i}")),
                modified: now - Duration::from_secs(i * 60),
            })
            .collect();
        cx.notify();
    });
    interact(window, cx, |window, cx| {
        let resume = window.find("resume-last-session");
        assert!(resume.visible());
        assert!(
            resume
                .label()
                .unwrap()
                .starts_with("Resume last session: Earlier work 0,")
        );
        assert!(window.find("earlier-sessions-heading").visible());
        for index in 1..=3 {
            assert!(window.find(("recent-session", index as usize)).visible());
        }
        assert!(window.try_find(("recent-session", 4_usize)).is_none());
        window.click("resume-last-session", cx);
    });
    until(cx, |cx| {
        controller.read_with(cx, |c, _| {
            if let Phase::Failed(error) = &c.active().unwrap().phase {
                panic!("resume failed: {error}");
            }
            c.active().unwrap().phase == Phase::Live
                && c.active().unwrap().model.transcript_path == latest
        })
    });
    interact(window, cx, |window, _| {
        assert!(window.find("prompt-text").visible());
        assert!(window.find("answer").visible());
        assert!(window.try_find("resume-last-session").is_none());
    });
    controller.update(cx, |c, cx| c.quit(cx));
    until(cx, |_| !latest.with_extension("jsonl.lock").exists());
}

fn event(
    controller: &Entity<SessionController>,
    event: impl Into<zevria_session_api::SessionUpdate>,
    cx: &mut TestAppContext,
) {
    controller.update(cx, |this, cx| this.fixture_event(event, cx));
    cx.run_until_parked();
}

// Flush controller observers between distinct native input events. Rendering a
// frame inside the app update does not run deferred entity notifications.
fn interact(window: Window, cx: &mut TestAppContext, f: impl FnOnce(&mut NativeWindow, &mut App)) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[track_caller]
fn assert_composer(view: &Entity<DesktopWindow>, text: &str, cx: &mut TestAppContext) {
    let (draft, composer) = view.read_with(cx, |view, cx| {
        (
            view.controller.read(cx).active().unwrap().draft.clone(),
            view.composer.read(cx).value().to_string(),
        )
    });
    assert_eq!(draft, text, "controller draft");
    assert_eq!(composer, text, "native composer");
}

fn record_icon_paths(cx: &mut TestAppContext) -> Rc<RefCell<Vec<String>>> {
    // Headless GPUI has no app asset bundle. Observe icon resolution, then let
    // the asset test and native gallery verify the bundled SVGs.
    let paths = Rc::new(RefCell::new(Vec::new()));
    let recorded = paths.clone();
    cx.update(|cx| {
        gpui_kit::component::set_icon_resolver(cx, move |path, _| {
            recorded.borrow_mut().push(path.to_owned());
            None
        });
    });
    paths
}

fn spinner_count(paths: &RefCell<Vec<String>>) -> usize {
    let loader = gpui_kit::assets::IconName::LoaderCircle.path();
    paths
        .borrow()
        .iter()
        .filter(|path| path.as_str() == loader.as_ref())
        .count()
}

#[track_caller]
fn assert_status_activity(window: &NativeWindow, expected: &str, active: bool) {
    let status = window.find("status-activity");
    assert!(
        test_support::texts(window).iter().any(|text| {
            text.visible() && text.path().starts_with(status.path()) && text.text() == expected
        }),
        "missing activity: {expected}"
    );
    assert_eq!(window.try_find("status-active-dot").is_some(), active);
}

#[track_caller]
fn live_activity(window: &NativeWindow, id: &'static str) -> (String, Bounds<Pixels>) {
    let strip = window.find(id);
    assert!(strip.visible());
    assert_eq!(strip.bounds().size.height, px(24.));
    let label = test_support::texts(window)
        .into_iter()
        .find(|text| text.visible() && text.path().starts_with(strip.path()))
        .expect("live activity label");
    (label.text().to_owned(), strip.bounds())
}

#[track_caller]
fn assert_live_activity(window: &NativeWindow, id: &'static str, expected: &str) -> Bounds<Pixels> {
    let (label, bounds) = live_activity(window, id);
    assert_eq!(label, expected);
    bounds
}

#[track_caller]
fn assert_no_legacy_indicators(window: &NativeWindow) {
    use zevria_presentation::status_icon::StatusIcon;

    for text in test_support::texts(window)
        .iter()
        .filter(|text| text.visible())
    {
        assert!(
            !text.text().contains(StatusIcon::Pending.glyph(0))
                && !(0..4).any(|frame| text.text().contains(StatusIcon::Running.glyph(frame))),
            "terminal status glyph in {text:?}"
        );
    }
}

fn assert_copy_label(button: &ElementSnapshot, label: &str) {
    assert_eq!(button.label(), Some(label), "{button:?}");
    assert_eq!(button.description(), Some(label), "{button:?}");
}

fn expect_skill_completion_query(receiver: &mut Receiver) {
    use zevria_instructions::skill::SkillManagementRequest;
    use zevria_session_api::ManagementCommand;

    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Manage(ManagementCommand::Skills {
            request: SkillManagementRequest::List { query }, ..
        }) if query.is_empty()
    ));
}

mod status {
    use super::*;
    use crate::ui::status::StatusLine;
    use std::time::Duration;
    use zevria_foundation::{ModelProfileRef, ModelRole};
    use zevria_model::{ContextTokenSnapshot, ContextTokenSource, TokenUsage};
    use zevria_session_api::event::{NetworkStatus, NetworkTransport};

    const TURN: TurnId = TurnId::new(1);

    fn start(controller: &Entity<SessionController>, cx: &mut TestAppContext) {
        event(
            controller,
            E::Turn(TurnEvent::Started {
                turn_id: TURN,
                mode: SessionMode::Build,
                message: Message::user("Check cache usage"),
                file_selections: Default::default(),
                references: Vec::new(),
            }),
            cx,
        );
        event(
            controller,
            E::Turn(TurnEvent::ModelCallStarted {
                turn_id: TURN,
                call: 1,
            }),
            cx,
        );
    }

    #[gpui_kit::test]
    fn reconnect_countdown_updates_the_strip_without_ticking_transcript_rows(
        cx: &mut TestAppContext,
    ) {
        use crate::timeline::BlockKind;

        let (window, view, controller, _) = setup(cx);
        start(&controller, cx);
        let mut waiting = None;
        let mut prompt_fingerprint = None;
        let prompt_row = |cx: &App| {
            let transcript = view.read(cx).transcript.read(cx);
            let rows = transcript.test_data(cx);
            let [prompt] = rows.as_slice() else {
                panic!("only the prompt belongs in the transcript during this call");
            };
            assert!(matches!(prompt.data.kind, BlockKind::Prompt { .. }));
            assert!(!prompt.needs_clock());
            assert!(!transcript.test_row_ticks(&prompt.data.key));
            prompt.fingerprint
        };
        interact(window, cx, |window, cx| {
            waiting = Some(assert_live_activity(
                window,
                "turn-live-activity",
                "Waiting for the model",
            ));
            prompt_fingerprint = Some(prompt_row(cx));
        });
        event(
            &controller,
            E::Turn(TurnEvent::Retrying {
                turn_id: TURN,
                call: 1,
                attempt: 2,
                retry_after: Duration::from_secs(2),
                retrying_for: Duration::from_secs(10),
                error: "connection lost".into(),
            }),
            cx,
        );
        interact(window, cx, |window, cx| {
            let (label, bounds) = live_activity(window, "turn-live-activity");
            assert!(
                label.starts_with("Reconnecting (attempt 2, next try in "),
                "{label}"
            );
            assert_eq!(Some(bounds), waiting);
            assert_eq!(Some(prompt_row(cx)), prompt_fingerprint);
        });
    }

    fn usage_event(profile: &str, input_tokens: u64, cached_tokens: u64, output_tokens: u64) -> E {
        E::Turn(TurnEvent::UsageUpdated {
            turn_id: TURN,
            usage: TokenUsage {
                input_tokens,
                cached_tokens,
                output_tokens,
                total_tokens: input_tokens + output_tokens,
            },
            profile: ModelProfileRef::new("fixture", profile),
            model_role: ModelRole::Build,
            input_token_limit: 100_000,
            context_window_tokens: 128_000,
        })
    }

    fn context_event(profile: &str, tokens: u64) -> E {
        E::Turn(TurnEvent::ContextUsageUpdated {
            turn_id: TURN,
            snapshot: Box::new(ContextTokenSnapshot {
                profile: ModelProfileRef::new("fixture", profile),
                model_role: ModelRole::Build,
                projected_input_tokens: Some(tokens),
                known_input_tokens: tokens,
                unresolved_media: Default::default(),
                source: ContextTokenSource::UsagePlusDelta,
                automatic_trigger: 80_000,
                input_token_limit: 100_000,
                context_window_tokens: 128_000,
            }),
        })
    }

    fn assert_response(
        window: Window,
        controller: &Entity<SessionController>,
        cache: Option<&str>,
        total: Option<&str>,
        cx: &mut TestAppContext,
    ) {
        let context = controller.read_with(cx, |c, _| {
            StatusLine::new(
                c.active().unwrap().model.visible(),
                c.active().unwrap().cancelling,
            )
            .context
        });
        assert_eq!(
            context.as_ref().and_then(|c| c.detail.lines().nth(1)),
            cache
        );
        assert_eq!(
            context.as_ref().and_then(|c| c.detail.lines().nth(2)),
            total
        );
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            if let Some(context) = context {
                let label = format!("{}\n{}", context.full_label, context.detail);
                assert_eq!(window.find("status-context").label(), Some(label.as_str()));
            } else {
                assert!(window.try_find("status-context").is_none());
            }
            assert!(window.try_find("status-cache").is_none());
            assert!(window.try_find("status-total").is_none());
        })
        .unwrap();
    }

    #[track_caller]
    fn assert_transport(window: &NativeWindow, label: &str, visible: bool) {
        let model = window.find("status-model");
        let full = model
            .label()
            .unwrap()
            .strip_prefix("Change session model settings: ")
            .unwrap();
        assert!(full.ends_with(&format!(" · {label}")), "{full}");
        assert_eq!(model.description().unwrap().lines().next(), Some(full));
        if !visible {
            assert!(window.try_find("status-transport").is_none());
            return;
        }
        let segment = window.find("status-transport");
        assert!(segment.visible());
        assert!(segment.bounds().right() <= model.bounds().right());
        assert!(test_support::texts(window).iter().any(|text| {
            text.visible()
                && text.path().starts_with(segment.path())
                && text.text() == format!("· {label}")
        }));
    }

    #[gpui_kit::test]
    fn context_and_cache_labels_stay_inside_the_status_bar_at_all_widths(cx: &mut TestAppContext) {
        // At 1016px the sidebar leaves exactly 760px: the first expanded width.
        let mut activity_width = None;
        for width in [1920., 1240., 1016., 720.] {
            let (window, view, controller, _) = setup_at_size(cx, width, 840.);
            interact(window, cx, |window, _| {
                assert_status_activity(window, "Ready", false);
                assert!(window.try_find("status-middle-divider").is_none());
                let status = window.find("status-activity");
                let text = test_support::texts(window);
                for label in ["Build", "Ready"] {
                    let text = text
                        .iter()
                        .find(|text| {
                            text.visible()
                                && text.path().starts_with(status.path())
                                && text.text() == label
                        })
                        .unwrap_or_else(|| panic!("{width}px: missing full {label} label"));
                    assert!(text.bounds().right() <= status.bounds().right());
                }
                let activity = status.bounds().size.width;
                assert!(
                    activity <= *activity_width.get_or_insert(activity),
                    "{width}px: activity width grew as the pane narrowed"
                );
                activity_width = Some(activity);
            });
            start(&controller, cx);
            // The profile and HTTP fit together in the wide slot, not the compact one.
            let profile = "model-with-a-longer-name";
            event(&controller, context_event(profile, 12_300), cx);
            event(&controller, usage_event(profile, 12_300, 10_200, 2_100), cx);
            interact(window, cx, |window, _| {
                assert!(window.find("status-context").visible());
                assert!(window.try_find("status-middle-divider").is_none());
            });
            event(
                &controller,
                E::Turn(TurnEvent::NetworkStatus {
                    turn_id: TURN,
                    call: 1,
                    attempt: 1,
                    transport: NetworkTransport::Http,
                    status: NetworkStatus::Quiet {
                        idle_for: Duration::from_secs(45),
                        retry_in: Duration::from_secs(15),
                        will_retry: true,
                    },
                }),
                cx,
            );
            controller.read_with(cx, |c, _| {
                let status = StatusLine::new(
                    c.active().unwrap().model.visible(),
                    c.active().unwrap().cancelling,
                );
                let context = status.context.unwrap();
                assert_eq!(context.full_label, "Ctx 12.3k/128k (9.6%)");
                assert_eq!(context.compact_label, "Ctx 9.6%");
                assert_eq!(
                    context.detail,
                    "next ~12.3k of 128k\ncached 10.2k/12.3k (82.9%)\ntotal 14.4k"
                );
                assert!(status.network.unwrap().starts_with("No response progress"));
            });
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let compact = view.read(cx).compact;
                assert_eq!(compact, width == 720.);
                let bar = window.find("status-bar").bounds();
                assert!(bar.origin.x >= px(0.) && bar.right() <= window.viewport_size().width);
                assert_eq!(
                    Some(window.find("status-activity").bounds().size.width),
                    activity_width,
                    "{width}px: active status must use the same slot as idle"
                );
                assert!(window.try_find("status-cache").is_none());
                assert!(window.try_find("status-total").is_none());
                assert!(window.try_find("status-context-gauge").is_none());
                assert!(window.try_find("status-context-fill").is_none());
                if width == 1920. || width == 720. {
                    assert_transport(window, "HTTP", width == 1920.);
                }
                for id in [
                    "status-activity",
                    "status-context",
                    "status-context-label",
                    "status-middle-divider",
                    "status-network",
                ] {
                    let segment = window.find(id);
                    let bounds = segment.bounds();
                    assert!(
                        segment.visible() && bounds.size.width > px(0.),
                        "{width}px: {id} {bounds:?}; context {:?}; network {:?}; bar {bar:?}",
                        window.find("status-context").bounds(),
                        window.find("status-network").bounds(),
                    );
                    assert!(
                        bounds.origin.x >= bar.origin.x && bounds.right() <= bar.right(),
                        "{width}px: {id} {bounds:?} outside {bar:?}"
                    );
                    assert!(
                        bounds.origin.y >= bar.origin.y && bounds.bottom() <= bar.bottom(),
                        "{width}px: {id} {bounds:?} outside {bar:?}"
                    );
                }
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn status_bar_segments_stay_anchored_across_state_changes(cx: &mut TestAppContext) {
        use std::collections::HashMap;
        use zevria_foundation::message::{
            AssistantContent, AssistantMessage, CallId, Reasoning, ToolCall, ToolFunction, ToolName,
        };
        use zevria_foundation::{
            COMMAND_TOOL_NAME, CommandJobMode, ReasoningLevel, SideChatDescriptor, SideChatId,
            SideChatStatus, SubtaskDescriptor, SubtaskId, SubtaskKind, SubtaskStatus,
        };
        use zevria_session_api::{JobEvent, SideChatEvent, SubtaskEvent};

        // Leave room for all three panel chips, the alert reserve, and both
        // telemetry slots even with the headless platform's wider text metrics.
        let (window, _, controller, _) = setup_at_size(cx, 1600., 900.);
        let emit = |event_, cx: &mut TestAppContext| event(&controller, event_, cx);
        let mut anchors = HashMap::new();
        let mut check = |activity: &str,
                         running: bool,
                         cache: Option<&str>,
                         context: Option<&str>,
                         cx: &mut TestAppContext| {
            let persistence_failed = controller.read_with(cx, |c, _| {
                let status = StatusLine::new(c.model().visible(), false);
                assert!(
                    status.activity.starts_with(activity),
                    "expected {activity}, got {}",
                    status.activity
                );
                status.persistence_failed
            });
            interact(window, cx, |window, _| {
                assert_eq!(
                    window.try_find("status-active-dot").is_some(),
                    running,
                    "{activity}"
                );
                let text = test_support::texts(window);
                let mut slot = |id: &'static str, expected: Option<&str>| {
                    let node = window
                        .try_find(id)
                        .unwrap_or_else(|| panic!("{activity}: missing {id}"));
                    assert!(node.visible(), "{activity}: {id}");
                    let bounds = node.bounds();
                    let x = (bounds.left(), bounds.right());
                    assert_eq!(x, *anchors.entry(id).or_insert(x), "{activity}: {id}");
                    if let Some(expected) = expected {
                        assert!(
                            text.iter().any(|t| t.visible()
                                && t.path().starts_with(node.path())
                                && t.text() == expected),
                            "{activity}: missing {expected}"
                        );
                    }
                };
                for id in ["status-activity", "status-model-slot", "status-model"] {
                    slot(id, None);
                }
                if persistence_failed {
                    let activity = window.find("status-activity").bounds();
                    let warning = window.find("status-activity-text").bounds();
                    assert!(window.try_find("status-mode").is_none());
                    // One 12 px indicator and one 8 px gap, with no mode spacer.
                    assert_eq!(warning.left(), activity.left() + px(20.));
                    assert_eq!(warning.right(), activity.right());
                } else {
                    slot("status-activity-text", None);
                }
                for id in [
                    "status-mode",
                    "status-jobs",
                    "status-side-chat",
                    "status-subtasks",
                ] {
                    if window.try_find(id).is_some() {
                        slot(id, None);
                    }
                }
                for (id, label) in [
                    ("status-cache-hit", cache),
                    ("status-context-label", context),
                ] {
                    if label.is_some() {
                        slot(id, label);
                    } else {
                        assert!(window.try_find(id).is_none(), "{activity}: unexpected {id}");
                    }
                }
                assert!(window.try_find("status-context-gauge").is_none());
            });
        };
        check("Ready", false, None, None, cx);
        start(&controller, cx);

        let add_side_chat = |status, cx: &mut TestAppContext| {
            let id = SideChatId::random();
            emit(
                E::SideChat(SideChatEvent::Created {
                    request_id: id.to_string(),
                    descriptor: Box::new(SideChatDescriptor {
                        id,
                        short_id: id.short(),
                        title: "Status fixture".into(),
                        forked_mode: SessionMode::Build,
                        forked_profile: ModelProfileRef::new("fixture", "model"),
                        forked_reasoning: ReasoningLevel::Medium,
                        forked_service_tier: None,
                        inherited_turn_count: 0,
                        turn_count: 1,
                        status,
                    }),
                    quoted_excerpt: None,
                    awaiting_initial_turn: false,
                }),
                cx,
            );
            // Keep the pane width fixed for this fixture; don't run close
            // behavior that can also discard an empty Side Chat.
            controller.update(cx, |controller, cx| {
                controller
                    .active_mut()
                    .unwrap()
                    .model
                    .controls
                    .side_chat_open = false;
                cx.notify();
            });
            cx.run_until_parked();
        };
        let add_subtask = |index, cx: &mut TestAppContext| {
            emit(
                E::Subtask(SubtaskEvent::Launched {
                    turn_id: TURN,
                    call_id: "status-subtasks".into(),
                    entry_index: index,
                    descriptor: Box::new(SubtaskDescriptor {
                        id: SubtaskId::new(format!("status-child-{index}")),
                        parent_session_id: "root".into(),
                        title: "Inspect status".into(),
                        kind: SubtaskKind::Explore,
                        workspace: None,
                        status: SubtaskStatus::Starting,
                    }),
                }),
                cx,
            );
        };
        let update_job = |job, cx: &mut TestAppContext| {
            emit(E::Job(JobEvent::Updated { job: Box::new(job) }), cx);
        };
        add_side_chat(SideChatStatus::Idle, cx);
        add_subtask(0, cx);
        let job = |i: usize| jobs::job(&format!("status-{i}"), CommandJobMode::Background);
        update_job(job(0), cx);
        check("Waiting for the model", true, None, None, cx);
        interact(window, cx, |window, _| {
            for id in [
                "status-middle-divider",
                "status-jobs",
                "status-side-chat",
                "status-subtasks",
            ] {
                assert!(window.find(id).visible());
            }
            assert!(window.try_find("status-transport").is_none());
        });
        emit(
            E::Turn(TurnEvent::NetworkStatus {
                turn_id: TURN,
                call: 1,
                attempt: 1,
                transport: NetworkTransport::WebSocket,
                status: NetworkStatus::AttemptStarted,
            }),
            cx,
        );
        check("Waiting for the model", true, None, None, cx);
        interact(window, cx, |window, _| {
            assert_transport(window, "WS", true);
            assert!(window.try_find("status-network").is_none());
        });
        emit(usage_event("model", 100, 0, 20), cx);
        interact(window, cx, |window, _| {
            assert_transport(window, "Last: WS", true)
        });
        check(
            "Waiting for the model",
            true,
            Some("Cache 0.0% (0/100)"),
            Some("Ctx —"),
            cx,
        );

        let intermediate = |message| {
            E::Turn(TurnEvent::Intermediate {
                turn_id: TURN,
                message,
                attempt_id: None,
            })
        };
        emit(
            intermediate(Message::Assistant(AssistantMessage::new(vec![
                AssistantContent::Reasoning(Reasoning::new("Consider the layout")),
            ]))),
            cx,
        );
        emit(context_event("model", 3_840), cx);
        check(
            "Thinking",
            true,
            Some("Cache 0.0% (0/100)"),
            Some("Ctx 3.8k/128k (3.0%)"),
            cx,
        );

        add_side_chat(SideChatStatus::Running, cx);
        for index in 1..12 {
            update_job(job(index), cx);
            add_subtask(index, cx);
        }
        emit(
            intermediate(Message::Assistant(AssistantMessage::new(vec![
                AssistantContent::ToolCall(ToolCall::new(
                    CallId::from_wire("geometry-command"),
                    ToolFunction::new(
                        ToolName::new(COMMAND_TOOL_NAME).unwrap(),
                        serde_json::json!({"command": "pwd"}),
                    ),
                )),
            ]))),
            cx,
        );
        emit(usage_event("model", 100, 83, 20), cx);
        emit(context_event("model", 17_920), cx);
        check(
            "Running command",
            true,
            Some("Cache 83.0% (83/100)"),
            Some("Ctx 17.9k/128k (14.0%)"),
            cx,
        );
        interact(window, cx, |window, _| {
            for (id, count) in [
                ("status-jobs", "12 jobs"),
                ("status-subtasks", "12 subtasks"),
                ("status-side-chat", "Side Chat 2"),
            ] {
                assert!(window.find(id).label().unwrap().ends_with(count));
            }
        });

        emit(
            E::Turn(TurnEvent::ModelCallStarted {
                turn_id: TURN,
                call: 2,
            }),
            cx,
        );
        let long_model = "considerably-longer-profile-name-".repeat(5);
        emit(usage_event(&long_model, 100, 100, 20), cx);
        emit(context_event(&long_model, 128_000), cx);
        emit(
            intermediate(Message::assistant("The column should not move.")),
            cx,
        );
        check(
            "Writing",
            true,
            Some("Cache 100.0% (100/100)"),
            Some("Ctx 128k/128k (100.0%)"),
            cx,
        );
        interact(window, cx, |window, _| {
            assert!(
                window
                    .find("status-model")
                    .label()
                    .unwrap()
                    .contains(&long_model)
            );
        });
        for seconds in [9, 10] {
            emit(
                E::Turn(TurnEvent::NetworkStatus {
                    turn_id: TURN,
                    call: 2,
                    attempt: 2,
                    transport: NetworkTransport::Http,
                    status: NetworkStatus::Quiet {
                        idle_for: Duration::from_secs(seconds),
                        retry_in: Duration::from_secs(seconds),
                        will_retry: true,
                    },
                }),
                cx,
            );
            interact(window, cx, |window, _| {
                assert!(window.find("status-network").visible());
                assert_transport(window, "HTTP", false);
                assert!(
                    window
                        .find("status-model")
                        .label()
                        .unwrap()
                        .contains(&long_model)
                );
            });
            check(
                "Writing",
                true,
                Some("Cache 100.0% (100/100)"),
                Some("Ctx 128k/128k (100.0%)"),
                cx,
            );
        }
        emit(
            E::Turn(TurnEvent::Retrying {
                turn_id: TURN,
                call: 2,
                attempt: 3,
                retry_after: Duration::from_secs(2),
                retrying_for: Duration::from_secs(10),
                error: "connection lost".into(),
            }),
            cx,
        );
        interact(window, cx, |window, _| {
            assert_transport(window, "Last: HTTP", false);
            assert!(window.try_find("status-network").is_none());
        });
        check(
            "Reconnecting",
            true,
            Some("Cache 100.0% (100/100)"),
            Some("Ctx 128k/128k (100.0%)"),
            cx,
        );
        for index in 0..12 {
            update_job(jobs::exited(job(index), 0), cx);
        }
        emit(
            E::Turn(TurnEvent::Completed {
                turn_id: TURN,
                message: Message::assistant("Done"),
                attempt_id: None,
            }),
            cx,
        );
        check(
            "Ready",
            false,
            Some("Cache 100.0% (100/100)"),
            Some("Ctx 128k/128k (100.0%)"),
            cx,
        );
        interact(window, cx, |window, _| {
            assert!(
                window
                    .find("status-jobs")
                    .label()
                    .unwrap()
                    .ends_with(": Jobs")
            )
        });
        emit(
            E::Turn(TurnEvent::ModeChanged {
                mode: SessionMode::Plan,
            }),
            cx,
        );
        check("Ready", false, None, None, cx);
        interact(window, cx, |window, _| {
            let mode = window.find("status-mode");
            assert!(
                test_support::texts(window)
                    .iter()
                    .any(|t| t.path().starts_with(mode.path()) && t.text() == "Plan")
            );
        });
        emit(
            E::PersistenceChanged {
                path: "/tmp/zevria-status-fixture.jsonl".into(),
                error: Some("read only".into()),
            },
            cx,
        );
        check("Saving failed", false, None, None, cx);
    }

    #[gpui_kit::test]
    fn context_tooltip_tracks_responses_without_profile_or_role_leaks(cx: &mut TestAppContext) {
        let (window, _, controller, _receiver) = setup(cx);
        start(&controller, cx);
        event(&controller, context_event("model", 12_300), cx);
        assert_response(window, &controller, None, None, cx);
        event(&controller, usage_event("model", 12_300, 10_200, 2_100), cx);
        assert_response(
            window,
            &controller,
            Some("cached 10.2k/12.3k (82.9%)"),
            Some("total 14.4k"),
            cx,
        );

        event(
            &controller,
            E::Turn(TurnEvent::ModelCallStarted {
                turn_id: TURN,
                call: 2,
            }),
            cx,
        );
        event(&controller, usage_event("model", 20_000, 10_000, 3_000), cx);
        assert_response(
            window,
            &controller,
            Some("cached 10k/20k (50.0%)"),
            Some("total 23k"),
            cx,
        );
        event(&controller, context_event("model", 41_000), cx);
        assert_response(
            window,
            &controller,
            Some("cached 10k/20k (50.0%)"),
            Some("total 23k"),
            cx,
        );

        event(&controller, context_event("replacement", 5_000), cx);
        assert_response(window, &controller, None, None, cx);
        event(
            &controller,
            usage_event("replacement", 5_000, 5_000, 400),
            cx,
        );
        assert_response(
            window,
            &controller,
            Some("cached 5k/5k (100.0%)"),
            Some("total 5.4k"),
            cx,
        );
        event(
            &controller,
            E::Turn(TurnEvent::Completed {
                turn_id: TURN,
                message: Message::assistant("Done"),
                attempt_id: None,
            }),
            cx,
        );
        assert_response(
            window,
            &controller,
            Some("cached 5k/5k (100.0%)"),
            Some("total 5.4k"),
            cx,
        );
        event(
            &controller,
            E::Turn(TurnEvent::ModeChanged {
                mode: SessionMode::Plan,
            }),
            cx,
        );
        assert_response(window, &controller, None, None, cx);
    }
}

#[gpui_kit::test]
fn restored_transcript_renders_and_enter_emits_submit(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    controller.update(cx, |this, cx| {
        this.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![
                zevria_transcript::transcript::TranscriptItem::Message(Message::user("restored")),
                zevria_transcript::transcript::TranscriptItem::Message(Message::assistant(
                    "**answer**",
                )),
            ]);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |this, cx: &mut Context<DesktopWindow>| {
            this.composer
                .update(cx, |input, cx| input.focus(window, cx))
        });
        window.input("hello", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        matches!(receiver.try_recv().unwrap(),SessionCommand::Turn(TurnCommand::Submit{text,mode:SessionMode::Build,..})if text.display_projection()=="hello")
    );
}
#[gpui_kit::test]
fn busy_stop_and_escape_use_the_promoted_turn_id(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup(cx);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id: TurnId::new(8),
            mode: SessionMode::Build,
            message: Message::user("busy"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::CancelTurn {
            turn_id: Some(TurnId::new(8))
        })
    );
    assert!(controller.read_with(cx, |this, _| this.active().unwrap().cancelling));
}
#[gpui_kit::test]
fn plan_panel_emits_versioned_resolution(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup(cx);
    let version = PlanVersion {
        id: PlanId::new(),
        revision: 4,
    };
    event(
        &controller,
        E::Plan(PlanEvent::StateChanged {
            state: Box::new(PlanWorkflowState::Ready {
                artifact: PlanArtifact {
                    version,
                    title: "Plan".into(),
                    markdown: "# Plan".into(),
                    source_turn_id: TurnId::new(1),
                },
            }),
        }),
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("plan-implement", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Turn(TurnCommand::ResolvePlan {
            expected: version,
            decision: PlanDecision::Implement
        })
    );
}
#[gpui_kit::test]
fn dismissed_ready_plan_feedback_recovers_only_before_acceptance(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.input("next draft", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let version = PlanVersion {
        id: PlanId::new(),
        revision: 4,
    };
    let ready = PlanWorkflowState::Ready {
        artifact: PlanArtifact {
            version,
            title: "Plan".into(),
            markdown: "# Plan".into(),
            source_turn_id: TurnId::new(1),
        },
    };
    event(
        &controller,
        E::Plan(PlanEvent::StateChanged {
            state: Box::new(ready.clone()),
        }),
        cx,
    );
    controller.update(cx, |this, cx| this.submit(cx));
    assert!(
        receiver.try_recv().is_err(),
        "visible review requires an explicit choice"
    );
    assert!(!controller.read_with(cx, |this, _| this.active().unwrap().model.root.is_busy()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(controller.read_with(cx, |this, _| {
        this.active()
            .unwrap()
            .model
            .root
            .workflow
            .dialog()
            .is_none()
    }));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(Shortcut::CONFIRM.key(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        receiver.try_recv().is_err(),
        "the decision shortcut cannot implement a hidden review"
    );
    // Ready forces Plan mode even if the old Build orchestration toggle remains set.
    controller.update(cx, |this, _| this.active_mut().unwrap().orchestrate = true);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("send", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let feedback = SessionCommand::Turn(TurnCommand::RevisePlanWithMessage {
        expected: version,
        text: "next draft".into(),
    });
    assert_eq!(receiver.try_recv().unwrap(), feedback);
    assert!(receiver.try_recv().is_err());
    assert_composer(&view, "", cx);
    assert!(controller.read_with(cx, |this, _| {
        this.active().unwrap().model.root.is_busy()
            && this.active().unwrap().draft_slot.has_pending()
    }));
    event(
        &controller,
        E::Turn(TurnEvent::Rejected {
            turn_id: TurnId::new(10),
            error: "revision changed".into(),
        }),
        cx,
    );
    assert_composer(&view, "next draft", cx);
    expect_skill_completion_query(&mut receiver);
    assert!(!controller.read_with(cx, |this, _| this.active().unwrap().model.root.is_busy()));
    assert!(controller.read_with(cx, |this, _| {
        this.active()
            .unwrap()
            .model
            .root
            .workflow
            .dialog()
            .is_none()
    }));
    assert_eq!(
        controller.read_with(cx, |this, _| this
            .active()
            .unwrap()
            .model
            .root
            .workflow
            .snapshot()
            .clone()),
        ready
    );

    interact(window, cx, |window, cx| window.click("send", cx));
    assert_eq!(receiver.try_recv().unwrap(), feedback);
    let turn_id = TurnId::new(11);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Plan,
            message: Message::user("next draft"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    interact(window, cx, |window, cx| window.click("stop", cx));
    assert_eq!(
        receiver.try_recv().unwrap(),
        SessionCommand::Control(ControlCommand::CancelTurn {
            turn_id: Some(turn_id)
        })
    );
    event(&controller, E::Turn(TurnEvent::Cancelled { turn_id }), cx);
    assert_composer(&view, "", cx);
    assert!(controller.read_with(cx, |this, _| {
        !this.active().unwrap().draft_slot.has_pending()
            && this.active().unwrap().draft_slot.recovery().is_empty()
    }));
}

#[gpui_kit::test]
fn blank_plan_panel_click_clears_button_focus(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    for width in [1240., 1920.] {
        let (window, view, controller, _) = setup_at_size(cx, width, 840.);
        event(
            &controller,
            E::Plan(PlanEvent::StateChanged {
                state: Box::new(PlanWorkflowState::Ready {
                    artifact: PlanArtifact {
                        version: PlanVersion {
                            id: PlanId::new(),
                            revision: 1,
                        },
                        title: "Plan".into(),
                        markdown: "Review the source".into(),
                        source_turn_id: TurnId::new(1),
                    },
                }),
            }),
            cx,
        );
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(view.read(cx).plan_overlay, width == 1240.);
            assert_copy_label(&window.find("plan-copy"), "Copy plan as Markdown");
            window.click("plan-copy", cx);
            assert_copy_label(&window.find("plan-copy"), "Copied plan");
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("Review the source".to_owned())
            );
            // Kit buttons suppress mouse-down focus; exercise an active ring via Tab.
            for _ in 0..32 {
                if window.find("plan-copy").focused() == Some(true) {
                    break;
                }
                window.focus_next(cx);
                window.render_frame(cx);
            }
            assert_eq!(window.find("plan-copy").focused(), Some(true));
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(String::new()));
            window.click("plan-copy", cx);
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("Review the source".to_owned())
            );
            assert_copy_label(&window.find("plan-copy"), "Copied plan");
            assert_eq!(window.find("plan-copy").focused(), Some(true));
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(COPY_FEEDBACK_DURATION);
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_copy_label(&window.find("plan-copy"), "Copy plan as Markdown");
            assert_eq!(window.find("plan-copy").focused(), Some(true));
            assert!(!view.read(cx).window_focus.is_focused(window));
            window.click_at("plan-review", gpui_kit::point(px(6.), px(6.)), cx);
            assert!(!window.find("plan-copy").focused().unwrap());
            assert!(view.read(cx).window_focus.is_focused(window));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn plan_copy_feedback_clears_on_revision_change_and_reopen(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, _, controller, _) = setup(cx);
    let id = PlanId::new();
    let publish = |revision, markdown: &str, cx: &mut TestAppContext| {
        event(
            &controller,
            E::Plan(PlanEvent::StateChanged {
                state: Box::new(PlanWorkflowState::Ready {
                    artifact: PlanArtifact {
                        version: PlanVersion { id, revision },
                        title: "Plan".into(),
                        markdown: markdown.into(),
                        source_turn_id: TurnId::new(1),
                    },
                }),
            }),
            cx,
        );
    };
    let copy_plan = |markdown: &str, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_copy_label(&window.find("plan-copy"), "Copy plan as Markdown");
            window.click("plan-copy", cx);
            assert_copy_label(&window.find("plan-copy"), "Copied plan");
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some(markdown)
            );
        })
        .unwrap();
    };
    publish(1, "First revision", cx);
    copy_plan("First revision", cx);
    publish(2, "Second revision", cx);
    copy_plan("Second revision", cx);

    controller.update(cx, |c, cx| {
        c.active_mut().unwrap().model.root.workflow.hide();
        cx.notify();
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("plan-copy").is_none());
    })
    .unwrap();
    controller.update(cx, |c, cx| {
        assert!(c.active_mut().unwrap().model.root.workflow.open_review());
        cx.notify();
    });
    copy_plan("Second revision", cx);
}

#[gpui_kit::test]
fn restored_math_and_plan_document_and_panel_render_at_both_widths(cx: &mut TestAppContext) {
    const PROOF: &str = include_str!("../../tests/fixtures/holder-proof.md");
    for width in [1240., 720.] {
        let (window, _, controller, _receiver) = setup_at_size(cx, width, 1100.);
        controller.update(cx, |c, cx| {
            c.active_mut()
                .unwrap()
                .model
                .root
                .conversation
                .restore(vec![
                    zevria_transcript::transcript::TranscriptItem::Message(Message::user(
                        "Prove Hölder’s inequality.",
                    )),
                    zevria_transcript::transcript::TranscriptItem::Message(Message::assistant(
                        PROOF,
                    )),
                ]);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        event(
            &controller,
            E::Plan(PlanEvent::StateChanged {
                state: Box::new(PlanWorkflowState::Ready {
                    artifact: PlanArtifact {
                        version: PlanVersion {
                            id: PlanId::new(),
                            revision: 1,
                        },
                        title: "Math plan".into(),
                        markdown: PROOF.into(),
                        source_turn_id: TurnId::new(1),
                    },
                }),
            }),
            cx,
        );
        let key = controller.read_with(cx, |c, _| {
            let conversation = &c.active().unwrap().model.root.conversation;
            let index = conversation
                .history()
                .iter()
                .position(|e| {
                    matches!(
                        e,
                        zevria_presentation::conversation::HistoryEntry::PlanArtifact(_)
                    )
                })
                .unwrap();
            format!("{:?}-entry-{index}", conversation.epoch())
        });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.update_window(window.into(), |_, window, cx| {
            assert!(window.find(key).visible());
            window.click("plan-copy", cx);
            assert_eq!(
                cx.read_from_clipboard().and_then(|i| i.text()),
                Some(PROOF.to_owned())
            );
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
}
#[gpui_kit::test]
fn question_dialog_pauses_rail_and_clock_until_answer_is_sent(cx: &mut TestAppContext) {
    use crate::timeline::{BlockKind, ThreadNode};
    use zevria_foundation::message::{AssistantContent, ToolCall, ToolFunction, ToolName};
    use zevria_presentation::status_icon::StatusIcon;

    let (window, view, controller, mut receiver) = setup(cx);
    let paths = record_icon_paths(cx);
    let turn_id = TurnId::new(9);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Build,
            message: Message::user("ask"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    event(
        &controller,
        E::Turn(TurnEvent::ModelCallStarted { turn_id, call: 1 }),
        cx,
    );
    event(
        &controller,
        E::Turn(TurnEvent::Intermediate {
            turn_id,
            message: Message::from(vec![AssistantContent::ToolCall(ToolCall::from_wire(
                "question-call",
                ToolFunction::new(ToolName::new("question").unwrap(), serde_json::json!({})),
            ))]),
            attempt_id: None,
        }),
        cx,
    );
    let request_id = QuestionRequestId::new("question");
    event(
        &controller,
        E::Question(QuestionEvent::Asked {
            turn_id,
            request: QuestionRequest {
                id: request_id.clone(),
                source_label: None,
                dismissible: true,
                questions: vec![QuestionPrompt {
                    id: "answer".into(),
                    header: "Text".into(),
                    question: "Tell me".into(),
                    kind: QuestionPromptKind::Text {
                        min_length: None,
                        max_length: None,
                    },
                    options: Vec::new(),
                    required: true,
                    default: None,
                }],
            },
        }),
        cx,
    );
    let observed_at = controller.read_with(cx, |c, _| {
        assert!(!c.clock_required());
        c.active().unwrap().model.root.session.observed_at()
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .root
            .session
            .observed_at()),
        observed_at
    );
    view.read_with(cx, |view, cx| {
        let rows = view.transcript.read(cx).test_data(cx);
        let row = rows.last().unwrap();
        assert!(matches!(row.data.kind, BlockKind::Step(_)));
        assert_eq!(
            row.thread.unwrap().node,
            ThreadNode::Status(StatusIcon::Pending)
        );
    });
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert_eq!(spinner_count(&paths), 0);
        assert!(window.try_find("turn-live-activity").is_none());
        assert!(window.try_find("root-pane-active").is_none());
        assert_status_activity(window, "Waiting for answer", false);
    });
    controller.update(cx, |this, cx| {
        this.active_mut()
            .unwrap()
            .model
            .controls
            .question
            .as_mut()
            .unwrap()
            .answers[0]
            .text = "Answer".into();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("answer-question", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        matches!(receiver.try_recv().unwrap(),SessionCommand::Control(ControlCommand::AnswerQuestion{request_id:id,..})if id==request_id)
    );
    assert!(controller.read_with(cx, |c, _| c.clock_required()));
    paths.borrow_mut().clear();
    interact(window, cx, |window, _| {
        assert_eq!(spinner_count(&paths), 1, "live activity resumes after Send");
        assert!(window.find("turn-live-activity").visible());
        assert!(window.find("root-pane-active").visible());
        assert!(window.find("status-active-dot").visible());
    });
}
#[gpui_kit::test]
fn question_short_window_revises_without_sending_until_review(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup_at_size(cx, 720., 520.);
    let turn_id = TurnId::new(9);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Plan,
            message: Message::user("ask"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    let request = QuestionRequest {
        id: QuestionRequestId::new("review"),
        source_label: Some("规划助手".into()),
        dismissible: false,
        questions: (0..2)
            .map(|i| QuestionPrompt {
                id: format!("q{i}"),
                header: format!("恢复哪些内容？ {i}"),
                question: "选择一个范围".into(),
                kind: QuestionPromptKind::SingleSelect {
                    allow_other: true,
                    allow_note: true,
                },
                options: ["本机", "全部"]
                    .into_iter()
                    .map(|label| QuestionOption {
                        label: label.into(),
                        description: String::new(),
                        detail: None,
                    })
                    .collect(),
                required: true,
                default: Some("本机".to_string().into()),
            })
            .collect(),
    };
    event(
        &controller,
        E::Question(QuestionEvent::Asked { turn_id, request }),
        cx,
    );
    let press = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let b = window.find("answer-question").bounds();
            assert!(b.bottom() <= px(520.) && b.right() <= px(720.));
            window.dispatch_action(Box::new(crate::actions::ConfirmDecision), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    press(cx);
    press(cx);
    assert!(receiver.try_recv().is_err());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("revise-question", 0usize), cx);
        window.render_frame(cx);
        window.click(("question-option", 1usize), cx);
        window.render_frame(cx);
        window.click("answer-question", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(receiver.try_recv().is_err());
    press(cx);
    press(cx);
    let SessionCommand::Control(ControlCommand::AnswerQuestion { response, .. }) =
        receiver.try_recv().unwrap()
    else {
        panic!("expected exactly one batch")
    };
    assert_eq!(
        serde_json::to_value(response).unwrap(),
        serde_json::json!({"status":"answered","answers":[{"id":"q0","answer":"全部"},{"id":"q1","answer":"本机"}]})
    );
    assert!(receiver.try_recv().is_err());
}

#[gpui_kit::test]
fn native_choice_note_editor_keeps_drafts_and_sends_the_chosen_note(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;
    use gpui_kit::component::input::InputEvent;

    let (window, view, controller, mut receiver) = setup(cx);
    let turn_id = TurnId::new(9);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Plan,
            message: Message::user("ask"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    let request_id = QuestionRequestId::new("native-note");
    let mut request = QuestionRequest {
        id: request_id.clone(),
        source_label: None,
        dismissible: true,
        questions: vec![QuestionPrompt {
            id: "scope".into(),
            header: "Scope".into(),
            question: "Which scope?".into(),
            kind: QuestionPromptKind::SingleSelect {
                allow_other: true,
                allow_note: true,
            },
            options: vec![
                QuestionOption {
                    label: "Focused (Recommended)".into(),
                    description: "Keep it narrow".into(),
                    detail: None,
                },
                QuestionOption {
                    label: "Broad".into(),
                    description: "Include adjacent work".into(),
                    detail: None,
                },
            ],
            required: true,
            default: None,
        }],
    };
    event(
        &controller,
        E::Question(QuestionEvent::Asked {
            turn_id,
            request: request.clone(),
        }),
        cx,
    );
    let note = ("question-note", 0usize);
    let focused = ("question-option", 0usize);
    let broad = ("question-option", 1usize);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(note).is_none());
        window.click(focused, cx);
        window.render_frame(cx);
        assert!(view.read(cx).question_ui.note_editor.is_none());
        window.click(note, cx);
        window.render_frame(cx);
        let editor = view.read(cx).question_ui.note_editor.as_ref().unwrap();
        assert!(editor.input.focus_handle(cx).is_focused(window));
        window.input("Only for the first release", cx);
        window.press("enter", cx);
        window.input("Revisit later", cx);
    })
    .unwrap();
    let original = view.read_with(cx, |view, _| {
        view.question_ui.note_editor.as_ref().unwrap().input.clone()
    });
    assert!(
        receiver.try_recv().is_err(),
        "Enter in the note does not submit the form"
    );

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(broad, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.question_ui.note_editor.is_none()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(note, cx);
        window.render_frame(cx);
        window.input("Do not send this draft", cx);
    })
    .unwrap();
    assert_eq!(
        controller
            .read_with(cx, |controller, _| {
                controller
                    .active()
                    .unwrap()
                    .model
                    .controls
                    .question
                    .as_ref()
                    .unwrap()
                    .choice_note_draft(0, 1)
                    .map(str::to_owned)
            })
            .as_deref(),
        Some("Do not send this draft")
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(focused, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.question_ui.note_editor.is_none()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(note, cx);
    })
    .unwrap();
    const NOTE: &str = "Only for the first release\nRevisit later";
    let reopened = view.read_with(cx, |view, cx| {
        let editor = view.question_ui.note_editor.as_ref().unwrap();
        assert_eq!(editor.input.read(cx).value().as_ref(), NOTE);
        editor.input.clone()
    });
    assert_ne!(original.entity_id(), reopened.entity_id());
    // Even a late event from the first editor for the same option must not overwrite the draft.
    cx.update_window(window.into(), |_, window, cx| {
        original.update(cx, |input, cx| {
            input.set_value("stale edit", window, cx);
            cx.emit(InputEvent::Change);
        });
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("answer-question", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let SessionCommand::Control(ControlCommand::AnswerQuestion {
        request_id: actual_id,
        response,
    }) = receiver.try_recv().unwrap()
    else {
        panic!("expected AnswerQuestion");
    };
    assert_eq!(actual_id, request_id);
    assert_eq!(
        response,
        QuestionResponse::Answered {
            answers: vec![QuestionAnswer {
                id: "scope".into(),
                answer: Some("Focused (Recommended)".to_string().into()),
                note: Some(NOTE.into()),
            }]
        }
    );
    // Pending submission freezes the draft, even if an input change was already queued.
    cx.update_window(window.into(), |_, window, cx| {
        reopened.update(cx, |input, cx| {
            input.set_value("late change", window, cx);
            cx.emit(InputEvent::Change);
        });
        window.render_frame(cx);
    })
    .unwrap();
    controller.read_with(cx, |controller, _| {
        let form = controller
            .active()
            .unwrap()
            .model
            .controls
            .question
            .as_ref()
            .unwrap();
        assert!(form.pending);
        assert_eq!(form.choice_note_draft(0, 0), Some(NOTE));
    });
    event(
        &controller,
        E::Question(QuestionEvent::Closed {
            turn_id,
            request_id: QuestionRequestId::new("stale"),
        }),
        cx,
    );
    assert!(view.read_with(cx, |v, _| v.question_ui.note_editor.is_some()));
    event(
        &controller,
        E::Question(QuestionEvent::Closed {
            turn_id,
            request_id,
        }),
        cx,
    );
    assert!(view.read_with(cx, |v, _| v.question_ui.note_editor.is_none()));
    cx.update_window(window.into(), |_, window, cx| {
        assert!(view.read(cx).composer.focus_handle(cx).is_focused(window));
    })
    .unwrap();
    request.id = QuestionRequestId::new("new-question");
    request.questions[0].default = Some("Focused (Recommended)".to_string().into());
    event(
        &controller,
        E::Question(QuestionEvent::Asked { turn_id, request }),
        cx,
    );
    reopened.update(cx, |_, cx| cx.emit(InputEvent::Change));
    assert_eq!(
        controller.read_with(cx, |controller, _| {
            controller
                .active()
                .unwrap()
                .model
                .controls
                .question
                .as_ref()
                .unwrap()
                .choice_note_draft(0, 0)
                .map(str::to_owned)
        }),
        Some(String::new())
    );
    assert!(receiver.try_recv().is_err());
}

#[gpui_kit::test]
fn rejected_submit_preserves_the_draft_and_unlocks(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.input("retain this", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    receiver.try_recv().unwrap();
    event(
        &controller,
        E::Turn(TurnEvent::Rejected {
            turn_id: TurnId::new(10),
            error: "not accepted".into(),
        }),
        cx,
    );
    assert_eq!(
        controller.read_with(cx, |this, _| this.active().unwrap().draft.clone()),
        "retain this"
    );
    assert!(!controller.read_with(cx, |this, _| this.active().unwrap().model.root.is_busy()));
    assert_eq!(
        view.read_with(cx, |this, cx| this.composer.read(cx).value().to_string()),
        "retain this"
    );
}
#[gpui_kit::test]
fn shift_enter_never_submits_and_acceptance_does_not_overwrite_a_new_draft(
    cx: &mut TestAppContext,
) {
    let (window, _, controller, mut receiver) = setup(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.input("line", cx);
        window.press("shift-enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(receiver.try_recv().is_err());
    controller.update(cx, |this, cx| {
        this.active_mut().unwrap().draft = "submitted".into();
        this.active_mut().unwrap().orchestrate = true;
        this.submit(cx);
        this.active_mut().unwrap().draft = "new draft".into();
    });
    receiver.try_recv().unwrap();
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id: TurnId::new(11),
            mode: SessionMode::Build,
            message: Message::user("submitted"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    assert_eq!(
        controller.read_with(cx, |this, _| this.active().unwrap().draft.clone()),
        "new draft"
    );
    assert!(!controller.read_with(cx, |this, _| this.active().unwrap().orchestrate));
}

#[gpui_kit::test]
fn native_close_is_vetoed_and_drops_the_frontend_endpoint(cx: &mut TestAppContext) {
    let (window, _, _, receiver) = setup(cx);
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    assert!(!visual.simulate_close());
    assert!(receiver.is_closed());
}
#[gpui_kit::test]
fn enter_on_a_shared_builtin_completion_selects_mode_once(cx: &mut TestAppContext) {
    let (window, _, _, mut receiver) = setup(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.input("/plan", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Manage(zevria_session_api::ManagementCommand::SetMode {
            mode: SessionMode::Plan,
            ..
        })
    ));
    assert!(receiver.try_recv().is_err());
}

#[gpui_kit::test]
fn shared_palette_drives_syntax_and_native_diff_card_expansion(cx: &mut TestAppContext) {
    use zevria_foundation::message::{
        AssistantContent, AssistantMessage, CallId, ToolCall, ToolFunction, ToolName,
    };
    use zevria_foundation::{
        FileChange, FileChangeOutput, ToolCallOutcome, ToolResultDetail, ToolResultMetadata,
    };
    let (window, view, controller, _) = setup(cx);
    cx.update(|cx| {
        let s = theme::tones(cx).syntax;
        let syntax = &gpui_kit::component::Theme::global(cx)
            .highlight_theme
            .style
            .syntax;
        let keyword = syntax.style("keyword").unwrap();
        assert_eq!(keyword.color, Some(s.keyword));
        assert_eq!(keyword.font_weight, Some(gpui_kit::FontWeight::SEMIBOLD));
        assert_eq!(syntax.style("string").unwrap().color, Some(s.string));
        let comment = syntax.style("comment").unwrap();
        assert_eq!(comment.color, Some(s.comment));
        assert_eq!(comment.font_style, Some(gpui_kit::FontStyle::Italic));
    });
    let turn_id = TurnId::new(12);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Build,
            message: Message::user("edit file"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    let call = ToolCall::new(
        CallId::from_wire("edit"),
        ToolFunction::new(
            ToolName::new("edit").unwrap(),
            serde_json::json!({"file_path":"example.rs","old_string":"old","new_string":"new"}),
        ),
    );
    event(
        &controller,
        E::Turn(TurnEvent::Intermediate {
            turn_id,
            message: Message::Assistant(AssistantMessage::new(vec![AssistantContent::ToolCall(
                call,
            )])),
            attempt_id: None,
        }),
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
        .unwrap();
    event(
        &controller,
        E::Turn(TurnEvent::ToolResults {
            turn_id,
            message: Message::tool_result(
                CallId::from_wire("edit"),
                ToolName::new("edit").unwrap(),
                "edited",
            ),
            metadata: vec![ToolResultMetadata {
                id: "edit".into(),
                call_id: None,
                tool_name: "edit".into(),
                outcome: ToolCallOutcome::Success,
                diagnostic: None,
                detail: Some(ToolResultDetail::FileChanges(vec![FileChangeOutput {
                    path: "example.rs".into(),
                    change: FileChange::Update {
                        unified_diff:
                            "--- a/example.rs\n+++ b/example.rs\n@@ -1 +1 @@\n-old\n+new\n".into(),
                        move_path: None,
                    },
                }])),
            }],
        }),
        cx,
    );
    let key = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            // Completed edits do not prepare the diff until opened.
            let tool = controller
                .read(cx)
                .active()
                .unwrap()
                .model
                .root
                .conversation
                .history()
                .iter()
                .find_map(|entry| {
                    let zevria_presentation::conversation::HistoryEntry::Conversation(entry) =
                        entry
                    else {
                        return None;
                    };
                    entry
                        .blocks
                        .iter()
                        .find(|b| b.native_tool().is_some())
                        .map(|b| b.id)
                })
                .unwrap();
            let key = format!(
                "{:?}-{}",
                controller
                    .read(cx)
                    .active()
                    .unwrap()
                    .model
                    .root
                    .conversation
                    .epoch(),
                tool.0
            );
            assert_eq!(
                window
                    .within(key.clone())
                    .find("block-disclosure")
                    .expanded(),
                Some(false)
            );
            assert!(!view.read(cx).transcript.read(cx).test_prepared(&key, cx));
            assert!(window.try_find("native-diff").is_none());
            window.within(key.clone()).click("block-disclosure", cx);
            key
        })
        .unwrap();
    assert!(view.read_with(cx, |v, cx| v.transcript.read(cx).test_prepared(&key, cx)));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.within(key).try_find("native-diff").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn restored_image_is_decoded_only_on_disclosure_and_stays_inside_its_step(cx: &mut TestAppContext) {
    use zevria_content::{ImageReadSummary, PromptImage};
    use zevria_foundation::message::{
        AssistantContent, AssistantMessage, CallId, ToolCall, ToolFunction, ToolName,
        ToolResultContent, UserContent,
    };
    use zevria_foundation::{ToolCallOutcome, ToolResultMetadata};
    use zevria_transcript::transcript::TranscriptItem as T;
    let (window, view, controller, _) = setup(cx);
    let image = PromptImage::from_rgba(420, 360, &vec![180; 420 * 360 * 4]).unwrap();
    let path = "docs/capture.png";
    let call = ToolCall::new(
        CallId::from_wire("capture"),
        ToolFunction::new(
            ToolName::new("read_image").unwrap(),
            serde_json::json!({"file_path":path}),
        ),
    );
    let summary = ImageReadSummary {
        path: path.into(),
        mime: image.mime_type().into(),
        dimensions: image.dimensions(),
        bytes: image.encoded_len(),
        original: Some(((840, 720), 123_456)),
    }
    .to_string();
    let result = call.result(vec![
        ToolResultContent::text(summary.clone()),
        image.to_tool_result_content(),
    ]);
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![
                T::Message(Message::user("Inspect the capture")),
                T::Message(Message::Assistant(AssistantMessage::new(vec![
                    AssistantContent::ToolCall(call),
                ]))),
                T::fixture_results(
                    Message::User {
                        content: vec![UserContent::ToolResult(result.into())],
                    },
                    vec![ToolResultMetadata {
                        id: "capture".into(),
                        call_id: None,
                        tool_name: "read_image".into(),
                        outcome: ToolCallOutcome::Success,
                        diagnostic: None,
                        detail: None,
                    }],
                    vec![],
                ),
                T::Message(Message::assistant("The capture is legible.")),
            ]);
        cx.notify();
    });
    cx.run_until_parked();
    let key = view.read_with(cx, |view, cx| {
        view.transcript
            .read(cx)
            .test_data(cx)
            .into_iter()
            .find(|row| row.position.is_some())
            .unwrap()
            .data
            .key
            .clone()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("image-read-preview").is_none());
        assert!(!view.read(cx).transcript.read(cx).test_prepared(&key, cx));
        window.within(key.clone()).click("block-disclosure", cx);
    })
    .unwrap();
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
    cx.update_window(window.into(), |_, window, cx| {
        let answer_y = window.find("answer").bounds().origin.y;
        let mut row = window.within(key);
        let preview = row.find("image-read-preview").bounds();
        assert!(preview.size.height <= px(240.) && preview.bottom() < answer_y);
        row.hover("block-disclosure", cx);
        row.click("copy-output", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(format!("{summary}\n[image]"))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn completion_arrows_and_tab_use_the_shared_registry_without_extra_turns(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    cx.update_window(window.into(), |_, window, cx| window.input("/", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| window.press("down", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |this, _| this.completion_selected), 1);
    cx.update_window(window.into(), |_, window, cx| window.press("down", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| window.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    let SessionCommand::Manage(zevria_session_api::ManagementCommand::SetMode { request_id, mode }) =
        receiver.try_recv().unwrap()
    else {
        panic!("one mode command")
    };
    assert_eq!(mode, SessionMode::Build);
    event(
        &controller,
        E::Manage(ManagementEvent::ModeResult {
            request_id,
            result: zevria_session_api::ModeSelectionResult::Accepted {
                mode,
                changed: false,
            },
        }),
        cx,
    );
    expect_skill_completion_query(&mut receiver);
    // Tab only inserts a completion; it does not submit a second operation.
    cx.update_window(window.into(), |_, window, cx| window.input("/p", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| window.press("tab", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(receiver.try_recv().is_err());
    assert_eq!(
        view.read_with(cx, |this, cx| this.composer.read(cx).value().to_string()),
        "/plan "
    );
    assert_eq!(
        view.read_with(cx, |this, cx| this.composer.read(cx).cursor()),
        6
    );
    assert!(view.read_with(cx, |this, cx| this.completions(cx).is_empty()));
}

#[gpui_kit::test]
fn editing_and_undoing_does_not_revive_a_submitted_draft_token(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    interact(window, cx, |window, cx| window.input("original", cx));
    interact(window, cx, |window, cx| window.press("enter", cx));
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Turn(TurnCommand::Submit { .. })
    ));
    assert_composer(&view, "", cx);
    assert!(controller.read_with(cx, |this, _| {
        this.active().unwrap().draft_slot.has_pending()
    }));
    cx.update_window(window.into(), |_, window, cx| window.input("later", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.press(if cfg!(windows) { "ctrl-z" } else { "cmd-z" }, cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert_composer(&view, "", cx);
    event(
        &controller,
        E::Turn(TurnEvent::Rejected {
            turn_id: TurnId::new(13),
            error: "rejected before acceptance".into(),
        }),
        cx,
    );
    assert_composer(&view, "", cx);
    assert_eq!(
        controller.read_with(cx, |this, _| this
            .active()
            .unwrap()
            .draft_slot
            .recovery()
            .to_vec()),
        vec![crate::session::DraftContent {
            file_selections: Default::default(),
            text: "original".into(),
            images: vec![],
        }]
    );
}

#[gpui_kit::test]
fn compact_minimum_window_keeps_composer_controls_inside_the_viewport(cx: &mut TestAppContext) {
    let (window, view, _, _) = setup_at_size(cx, 720., 520.);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let send = window.find("send").bounds();
        assert!(send.origin.x >= px(0.) && send.right() <= px(720.));
        assert!(send.origin.y >= px(40.) && send.bottom() <= px(492.));
        assert!(window.find("mode-build").visible());
        assert!(window.find("mode-plan").visible());
    })
    .unwrap();
    assert!(view.read_with(cx, |v, _| v.compact));
    assert!(!view.read_with(cx, |v, _| v.sidebar_visible(720.)));
}

#[gpui_kit::test]
fn running_composer_keeps_the_review_layout_and_grows_with_the_draft(cx: &mut TestAppContext) {
    let (window, view, controller, _receiver) = setup_at_size(cx, 1440., 900.);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id: TurnId::new(1),
            mode: SessionMode::Build,
            message: Message::user("Check the running composer"),
            file_selections: Default::default(),
            references: vec![],
        }),
        cx,
    );
    for (width, height) in [(1440., 900.), (720., 520.)] {
        cx.simulate_window_resize(window.into(), size(px(width), px(height)));
        interact(window, cx, |window, _| {
            let panel = window.find("composer-panel").bounds();
            let editor = window.find("composer").bounds();
            let footer = window.find("composer-actions").bounds();
            let modes = window.find("composer-modes").bounds();
            let attach = window.find("attach-image").bounds();
            let orchestrate = window.find("orchestrate").bounds();
            let stop = window.find("stop");
            let queue = window.find("send");
            assert_eq!(panel.size.height, px(89.));
            assert_eq!(
                panel.bottom() + px(16.),
                window.find("status-bar").bounds().top()
            );
            assert_eq!(editor.size.height, px(23.));
            assert_eq!(footer.top(), editor.bottom() + px(10.));
            assert_eq!(footer.left(), panel.left() + px(13.));
            assert_eq!(footer.right(), panel.right() - px(13.));
            assert_eq!(attach.size, size(px(28.), px(28.)));
            assert_eq!(modes.left(), attach.right() + px(8.));
            assert_eq!(modes.size, size(px(145.), px(30.)));
            assert_eq!(
                window.find("mode-build").bounds().size,
                size(px(72.), px(24.))
            );
            assert_eq!(
                window.find("mode-plan").bounds().size,
                size(px(67.), px(24.))
            );
            assert_eq!(orchestrate.left(), modes.right() + px(8.));
            assert_eq!(queue.bounds().right(), footer.right());
            assert_eq!(stop.bounds().right() + px(8.), queue.bounds().left());
            assert_eq!(stop.bounds().size.height, px(30.));
            assert_eq!(queue.bounds().size.height, px(30.));
            // Let the native/fallback font size the label above the design minimum.
            assert!(stop.bounds().size.width >= px(75.));
            assert_eq!(stop.label(), Some("Stop turn"));
            assert_eq!(queue.label(), Some("Queue"));
            assert_eq!(queue.disabled(), Some(true));
        });
    }
    const DRAFT: &str = "A first line\nA second line";
    controller.update(cx, |c, cx| c.edit_draft(DRAFT.into(), cx));
    cx.run_until_parked();
    assert_composer(&view, DRAFT, cx);
    interact(window, cx, |window, _| {
        let panel = window.find("composer-panel").bounds();
        assert_eq!(panel.size.height, px(112.));
        assert_eq!(
            window.find("composer-actions").bounds().size.height,
            px(30.)
        );
        assert_eq!(window.find("send").label(), Some("Queue"));
        assert_ne!(window.find("send").disabled(), Some(true));
        assert_eq!(
            panel.bottom() + px(16.),
            window.find("status-bar").bounds().top()
        );
    });
}

#[gpui_kit::test]
fn compact_segmented_modes_emit_the_same_authoritative_mode_commands(cx: &mut TestAppContext) {
    let (window, _, controller, mut receiver) = setup_at_size(cx, 720., 840.);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("mode-plan", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let SessionCommand::Manage(zevria_session_api::ManagementCommand::SetMode { request_id, mode }) =
        receiver.try_recv().unwrap()
    else {
        panic!("mode command");
    };
    assert_eq!(mode, SessionMode::Plan);
    event(
        &controller,
        E::Manage(ManagementEvent::ModeResult {
            request_id,
            result: zevria_session_api::ModeSelectionResult::Accepted {
                mode,
                changed: true,
            },
        }),
        cx,
    );
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().model.root.next_mode()),
        SessionMode::Plan
    );
    expect_skill_completion_query(&mut receiver);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("mode-build", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        SessionCommand::Manage(zevria_session_api::ManagementCommand::SetMode {
            mode: SessionMode::Build,
            ..
        })
    ));
    assert!(receiver.try_recv().is_err());
}

#[gpui_kit::test]
fn transcript_and_composer_share_one_axis_at_every_width(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup_at_size(cx, 1920., 1080.);
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![
                zevria_transcript::transcript::TranscriptItem::Message(Message::user(
                    "A short prompt",
                )),
            ]);
        cx.notify();
    });
    cx.run_until_parked();
    let key = controller.read_with(cx, |c, _| {
        let conversation = &c.active().unwrap().model.root.conversation;
        let zevria_presentation::conversation::HistoryEntry::Conversation(entry) =
            &conversation.history()[0]
        else {
            panic!("prompt entry");
        };
        format!("{:?}-{}", conversation.epoch(), entry.blocks[0].id.0)
    });
    let assert_column = |pane_left: f32, window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
        window.render_frame(cx);
        let assert_close = |actual: gpui_kit::Pixels, expected: f32| {
            assert!(
                (f32::from(actual) - expected).abs() <= 1.,
                "expected {expected}px, got {actual:?}"
            );
        };
        let pane_right = f32::from(window.viewport_size().width);
        let expected_width =
            super::style::COLUMN.min(pane_right - pane_left - super::style::COLUMN_INSET * 2.);
        let row = window.find(key.clone()).bounds();
        let composer = window.find("composer-column").bounds();
        assert_close(row.size.width, expected_width);
        assert_close(
            row.origin.x - px(pane_left),
            pane_right - f32::from(row.right()),
        );
        assert_close(composer.origin.x, f32::from(row.origin.x));
        assert_close(composer.size.width, f32::from(row.size.width));
        assert_close(
            window.find("composer-panel").bounds().size.width,
            expected_width,
        );
        let panel = window.find("composer-panel").bounds();
        let mode = window.find("mode-build").bounds();
        assert!(mode.origin.x >= panel.origin.x && mode.bottom() <= panel.bottom());
    };
    cx.update_window(window.into(), |_, window, cx| {
        assert_column(256., window, cx)
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::TOGGLE_SIDEBAR.key(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| assert_column(0., window, cx))
        .unwrap();
    cx.simulate_window_resize(window.into(), size(px(1240.), px(840.)));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| assert_column(0., window, cx))
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::TOGGLE_SIDEBAR.key(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        assert_column(256., window, cx)
    })
    .unwrap();
    cx.simulate_window_resize(window.into(), size(px(720.), px(520.)));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        assert!(view.read(cx).compact);
        assert_column(256., window, cx);
        window.press(Shortcut::TOGGLE_SIDEBAR.key(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| assert_column(0., window, cx))
        .unwrap();
}

#[gpui_kit::test]
fn non_live_sessions_keep_resting_window_focus_and_shortcuts(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("composer-panel").focused(), Some(true));
    })
    .unwrap();
    controller.update(cx, |controller, cx| {
        controller.active_mut().unwrap().phase = crate::controller::Phase::Starting;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).window_focus.is_focused(window));
        window.press(Shortcut::TOGGLE_SIDEBAR.key(), cx);
    })
    .unwrap();
    assert_eq!(
        view.read_with(cx, |view, _| view.sidebar_override),
        Some(false)
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.blur(cx);
        assert!(window.focused(cx).is_none());
    })
    .unwrap();
    controller.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).window_focus.is_focused(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn session_transitions_resolve_spinners_only_when_ready_to_transition(cx: &mut TestAppContext) {
    use crate::controller::Phase;
    use gpui_kit::assets::IconName;

    let (window, _, controller, _) = setup(cx);
    let paths = record_icon_paths(cx);
    let loader = IconName::LoaderCircle.path();
    for phase in [Phase::Starting, Phase::Stopping] {
        controller.update(cx, |controller, cx| {
            controller.active_mut().unwrap().phase = phase;
            cx.notify();
        });
        cx.run_until_parked();
        paths.borrow_mut().clear();
        interact(window, cx, |window, _| {
            assert!(
                paths
                    .borrow()
                    .iter()
                    .any(|path| path.as_str() == loader.as_ref())
            );
            assert_no_legacy_indicators(window);
        });
    }

    // Setup and workspace prompts take precedence even during a transition.
    for (config_error, expected) in [
        (None, IconName::FolderOpen),
        (Some("No provider".into()), IconName::Settings),
    ] {
        controller.update(cx, |controller, cx| {
            controller.fixture_clear_workspace();
            controller.config_error = config_error;
            cx.notify();
        });
        cx.run_until_parked();
        paths.borrow_mut().clear();
        interact(window, cx, |_, _| {
            let paths = paths.borrow();
            assert!(
                paths
                    .iter()
                    .any(|path| path.as_str() == expected.path().as_ref())
            );
            assert!(!paths.iter().any(|path| path.as_str() == loader.as_ref()));
        });
    }
}

#[gpui_kit::test]
fn sidebar_toggle_is_ui_local_and_obeys_the_automatic_breakpoint(cx: &mut TestAppContext) {
    let (window, view, controller, mut receiver) = setup(cx);
    assert!(view.read_with(cx, |v, _| v.sidebar_visible(900.)));
    assert!(!view.read_with(cx, |v, _| v.sidebar_visible(899.)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("toggle-sidebar", cx);
    })
    .unwrap();
    assert_eq!(view.read_with(cx, |v, _| v.sidebar_override), Some(false));
    cx.update_window(window.into(), |_, window, cx| {
        window.press(Shortcut::TOGGLE_SIDEBAR.key(), cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.sidebar_override), Some(true));
    assert!(view.read_with(cx, |v, _| v.sidebar_visible(720.)));
    assert!(receiver.try_recv().is_err());
    assert_eq!(
        controller.read_with(cx, |c, _| c.active().unwrap().phase.clone()),
        crate::controller::Phase::Live
    );
}

#[gpui_kit::test]
fn completion_keyboard_selection_has_a_rendered_selected_state(cx: &mut TestAppContext) {
    let (window, view, _, mut receiver) = setup(cx);
    cx.update_window(window.into(), |_, window, cx| window.input("/", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("completion-state", 0usize)).selected(),
            Some(true)
        );
        assert_eq!(
            window.find(("completion-state", 1usize)).selected(),
            Some(false)
        );
        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(("completion-state", 0usize)).selected(),
            Some(false)
        );
        assert_eq!(
            window.find(("completion-state", 1usize)).selected(),
            Some(true)
        );
    })
    .unwrap();
    assert_eq!(view.read_with(cx, |v, _| v.completion_selected), 1);
    assert!(receiver.try_recv().is_err());
}

fn code_block_scope(path: &[ElementId]) -> ElementId {
    path.iter()
        .rfind(|id| matches!(id, ElementId::NamedInteger(name, _) if name.as_ref() == "codeblock"))
        .unwrap_or_else(|| panic!("missing Kit code block scope in {path:?}"))
        .clone()
}

#[track_caller]
fn assert_code_block_clearance(
    window: &mut NativeWindow,
    surface: impl Into<ElementId>,
    code: &str,
    language: Option<&str>,
) -> (ElementId, Bounds<Pixels>) {
    let surface = surface.into();
    let surface_path = window.find(surface.clone());
    // Use Kit's painted text bounds rather than inferring the first line from the padding.
    let texts = test_support::texts(window);
    let code_text = texts
        .iter()
        .find(|text| text.path().starts_with(surface_path.path()) && text.text() == code)
        .unwrap_or_else(|| panic!("missing rendered code {code:?} in {surface:?}"));
    assert!(code_text.visible(), "{code_text:?}");
    let scope = code_block_scope(code_text.path());
    let code_bounds = code_text.bounds();
    let mut surface = window.within(surface);
    let block = surface.within(scope.clone());
    let header = block.find("code-block-header");
    let copy = block.find("copy-code");
    assert!(header.visible() && copy.visible());
    for control in [header.bounds(), copy.bounds()] {
        assert!(
            control.bottom() < code_bounds.top(),
            "{control:?} vs {code_bounds:?}"
        );
    }
    let label = block.find("code-block-lang");
    let language = language.unwrap_or("text");
    assert!(label.visible() && label.bounds().bottom() < code_bounds.top());
    assert!(texts.iter().any(|text| {
        text.path().starts_with(label.path()) && text.visible() && text.text() == language
    }));
    (scope, code_bounds)
}

#[track_caller]
fn assert_code_copy(
    window: &mut NativeWindow,
    cx: &mut App,
    surface: impl Into<ElementId>,
    scope: ElementId,
    code: &str,
) {
    let mut surface = window.within(surface);
    let mut block = surface.within(scope);
    assert_copy_label(&block.find("copy-code"), "Copy code");
    block.click("copy-code", cx);
    assert_copy_label(&block.find("copy-code"), "Copied code");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(code)
    );
}

#[gpui_kit::test]
fn code_block_header_clears_first_line_and_answer_copy_never_overlaps_code(
    cx: &mut TestAppContext,
) {
    const LEAN: &str = "theorem concatenate_empty_preserves_original_sequence (xs : List Nat) : xs ++ [] = xs := by\n  simp";
    const UNTAGGED: &str = "plain fenced code";
    const LONG_LANGUAGE: &str = "an-unusually-long-language-tag-that-would-wrap-without-truncation";
    const LONG_TAG_CODE: &str = "code with a long language tag";
    let markdown = format!(
        "```lean\n{LEAN}\n```\n\n```\n{UNTAGGED}\n```\n\n```{LONG_LANGUAGE}\n{LONG_TAG_CODE}\n```"
    );
    for width in [1240., 720.] {
        let (window, _, controller, _) = setup_at_size(cx, width, 840.);
        controller.update(cx, |c, cx| {
            c.active_mut()
                .unwrap()
                .model
                .root
                .conversation
                .restore(vec![
                    zevria_transcript::transcript::TranscriptItem::Message(Message::assistant(
                        markdown.clone(),
                    )),
                ]);
            cx.notify();
        });
        cx.run_until_parked();
        interact(window, cx, |window, cx| {
            let answer = window.find("answer").bounds();
            if width == 1240. {
                assert_eq!(
                    answer.size.width,
                    px(style::COLUMN - style::THREAD_RAIL - style::THREAD_CONTENT_GAP)
                );
            }
            let (lean, lean_code) =
                assert_code_block_clearance(window, "answer", LEAN, Some("lean"));
            let (untagged, _) = assert_code_block_clearance(window, "answer", UNTAGGED, None);
            let (long_tag, long_tag_code) =
                assert_code_block_clearance(window, "answer", LONG_TAG_CODE, Some(LONG_LANGUAGE));
            let long_label = window
                .within("answer")
                .within(long_tag)
                .find("code-block-lang")
                .bounds();
            assert!(long_label.size.width <= px(180.), "{long_label:?}");
            assert_eq!(long_label.size.height, px(style::META.leading));

            // The first fence starts at the top of the answer, with a 1 px border.
            assert_eq!(
                lean_code.top(),
                answer.top() + px(1. + style::CODE_BLOCK_TOP_PADDING)
            );
            assert!(lean_code.size.height >= px(2. * style::CODE.leading));
            let code_copy = window
                .within("answer")
                .within(lean.clone())
                .find("copy-code")
                .bounds();
            let footer = window.within("answer").find("answer-footer").bounds();
            let answer_copy = window
                .within("answer")
                .within("answer-footer")
                .find("copy")
                .bounds();
            let last_block_bottom = long_tag_code.bottom() + px(style::CODE_BLOCK_PADDING + 1.);
            assert!(footer.top() >= last_block_bottom);
            assert_eq!(footer.left(), answer.left());
            // The hidden copy button already reserves its natural height.
            assert_eq!(footer.size.height, answer_copy.size.height);
            assert!(answer_copy.top() >= footer.top() && answer_copy.bottom() <= footer.bottom());
            assert!(!answer_copy.intersects(&code_copy));

            window.hover("answer", cx);
            assert_eq!(
                window.within("answer").find("answer-footer").bounds(),
                footer
            );
            assert_code_copy(window, cx, "answer", lean, LEAN);
            assert_code_copy(window, cx, "answer", untagged, UNTAGGED);

            let mut answer = window.within("answer");
            let mut footer = answer.within("answer-footer");
            footer.click("copy", cx);
            assert_copy_label(&footer.find("copy"), "Copied text");
            assert_eq!(footer.find("copy").bounds(), answer_copy);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some(markdown.as_str())
            );
        });
    }
}

#[gpui_kit::test]
fn code_copy_feedback_is_reclickable_and_scoped_to_each_block(cx: &mut TestAppContext) {
    let (window, _, controller, _) = setup(cx);
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![
                zevria_transcript::transcript::TranscriptItem::Message(Message::assistant(
                    "```text\nfirst line\n```\n\n```text\nsecond line\n```",
                )),
            ]);
        cx.notify();
    });
    cx.run_until_parked();
    let scopes = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let buttons: [ElementSnapshot; 2] = window.find_all("copy-code").try_into().unwrap();
            buttons.map(|button| {
                assert_copy_label(&button, "Copy code");
                // Find the Kit's code block ancestor, outside the RenderOnce wrappers.
                code_block_scope(button.path())
            })
        })
        .unwrap();
    let copy_code = |index: usize, expected: &str, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(String::new()));
            window.within(scopes[index].clone()).click("copy-code", cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref()
                    .map(str::trim_end),
                Some(expected)
            );
        })
        .unwrap();
        cx.run_until_parked();
    };
    let assert_labels = |labels: [&str; 2], cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            for (scope, label) in scopes.iter().zip(labels) {
                assert_copy_label(&window.within(scope.clone()).find("copy-code"), label);
            }
        })
        .unwrap();
    };
    copy_code(0, "first line", cx);
    assert_labels(["Copied code", "Copy code"], cx);
    let half = COPY_FEEDBACK_DURATION / 2;
    cx.executor().advance_clock(half);
    copy_code(1, "second line", cx);
    assert_labels(["Copied code", "Copied code"], cx);
    copy_code(1, "second line", cx);
    cx.executor().advance_clock(half);
    assert_labels(["Copy code", "Copied code"], cx);
    cx.executor().advance_clock(half);
    assert_labels(["Copy code", "Copy code"], cx);
}

const CHAT_FUNNEL: &str = include_str!("../../tests/fixtures/chat-funnel.svg");

fn svg_reply(source: &str) -> String {
    format!("```svg\n{}\n```", source.trim_end())
}

fn render_svg_reply(window: Window, cx: &mut TestAppContext) {
    // Markdown parsing, then rasterization, then the remeasured timeline row.
    for _ in 0..3 {
        interact(window, cx, |_, _| {});
    }
}

#[gpui_kit::test]
fn restored_chat_svgs_fit_the_column_and_copy_independently(cx: &mut TestAppContext) {
    use zevria_transcript::transcript::TranscriptItem;

    let source = CHAT_FUNNEL.trim_end();
    let first = svg_reply(source);
    let markdown = format!("{first}\n\n~~~~SvG\n{source}\n~~~~~\n\nFunnel summary.");
    let first_scope: ElementId = ("svg-fence", 0usize).into();
    let second_scope: ElementId = ("svg-fence", first.len() + 2).into();
    for (width, scale, palette) in [
        (1240., 1., zevria_theme::ZEVRIA_GRAPHITE),
        (720., 4., zevria_theme::ZEVRIA_GRAPHITE_LIGHT),
    ] {
        let (window, _, controller, _) = setup_at_size(cx, width, 1550.);
        cx.update(|cx| theme::apply(palette, cx));
        cx.simulate_window_scale_factor_change(window.into(), scale);
        controller.update(cx, |c, cx| {
            c.active_mut()
                .unwrap()
                .model
                .root
                .conversation
                .restore(vec![
                    TranscriptItem::Message(Message::assistant(markdown.clone())),
                    TranscriptItem::Message(Message::user("Next turn")),
                ]);
            cx.notify();
        });
        cx.run_until_parked();
        render_svg_reply(window, cx);
        let measure = |window: &mut NativeWindow, first_body: &str| {
            let answer = window.find("answer");
            let next_turn = window.find("prompt-card");
            let footer = window.within("answer").find("answer-footer");
            let first = window
                .within(first_scope.clone())
                .find(first_body.to_owned());
            let second = window.within(second_scope.clone()).find("svg-preview");
            let summary = test_support::texts(window)
                .into_iter()
                .find(|text| text.text() == "Funnel summary.")
                .expect("prose following the SVGs");
            assert!(first.visible() && second.visible() && summary.visible());
            assert!(first.bounds().bottom() <= second.bounds().top());
            assert!(second.bounds().bottom() <= summary.bounds().top());
            assert!(summary.bounds().bottom() <= footer.bounds().top());
            assert!(footer.bounds().bottom() <= next_turn.bounds().top());
            assert!(answer.bounds().bottom() <= next_turn.bounds().top());
        };
        interact(window, cx, |window, cx| {
            assert_eq!(window.scale_factor(), scale);
            assert!(window.try_find("svg-source").is_none());
            measure(window, "svg-preview");
            for scope in [&first_scope, &second_scope] {
                let block = window.find(scope.clone()).bounds();
                let fence = window.within(scope.clone());
                let bitmap = fence.find("svg-preview");
                let bbox = bitmap.bounds();
                assert_eq!(bitmap.label(), Some("漏斗算法示意图"));
                assert_eq!(
                    bitmap.description(),
                    Some("左边从 S 看门 4，右边从 A 看向 T。")
                );
                assert!(bbox.size.width > px(200.));
                assert!(bbox.left() >= block.left() && bbox.right() <= block.right());
                assert!((f32::from(bbox.center().x - block.center().x)).abs() < 1.);
                assert!((f32::from(bbox.size.height - bbox.size.width * 0.62)).abs() < 1.);
                let toolbar = fence.find("svg-toolbar").bounds();
                assert!(
                    toolbar.bottom() <= bbox.top(),
                    "{width}px at {scale}x: {toolbar:?} overlaps {bbox:?}"
                );
                assert_eq!(fence.find("svg-mode").label(), Some("Source"));
            }
            let mut fence = window.within(first_scope.clone());
            fence.click("copy-svg", cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some(source)
            );
            // Like other Kit buttons, mode and copy leave mouse focus alone.
            // Tab to the toggle and activate it from the keyboard instead.
            for _ in 0..32 {
                if window
                    .within(first_scope.clone())
                    .find("svg-mode")
                    .focused()
                    == Some(true)
                {
                    break;
                }
                window.focus_next(cx);
                window.render_frame(cx);
            }
            assert_eq!(
                window
                    .within(first_scope.clone())
                    .find("svg-mode")
                    .focused(),
                Some(true)
            );
            window.press("enter", cx);
        });
        interact(window, cx, |window, cx| {
            measure(window, "svg-source");
            assert_copy_label(
                &window.within(second_scope.clone()).find("copy-svg"),
                "Copy SVG source",
            );
            let fence = window.within(first_scope.clone());
            assert!(fence.try_find("svg-preview").is_none());
            assert_eq!(fence.find("svg-mode").label(), Some("Preview"));
            assert_eq!(fence.find("svg-mode").focused(), Some(true));
            assert_copy_label(&fence.find("copy-svg"), "Copied SVG source");
            window.focus_next(cx);
            window.render_frame(cx);
            assert_eq!(
                window
                    .within(first_scope.clone())
                    .find("copy-svg")
                    .focused(),
                Some(true)
            );
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(String::new()));
            window.press("enter", cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some(source)
            );
            window.hover("answer", cx);
            window.within("answer-footer").click("copy", cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some(markdown.as_str())
            );
            window.within(first_scope.clone()).click("svg-mode", cx);
        });
        interact(window, cx, |window, _| measure(window, "svg-preview"));
    }
}

#[gpui_kit::test]
fn visible_chat_svgs_survive_raster_cache_eviction(cx: &mut TestAppContext) {
    use super::markdown_preview::diagram_rasters::{defer_svg_raster, svg_cache_counts};
    use zevria_transcript::transcript::TranscriptItem;

    let (window, _, controller, _) = setup_at_size(cx, 1240., 1850.);
    let scale = 3.;
    cx.simulate_window_scale_factor_change(window.into(), scale);
    let diagrams =
        ["#1768ac", "#2d6854", "#a3405c"].map(|ink| CHAT_FUNNEL.trim_end().replace("#1768ac", ink));
    let start_jobs = cx.update(|cx| {
        diagrams
            .each_ref()
            .map(|source| defer_svg_raster(source, scale, cx))
    });
    let mut markdown = String::new();
    let scopes = diagrams.each_ref().map(|source| {
        let scope = ("svg-fence", markdown.len());
        markdown.push_str(&svg_reply(source));
        markdown.push_str("\n\n");
        scope
    });
    controller.update(cx, |controller, cx| {
        controller
            .active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![TranscriptItem::Message(Message::assistant(markdown))]);
        cx.notify();
    });
    render_svg_reply(window, cx);
    interact(window, cx, |window, _| {
        assert_eq!(window.find_all("svg-rendering").len(), 3);
    });
    cx.update(|cx| {
        for start in start_jobs {
            start(cx);
        }
    });
    render_svg_reply(window, cx);
    let mut bounds = None;
    for _ in 0..3 {
        interact(window, cx, |window, cx| {
            assert!(window.try_find("svg-rendering").is_none());
            let current = scopes.map(|scope| {
                let preview = window.within(scope).find("svg-preview");
                assert!(preview.visible());
                preview.bounds()
            });
            assert_eq!(current, *bounds.get_or_insert(current));
            // Three 2400 × 1488 RGBA bitmaps exceed 32 MiB. A third
            // mounted preview must not enqueue work just because it was evicted.
            assert_eq!(svg_cache_counts(cx), (2, 3, 0));
        });
    }
    for scope in scopes {
        interact(window, cx, |window, cx| {
            window.within(scope).click("svg-mode", cx)
        });
    }
    render_svg_reply(window, cx);
    interact(window, cx, |window, cx| {
        assert_eq!(window.find_all("svg-source").len(), 3);
        assert_eq!(svg_cache_counts(cx), (2, 2, 0));
    });
}

#[gpui_kit::test]
fn long_reply_only_keeps_viewport_svg_bitmaps_and_preserves_offscreen_sizes(
    cx: &mut TestAppContext,
) {
    use super::markdown_preview::diagram_rasters::{defer_svg_raster, svg_cache_counts};
    use gpui_kit::ListOffset;
    use zevria_transcript::transcript::TranscriptItem;

    let (window, view, controller, _) = setup_at_size(cx, 1240., 660.);
    let transcript = view.read_with(cx, |view, _| view.transcript.clone());
    let scroller = transcript.read_with(cx, |transcript, _| transcript.scroller());
    let scale = 3.;
    cx.simulate_window_scale_factor_change(window.into(), scale);
    let sources: Vec<_> = (0..10)
        .map(|n| {
            CHAT_FUNNEL
                .trim_end()
                .replace("漏斗算法示意图", &format!("Funnel {n}"))
        })
        .collect();
    let mut markdown = String::new();
    let scopes: Vec<_> = sources
        .iter()
        .map(|source| {
            let scope = ("svg-fence", markdown.len());
            markdown.push_str(&svg_reply(source));
            // Enough separation that only one diagram overlaps the viewport, even
            // before its initial loading label has expanded to the image size.
            markdown.push_str("\n\n");
            markdown.push_str(&"Between diagrams.\n\n".repeat(24));
            scope
        })
        .collect();
    controller.update(cx, |controller, cx| {
        controller
            .active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![TranscriptItem::Message(Message::assistant(markdown))]);
        cx.notify();
    });
    // Finish the restored row projection before selecting an in-row position.
    render_svg_reply(window, cx);
    transcript.update(cx, |transcript, cx| transcript.jump_to_beginning(cx));
    render_svg_reply(window, cx);
    let mut first_bounds = None;
    interact(window, cx, |window, cx| {
        let first = window
            .within(scopes[0])
            .try_find("svg-preview")
            .unwrap_or_else(|| panic!("first diagram not rendered: {:?}", svg_cache_counts(cx)));
        assert!(first.visible());
        first_bounds = Some(first.bounds());
        assert_eq!(svg_cache_counts(cx), (1, 1, 0));
    });
    let first_bounds = first_bounds.unwrap();

    for (n, &scope) in scopes[1..4].iter().enumerate() {
        interact(window, cx, |window, cx| {
            let offset_in_item =
                window.find(scope).bounds().top() - window.find(scopes[0]).bounds().top();
            scroller.update(cx, |list, cx| {
                assert!(list.scroll_to_offset(
                    ListOffset {
                        item_ix: 0,
                        offset_in_item
                    },
                    cx
                ));
            });
        });
        render_svg_reply(window, cx);
        interact(window, cx, |window, cx| {
            let preview = window
                .within(scope)
                .try_find("svg-preview")
                .expect("scroll to next diagram");
            assert!(preview.visible());
            let first = window
                .within(scopes[0])
                .try_find("svg-preview")
                .expect("offscreen diagram keeps its slot");
            assert!(!first.visible());
            assert_eq!(first.bounds().size, first_bounds.size);
            assert_eq!(svg_cache_counts(cx), (2, 2, 0), "viewport {}", n + 1);
        });
    }

    // The first bitmap is no longer in the LRU or held by the laid-out row.
    // Hold its replacement job and check the reserved slot before it finishes.
    let start = cx.update(|cx| defer_svg_raster(&sources[0], scale, cx));
    transcript.update(cx, |transcript, cx| transcript.jump_to_beginning(cx));
    render_svg_reply(window, cx);
    interact(window, cx, |window, cx| {
        let first = window.within(scopes[0]).find("svg-preview");
        assert!(first.visible());
        assert_eq!(first.bounds(), first_bounds);
        assert_eq!(svg_cache_counts(cx), (2, 2, 1));
    });
    cx.update(start);
    render_svg_reply(window, cx);
    interact(window, cx, |window, cx| {
        assert_eq!(
            window.within(scopes[0]).find("svg-preview").bounds(),
            first_bounds
        );
        assert_eq!(svg_cache_counts(cx), (2, 2, 0));
    });
}

#[gpui_kit::test]
fn svg_capacity_waiters_finish_when_any_slot_opens(cx: &mut TestAppContext) {
    use super::markdown_preview::diagram_rasters::{defer_svg_raster, svg_cache_counts};
    use zevria_transcript::transcript::TranscriptItem;

    let (window, _, controller, _) = setup_at_size(cx, 1240., 1060.);
    let sources: Vec<_> = (0..6).map(|n| format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="140" height="40"><title>Diagram {n}</title><rect width="140" height="40"/></svg>"#,
    )).collect();
    let mut jobs: Vec<_> = cx.update(|cx| {
        sources[..4]
            .iter()
            .map(|source| Some(defer_svg_raster(source, 2., cx)))
            .collect()
    });
    let mut markdown = String::new();
    let scopes: Vec<_> = sources
        .iter()
        .map(|source| {
            let scope = ("svg-fence", markdown.len());
            markdown.push_str(&svg_reply(source));
            markdown.push_str("\n\n");
            scope
        })
        .collect();
    controller.update(cx, |controller, cx| {
        controller
            .active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![TranscriptItem::Message(Message::assistant(markdown))]);
        cx.notify();
    });
    render_svg_reply(window, cx);
    interact(window, cx, |window, cx| {
        assert_eq!(window.find_all("svg-rendering").len(), 6);
        assert_eq!(svg_cache_counts(cx), (0, 0, 4));
    });

    // Job 2 (not the first reservation) frees a slot. Both overflow previews
    // must get their own results while the three unrelated jobs are still held.
    cx.update(jobs[2].take().unwrap());
    cx.run_until_parked();
    interact(window, cx, |window, cx| {
        for n in [0, 1, 3] {
            assert!(window.within(scopes[n]).find("svg-rendering").visible());
        }
        for n in [2, 4, 5] {
            let preview = window.within(scopes[n]).find("svg-preview");
            assert!(preview.visible());
            assert_eq!(preview.label(), Some(format!("Diagram {n}").as_str()));
        }
        assert_eq!(svg_cache_counts(cx), (3, 3, 3));
    });
    for n in [3, 0, 1] {
        cx.update(jobs[n].take().unwrap());
        cx.run_until_parked();
    }
    interact(window, cx, |window, cx| {
        assert!(window.try_find("svg-rendering").is_none());
        assert_eq!(window.find_all("svg-preview").len(), 6);
        assert_eq!(svg_cache_counts(cx), (6, 6, 0));
    });
}

#[gpui_kit::test]
fn live_chat_svg_waits_for_a_real_fence_and_settles_without_text_changes(cx: &mut TestAppContext) {
    use zevria_content::AssistantStreamSnapshot;
    use zevria_session_api::SessionStreamState;

    let (window, view, controller, _) = setup_at_size(cx, 1240., 1100.);
    let turn_id = TurnId::new(22);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Build,
            message: Message::user("Draw the funnel"),
            file_selections: Default::default(),
            references: vec![],
        }),
        cx,
    );
    event(
        &controller,
        E::Turn(TurnEvent::ModelCallStarted { turn_id, call: 1 }),
        cx,
    );
    let stream = |text: &str, cx: &mut TestAppContext| {
        event(
            &controller,
            SessionStreamState::new(
                turn_id,
                AssistantStreamSnapshot {
                    message: Some(Message::assistant(text)),
                    attempt: None,
                },
            ),
            cx,
        );
    };
    for text in [
        "```svg\n<svg".to_owned(),
        format!("```svg\n{}\n``", CHAT_FUNNEL.trim_end()),
    ] {
        stream(&text, cx);
        render_svg_reply(window, cx);
        interact(window, cx, |window, _| {
            assert!(window.find("svg-receiving").visible());
            assert!(window.try_find("svg-rendering").is_none());
            assert!(window.try_find("svg-source").is_none());
            assert!(window.try_find("svg-preview").is_none());
        });
    }
    let closed = svg_reply(CHAT_FUNNEL);
    let start_raster = cx.update(|cx| {
        super::markdown_preview::diagram_rasters::defer_svg_raster(CHAT_FUNNEL.trim_end(), 2., cx)
    });
    stream(&closed, cx);
    render_svg_reply(window, cx);
    interact(window, cx, |window, cx| {
        assert!(window.find("svg-rendering").visible());
        window.click("svg-mode", cx);
    });
    cx.update(start_raster);
    render_svg_reply(window, cx);
    interact(window, cx, |window, cx| {
        assert!(window.find("svg-source").visible());
        assert!(window.try_find("svg-preview").is_none());
        window.click("svg-mode", cx);
    });
    interact(window, cx, |window, _| {
        assert!(window.find("svg-preview").visible())
    });
    assert!(view.read_with(cx, |view, cx| {
        view.transcript.read(cx).test_data(cx).iter().any(|row| {
            matches!(row.data.kind, crate::timeline::BlockKind::Prose { .. })
                && row.phase == crate::disclosure::Phase::Live
        })
    }));
    let incomplete = "<svg\n  <path";
    let updated = format!("{closed}\n\nNext sketch:\n\n```svg\n{incomplete}");
    stream(&updated, cx);
    render_svg_reply(window, cx);
    interact(window, cx, |window, _| {
        assert!(window.find("svg-preview").visible());
        assert!(window.find("svg-receiving").visible());
    });
    event(&controller, E::Turn(TurnEvent::Cancelled { turn_id }), cx);
    render_svg_reply(window, cx);
    interact(window, cx, |window, cx| {
        assert!(window.try_find("svg-receiving").is_none());
        assert!(window.find("svg-source").visible());
        assert!(window.find("svg-unavailable").visible());
        window
            .within(("svg-fence", updated.find("```svg\n<svg\n").unwrap()))
            .click("copy-svg", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(incomplete)
        );
    });
}

#[gpui_kit::test]
fn chat_svg_is_scoped_to_svg_fences_and_available_in_side_chat(cx: &mut TestAppContext) {
    use zevria_foundation::SideChatId;
    use zevria_session_api::SideChatEvent;
    use zevria_transcript::transcript::TranscriptItem;

    let (window, _, controller, _) = setup_at_size(cx, 1240., 1250.);
    let untagged = r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1"/></svg>"#;
    let markdown =
        format!("```xml\n{untagged}\n```\n\n```html\n{untagged}\n```\n\n```\n{untagged}\n```");
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![TranscriptItem::Message(Message::assistant(markdown))]);
        cx.notify();
    });
    let id = SideChatId::random();
    let turn_id = TurnId::new(1);
    event(
        &controller,
        side_chats::created(id, "svg side chat".into(), true),
        cx,
    );
    let side_turn = |turn| {
        E::SideChat(SideChatEvent::Session {
            id,
            event: Box::new(E::Turn(turn)),
        })
    };
    event(
        &controller,
        side_turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Build,
            message: Message::user("Show the SVG"),
            file_selections: Default::default(),
            references: vec![],
        }),
        cx,
    );
    event(
        &controller,
        side_turn(TurnEvent::Completed {
            turn_id,
            message: Message::assistant(svg_reply(CHAT_FUNNEL)),
            attempt_id: None,
        }),
        cx,
    );
    render_svg_reply(window, cx);
    interact(window, cx, |window, cx| {
        assert_eq!(window.find_all("svg-preview").len(), 1);
        assert_eq!(window.find_all("code-block-header").len(), 3);
        let mut side = window.within("side-chat-panel");
        assert!(side.find("svg-preview").visible());
        side.click("svg-mode", cx);
    });
    interact(window, cx, |window, cx| {
        let mut side = window.within("side-chat-panel");
        assert!(side.find("svg-source").visible());
        assert!(side.try_find("svg-preview").is_none());
        side.click("copy-svg", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(CHAT_FUNNEL.trim_end())
        );
    });
}

#[gpui_kit::test]
fn chat_svg_completion_keeps_the_reader_above_the_tail(cx: &mut TestAppContext) {
    use zevria_transcript::transcript::TranscriptItem;

    let (window, view, controller, _) = setup(cx);
    let transcript = view.read_with(cx, |view, _| view.transcript.clone());
    let start_raster = cx.update(|cx| {
        super::markdown_preview::diagram_rasters::defer_svg_raster(CHAT_FUNNEL.trim_end(), 2., cx)
    });
    controller.update(cx, |c, cx| {
        let mut history: Vec<_> = (0..40)
            .map(|i| TranscriptItem::Message(Message::user(format!("Earlier prompt {i}"))))
            .collect();
        history.push(TranscriptItem::Message(Message::assistant(svg_reply(
            CHAT_FUNNEL,
        ))));
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(history);
        cx.notify();
    });
    cx.run_until_parked();
    transcript.update(cx, |transcript, cx| transcript.jump_to_latest(cx));
    render_svg_reply(window, cx);
    interact(window, cx, |window, _| {
        assert!(window.find("svg-rendering").visible());
    });
    transcript.update(cx, |transcript, cx| transcript.jump_to_beginning(cx));
    let early = |window: &NativeWindow| {
        test_support::texts(window)
            .into_iter()
            .find(|text| text.text() == "Earlier prompt 0" && text.visible())
            .expect("earlier row visible")
            .bounds()
    };
    let mut before = None;
    interact(window, cx, |window, _| before = Some(early(window)));
    cx.update(start_raster);
    render_svg_reply(window, cx);
    interact(window, cx, |window, _| {
        assert_eq!(Some(early(window)), before);
        assert!(
            window
                .try_find("svg-preview")
                .is_none_or(|preview| !preview.visible())
        );
    });
}

#[gpui_kit::test]
fn chat_svg_fallback_is_readable_and_copyable(cx: &mut TestAppContext) {
    use zevria_transcript::transcript::TranscriptItem;

    let (window, _, controller, _) = setup(cx);
    let source = r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="external.png"/></svg>"#;
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![TranscriptItem::Message(Message::assistant(
                svg_reply(source),
            ))]);
        cx.notify();
    });
    cx.run_until_parked();
    render_svg_reply(window, cx);
    interact(window, cx, |window, cx| {
        assert!(window.try_find("svg-preview").is_none());
        assert!(window.find("svg-source").visible());
        assert!(window.find("svg-unavailable").visible());
        window.click("copy-svg", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(source)
        );
    });
}

fn ask_multi_select_with_previews(controller: &Entity<SessionController>, cx: &mut TestAppContext) {
    let turn_id = TurnId::new(21);
    event(
        controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Plan,
            message: Message::user("Plan validation"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    event(
        controller,
        E::Question(QuestionEvent::Asked {
            turn_id,
            request: QuestionRequest {
                id: QuestionRequestId::new("targets"),
                source_label: None,
                dismissible: true,
                questions: vec![QuestionPrompt {
                    id: "targets".into(),
                    header: "Targets".into(),
                    question: "Which crates should we validate?".into(),
                    kind: QuestionPromptKind::MultiSelect {
                        min_selections: Some(1),
                        max_selections: None,
                        allow_other: true,
                    },
                    options: vec![
                        QuestionOption {
                            label: "Core".into(),
                            description: "Validate shared behavior.".into(),
                            detail: Some("```rust\nfn validate_core() {}\n```".into()),
                        },
                        QuestionOption {
                            label: "TUI".into(),
                            description: "Validate the terminal layout.".into(),
                            detail: Some("```rust\nfn validate_tui() {}\n```".into()),
                        },
                    ],
                    required: true,
                    default: None,
                }],
            },
        }),
        cx,
    );
}

#[gpui_kit::test]
fn thought_question_and_plan_code_blocks_reserve_header_clearance_and_copy(
    cx: &mut TestAppContext,
) {
    use zevria_foundation::message::{AssistantContent, AssistantMessage, Reasoning};
    use zevria_transcript::transcript::TranscriptItem;

    let (window, _, controller, _) = setup(cx);
    const THOUGHT: &str = "let remaining = pending.len();";
    controller.update(cx, |c, cx| {
        c.active_mut()
            .unwrap()
            .model
            .root
            .conversation
            .restore(vec![
                TranscriptItem::Message(Message::user("How should we count pending work?")),
                TranscriptItem::Message(Message::Assistant(AssistantMessage::new(vec![
                    AssistantContent::Reasoning(Reasoning::new(format!("```rust\n{THOUGHT}\n```"))),
                ]))),
                TranscriptItem::Message(Message::assistant("Use the pending list.")),
            ]);
        cx.notify();
    });
    cx.run_until_parked();
    interact(window, cx, |window, cx| {
        window.within("thought").click("block-disclosure", cx);
    });
    interact(window, cx, |window, cx| {
        let (scope, _) = assert_code_block_clearance(window, "thought", THOUGHT, Some("rust"));
        assert_code_copy(window, cx, "thought", scope, THOUGHT);
    });

    // The question dock and Plan review are independent surfaces.
    let (window, _, controller, _) = setup(cx);
    ask_multi_select_with_previews(&controller, cx);
    interact(window, cx, |window, cx| {
        let preview = ("question-preview-pane", 0usize);
        let code = "fn validate_core() {}";
        let (scope, _) = assert_code_block_clearance(window, preview, code, Some("rust"));
        assert_code_copy(window, cx, preview, scope, code);
    });
    assert!(controller.read_with(cx, |c, _| {
        let form = c
            .active()
            .unwrap()
            .model
            .controls
            .question
            .as_ref()
            .unwrap();
        form.answers[0].selected.is_empty()
    }));

    let (window, _, controller, _) = setup(cx);
    const PLAN: &str = "fn validate_plan() {}";
    event(
        &controller,
        E::Plan(PlanEvent::StateChanged {
            state: Box::new(PlanWorkflowState::Ready {
                artifact: PlanArtifact {
                    version: PlanVersion {
                        id: PlanId::new(),
                        revision: 1,
                    },
                    title: "Validation plan".into(),
                    markdown: format!("```rust\n{PLAN}\n```"),
                    source_turn_id: TurnId::new(1),
                },
            }),
        }),
        cx,
    );
    interact(window, cx, |window, cx| {
        let (scope, _) = assert_code_block_clearance(window, "plan-review", PLAN, Some("rust"));
        assert_code_copy(window, cx, "plan-review", scope, PLAN);
    });
}

#[gpui_kit::test]
fn preview_button_changes_markdown_without_toggling_multi_select_then_send_returns_array(
    cx: &mut TestAppContext,
) {
    let (window, _, controller, mut receiver) = setup(cx);
    ask_multi_select_with_previews(&controller, cx);
    let preview = ("question-preview-pane", 0usize);
    let core = ("question-option", 0usize);
    let tui = ("question-option", 1usize);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(preview).visible());
        assert_eq!(window.find(core).role(), Some(gpui_kit::Role::CheckBox));
        assert_eq!(window.find(tui).role(), Some(gpui_kit::Role::CheckBox));
        window.click(("question-preview-option", 1usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        controller.read_with(cx, |c, _| {
            let form = c
                .active()
                .unwrap()
                .model
                .controls
                .question
                .as_ref()
                .unwrap();
            (form.preview(0), form.answers[0].selected.clone())
        }),
        (Some(1), vec![])
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("copy-code", cx);
        assert_copy_label(&window.find("copy-code"), "Copied code");
        assert!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .is_some_and(|text| text.contains("fn validate_tui()"))
        );
        window.click(core, cx);
        window.render_frame(cx);
        window.click(tui, cx);
        window.render_frame(cx);
        assert!(window.try_find(("question-note", 0usize)).is_none());
        window.click("answer-question", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let SessionCommand::Control(ControlCommand::AnswerQuestion {
        request_id,
        response,
        ..
    }) = receiver.try_recv().unwrap()
    else {
        panic!("expected the batch answer");
    };
    assert_eq!(request_id.as_str(), "targets");
    assert_eq!(
        serde_json::to_value(response).unwrap(),
        serde_json::json!({
            "status": "answered", "answers": [{"id": "targets", "answer": ["Core", "TUI"]}]
        })
    );
}

#[gpui_kit::test]
fn question_preview_is_beside_choices_at_1240_and_below_at_720(cx: &mut TestAppContext) {
    for (width, compact) in [(1240., false), (720., true)] {
        let (window, view, controller, _) = setup_at_size(cx, width, 840.);
        ask_multi_select_with_previews(&controller, cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(view.read(cx).compact, compact);
            let pane = window.find(("question-preview-pane", 0usize)).bounds();
            let core = window.find(("question-option", 0usize)).bounds();
            let other = window.find(("question-other", 0usize)).bounds();
            assert!(pane.size.width > px(0.));
            assert!(pane.size.height > px(0.));
            if compact {
                assert!(pane.top() >= other.bottom(), "{pane:?} vs {other:?}");
            } else {
                assert!(
                    pane.left() >= core.right() && pane.top() < other.bottom(),
                    "{pane:?} vs {core:?}"
                );
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn radio_question_options_other_and_optional_skip_keep_the_authoritative_form(
    cx: &mut TestAppContext,
) {
    let (window, _, controller, _) = setup(cx);
    let turn_id = TurnId::new(20);
    event(
        &controller,
        E::Turn(TurnEvent::Started {
            turn_id,
            mode: SessionMode::Build,
            message: Message::user("choose"),
            file_selections: Default::default(),
            references: Vec::new(),
        }),
        cx,
    );
    event(
        &controller,
        E::Question(QuestionEvent::Asked {
            turn_id,
            request: QuestionRequest {
                id: QuestionRequestId::new("choice"),
                source_label: Some("Explore".into()),
                dismissible: true,
                questions: vec![QuestionPrompt {
                    id: "style".into(),
                    header: "Style".into(),
                    question: "Which style?".into(),
                    kind: QuestionPromptKind::SingleSelect {
                        allow_other: true,
                        allow_note: false,
                    },
                    options: vec![zevria_foundation::QuestionOption {
                        label: "Gutter".into(),
                        description: "Compact log rows".into(),
                        detail: None,
                    }],
                    required: false,
                    default: None,
                }],
            },
        }),
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("question-option", 0usize)).role(),
            Some(gpui_kit::Role::RadioButton)
        );
        window.click(("question-option", 0usize), cx);
    })
    .unwrap();
    assert_eq!(
        controller.read_with(cx, |c, _| c
            .active()
            .unwrap()
            .model
            .controls
            .question
            .as_ref()
            .unwrap()
            .answers[0]
            .selected
            .clone()),
        vec![0]
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("question-note", 0usize)).is_none(),
            "worker forms must not offer notes"
        );
        window.click(("question-other", 0usize), cx)
    })
    .unwrap();
    assert!(controller.read_with(cx, |c, _| {
        c.active()
            .unwrap()
            .model
            .controls
            .question
            .as_ref()
            .unwrap()
            .answers[0]
            .other
    }));
    cx.update_window(window.into(), |_, window, cx| {
        window.click(("question-skip", 0usize), cx)
    })
    .unwrap();
    assert!(controller.read_with(cx, |c, _| {
        c.active()
            .unwrap()
            .model
            .controls
            .question
            .as_ref()
            .unwrap()
            .answers[0]
            .skip
    }));
}
