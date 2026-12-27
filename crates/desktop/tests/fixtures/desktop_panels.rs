//! Event-only inputs for the native desktop handoff comparison. Nothing here runs a tool.
use gpui_kit::{App, Context, Entity};
use serde_json::json;
use std::time::{Duration, SystemTime};
use zevria_content::AssistantStreamSnapshot;
use zevria_desktop::controller::SessionController;
use zevria_foundation::message::{
    AssistantContent, AssistantMessage, CallId, Message, Reasoning, ToolCall, ToolFunction,
    ToolName,
};
use zevria_foundation::{
    CommandJobId, CommandJobMode, CommandJobSnapshot, CommandJobStatus, CommandJobView, FileChange,
    FileChangeOutput, ModelProfileRef, ModelRole, ReasoningLevel, SessionMode, SideChatDescriptor,
    SideChatId, SideChatStatus, SubtaskDescriptor, SubtaskId, SubtaskKind, SubtaskStatus,
    ToolCallOutcome, ToolResultDetail, ToolResultMetadata, TurnId,
};
use zevria_model::{ContextTokenSnapshot, ContextTokenSource, TokenUsage};
use zevria_session_api::{
    CommandControlAction, CommandControlResult, ControlCommand, JobEvent, SessionCommand,
    SessionEvent as E, SessionStreamBatch, SessionStreamState, SessionUpdate, SideChatEvent,
    SubtaskEvent, TurnEvent,
};

const TITLE: &str = "Preserve note titles on reopen.";
const RESTORE: &str = "crates/fieldnote/src/restore.rs";
const REGRESSION: &str = "crates/fieldnote/tests/reopen_roundtrip.rs";
const TEST_TITLE: &str = "cargo test -p fieldnote restored_note_keeps_title";
const TEST_REOPEN: &str = "cargo test -p fieldnote --test reopen_roundtrip";
const QUOTE: &str = "keeps ‘Untitled’ as the fallback for a blank one.";
pub(super) const CHILD: &str = "reopen-regression";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PanelScene {
    BuildRunning,
    SideChat,
    Jobs,
    Subtasks,
}
impl PanelScene {
    pub(super) const ALL: [Self; 4] = [
        Self::BuildRunning,
        Self::SideChat,
        Self::Jobs,
        Self::Subtasks,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::BuildRunning => "fieldnote-build-running",
            Self::SideChat => "fieldnote-side-chat",
            Self::Jobs => "fieldnote-jobs",
            Self::Subtasks => "fieldnote-subtasks",
        }
    }
}

pub(super) fn history(c: &mut SessionController) {
    c.active_mut().unwrap().workspace = zevria_foundation::runtime_paths::home_dir()
        .unwrap()
        .join("Projects/fieldnote");
    c.sessions = [
        ("Export dialog", 7200),
        ("Footnote spacing", 86400),
        ("Thumbnail cache", 345600),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (title, age))| zevria_host::sessions::SessionSummary {
        id: format!("fieldnote-{i}"),
        path: format!("/tmp/fieldnote-{i}.jsonl").into(),
        preview: Some(title.into()),
        modified: SystemTime::now() - Duration::from_secs(age),
    })
    .collect();
}

pub(super) fn seed(
    scene: PanelScene,
    c: &mut SessionController,
    cx: &mut Context<SessionController>,
) -> Vec<CommandJobSnapshot> {
    let turn = TurnId::new(8);
    start(turn, TITLE, |event| c.fixture_event(event, cx));
    usage(turn, ModelRole::Build, |event| c.fixture_event(event, cx));
    thought(
        turn,
        "Check the restore path before changing any defaults.",
        |event| c.fixture_event(event, cx),
    );
    let mut emit = |event| c.fixture_event(event, cx);
    call(
        turn,
        "title-failed",
        "command",
        json!({"command": TEST_TITLE}),
        &mut emit,
    );
    result(
        turn,
        "title-failed",
        "command",
        "exit_code: 101\nduration: 0.8s\n<stderr>\ntest restored_note_keeps_title ... FAILED\nleft: \"Untitled\"; right: \"Trail notes\"\n</stderr>",
        ToolCallOutcome::Error,
        None,
        &mut emit,
    );
    intermediate(
        turn,
        Message::assistant(format!(
            "The restore path overwrote saved titles. The change below preserves the saved title and {QUOTE}"
        )),
        &mut emit,
    );
    edit(
        turn,
        "restore-edit",
        RESTORE,
        "@@ -40,4 +40,6 @@\n let body = saved.body;\n-let title = \"Untitled\".to_owned();\n+let title = saved.title\n+    .filter(|value| !value.trim().is_empty())\n+    .unwrap_or_else(|| \"Untitled\".to_owned());\n Note { title, body }\n }",
        &mut emit,
    );
    let mut jobs = Vec::new();
    if scene == PanelScene::Jobs {
        call(
            turn,
            "reopen",
            "command",
            json!({"command": TEST_REOPEN, "background": true}),
            &mut emit,
        );
        jobs.extend([
            job(
                "job-5",
                None,
                TEST_TITLE,
                CommandJobMode::Background,
                57,
                Some((101, 800)),
            ),
            job(
                "job-6",
                None,
                "git diff --check",
                CommandJobMode::Background,
                34,
                Some((0, 100)),
            ),
            job(
                "job-7",
                Some("reopen"),
                TEST_REOPEN,
                CommandJobMode::Background,
                24,
                None,
            ),
        ]);
        let running = jobs.last_mut().unwrap();
        running.stdout_bytes = STDOUT.len();
        running.stderr_bytes = STDERR.len();
        for job in &jobs {
            emit(E::Job(JobEvent::Updated {
                job: Box::new(job.clone()),
            }));
        }
        result(
            turn,
            "reopen",
            "command",
            "Command started in the background.",
            ToolCallOutcome::Success,
            None,
            &mut emit,
        );
        emit(E::Turn(TurnEvent::ModelCallStarted {
            turn_id: turn,
            call: 2,
        }));
    } else {
        call(
            turn,
            "title-retry",
            "command",
            json!({"command": TEST_TITLE}),
            &mut emit,
        );
        emit(E::Job(JobEvent::Updated {
            job: Box::new(job(
                "title-live",
                Some("title-retry"),
                TEST_TITLE,
                CommandJobMode::Foreground,
                8,
                None,
            )),
        }));
    }
    match scene {
        PanelScene::SideChat => side_chats(c, cx),
        PanelScene::Subtasks => subtasks(turn, c, cx),
        PanelScene::Jobs => c.fixture_event(thinking(turn, "Wait for the round-trip tests."), cx),
        PanelScene::BuildRunning => {}
    }
    jobs
}

const STDOUT: &str = "running 4 tests\ntest preserved_title ... ok\ntest whitespace_title ... ok\ntest blank_title_uses_fallback ... ok\ntest reopens_saved_note ...\n";
const STDERR: &str = "   Compiling fieldnote v0.4.0\n    Finished `test` profile in 1.24s\n     Running tests/reopen_roundtrip.rs\n";

pub(super) fn respond_to_inspect(
    controller: &Entity<SessionController>,
    jobs: &[CommandJobSnapshot],
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<SessionCommand>,
    cx: &mut App,
) -> anyhow::Result<()> {
    controller.update(cx, |c, cx| {
        for expected in [None, Some("job-7")] {
            let SessionCommand::Control(ControlCommand::Command(request)) = receiver.try_recv()?
            else {
                anyhow::bail!("expected a job inspector request");
            };
            let CommandControlAction::Inspect { id } = request.action else {
                anyhow::bail!("expected a job inspection, not a process action");
            };
            assert_eq!(id.as_ref().map(ToString::to_string).as_deref(), expected);
            let views = jobs
                .iter()
                .filter(|job| id.as_ref().is_none_or(|id| id == &job.id))
                .map(|snapshot| CommandJobView {
                    snapshot: snapshot.clone(),
                    stdout_tail: id.as_ref().map_or_else(String::new, |_| STDOUT.into()),
                    stderr_tail: id.as_ref().map_or_else(String::new, |_| STDERR.into()),
                })
                .collect();
            c.fixture_event(
                E::Job(JobEvent::ControlResult {
                    request_id: request.request_id,
                    result: Box::new(CommandControlResult::Inspected(views)),
                }),
                cx,
            );
        }
        Ok(())
    })
}

fn profile() -> ModelProfileRef {
    ModelProfileRef::new("demo", "build")
}

fn usage(turn_id: TurnId, model_role: ModelRole, mut emit: impl FnMut(E)) {
    let profile = profile();
    emit(E::Turn(TurnEvent::UsageUpdated {
        turn_id,
        profile: profile.clone(),
        model_role,
        input_token_limit: 100_000,
        context_window_tokens: 128_000,
        usage: TokenUsage {
            input_tokens: 12_000,
            cached_tokens: 9_960,
            output_tokens: 1_100,
            total_tokens: 13_100,
        },
    }));
    emit(E::Turn(TurnEvent::ContextUsageUpdated {
        turn_id,
        snapshot: Box::new(ContextTokenSnapshot {
            profile,
            model_role,
            projected_input_tokens: Some(15_360),
            known_input_tokens: 15_360,
            unresolved_media: Default::default(),
            source: ContextTokenSource::UsagePlusDelta,
            automatic_trigger: 80_000,
            input_token_limit: 100_000,
            context_window_tokens: 128_000,
        }),
    }));
}

fn side_chats(c: &mut SessionController, cx: &mut Context<SessionController>) {
    let active =
        serde_json::from_str::<SideChatId>("\"52b8a180-5696-43cb-9db0-e3e2c401f4b7\"").unwrap();
    let idle =
        serde_json::from_str::<SideChatId>("\"0d1be55b-1c48-4e07-9037-0e8d56993d1d\"").unwrap();
    for (id, title, quote) in [
        (idle, "Regression scope", None),
        (active, "Whitespace policy", Some(QUOTE)),
    ] {
        c.fixture_event(
            E::SideChat(SideChatEvent::Created {
                request_id: format!("fieldnote-{id}"),
                descriptor: Box::new(SideChatDescriptor {
                    id,
                    short_id: id.short(),
                    title: title.into(),
                    forked_mode: SessionMode::Build,
                    forked_profile: profile(),
                    forked_reasoning: ReasoningLevel::Medium,
                    forked_service_tier: None,
                    inherited_turn_count: 2,
                    turn_count: 0,
                    status: SideChatStatus::Idle,
                }),
                quoted_excerpt: quote.map(str::to_owned),
                awaiting_initial_turn: false,
            }),
            cx,
        );
        if id == idle {
            // Retain a real completed branch, not an unused tab that the
            // controller correctly discards on switching away.
            let turn = TurnId::new(1);
            let mut emit = |event| {
                c.fixture_event(
                    E::SideChat(SideChatEvent::Session {
                        id,
                        event: Box::new(event),
                    }),
                    cx,
                )
            };
            start(
                turn,
                "Which regression should cover the reopen path?",
                &mut emit,
            );
            emit(E::Turn(TurnEvent::Completed {
                turn_id: turn,
                attempt_id: None,
                message: Message::assistant("Use the round-trip fixture."),
            }));
        }
    }
    let mut emit = |event| {
        c.fixture_event(
            E::SideChat(SideChatEvent::Session {
                id: active,
                event: Box::new(event),
            }),
            cx,
        )
    };
    let first = TurnId::new(1);
    start(first, "Do nonblank titles keep their spaces?", &mut emit);
    thought(first, "Check what the filter returns.", &mut emit);
    read(first, "branch-read", RESTORE, &mut emit);
    emit(E::Turn(TurnEvent::Completed {
        turn_id: first,
        attempt_id: None,
        message: Message::assistant(
            "Yes. The blank check uses `trim()`, but it returns the original saved title.",
        ),
    }));
    start(
        TurnId::new(2),
        "Should the test cover whitespace-only titles?",
        &mut emit,
    );
    c.fixture_event(
        E::SideChat(SideChatEvent::Status {
            id: active,
            status: SideChatStatus::Running,
        }),
        cx,
    );
    c.select_side_chat(active, cx);
    c.fixture_event(
        SessionUpdate::Streams(SessionStreamBatch {
            side_chats: [(
                active,
                thinking(TurnId::new(2), "Check the blank-title case."),
            )]
            .into(),
            ..Default::default()
        }),
        cx,
    );
    assert_eq!(c.active().unwrap().model.side_chats.len(), 2);
}

fn thinking(turn: TurnId, text: &str) -> SessionStreamState {
    SessionStreamState::new(
        turn,
        AssistantStreamSnapshot {
            message: Some(Message::Assistant(AssistantMessage::new(vec![
                AssistantContent::Reasoning(Reasoning::new(text)),
            ]))),
            attempt: None,
        },
    )
}

fn subtasks(parent_turn: TurnId, c: &mut SessionController, cx: &mut Context<SessionController>) {
    for (id, kind, title, status, workspace) in [
        (
            "restore",
            SubtaskKind::Explore,
            "Trace restore fallbacks",
            SubtaskStatus::Completed,
            "fieldnote",
        ),
        (
            CHILD,
            SubtaskKind::Build,
            "Add reopen regression",
            SubtaskStatus::Running,
            "fieldnote/reopen-regression",
        ),
        (
            "whitespace",
            SubtaskKind::Build,
            "Check whitespace cases",
            SubtaskStatus::Cancelled,
            "fieldnote/whitespace-cases",
        ),
    ] {
        let id = SubtaskId::new(id);
        c.fixture_event(
            E::Subtask(SubtaskEvent::Launched {
                turn_id: parent_turn,
                call_id: format!("call-{id}"),
                entry_index: 0,
                descriptor: Box::new(SubtaskDescriptor {
                    id: id.clone(),
                    parent_session_id: "fieldnote".into(),
                    title: title.into(),
                    kind,
                    workspace: Some(workspace.into()),
                    status: SubtaskStatus::Starting,
                }),
            }),
            cx,
        );
        c.fixture_event(
            E::Subtask(SubtaskEvent::Status {
                turn_id: parent_turn,
                id,
                status,
            }),
            cx,
        );
    }
    let id = SubtaskId::new(CHILD);
    let turn = TurnId::new(1);
    let mut emit = |event| {
        c.fixture_event(
            E::Subtask(SubtaskEvent::Session {
                id: id.clone(),
                event: Box::new(event),
            }),
            cx,
        )
    };
    start(
        turn,
        "Add a regression test for saved titles after reopening a note.",
        &mut emit,
    );
    usage(turn, ModelRole::Builder, &mut emit);
    thought(
        turn,
        "Exercise the real reopen path with a non-default title.",
        &mut emit,
    );
    read(turn, "child-read", REGRESSION, &mut emit);
    intermediate(
        turn,
        Message::assistant(
            "I’ll reuse the round-trip fixture so the test checks serialization and reopening together.",
        ),
        &mut emit,
    );
    edit(
        turn,
        "child-edit",
        REGRESSION,
        "@@ -42,3 +42,7 @@\n #[test]\n fn keeps_title_after_reopen() -> Result<()> {\n+    let saved = persist(titled_note(\"Trail notes\"))?;\n+    let reopened = reopen(&saved)?;\n+    assert_eq!(reopened.title, \"Trail notes\");\n+    Ok(())\n }",
        &mut emit,
    );
    call(
        turn,
        "child-test",
        "command",
        json!({"command": TEST_REOPEN}),
        &mut emit,
    );
    emit(E::Job(JobEvent::Updated {
        job: Box::new(job(
            "child-live",
            Some("child-test"),
            TEST_REOPEN,
            CommandJobMode::Foreground,
            8,
            None,
        )),
    }));
}

fn start(turn_id: TurnId, prompt: &str, mut emit: impl FnMut(E)) {
    emit(E::Turn(TurnEvent::Started {
        turn_id,
        mode: SessionMode::Build,
        message: Message::user(prompt),
        file_selections: Default::default(),
        references: vec![],
    }));
    emit(E::Turn(TurnEvent::ModelCallStarted { turn_id, call: 1 }));
}

fn intermediate(turn_id: TurnId, message: Message, mut emit: impl FnMut(E)) {
    emit(E::Turn(TurnEvent::Intermediate {
        turn_id,
        message,
        attempt_id: None,
    }));
}

fn thought(turn: TurnId, text: &str, emit: impl FnMut(E)) {
    intermediate(
        turn,
        Message::Assistant(AssistantMessage::new(vec![AssistantContent::Reasoning(
            Reasoning::new(text),
        )])),
        emit,
    );
}

fn call(turn: TurnId, id: &str, name: &str, args: serde_json::Value, emit: impl FnMut(E)) {
    let call = ToolCall::new(
        CallId::from_wire(id),
        ToolFunction::new(ToolName::new(name).unwrap(), args),
    );
    intermediate(
        turn,
        Message::Assistant(AssistantMessage::new(vec![AssistantContent::ToolCall(
            call,
        )])),
        emit,
    );
}

fn result(
    turn_id: TurnId,
    id: &str,
    name: &str,
    output: &str,
    outcome: ToolCallOutcome,
    detail: Option<ToolResultDetail>,
    mut emit: impl FnMut(E),
) {
    emit(E::Turn(TurnEvent::ToolResults {
        turn_id,
        message: Message::tool_result(CallId::from_wire(id), ToolName::new(name).unwrap(), output),
        metadata: vec![ToolResultMetadata {
            id: id.into(),
            call_id: None,
            tool_name: name.into(),
            outcome,
            diagnostic: None,
            detail,
        }],
    }));
}

fn edit(turn: TurnId, id: &str, path: &str, patch: &str, mut emit: impl FnMut(E)) {
    call(turn, id, "edit", json!({"file_path": path}), &mut emit);
    result(
        turn,
        id,
        "edit",
        "Updated the file.",
        ToolCallOutcome::Success,
        Some(ToolResultDetail::FileChanges(vec![FileChangeOutput {
            path: path.into(),
            change: FileChange::Update {
                unified_diff: format!("--- a/{path}\n+++ b/{path}\n{patch}\n"),
                move_path: None,
            },
        }])),
        emit,
    );
}

fn read(turn: TurnId, id: &str, path: &str, mut emit: impl FnMut(E)) {
    call(turn, id, "read", json!({"file_path": path}), &mut emit);
    result(
        turn,
        id,
        "read",
        "Read the requested source.",
        ToolCallOutcome::Success,
        None,
        emit,
    );
}

fn job(
    id: &str,
    call_id: Option<&str>,
    command: &str,
    mode: CommandJobMode,
    age_secs: u64,
    exit: Option<(i32, u64)>,
) -> CommandJobSnapshot {
    let started_at = SystemTime::now() - Duration::from_secs(age_secs);
    CommandJobSnapshot {
        id: CommandJobId::new(id),
        call_id: call_id.map(str::to_owned),
        command: command.into(),
        mode,
        started_at,
        status: exit.map_or(CommandJobStatus::Running, |(code, _)| {
            CommandJobStatus::Exited {
                code: Some(code),
                success: code == 0,
                signal: None,
            }
        }),
        finished_at: exit.map(|(_, ms)| started_at + Duration::from_millis(ms)),
        stdout_bytes: 0,
        stderr_bytes: 0,
    }
}
