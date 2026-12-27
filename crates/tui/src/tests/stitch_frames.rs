//! Offline character-cell acceptance scenarios for the terminal design.
use super::*;
use crate::presentation::{
    AcpToolPresentation, ChecklistItem, ChecklistStatus, ConversationEntry, DiagnosticTone,
    PresentationBlock, PresentedChecklist, PresentedDiagnostic, PresentedPlan,
    PresentedPlanContent, PresentedTool, TextFlavor, WebActivityPresentation,
};
use crate::status_icon::StatusIcon;
use crate::theme::{chrome_colors, theme};
use selection_tests::plain_block;
use zevria_session_api::SessionCommand;

fn entry(blocks: Vec<PresentationBlock>) -> HistoryEntry {
    HistoryEntry::Conversation(ConversationEntry {
        header: None,
        references: Vec::new(),
        file_selections: Default::default(),
        blocks,
    })
}

fn block(kind: PresentationBlockKind) -> PresentationBlock {
    let mut block = plain_block(1, PresentationRole::Assistant, "");
    block.kind = kind;
    block
}

fn tool(name: &str, args: serde_json::Value, running: bool) -> PresentationBlock {
    let HistoryEntry::Conversation(mut entry) = HistoryEntry::from_message(
        assistant_message(vec![tool_call("fc_part", Some("part"), name, args)]),
        if running {
            ToolCallStatus::Executing
        } else {
            ToolCallStatus::Finished
        },
    )
    .unwrap() else {
        panic!("tool must project as a conversation block")
    };
    entry.blocks.remove(0)
}

fn diagnostic(label: &str, tone: DiagnosticTone, text: &str) -> PresentationBlock {
    block(PresentationBlockKind::Diagnostic(PresentedDiagnostic {
        label: label.into(),
        text: text.into(),
        tone,
    }))
}

pub(super) fn capture(name: &str, buffer: &ratatui::buffer::Buffer) {
    if std::env::var_os("ZEVRIA_FRAME_CAPTURE").is_some() {
        eprintln!("\n{name} {}×{}", buffer.area.width, buffer.area.height);
        for y in 0..buffer.area.height {
            eprintln!("{}", buffer_row_text(buffer, y).trim_end());
        }
    }
}

#[test]
fn message_parts_have_a_continuous_fill_and_preserve_every_semantic_cell() {
    let code = |text: &str| {
        block(PresentationBlockKind::Text {
            text: text.into(),
            flavor: TextFlavor::Markdown,
            editable: false,
            sources: Vec::new(),
        })
    };
    let acp = |kind: &str, metadata: Option<ToolResultMetadata>| {
        block(PresentationBlockKind::Tool(PresentedTool::Acp(Box::new(
            AcpToolPresentation {
                id: "tool-edit".into(),
                title: "Apply fixture patch".into(),
                kind: kind.into(),
                status: if metadata.is_some() {
                    "completed"
                } else {
                    "failed"
                }
                .into(),
                content: vec!["Fixture diagnostic".into()],
                locations: Vec::new(),
                raw_input: None,
                raw_output: None,
                metadata,
            },
        ))))
    };
    let edit = acp(
        "edit",
        Some(ToolResultMetadata {
            id: "tool-edit".into(),
            call_id: None,
            tool_name: "edit".into(),
            outcome: ToolCallOutcome::Success,
            diagnostic: None,
            detail: Some(ToolResultDetail::FileChanges(vec![FileChangeOutput {
                path: PathBuf::from("src/parser.rs"),
                change: FileChange::Update {
                    unified_diff: "@@ -1,1 +1,1 @@\n-fn f() { old(); }\n+fn f() { new(); }\n"
                        .into(),
                    move_path: None,
                },
            }])),
        }),
    );
    let cases = [
        (
            "plain text",
            plain_block(
                1,
                PresentationRole::User,
                "验证 e\u{301} 👩🏽‍💻 fixture\nuser continuation",
            ),
        ),
        ("Markdown", code("Use **fixture** and `input`.")),
        ("code", code("```rust\nfn fixture() -> u32 { 42 }\n```")),
        (
            "reasoning",
            block(PresentationBlockKind::Reasoning {
                parts: vec!["Compare rows".into(), "Check the fixture".into()],
            }),
        ),
        (
            "image",
            block(PresentationBlockKind::Image {
                image: zevria_content::PromptImage::from_rgba(1, 1, &[255, 8, 0, 255]).unwrap(),
                ordinal: 1,
                editable: false,
            }),
        ),
        (
            "media",
            block(PresentationBlockKind::Placeholder("[document]".into())),
        ),
        (
            "web group",
            block(PresentationBlockKind::WebActivity(
                WebActivityPresentation {
                    members: vec![1, 2],
                    detail: None,
                    outcomes: vec![(StatusIcon::Done, 2)],
                    actions: Vec::new(),
                },
            )),
        ),
        (
            "read image",
            tool(
                zevria_foundation::READ_IMAGE_TOOL_NAME,
                json!({"file_path":"fixture.png"}),
                false,
            ),
        ),
        (
            "command",
            tool(
                zevria_foundation::COMMAND_TOOL_NAME,
                json!({"command":"cargo check --release"}),
                true,
            ),
        ),
        ("edit and diff", edit),
        ("ACP diagnostic", acp("edit", None)),
        (
            "subtask",
            block(PresentationBlockKind::Subtask {
                parent: plain_block(0, PresentationRole::Assistant, "").id,
                entry_index: 0,
                descriptor: child_descriptor("fixture-child", "Inspect the fixture"),
            }),
        ),
        (
            "checklist",
            block(PresentationBlockKind::Plan(PresentedPlan {
                plan_id: None,
                content: PresentedPlanContent::Checklist(PresentedChecklist {
                    label: "task".into(),
                    items: [
                        ("reproduce", ChecklistStatus::Completed),
                        ("fix", ChecklistStatus::InProgress),
                        ("verify", ChecklistStatus::Pending),
                    ]
                    .into_iter()
                    .map(|(text, status)| ChecklistItem {
                        text: text.into(),
                        status,
                        priority: None,
                    })
                    .collect(),
                }),
            })),
        ),
        (
            "plan",
            block(PresentationBlockKind::Plan(PresentedPlan {
                plan_id: None,
                content: PresentedPlanContent::Markdown("# Plan\n\n1. Verify the fixture.".into()),
            })),
        ),
        (
            "info",
            diagnostic("info", DiagnosticTone::Info, "Fixture loaded"),
        ),
        (
            "warning",
            diagnostic("warning", DiagnosticTone::Warning, "Retry scheduled"),
        ),
        (
            "error",
            block(PresentationBlockKind::Error("Provider interrupted".into())),
        ),
    ];
    assert_eq!(cases.len(), 17);
    for (case, part) in cases {
        let mut app = App::new();
        app.seed_history_entry(entry(vec![
            part,
            plain_block(2, PresentationRole::Assistant, "Adjacent block"),
        ]));
        // Inspect Ratatui's completed frame: TestBackend doesn't receive the
        // continuation cells of wide glyphs when drawing the terminal diff.
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let before = terminal
            .draw(|frame| app.render(frame))
            .unwrap()
            .buffer
            .clone();
        let content = conversation_content_area(&before, false);
        let body = app.view_cache().entries()[0].items[0].1;
        assert!(!body.is_empty(), "{case}");
        let rebuilt = (app.view_cache().rebuilds, app.view_cache().block_rebuilds);
        app.select_for_test(cursor(0, 0));
        let after = terminal.draw(|frame| app.render(frame)).unwrap().buffer;
        assert_eq!(
            rebuilt,
            (app.view_cache().rebuilds, app.view_cache().block_rebuilds),
            "{case}"
        );
        let band = content.x - 2..content.right();
        for y in content.y..content.bottom() {
            let active = (body.start()..body.end()).contains(&usize::from(y - content.y));
            for x in 0..before.area.width {
                let old = &before[(x, y)];
                let new = &after[(x, y)];
                assert_eq!(
                    (old.symbol(), old.fg, old.modifier),
                    (new.symbol(), new.fg, new.modifier),
                    "{case} ({x}, {y})"
                );
                assert_eq!(
                    new.bg,
                    if active && band.contains(&x) {
                        SELECTION_BG
                    } else {
                        old.bg
                    },
                    "{case} ({x}, {y})"
                );
            }
        }
        capture(&format!("{case} / unselected"), &before);
        capture(&format!("{case} / selected"), after);
        let copied = app.handle_event(key(KeyCode::Char('y')));
        if let Some(UiAction::Copy { text }) = copied {
            assert!(!text.contains(['▎', '─']), "copy decoration in {case}");
        }
    }
}

fn workspace_frame(views: &mut SessionViews, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| views.render(f)).unwrap();
    terminal.backend().buffer().clone()
}

fn contains(buffer: &ratatui::buffer::Buffer, needle: &str) -> bool {
    (0..buffer.area.height).any(|y| buffer_row_text(buffer, y).contains(needle))
}

#[test]
fn role_heads_and_reasoning_items_keep_their_columns_and_copy() {
    use ratatui::buffer::Buffer;

    let mut root = App::new();
    let now = Instant::now();
    let turn = |event| SessionEvent::Turn(event);
    root.conversation.set_header_time_for_test(9, 5, 59);
    root.apply_test_update_at(
        turn(TurnEvent::Started {
            turn_id: TEST_TURN_ID,
            mode: SessionMode::Build,
            message: Message::user("Find why whitespace-only rows fail."),
            references: Vec::new(),
            file_selections: Default::default(),
        }),
        now,
    );
    root.conversation.set_header_time_for_test(9, 6, 0);
    root.apply_test_update_at(
        turn(TurnEvent::ModelCallStarted {
            turn_id: TEST_TURN_ID,
            call: 1,
        }),
        now,
    );
    let mut views = test_session_views(root);
    let row = |frame: &Buffer, needle: &str| {
        (0..frame.area.height)
            .find(|&y| buffer_row_text(frame, y).contains(needle))
            .unwrap_or_else(|| panic!("row missing: {needle}"))
    };
    let workspace_x = |frame: &Buffer| {
        (0..frame.area.width)
            .find(|&x| frame[(x, 0)].symbol() == "z")
            .unwrap()
    };
    let pending = workspace_frame(&mut views, 120, 36);
    assert!(contains(&pending, "› You · #1 · 09:05"));
    assert!(contains(&pending, "● Assistant · #(1 - 1) · 09:06 · 0s"));
    views.set_visible_header_time_for_test(13, 7);
    let x = workspace_x(&pending);
    assert_eq!(pending[(x, row(&pending, "● Assistant"))].symbol(), "●");

    let reasoning = |parts: &[&str]| {
        AssistantContent::Reasoning(zevria_content::reasoning::summaries(
            parts.iter().map(|part| (*part).into()).collect(),
        ))
    };
    let long = "Compare empty rows against the 中文 fixture, combining e\u{301}, and emoji 👩🏽‍💻.";
    let message = assistant_message(vec![
        reasoning(&[
            "\nTracing the whitespace-only failure\n\n",
            "Checking where the parser trims input",
        ]),
        reasoning(&["Locating the early return"]),
        reasoning(&[long]),
        AssistantContent::text("Trim rows before parsing."),
    ]);
    views.workspace.root.apply_test_update_at(
        SessionStreamState::new(TEST_TURN_ID, message.clone().into()),
        now + Duration::from_secs(1),
    );
    let assert_columns = |frame: &Buffer| {
        let x = workspace_x(frame);
        let user = row(frame, "› You");
        let assistant = row(frame, "● Assistant");
        assert_eq!(frame[(x, user)].symbol(), "›");
        assert_eq!(frame[(x + 2, user + 1)].symbol(), "F");
        assert_eq!(frame[(x, assistant)].symbol(), "●");
        for (offset, needle) in [
            "Tracing the whitespace-only failure",
            "Checking where the parser trims input",
            "Locating the early return",
            "Compare empty rows against",
        ]
        .into_iter()
        .enumerate()
        {
            let y = assistant + 1 + offset as u16;
            assert!(
                buffer_row_text(frame, y).contains(needle),
                "missing compact item: {needle}"
            );
            assert_eq!(frame[(x, y)].symbol(), " ");
            assert_eq!(frame[(x + 2, y)].symbol(), "•");
        }
        let answer = row(frame, "Trim rows before parsing.");
        assert_eq!(frame[(x + 2, answer)].symbol(), "T");
        assert!(!contains(frame, "reasoning"));
    };
    let streamed = workspace_frame(&mut views, 120, 36);
    assert_columns(&streamed);
    assert!(contains(&streamed, "● Assistant · #(1 - 1) · 09:06 · 1s"));
    capture("Role alignment / streamed summary", &streamed);
    views.workspace.root.apply_test_update_at(
        turn(TurnEvent::Intermediate {
            turn_id: TEST_TURN_ID,
            attempt_id: None,
            message,
        }),
        now + Duration::from_secs(2),
    );
    let committed = workspace_frame(&mut views, 120, 36);
    assert_columns(&committed);
    assert!(contains(&committed, "› You · #1 · 09:05"));
    assert!(contains(&committed, "● Assistant · #(1 - 1) · 09:06 · 2s"));
    capture("Role alignment / committed summary", &committed);

    let root = &mut views.workspace.root;
    root.select_for_test(cursor(1, 2));
    let selected = workspace_frame(&mut views, 120, 36);
    let x = workspace_x(&selected);
    assert_eq!(selected[(x, row(&selected, "● Assistant"))].symbol(), "●");
    let gutter = &selected[(x, row(&selected, "• Compare"))];
    assert_eq!(gutter.symbol(), " ");
    assert_eq!(gutter.bg, SELECTION_BG);
    views.handle_event(key(KeyCode::Enter)); // select text in the summary item
    views.handle_event(key(KeyCode::Char('V')));
    let narrow = workspace_frame(&mut views, 34, 36);
    assert!(contains(&narrow, "› You · #1 · 09:05"));
    assert!(contains(&narrow, "● Assistant · #(1 - 1) · 2s"));
    let x = workspace_x(&narrow);
    let y = row(&narrow, "• Compare empty rows");
    assert_eq!(narrow[(x + 2, y)].symbol(), "•");
    assert_eq!(narrow[(x + 2, y + 1)].symbol(), " ");
    assert_eq!(narrow[(x + 3, y + 1)].symbol(), " ");
    assert_ne!(narrow[(x + 4, y + 1)].symbol(), " ");
    capture(
        "Role alignment / wrapped summary and text selection",
        &narrow,
    );
    assert_eq!(
        views.workspace.root.handle_event(key(KeyCode::Char('y'))),
        Some(UiAction::Copy { text: long.into() })
    );
}

#[test]
fn model_next_turn_rect_has_distinct_current_and_staged_rows() {
    use zevria_foundation::{ModelContextPolicy, ReasoningLevel};
    use zevria_model::models::{
        ModelCandidate, ModelManagementRequest, ModelManagementResult, ModelSelection,
    };
    use zevria_session_api::ManagementCommand;

    let mut root = configured_app();
    start_empty_turn(&mut root, TEST_TURN_ID, SessionMode::Build);
    root.reduce_without_effects(SessionEvent::Turn(TurnEvent::ModelCallStarted {
        turn_id: TEST_TURN_ID,
        call: 1,
    }));
    let mut views = test_session_views(root);
    views.handle_event(modified_key(KeyCode::Char('m'), KeyModifiers::ALT));
    let Some(SessionCommand::Manage(ManagementCommand::Models {
        request_id,
        request: ModelManagementRequest::List { mode, scope },
    })) = views.workspace.controls.models.commands.pop_front()
    else {
        panic!("Alt+M must request the model catalogue");
    };
    let profiles: Vec<_> = ["gpt-current", "gpt-candidate", "gpt-spare"]
        .into_iter()
        .map(|model| ModelCandidate {
            context: ModelContextPolicy {
                profile: ModelProfileRef::new("openai", model),
                context_window_tokens: 128_000,
                input_token_limit: 120_000,
                retained_user_tokens: 400,
                image_accounting: Default::default(),
            },
            reasoning_levels: vec![ReasoningLevel::Medium, ReasoningLevel::High],
            service_tiers: Vec::new(),
        })
        .collect();
    views.apply(SessionEvent::Manage(ManagementEvent::ModelsResult {
        request_id,
        result: Box::new(ModelManagementResult::Catalog {
            mode,
            scope,
            current: ModelSelection::new(
                profiles[0].context.profile.clone(),
                ReasoningLevel::Medium,
            ),
            profiles,
            revision: "fixture-revision".into(),
            session_generation: "fixture-session".into(),
        }),
    }));
    views.handle_event(key(KeyCode::Down));
    views.handle_event(key(KeyCode::Right));
    let frame = workspace_frame(&mut views, 120, 36);
    capture("Model picker / next turn", &frame);
    assert!(contains(&frame, "Current  openai/gpt-current · medium"));
    assert!(contains(&frame, "Staged   openai/gpt-candidate · high"));
    assert!(contains(&frame, "* openai/gpt-current"));
    assert!(contains(&frame, "▸   openai/gpt-candidate"));
    assert!(contains(&frame, "Enter next turn"));
    let (left, top) = (0..36)
        .find_map(|y| {
            buffer_row_text(&frame, y)
                .contains("Staged   ")
                .then_some(y)
                .and_then(|_| {
                    // Find the modal's top border above its staged model row.
                    (0..y).find_map(|row| {
                        (0..120)
                            .find(|&x| frame[(x, row)].symbol() == "┌")
                            .map(|x| (x, row))
                    })
                })
        })
        .expect("model border");
    assert_eq!(frame[(left + 91, top)].symbol(), "┐");
    assert_eq!(frame[(left + 91, top + 15)].symbol(), "┘");
    assert!(contains(
        &workspace_frame(&mut views, 60, 16),
        "gpt-candidate"
    ));
    views.handle_event(key(KeyCode::Esc));
    assert!(!contains(
        &workspace_frame(&mut views, 120, 36),
        "Staged   "
    ));
}

#[test]
fn jobs_list_and_manual_output_leave_the_root_transcript_in_place() {
    use zevria_foundation::{
        CommandJobId, CommandJobMode, CommandJobSnapshot, CommandJobStatus, CommandJobView,
    };
    use zevria_session_api::{
        CommandControlAction, CommandControlResult, ControlCommand, JobEvent,
    };

    let mut root = configured_app();
    root.seed_history_entry(history_message(Message::user(
        "Run parser tests in the background.",
    )));
    let mut views = test_session_views(root);
    views.handle_event(modified_key(KeyCode::Char('j'), KeyModifiers::ALT));
    let stdout = (1..32)
        .map(|case| format!("case {case:02}: ok\n"))
        .collect::<String>()
        + "test whitespace_only_rows ... ok\n";
    let job = CommandJobSnapshot {
        id: CommandJobId::new("parser-check"),
        call_id: None,
        command: "cargo test --release -p parser".into(),
        mode: CommandJobMode::Background,
        status: CommandJobStatus::Running,
        started_at: SystemTime::now() - Duration::from_secs(8),
        finished_at: None,
        stdout_bytes: stdout.len(),
        stderr_bytes: 0,
    };
    let reply = |views: &mut SessionViews| {
        let Some(SessionCommand::Control(ControlCommand::Command(request))) = views
            .workspace
            .root
            .jobs_inspector_mut()
            .commands
            .pop_front()
        else {
            panic!("expected job inspect request");
        };
        assert!(matches!(
            request.action,
            CommandControlAction::Inspect { .. }
        ));
        views.apply(SessionEvent::Job(JobEvent::ControlResult {
            request_id: request.request_id,
            result: Box::new(CommandControlResult::Inspected(vec![CommandJobView {
                snapshot: job.clone(),
                stdout_tail: stdout.clone(),
                stderr_tail: String::new(),
            }])),
        }));
    };
    reply(&mut views);
    let list = workspace_frame(&mut views, 120, 36);
    capture("Jobs / list", &list);
    assert!(contains(&list, "1 running") && contains(&list, "cargo test --release -p parser"));
    views.handle_event(key(KeyCode::Enter));
    reply(&mut views);
    let follow = workspace_frame(&mut views, 120, 36);
    capture("Jobs / output following", &follow);
    assert!(contains(&follow, "whitespace_only_rows") && contains(&follow, "following"));
    assert!(
        contains(&follow, "parser-check · following · stdout") && contains(&follow, "stderr 0 B")
    );
    views.handle_event(key(KeyCode::Up));
    let manual = workspace_frame(&mut views, 120, 36);
    capture("Jobs / output manual", &manual);
    assert!(contains(&manual, "manual"));
    views.handle_event(key(KeyCode::Char('b')));
    reply(&mut views);
    assert!(contains(&workspace_frame(&mut views, 120, 36), "1 running"));
    views.handle_event(key(KeyCode::Esc));
    let root = workspace_frame(&mut views, 120, 36);
    assert!(!contains(&root, "Job output"));
    assert!(contains(&root, "Run parser tests in the background."));
}

#[test]
fn subtask_inspect_and_question_capture_do_not_share_the_root_editor() {
    use zevria_session_api::{QuestionEvent, SubtaskEvent};

    let mut root = configured_app();
    start_empty_turn(&mut root, TEST_TURN_ID, SessionMode::Build);
    let mut views = test_session_views(root);
    let mut descriptor = child_descriptor("parser-review", "Review parser cases");
    descriptor.workspace = Some("crates/parser".into());
    let child = descriptor.id.clone();
    views.apply(SessionEvent::Subtask(SubtaskEvent::Launched {
        turn_id: TEST_TURN_ID,
        call_id: "child".into(),
        entry_index: 0,
        descriptor: Box::new(descriptor),
    }));
    let child_event = |event| {
        SessionEvent::Subtask(SubtaskEvent::Session {
            id: child.clone(),
            event: Box::new(SessionEvent::Turn(event)),
        })
    };
    views.apply(child_event(TurnEvent::Started {
        turn_id: TEST_TURN_ID,
        mode: SessionMode::Build,
        message: Message::user("Check the existing empty-row regression tests."),
        file_selections: Default::default(),
        references: Vec::new(),
    }));
    views.apply(child_event(TurnEvent::Completed {
        turn_id: TEST_TURN_ID,
        attempt_id: None,
        message: Message::assistant("Existing tests cover ASCII spaces but not Unicode."),
    }));
    views.apply(SessionEvent::Subtask(SubtaskEvent::Status {
        turn_id: TEST_TURN_ID,
        id: child,
        status: SubtaskStatus::Completed,
    }));
    views.handle_event(key(KeyCode::Char('i')));
    views.handle_event(Event::Paste("Draft to keep".into()));
    views.handle_event(modified_key(KeyCode::Char('s'), KeyModifiers::ALT));
    let list = workspace_frame(&mut views, 120, 36);
    capture("Subtasks / list", &list);
    assert!(contains(&list, "Review parser cases"));
    assert!(!contains(&list, "x stop"));
    views.handle_event(key(KeyCode::Enter));
    let inspect = workspace_frame(&mut views, 120, 36);
    capture("Subtasks / inspect", &inspect);
    assert!(contains(&inspect, "Existing tests cover ASCII"));
    assert!(!contains(&inspect, "Message ─"));
    views.handle_event(modified_key(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert_eq!(views.root().input(), "Draft to keep");

    let request = question_request("parser-questions");
    let request_id = request.id.clone();
    views.apply(SessionEvent::Question(QuestionEvent::Asked {
        turn_id: TEST_TURN_ID,
        request,
    }));
    let ask = workspace_frame(&mut views, 120, 36);
    capture("Question / awaiting answer", &ask);
    assert!(contains(&ask, "Question · 1/2") && contains(&ask, "Waiting for your answer."));
    assert!(contains(&ask, "> ( ) Focused"));
    for _ in 0..2 {
        views.handle_event(key(KeyCode::Enter));
    }
    let review = workspace_frame(&mut views, 120, 36);
    capture("Question / review", &review);
    assert!(contains(&review, "Send all"));
    views.apply(SessionEvent::Question(QuestionEvent::Closed {
        turn_id: TEST_TURN_ID,
        request_id,
    }));
    assert!(contains(
        &workspace_frame(&mut views, 120, 36),
        "Draft to keep"
    ));
}

#[test]
fn inline_search_replaces_stages_and_keeps_hosted_actions_separate() {
    use zevria_content::{
        AssistantPartIdentity, AssistantPresentationContent, AssistantPresentationPart,
        AssistantSourceAddress, AssistantStreamSnapshot, HostedActivity, HostedActivityKind,
        HostedActivityStatus, ResponseAttempt,
    };
    use zevria_foundation::{
        WEB_SEARCH_TOOL_NAME, WebSearchActionSummary, WebSearchDepth, WebSearchResultDetail,
        WebSearchSourceSummary,
    };

    let mut root = configured_app();
    let now = Instant::now();
    let start = TurnEvent::Started {
        turn_id: TEST_TURN_ID,
        message: Message::user("Does str::trim remove Unicode whitespace?"),
        mode: SessionMode::Build,
        file_selections: Default::default(),
        references: Vec::new(),
    };
    for (time, event) in [
        (0, start),
        (
            1,
            TurnEvent::ModelCallStarted {
                turn_id: TEST_TURN_ID,
                call: 1,
            },
        ),
        (
            2,
            TurnEvent::Intermediate {
                turn_id: TEST_TURN_ID,
                attempt_id: None,
                message: assistant_message(vec![
                    AssistantContent::text("Checking the standard library documentation."),
                    tool_call(
                        "local-search",
                        Some("local-search"),
                        WEB_SEARCH_TOOL_NAME,
                        json!({"query":"Rust str::trim Unicode whitespace"}),
                    ),
                ]),
            },
        ),
    ] {
        root.apply_test_update_at(SessionEvent::Turn(event), now + Duration::from_secs(time));
    }
    let url = "https://doc.rust-lang.org/std/primitive.str.html#method.trim";
    let activity = |index, action| HostedActivity {
        kind: HostedActivityKind::WebSearch,
        item_id: Some(format!("web-{index}")),
        output_index: index,
        status: HostedActivityStatus::Searching,
        action: Some(action),
    };
    let stages = [
        (
            "Search / executing",
            json!({"type":"search", "query":"Rust str::trim"}),
        ),
        (
            "Search / opening page",
            json!({"type":"open_page", "url":url}),
        ),
        (
            "Search / finding on page",
            json!({"type":"find_in_page", "url":url, "pattern":"Unicode"}),
        ),
    ];
    for (i, (label, action)) in stages.iter().enumerate() {
        root.apply_test_update_at(
            SessionEvent::Turn(TurnEvent::WebSearchProgress {
                turn_id: TEST_TURN_ID,
                call_id: "local-search".into(),
                activity: vec![activity(0, action.clone())],
            }),
            now + Duration::from_secs(3 + i as u64),
        );
        let buffer = rendered_buffer(&mut root, 120, 36);
        capture(label, &buffer);
        assert_eq!(
            (0..36)
                .filter(|&y| buffer_row_text(&buffer, y).contains("◆ Search"))
                .count(),
            1
        );
    }
    let answer = "`str::trim()` removes leading and trailing Unicode whitespace.";
    root.apply_test_update_at(
        SessionEvent::Turn(TurnEvent::ToolResults {
            turn_id: TEST_TURN_ID,
            message: tool_result_message(
                "local-search",
                Some("local-search"),
                WEB_SEARCH_TOOL_NAME,
                answer,
            ),
            metadata: vec![ToolResultMetadata {
                id: "local-search".into(),
                call_id: Some("local-search".into()),
                tool_name: WEB_SEARCH_TOOL_NAME.into(),
                outcome: ToolCallOutcome::Success,
                diagnostic: None,
                detail: Some(ToolResultDetail::WebSearch(WebSearchResultDetail {
                    depth: WebSearchDepth::Quick,
                    provider: "openai".into(),
                    model: "fixture-search".into(),
                    input_tokens: Some(6100),
                    output_tokens: Some(100),
                    cached_tokens: None,
                    total_tokens: Some(6200),
                    actions: stages
                        .iter()
                        .map(|(_, action)| WebSearchActionSummary {
                            kind: action["type"].as_str().unwrap().to_owned(),
                            queries: action["query"]
                                .as_str()
                                .map(str::to_owned)
                                .into_iter()
                                .collect(),
                            url: action["url"].as_str().map(str::to_owned),
                            pattern: action["pattern"].as_str().map(str::to_owned),
                        })
                        .collect(),
                    sources: vec![WebSearchSourceSummary {
                        url: url.into(),
                        title: "str::trim".into(),
                    }],
                })),
            }],
        }),
        now + Duration::from_secs(6),
    );
    let mut views = test_session_views(root);
    let initial = workspace_frame(&mut views, 120, 36);
    assert!(contains(&initial, "Sources"));
    views.handle_event(key(KeyCode::Char('v')));
    views.handle_event(key(KeyCode::Enter));
    views.handle_event(key(KeyCode::Char('j')));
    let toggle_fold = |views: &mut SessionViews| {
        views.handle_event(key(KeyCode::Char('z')));
        views.handle_event(key(KeyCode::Char('a')));
    };
    toggle_fold(&mut views);
    let collapsed = workspace_frame(&mut views, 120, 36);
    capture("Search / finished collapsed", &collapsed);
    assert!(!contains(&collapsed, "Sources"));
    toggle_fold(&mut views);
    let expanded = workspace_frame(&mut views, 120, 36);
    capture("Search / finished expanded and selected", &expanded);
    assert!(contains(&expanded, "Sources") && contains(&expanded, url));
    assert!(contains(&expanded, "6.2k search tok"));
    assert!((0..expanded.area.height).any(|y| {
        buffer_row_text(&expanded, y).contains("Sources")
            && (2..118).all(|x| expanded[(x, y)].bg == SELECTION_BG)
    }));

    // A separate attempt represents provider-hosted actions, not an extra
    // stage of the finished local tool call.
    let mut root = configured_app();
    start_empty_turn(&mut root, TEST_TURN_ID, SessionMode::Build);
    let mut attempt = ResponseAttempt::new(ModelProfileRef::new("openai", "fixture-search"));
    attempt.hosted_activity = stages
        .into_iter()
        .enumerate()
        .map(|(index, (_, action))| activity(2 * index as u64 + 1, action))
        .collect();
    attempt.presentation = [
        "Look up the method.",
        "Open the documentation.",
        "Find the whitespace definition.",
    ]
    .into_iter()
    .enumerate()
    .map(|(index, text)| AssistantPresentationPart {
        source: AssistantSourceAddress {
            output_index: 2 * index as u64,
            part: AssistantPartIdentity::Content(0),
            item_id: Some(format!("text-{index}")),
        },
        content: AssistantPresentationContent::answer(text),
    })
    .collect();
    attempt.touch();
    root.apply_test_update_at(
        SessionStreamState::new(
            TEST_TURN_ID,
            AssistantStreamSnapshot {
                message: None,
                attempt: Some(attempt),
            },
        ),
        Instant::now(),
    );
    let hosted = workspace_frame(&mut test_session_views(root), 120, 36);
    capture("Search / hosted actions", &hosted);
    assert!(
        contains(&hosted, "Web search")
            && contains(&hosted, "Open page")
            && contains(&hosted, "Find in page")
    );
    assert!(!contains(&hosted, "◆ Search · Rust"));
}

fn trace_workspace() -> SessionViews {
    use zevria_foundation::message::UserContent;
    use zevria_session_api::SubtaskEvent;

    let mut root = configured_app();
    let now = Instant::now();
    let started = |turn_id, message| TurnEvent::Started {
        turn_id,
        message,
        mode: SessionMode::Build,
        references: Vec::new(),
        file_selections: Default::default(),
    };
    let first = TurnId::new(1);
    let second = TurnId::new(2);
    let start_call = |turn_id, call| TurnEvent::ModelCallStarted { turn_id, call };
    let intermediate = |message| TurnEvent::Intermediate {
        turn_id: second,
        message,
        attempt_id: None,
    };
    let results = |id, name, text, metadata| TurnEvent::ToolResults {
        turn_id: second,
        message: tool_result_message(id, Some(id), name, text),
        metadata,
    };
    let mut emit_at = |secs, event| {
        root.conversation
            .set_header_time_for_test(9, if secs < 10 { 5 } else { 6 }, 0);
        assert!(
            root.apply_test_update_at(event, now + Duration::from_secs(secs))
                .is_empty()
        );
    };
    let mut turn = |secs, event| emit_at(secs, SessionEvent::Turn(event));
    turn(
        0,
        started(first, Message::user("Verify whitespace-only rows.")),
    );
    turn(1, start_call(first, 1));
    turn(
        3,
        TurnEvent::Retrying {
            turn_id: first,
            call: 1,
            attempt: 1,
            retrying_for: Duration::from_secs(20),
            retry_after: Duration::from_secs(2),
            error: "Provider unavailable".into(),
        },
    );
    turn(
        6,
        TurnEvent::Failed {
            turn_id: first,
            error: "Provider unavailable".into(),
        },
    );
    let image = zevria_content::PromptImage::from_rgba(1, 1, &[255, 8, 0, 255]).unwrap();
    turn(
        10,
        started(
            second,
            Message::User {
                content: vec![
                    UserContent::text("Retry the fixture. 中文 e\u{301} 👩🏽‍💻"),
                    image.to_user_content(),
                ],
            },
        ),
    );
    turn(11, start_call(second, 1));
    turn(
        12,
        intermediate(assistant_message(vec![
            AssistantContent::text("Reproduce the failure before editing the **parser**."),
            tool_call(
                "task-a",
                Some("task-a"),
                "task",
                json!({"tasks":[
                    {"step":"Reproduce empty input","status":"completed"},
                    {"step":"Fix whitespace handling","status":"in_progress"},
                    {"step":"Rerun tests","status":"pending"}
                ]}),
            ),
            tool_call(
                "read-a",
                Some("read-a"),
                "read_image",
                json!({"file_path":"capture.png"}),
            ),
            tool_call(
                "edit-a",
                Some("edit-a"),
                "edit",
                json!({"file_path":"src/parser.rs"}),
            ),
        ])),
    );
    let succeeded = |id, name| {
        vec![file_metadata(
            id,
            Some(id),
            name,
            ToolCallOutcome::Success,
            Vec::new(),
        )]
    };
    turn(
        13,
        results(
            "task-a",
            "task",
            "Checklist saved",
            succeeded("task-a", "task"),
        ),
    );
    turn(
        14,
        TurnEvent::ToolResults {
            turn_id: second,
            message: Message::User {
                content: vec![UserContent::ToolResult(
                    ToolResult {
                        call: CallId::from_wire("read-a"),
                        name: zevria_foundation::message::ToolName::new("read_image").unwrap(),
                        content: vec![
                            ToolResultContent::text("image: capture.png"),
                            image.to_tool_result_content(),
                        ],
                        is_error: false,
                    }
                    .into(),
                )],
            },
            metadata: succeeded("read-a", "read_image"),
        },
    );
    turn(
        15,
        results(
            "edit-a",
            "edit",
            "Updated parser",
            vec![ToolResultMetadata {
                id: "edit-a".into(),
                call_id: Some("edit-a".into()),
                tool_name: "edit".into(),
                outcome: ToolCallOutcome::Success,
                diagnostic: None,
                detail: Some(ToolResultDetail::FileChanges(vec![FileChangeOutput {
                    path: "src/parser.rs".into(),
                    change: FileChange::Update {
                        unified_diff:
                            "@@ -7,1 +7,1 @@\n-if line.is_empty() {\n+if line.trim().is_empty() {\n"
                                .into(),
                        move_path: None,
                    },
                }])),
            }],
        ),
    );
    turn(16, start_call(second, 2));
    turn(
        17,
        intermediate(launch_assistant(
            "child-a",
            "Review parser cases",
            "Check the regression tests",
        )),
    );
    let mut descriptor = child_descriptor("child-review", "Review parser cases");
    descriptor.workspace = Some("crates/parser".into());
    emit_at(
        18,
        SessionEvent::Subtask(SubtaskEvent::Launched {
            turn_id: second,
            call_id: "child-a".into(),
            entry_index: 0,
            descriptor: Box::new(descriptor),
        }),
    );
    let mut turn = |secs, event| emit_at(secs, SessionEvent::Turn(event));
    turn(
        19,
        results(
            "fc-child-a",
            "launch_subtasks",
            "Child accepted",
            vec![launch_metadata(
                "child-a",
                "child-review",
                "Review parser cases",
                ToolCallOutcome::Success,
            )],
        ),
    );
    turn(20, start_call(second, 3));
    turn(
        21,
        intermediate(assistant_message(vec![tool_call(
            "cmd-a",
            Some("cmd-a"),
            "command",
            json!({"command":"cargo test --release -p parser"}),
        )])),
    );
    turn(
        23,
        results(
            "cmd-a",
            "command",
            "2 passed",
            succeeded("cmd-a", "command"),
        ),
    );
    turn(24, start_call(second, 4));
    turn(
        26,
        TurnEvent::Completed {
            turn_id: second,
            attempt_id: None,
            message: Message::assistant(
                "The whitespace-only case now passes. Both regression tests are green.",
            ),
        },
    );
    test_session_views(root)
}

#[test]
fn airy_composer_shares_the_canvas_and_keeps_live_actions_on_the_rule() {
    let mut root = configured_app();
    root.reduce_without_effects(SessionEvent::Turn(TurnEvent::Started {
        turn_id: TEST_TURN_ID,
        mode: SessionMode::Build,
        message: Message::user("Fix the parser and check the captured fixture."),
        references: Vec::new(),
        file_selections: Default::default(),
    }));
    root.reduce_without_effects(SessionEvent::Turn(TurnEvent::ModelCallStarted {
        turn_id: TEST_TURN_ID,
        call: 1,
    }));
    let mut views = test_session_views(root);
    for (width, height) in [(160, 52), (120, 36), (80, 24), (36, 21)] {
        let frame = workspace_frame(&mut views, width, height);
        capture("Airy composer / waiting", &frame);
        let title = height - 6;
        let row = |y| buffer_row_text(&frame, y);
        assert_eq!(
            row(title),
            format!("  {} busy  ", "─".repeat(usize::from(width - 9)))
        );
        assert_eq!(frame[(2, title)].fg, chrome_colors().rule);
        assert_eq!(frame[(width - 3, title)].fg, theme().text.muted);
        assert_eq!(
            row(title + 2),
            format!("  {}  ", "─".repeat(usize::from(width - 4)))
        );
        assert_eq!(frame[(2, title + 2)].fg, chrome_colors().rule);
        for y in [title - 1, title + 4] {
            assert!(row(y).trim().is_empty(), "unexpected ink on row {y}");
        }
        assert!(row(title + 1).starts_with("  › Press i to start typing"));
        assert_eq!(frame[(2, title + 1)].fg, theme().roles.you);
        let hints = row(title + 3);
        assert!(hints.starts_with("  i input"));
        assert!(hints.ends_with("   ? help  "));
        assert!(!hints.contains('·'));
        assert!(row(height - 1).starts_with("  ● Build · Waiting"));
    }

    views.handle_event(key(KeyCode::Char('i')));
    views.handle_event(Event::Paste(
        "Also check tabs.\nKeep the original fixture.".into(),
    ));
    let frame = workspace_frame(&mut views, 120, 36);
    capture("Airy composer / typing", &frame);
    assert!(buffer_row_text(&frame, 29).trim_end().ends_with(" busy"));
    assert!(buffer_row_text(&frame, 30).starts_with("  › Also check tabs."));
    assert!(buffer_row_text(&frame, 31).starts_with("    Keep the original fixture."));
    assert!(buffer_row_text(&frame, 32).starts_with("  ──"));
    assert!(!buffer_row_text(&frame, 33).contains("? help"));
}

#[test]
fn normal_select_and_insert_share_the_same_transcript_at_four_sizes() {
    use crate::frame_layout::{FrameLayout, LowerSurface};
    use ratatui::style::{Color, Modifier};

    for (width, height) in [(160, 52), (120, 36), (80, 24), (60, 16)] {
        let mut views = trace_workspace();
        let before = workspace_frame(&mut views, width, height);
        let layout = FrameLayout::compute(
            before.area,
            false,
            LowerSurface::Composer { input_rows: 1 },
            true,
        );
        let content = layout.conversation_content;
        let canvas = Color::Rgb(0x28, 0x2c, 0x34);
        assert_eq!(before[(0, 0)].bg, canvas);
        for y in layout.prompt.y..layout.prompt.bottom() {
            for x in layout.prompt.x..layout.prompt.right() {
                assert_eq!(before[(x, y)].bg, canvas, "{width}×{height}: ({x},{y})");
            }
        }
        capture("Normal / parser trace", &before);
        assert!(contains(&before, "zevria  "));
        assert!(!contains(&before, "▎") && !contains(&before, "┃"));
        assert!(
            buffer_row_text(&before, layout.message_header.y)
                .trim_start()
                .starts_with("──")
        );
        if layout.message_footer.height > 0 {
            assert!(
                buffer_row_text(&before, layout.message_footer.y)
                    .trim_start()
                    .starts_with("──")
            );
        }
        if height == 52 {
            for required in [
                "Provider unavailable",
                "Reproduce the failure",
                "capture.png",
                "▸ ◆ edit · src/parser.rs (+1 -1) ✓",
                "Review parser cases",
                "cargo test --release",
                "Both regression tests",
            ] {
                assert!(contains(&before, required), "missing trace row: {required}");
            }
            assert!(
                !contains(&before, "line.trim().is_empty()"),
                "edit diff should start collapsed"
            );
            for (label, ink) in [
                ("› You", Color::Rgb(0x59, 0xbf, 0xf8)),
                ("● Assistant", Color::Rgb(0xf6, 0xb6, 0x74)),
                ("◆ cargo test --release", Color::Rgb(0xc6, 0x9e, 0xf7)),
            ] {
                let y = (content.y..content.bottom())
                    .find(|&y| buffer_row_text(&before, y).trim_start().starts_with(label))
                    .unwrap_or_else(|| panic!("missing {label}"));
                let marker = (0..width)
                    .map(|x| &before[(x, y)])
                    .find(|cell| cell.symbol() != " ")
                    .expect("visible row marker");
                assert_eq!(marker.fg, ink, "{label}");
                assert_eq!(marker.bg, canvas, "{label}");
            }
            let edit_y = (content.y..content.bottom())
                .find(|&y| {
                    buffer_row_text(&before, y)
                        .trim_start()
                        .starts_with("▸ ◆ edit · src/parser.rs")
                })
                .expect("missing collapsed edit row");
            assert_eq!(before[(content.x, edit_y)].symbol(), "▸");
            assert_eq!(before[(content.x, edit_y)].fg, theme().text.muted);
            assert_eq!(before[(content.x + 2, edit_y)].symbol(), "◆");
            assert_eq!(
                before[(content.x + 2, edit_y)].fg,
                Color::Rgb(0xc6, 0x9e, 0xf7)
            );
        }
        views.handle_event(key(KeyCode::Char('v')));
        views.handle_event(key(KeyCode::Enter));
        let after = workspace_frame(&mut views, width, height);
        capture("Select / parser trace", &after);
        assert!(!contains(&after, "▎"));
        assert!((content.y..content.bottom()).any(|y| {
            (layout.conversation.x..layout.conversation.right())
                .all(|x| after[(x, y)].bg == SELECTION_BG)
        }));
        if !layout.hints.is_empty() {
            let y = layout.hints.y;
            let key_fg = Color::Rgb(0xbd, 0xc5, 0xd2);
            let label_fg = Color::Rgb(0x9c, 0xa5, 0xb3);
            for (buffer, hint) in [(&before, "i input"), (&after, "y copy/params")] {
                let text = buffer_row_text(buffer, y);
                assert!(text.contains(hint), "{width}×{height}");
                let hint_x = text.find(hint).unwrap() as u16;
                assert_eq!(buffer[(hint_x, y)].fg, key_fg);
                assert_eq!(buffer[(hint_x + 2, y)].fg, label_fg);
                for x in layout.hints.x..layout.hints.right() {
                    let cell = &buffer[(x, y)];
                    if cell.symbol() != " " {
                        assert!(
                            cell.fg == key_fg || cell.fg == label_fg,
                            "unexpected hint fg {:?} at ({x}, {y})",
                            cell.fg
                        );
                        assert_eq!(cell.bg, canvas);
                        assert_eq!(cell.modifier, Modifier::empty());
                    }
                }
            }
        }
        for y in content.y..content.bottom() {
            for x in layout.conversation.x..layout.conversation.right() {
                assert_eq!(
                    before[(x, y)].symbol(),
                    after[(x, y)].symbol(),
                    "{width}×{height} at {x},{y}"
                );
            }
        }
        views.handle_event(key(KeyCode::Esc));
        views.handle_event(key(KeyCode::Esc));
        views.handle_event(key(KeyCode::Char('i')));
        let draft = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n最后 👩🏽‍💻";
        views.handle_event(Event::Paste(draft.into()));
        let insert = workspace_frame(&mut views, width, height);
        capture("Insert / multiline draft", &insert);
        assert!(contains(&insert, "最 后"));
        assert_eq!(views.root().input(), draft);
        for (w, h) in [(1, 1), (5, 3), (0, 0), (width, height)] {
            let _ = workspace_frame(&mut views, w, h);
            assert_eq!(views.root().input(), draft);
        }
    }
}
