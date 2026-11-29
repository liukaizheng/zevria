use super::*;
use zevria_session_api::SubtaskEvent;

#[path = "subtasks_cleanup_tests.rs"]
mod cleanup_tests;
use crate::{
    config::{CommandConfig, Config},
    runtime::{build_isolated_build_tools, build_session_policies, build_tools},
};
use rig_agent::tool::ToolContext;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use zevria_foundation::TurnId;
use zevria_foundation::{FileChange, FileChangeOutput, FileMutationScope, ToolResultDetail};
use zevria_provider::ProviderRouter;
use zevria_session_api::TurnContext;

async fn execute(
    tools: &ToolServerHandle,
    name: &str,
    args: Value,
) -> (rig_core::tool::ToolResult, ToolContext) {
    let mut context = ToolContext::new();
    let catalog = tools.snapshot();
    let result = match catalog.get(name) {
        Some(tool) => tool.execute(args.to_string(), &mut context).await,
        None => rig_core::tool::ToolResult::failed(rig_core::tool::ToolExecutionError::not_found(
            format!("tool `{name}` not found"),
        )),
    };
    (result, context)
}

async fn mutate(tools: &ToolServerHandle, name: &str, args: Value) -> FileChangeOutput {
    let (result, context) = execute(tools, name, args).await;
    assert!(result.is_success(), "{name}: {}", result.output().render());
    let detail = context.result::<ToolResultDetail>().unwrap().unwrap();
    let [change] = detail.file_changes() else {
        panic!("expected one change: {detail:?}")
    };
    assert!(change.path.is_absolute());
    change.clone()
}

fn root_tools(workspace: &Path) -> ToolServerHandle {
    let (events, _receiver) = session_event_channel(32);
    let subtasks = zevria_session_api::subtask_channels("test-root", events.clone());
    let questions = zevria_session_api::question_channels(events);
    build_tools(
        workspace,
        subtasks.launcher,
        questions.requester,
        CommandConfig::default(),
        131_072,
        None,
        None,
    )
    .unwrap()
}

#[tokio::test]
async fn root_registry_mutates_external_files_and_records_absolute_changes() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let sibling = temp.path().join("sibling");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&sibling).unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let sibling = sibling.canonicalize().unwrap();
    let tools = root_tools(&workspace);

    let external = sibling.join("external.txt");
    std::fs::write(&external, "original\n").unwrap();
    let change = mutate(&tools, "edit", json!({"file_path":external,"replacements":[{"old_string":"original","new_string":"edited"}]})).await;
    assert_eq!(change.path, external);
    assert!(
        matches!(change.change, FileChange::Update { unified_diff, move_path: None } if unified_diff.contains("+edited"))
    );
    assert_eq!(std::fs::read_to_string(&external).unwrap(), "edited\n");

    // PathBuf serializes with native separators, including `..\\sibling` on Windows.
    let relative = Path::new("..").join("sibling").join("new.txt");
    let created = sibling.join("new.txt");
    let change = mutate(
        &tools,
        "write",
        json!({"file_path":relative,"content":"new\n"}),
    )
    .await;
    assert_eq!(change.path, created);
    assert_eq!(
        change.change,
        FileChange::Add {
            content: "new\n".into()
        }
    );
    let change = mutate(
        &tools,
        "write",
        json!({"file_path":relative,"content":"overwritten\n"}),
    )
    .await;
    assert_eq!(change.path, created);
    assert!(
        matches!(change.change, FileChange::Update { unified_diff, move_path: None } if unified_diff.contains("+overwritten"))
    );
    assert_eq!(std::fs::read_to_string(&created).unwrap(), "overwritten\n");

    let inner = workspace.join("inner.txt");
    let change = mutate(
        &tools,
        "edit",
        json!({"file_path":external,"move_to":"inner.txt"}),
    )
    .await;
    assert_eq!(change.path, external);
    assert!(
        matches!(change.change, FileChange::Update { unified_diff, move_path: Some(path) } if unified_diff.is_empty() && path == inner)
    );
    assert!(!external.exists());
    assert_eq!(std::fs::read_to_string(&inner).unwrap(), "edited\n");
    let change = mutate(&tools, "edit", json!({"file_path":"inner.txt","move_to":external,"replacements":[{"old_string":"edited","new_string":"moved"}]})).await;
    assert_eq!(change.path, inner);
    assert!(
        matches!(change.change, FileChange::Update { unified_diff, move_path: Some(path) } if unified_diff.contains("+moved") && path == external)
    );
    assert!(!inner.exists());
    assert_eq!(std::fs::read_to_string(&external).unwrap(), "moved\n");

    let change = mutate(&tools, "delete", json!({"file_path":relative})).await;
    assert_eq!(change.path, created);
    assert_eq!(
        change.change,
        FileChange::Delete {
            content: "overwritten\n".into()
        }
    );
    assert!(!created.exists());
    assert_eq!(
        mutate(
            &tools,
            "write",
            json!({"file_path":"local.txt","content":"local"})
        )
        .await
        .path,
        workspace.join("local.txt")
    );
}

#[tokio::test]
async fn root_registry_rejects_invalid_external_targets_without_changes() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(workspace.join("source.txt"), "before").unwrap();
    std::fs::write(outside.join("occupied.txt"), "preserve").unwrap();
    std::fs::write(outside.join("binary"), [0xff]).unwrap();
    let tools = root_tools(&workspace);
    let mut invalid = vec![
        ("../outside", "a directory"),
        ("../outside/occupied.txt/.", "expected a file path"),
        ("../outside/occupied.txt/", "expected a file path"),
        ("../outside/occupied.txt/below-file", "not a directory"),
        ("../outside/missing/target", "failed to resolve"),
        ("../outside/inva\0lid", "expected a file path"),
    ];
    #[cfg(unix)]
    let _socket = {
        let socket = std::os::unix::net::UnixListener::bind(outside.join("sock")).unwrap();
        std::os::unix::fs::symlink(outside.join("missing.txt"), outside.join("dangling")).unwrap();
        invalid.extend([
            ("../outside/sock", "not a regular file"),
            ("../outside/dangling", "failed to resolve"),
        ]);
        socket
    };
    #[cfg(windows)]
    invalid.extend([
        (r"C:relative", "absolute or workspace-relative"),
        (r"\rooted", "absolute or workspace-relative"),
        (
            r"..\outside\a:stream",
            "unsupported Windows file path component",
        ),
    ]);
    let changes = json!([{"old_string":"before","new_string":"after"}]);
    for (path, expected) in invalid {
        for (name, args) in [
            ("write", json!({"file_path":path,"content":"after"})),
            ("edit", json!({"file_path":path,"replacements":changes})),
            ("delete", json!({"file_path":path})),
        ] {
            let (result, context) = execute(&tools, name, args).await;
            let output = result.output().render();
            assert!(
                !result.is_success() && output.contains(expected),
                "{name} {path:?}: {output}"
            );
            assert!(context.result::<ToolResultDetail>().unwrap().is_none());
        }
    }
    for (args, expected) in [
        (
            json!({"file_path":"../outside/binary","replacements":changes}),
            "not valid UTF-8",
        ),
        (
            json!({"file_path":"source.txt","move_to":"../outside/occupied.txt","replacements":changes}),
            "already exists",
        ),
    ] {
        let (result, context) = execute(&tools, "edit", args).await;
        assert!(!result.is_success() && result.output().render().contains(expected));
        assert!(context.result::<ToolResultDetail>().unwrap().is_none());
    }
    assert_eq!(
        std::fs::read_to_string(workspace.join("source.txt")).unwrap(),
        "before"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("occupied.txt")).unwrap(),
        "preserve"
    );
    assert_eq!(std::fs::read(outside.join("binary")).unwrap(), [0xff]);
}

#[cfg(unix)]
#[tokio::test]
async fn root_registry_follows_symlinked_parents_but_mutates_final_entries() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    let nested = outside.join("nested");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir_all(&nested).unwrap();
    symlink(&nested, workspace.join("linked-parent")).unwrap();
    let tools = root_tools(&workspace);
    let referent = outside.join("real.txt");
    let change = mutate(
        &tools,
        "write",
        json!({"file_path":"linked-parent/../real.txt","content":"referent"}),
    )
    .await;
    assert_eq!(
        change.path,
        outside.canonicalize().unwrap().join("real.txt")
    );
    assert!(!workspace.join("real.txt").exists());

    let final_link = workspace.join("link.txt");
    symlink(&referent, &final_link).unwrap();
    let change = mutate(
        &tools,
        "edit",
        json!({"file_path":"link.txt","move_to":"moved-link.txt"}),
    )
    .await;
    assert_eq!(
        change.path,
        workspace.canonicalize().unwrap().join("link.txt")
    );
    assert_eq!(
        std::fs::read_link(workspace.join("moved-link.txt")).unwrap(),
        referent
    );
    mutate(&tools, "delete", json!({"file_path":"moved-link.txt"})).await;
    assert!(!workspace.join("moved-link.txt").is_symlink());
    symlink(&referent, &final_link).unwrap();
    mutate(&tools, "edit", json!({"file_path":"link.txt","replacements":[{"old_string":"referent","new_string":"replacement"}]})).await;
    assert!(!final_link.is_symlink());
    assert_eq!(std::fs::read_to_string(final_link).unwrap(), "replacement");
    assert_eq!(std::fs::read_to_string(referent).unwrap(), "referent");
}

#[tokio::test]
async fn private_registries_have_exact_tools_and_independent_structured_roots() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a");
    let b = root.path().join("b");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    std::fs::write(root.path().join("input.txt"), "untouched").unwrap();
    for (path, text) in [(&a, "first"), (&b, "second")] {
        let marker = format!("private-root-{text}");
        std::fs::write(path.join(".root-marker"), &marker).unwrap();
        let tools = build_isolated_build_tools(path, CommandConfig::default(), None).unwrap();
        assert_eq!(
            tools
                .snapshot()
                .take_definitions()
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            ["command", "task", "edit", "write", "delete"]
        );
        let (result, _) = execute(
            &tools,
            "command",
            json!({"command":"pwd && cat .root-marker"}),
        )
        .await;
        let rendered = result.output().render();
        assert!(result.is_success(), "{rendered}");
        assert!(rendered.contains(&marker), "{rendered}");
        let (result, context) = execute(
            &tools,
            "write",
            json!({"file_path":"same.txt","content":text}),
        )
        .await;
        assert!(result.is_success());
        assert_eq!(
            context
                .result::<ToolResultDetail>()
                .expect("result metadata decodes")
                .unwrap()
                .file_changes()[0]
                .path,
            std::fs::canonicalize(path).unwrap().join("same.txt")
        );
        let (result, _) = execute(&tools, "edit", json!({"file_path":"same.txt","replacements":[{"old_string":text,"new_string":"edited"}],"move_to":"moved.txt"})).await;
        assert!(result.is_success(), "{}", result.output().render());
        assert!(!path.join("same.txt").exists());
        assert_eq!(
            std::fs::read_to_string(path.join("moved.txt")).unwrap(),
            "edited"
        );
        for outside in [
            "../input.txt".to_string(),
            root.path().join("input.txt").display().to_string(),
            root.path()
                .join(if path == &a {
                    "b/escape.txt"
                } else {
                    "a/escape.txt"
                })
                .display()
                .to_string(),
        ] {
            assert!(
                !execute(
                    &tools,
                    "write",
                    json!({"file_path":outside,"content":"bad"})
                )
                .await
                .0
                .is_success()
            );
            assert!(
                !execute(&tools, "delete", json!({"file_path":outside}))
                    .await
                    .0
                    .is_success()
            );
            assert!(
                !execute(
                    &tools,
                    "edit",
                    json!({"file_path":outside,"move_to":"from-outside.txt"})
                )
                .await
                .0
                .is_success()
            );
            assert!(
                !execute(
                    &tools,
                    "edit",
                    json!({"file_path":"moved.txt","replacements":[],"move_to":outside})
                )
                .await
                .0
                .is_success()
            );
        }
        assert!(
            !execute(
                &tools,
                "write",
                json!({"file_path":"missing/file","content":"no implicit parents"})
            )
            .await
            .0
            .is_success()
        );
        assert!(
            execute(&tools, "delete", json!({"file_path":"moved.txt"}))
                .await
                .0
                .is_success()
        );
        for name in [
            "question",
            "launch_subtasks",
            "skill",
            "skill_read",
            "create_plan",
            "update_plan",
            "read_plan",
            "submit_plan",
            "reconcile_reports",
        ] {
            assert!(!execute(&tools, name, json!({})).await.0.is_success());
        }
    }
    assert_eq!(
        std::fs::read_to_string(root.path().join("input.txt")).unwrap(),
        "untouched"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&b, a.join("escape")).unwrap();
        let tools = build_isolated_build_tools(&a, CommandConfig::default(), None).unwrap();
        assert!(
            !execute(
                &tools,
                "write",
                json!({"file_path":"escape/denied","content":"bad"})
            )
            .await
            .0
            .is_success()
        );
        assert!(!b.join("denied").exists());
        std::os::unix::fs::symlink(root.path().join("input.txt"), a.join("final-link")).unwrap();
        for (name, args) in [
            ("write", json!({"file_path":"final-link","content":"bad"})),
            ("delete", json!({"file_path":"final-link"})),
            (
                "edit",
                json!({"file_path":"final-link","move_to":"moved-link"}),
            ),
            (
                "edit",
                json!({"file_path":".root-marker","move_to":"final-link"}),
            ),
            (
                "edit",
                json!({"file_path":".root-marker","move_to":"escape/../escaped"}),
            ),
        ] {
            let (result, context) = execute(&tools, name, args).await;
            assert!(result.output().render().contains("escapes the workspace"));
            assert!(context.result::<ToolResultDetail>().unwrap().is_none());
        }
        assert!(a.join("final-link").is_symlink());
        assert!(!root.path().join("escaped").exists());
    }
}

#[test]
fn builder_directive_and_permissions_are_fixed_in_all_modes() {
    let policies = build_policies(Path::new("/startup/pages/book"), Path::new("/startup"));
    for mode in [SessionMode::Build, SessionMode::Build, SessionMode::Plan] {
        let policy = policies.policy(mode);
        assert_eq!(policy.model_role, ModelRole::Builder);
        assert_eq!(policy.file_mutation_scope, FileMutationScope::WorkspaceOnly);
        assert!(!policy.skills_enabled);
        assert_eq!(
            policy.allowed_tool_names.as_ref().unwrap(),
            &["command", "task", "edit", "write", "delete", "web_search"]
        );
        for pin in [
            "only inside your workspace",
            "unsandboxed shell",
            "final report",
            "Git, package installation, parent-project builds, or network access",
            "Authorization does not relax",
            "Do not rename, remove, or replace the workspace root",
            "Task-relative input paths default",
            "Shared command and file-tool descriptions",
        ] {
            assert!(policy.instructions.contains(pin), "missing {pin}");
        }
        let rendered = crate::runtime::rendered_instructions(policy);
        let declaration: serde_json::Value = serde_json::from_str(
            rendered
                .split_once("## Workflow policy: builder\n")
                .unwrap()
                .1
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            declaration["workspace"],
            serde_json::json!({"root": "/startup/pages/book", "startup": "/startup"})
        );
        assert!(!policy.orchestration);
        for denied in [
            "question",
            "launch_subtasks",
            "skill",
            "skill_read",
            "create_plan",
            "update_plan",
            "read_plan",
            "submit_plan",
            "reconcile_reports",
        ] {
            assert!(!policy.allows_tool(denied));
        }
    }
}

struct HttpCall {
    request: Value,
    reply: oneshot::Sender<Vec<Value>>,
}

async fn fixture() -> (String, mpsc::UnboundedReceiver<HttpCall>, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(&mut stream);
                let mut length = None;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
                let length = length.unwrap();
                assert!(length < 4 * 1024 * 1024);
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).await.unwrap();
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                let model = request["model"].clone();
                let (reply, receive) = oneshot::channel();
                if tx.send(HttpCall { request, reply }).is_err() {
                    return;
                }
                let Ok(output) = receive.await else {
                    return;
                };
                let id = SubtaskId::generate().to_string();
                let response = json!({"type":"response.completed","sequence_number":1,"response":{
                    "id":id,"object":"response","created_at":0,"status":"completed","error":null,"incomplete_details":null,"instructions":null,"model":model,"max_output_tokens":null,"usage":null,"tools":[],"output":output
                }});
                let body = format!("data: {response}\n\n");
                let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });
    (format!("http://{address}/v1/responses"), rx, server)
}

fn message(text: &str) -> Value {
    json!({"type":"message","id":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":text}]})
}

fn function(id: &str, name: &str, args: Value) -> Value {
    json!({"type":"function_call","id":format!("fc-{id}"),"call_id":id,"name":name,"arguments":args.to_string(),"status":"completed"})
}

fn config(url: &str) -> Config {
    config_with_parallel(url, None)
}

fn config_with_parallel(url: &str, parallel: Option<bool>) -> Config {
    let mut text = format!(
        "[providers.test]\nbase_url = {url:?}\napi_key = 'fixture'\nsupports_websockets = false\n[providers.test.input_token_count]\nenabled = false\n"
    );
    if let Some(parallel) = parallel {
        text.push_str(&format!(
            "[providers.test.additional_params]\nparallel_tool_calls = {parallel}\n"
        ));
    }
    for model in ["root-model", "explore-model", "builder-model"] {
        text.push_str(&format!("[providers.test.models.{model}]\ncontext_window_tokens = 272000\nretained_user_tokens = 20000\nreasoning_levels = ['low','medium','high']\nreasoning_summary_level = 'detailed'\n"));
    }
    text.push_str("[modes]\nbuild = {provider='test',model='root-model',reasoning_level='medium'}\nplan = {provider='test',model='root-model',reasoning_level='medium'}\nreview = {provider='test',model='root-model',reasoning_level='medium'}\nexplore = {provider='test',model='explore-model',reasoning_level='medium'}\nbuilder = {provider='test',model='builder-model',reasoning_level='medium'}\n");
    crate::test_support::parse_fixture(&text).unwrap()
}

fn supervisor_config(
    config: &Config,
    root: &Path,
    events: SessionEventSender,
    limit: usize,
) -> SubtaskSupervisorConfig {
    let models = &config;
    let web_search = config.web_search.clone().map(|resolved| {
        Arc::new(zevria_provider::OpenAiWebSearchExecutor::new(resolved, "root").unwrap())
            as Arc<dyn zevria_session_api::WebSearchExecutor>
    });
    SubtaskSupervisorConfig {
        empty_skills: Arc::new(SkillCatalog::default()),
        explore_factory: ProviderRouterFactory::new(
            ModelRole::Explore,
            models.routing().for_role(ModelRole::Explore).clone(),
            models
                .routing()
                .selection_for_role(ModelRole::Explore)
                .reasoning_level,
            None,
            "fixture preamble",
        ),
        builder_factory: ProviderRouterFactory::new(
            ModelRole::Builder,
            models.routing().for_role(ModelRole::Builder).clone(),
            models
                .routing()
                .selection_for_role(ModelRole::Builder)
                .reasoning_level,
            None,
            "fixture preamble",
        ),
        explore_tools: crate::runtime::build_explore_tools(
            root,
            config.command,
            web_search.clone(),
        )
        .unwrap(),
        web_search,
        startup_workspace: std::fs::canonicalize(root).unwrap(),
        command_config: config.command,
        events,
        subsessions_dir: root.join(".zevria/subsessions/root"),
        compaction: config.compaction_policy().clone(),
        max_concurrent_subtasks: limit,
        incremental_tools: config.session.incremental_tools,
        guidance: zevria_instructions::GuidanceSnapshot::default(),
    }
}

async fn next(rx: &mut mpsc::UnboundedReceiver<HttpCall>) -> HttpCall {
    tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn explore_and_builder_forward_search_progress_without_hosted_child_replay() {
    use zevria_session_api::{SessionUpdate, TurnEvent};
    let root = tempfile::tempdir().unwrap();
    let (url, mut http, server) = fixture().await;
    let mut config = config(&url);
    config.web_search = Some(
        zevria_provider::ResolvedWebSearchConfig::new(
            config.routing().for_role(ModelRole::Build).clone(),
            zevria_foundation::ReasoningLevel::Low,
            None,
            Default::default(),
        )
        .unwrap(),
    );
    let (events, mut receiver) = session_event_channel(256);
    let channels = zevria_session_api::subtask_channels("root", events.clone());
    let child_config = supervisor_config(&config, root.path(), events, 1);
    let subsessions = child_config.subsessions_dir.clone();
    let supervisor = spawn_supervisor(channels.requests, child_config, CancellationToken::new());
    for (kind, model) in [
        (SubtaskKind::Explore, "explore-model"),
        (SubtaskKind::Build, "builder-model"),
    ] {
        let workspace = if kind == SubtaskKind::Build {
            let path = root.path().join("builder");
            std::fs::create_dir(&path).unwrap();
            let path = path.canonicalize().unwrap();
            let reservation = channels.launcher.reserve_workspace(&path).unwrap();
            Some(ChildWorkspace::new(path, "builder".into(), reservation).unwrap())
        } else {
            None
        };
        let turn = TurnContext::new(TurnId::new(1), SessionMode::Build, CancellationToken::new())
            .with_build_subtasks(kind == SubtaskKind::Build);
        let (launch, outcome) = channels
            .launcher
            .launch(
                "outer",
                0,
                "Research",
                kind,
                "Check a version",
                turn,
                workspace,
            )
            .await
            .unwrap();
        let call = next(&mut http).await;
        assert_eq!(call.request["model"], model);
        let tools = call.request["tools"].as_array().unwrap();
        assert_eq!(tools.last().unwrap()["name"], "web_search");
        assert!(tools.iter().all(|tool| tool["type"] == "function"));
        call.reply
            .send(vec![function(
                "search",
                "web_search",
                json!({"query":"Version?"}),
            )])
            .unwrap();
        let isolated = next(&mut http).await;
        assert_eq!(isolated.request["model"], "root-model");
        assert_eq!(isolated.request["tools"][0]["type"], "web_search");
        isolated.reply.send(vec![
            json!({"type":"web_search_call","id":"ws","status":"completed","action":{"type":"open_page","url":"https://example.com"}}),
            message("Version 2."),
        ]).unwrap();
        let continuation = next(&mut http).await;
        assert_eq!(continuation.request["model"], model);
        let inputs = continuation.request["input"].as_array().unwrap();
        assert!(
            inputs
                .iter()
                .any(|item| item["type"] == "function_call_output"
                    && item["output"].to_string().contains("Version 2."))
        );
        assert!(inputs.iter().all(|item| item["type"] != "web_search_call"));
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(update) = receiver.recv().await {
                if let SessionUpdate::Lifecycle(SessionEvent::Subtask(SubtaskEvent::Session {
                    id,
                    event,
                })) = update
                    && id == launch.id
                    && let SessionEvent::Turn(TurnEvent::WebSearchProgress {
                        call_id,
                        activity,
                        ..
                    }) = *event
                {
                    assert_eq!(call_id, "search");
                    assert_eq!(activity[0].action_kind(), Some("open_page"));
                    return;
                }
            }
            panic!("child event channel closed");
        })
        .await
        .expect("child progress arrives while its final answer is still held");
        continuation
            .reply
            .send(vec![message("Finished research")])
            .unwrap();
        assert!(matches!(
            outcome.await.unwrap(),
            SubtaskOutcome::Completed { .. }
        ));
        let items =
            zevria_transcript::transcript::load(&subsessions.join(format!("{}.jsonl", launch.id)))
                .unwrap();
        assert!(items.iter().any(|item| matches!(item, zevria_transcript::transcript::TranscriptItem::ToolResults { metadata, .. } if metadata[0].web_search().is_some())));
    }
    supervisor.abort();
    server.abort();
}

#[tokio::test]
async fn production_build_rejects_builder_launch_before_workspace_or_child_provider() {
    let root = tempfile::tempdir().unwrap();
    let (url, mut http, server) = fixture().await;
    let config = config(&url);
    let (events, mut receiver) = session_event_channel(128);
    let channels = zevria_session_api::subtask_channels("root", events.clone());
    let supervisor = spawn_supervisor(
        channels.requests,
        supervisor_config(&config, root.path(), events.clone(), 1),
        CancellationToken::new(),
    );
    let tools = build_tools(
        root.path(),
        channels.launcher,
        zevria_session_api::question_channels(events.clone()).requester,
        config.command,
        config.session.plan.max_artifact_bytes,
        None,
        None,
    )
    .unwrap();
    let provider = ProviderRouter::root(config.routing(), "fixture", "root").unwrap();
    let transcript = TranscriptWriter::create_with_id(root.path(), "root").unwrap();
    let path = transcript.path().to_path_buf();
    let mut engine = SessionEngine::new(
        provider,
        tools,
        build_session_policies(config.session.plan, false),
        transcript,
        Arc::new(SkillCatalog::default()),
    )
    .unwrap()
    .with_mode_management()
    .with_compaction_policy(config.compaction_policy().clone());
    let engine_task = tokio::spawn(async move {
        engine
            .handle_turn(
                zevria_session_api::TurnCommand::Submit {
                    text: "implement one page".into(),
                    behavior: zevria_foundation::RequestBehavior::Standard,
                    mode: SessionMode::Build,
                    references: Vec::new(),
                },
                &TurnContext::new(TurnId::new(1), SessionMode::Build, CancellationToken::new()),
                &events,
            )
            .await
    });
    let opening = next(&mut http).await;
    assert_eq!(opening.request["model"], "root-model");
    assert!(
        opening.request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "launch_subtasks"),
        "Build retains launch_subtasks for Explore"
    );
    opening
        .reply
        .send(vec![function(
            "denied-builder",
            "launch_subtasks",
            json!({"tasks":[{"title":"Build page","prompt":"write index.html","type":"build","workspace":"pages/book"}]}),
        )])
        .unwrap();
    let continuation = next(&mut http).await;
    assert_eq!(
        continuation.request["model"], "root-model",
        "a denied Build request must never call a child provider"
    );
    let outputs = continuation.request["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .collect::<Vec<_>>();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0]["call_id"], "denied-builder");
    assert!(
        outputs[0]["output"]
            .to_string()
            .contains("/orchestrate <prompt>")
    );
    continuation
        .reply
        .send(vec![message("implemented directly")])
        .unwrap();
    engine_task.await.unwrap().unwrap();
    assert!(http.try_recv().is_err());
    assert!(!root.path().join("pages").exists());
    assert!(!root.path().join(".zevria/subsessions/root").exists());
    assert!(
        zevria_transcript::subtask_launch_metadata(
            &zevria_transcript::transcript::load(&path).unwrap()
        )
        .is_empty()
    );
    while let Ok(update) = receiver.try_recv() {
        assert!(
            !matches!(
                update,
                SessionUpdate::Lifecycle(
                    SessionEvent::Subtask(SubtaskEvent::Launched { .. })
                        | SessionEvent::Subtask(SubtaskEvent::Status { .. })
                        | SessionEvent::Subtask(SubtaskEvent::Session { .. })
                )
            ),
            "denied launches must not publish a child lifecycle"
        );
    }
    supervisor.abort();
    let _ = supervisor.await;
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn ten_real_response_launches_share_limits_and_return_original_slots() {
    for (limit, mixed, separate, parallel) in [
        (
            crate::session_config::SessionConfig::default().max_concurrent_subtasks,
            false,
            false,
            None,
        ),
        (4, false, true, None),
        (4, true, false, Some(false)),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (url, mut http, server) = fixture().await;
        let config = config_with_parallel(&url, parallel);
        let (events, _receiver) = session_event_channel(512);
        let channels =
            zevria_session_api::subtask_channels_with_capacity("root", events.clone(), 2);
        let supervisor = spawn_supervisor(
            channels.requests,
            supervisor_config(&config, root.path(), events.clone(), limit),
            CancellationToken::new(),
        );
        let tools = build_tools(
            root.path(),
            channels.launcher.clone(),
            zevria_session_api::question_channels(events.clone()).requester,
            config.command,
            config.session.plan.max_artifact_bytes,
            None,
            None,
        )
        .unwrap();
        let models = &config;
        let provider = ProviderRouter::root(models.routing(), "fixture", "root").unwrap();
        let transcript = TranscriptWriter::create_with_id(root.path(), "root").unwrap();
        let path = transcript.path().to_path_buf();
        let mut engine = SessionEngine::new(
            provider,
            tools,
            build_session_policies(config.session.plan, false),
            transcript,
            Arc::new(SkillCatalog::default()),
        )
        .unwrap()
        .with_mode_management()
        .with_subtask_concurrency(limit)
        .with_compaction_policy(config.compaction_policy().clone());
        let engine_task = tokio::spawn(async move {
            engine
                .handle_turn(
                    zevria_session_api::TurnCommand::Submit {
                        text: "ten books".into(),
                        behavior: zevria_foundation::RequestBehavior::Orchestrate,
                        mode: SessionMode::Build,
                        references: Vec::new(),
                    },
                    &TurnContext::new(TurnId::new(1), SessionMode::Build, CancellationToken::new())
                        .with_build_subtasks(true),
                    &events,
                )
                .await
        });
        let call = next(&mut http).await;
        let launch_schema = call.request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "launch_subtasks")
            .unwrap();
        assert_eq!(launch_schema["strict"], true);
        assert!(
            launch_schema["parameters"]["properties"]["tasks"]["items"]["required"]
                .as_array()
                .unwrap()
                .contains(&json!("workspace")),
            "strict Responses makes optional fields required-nullable"
        );
        assert_eq!(
            call.request["parallel_tool_calls"],
            Value::Bool(parallel.unwrap_or(true))
        );
        let tasks = (0..10).map(|i| {
            let mut args = json!({"title":format!("Book {i}"),"prompt":format!("BOOK_TASK_{i}"),"type":if !mixed || i % 2 == 0 { "build" } else { "explore" }});
            if !mixed || i % 2 == 0 { args["workspace"] = json!(format!("pages/book-{i}")); }
            else if i % 4 == 1 { args["workspace"] = Value::Null; }
            args
        }).collect::<Vec<_>>();
        let output = if separate {
            tasks
                .into_iter()
                .enumerate()
                .map(|(i, task)| {
                    function(
                        &format!("launch-{i}"),
                        "launch_subtasks",
                        json!({"tasks":[task]}),
                    )
                })
                .collect()
        } else {
            vec![function(
                "launch-batch",
                "launch_subtasks",
                json!({"tasks": tasks}),
            )]
        };
        call.reply.send(output).unwrap();
        let mut seen = 0;
        let mut caches = std::collections::BTreeSet::new();
        while seen < 10 {
            let mut wave = Vec::new();
            for _ in 0..limit.min(10 - seen) {
                wave.push(next(&mut http).await);
            }
            assert!(
                http.try_recv().is_err(),
                "no child beyond execution limit may call its provider"
            );
            for call in wave.into_iter().rev() {
                let input = call.request["input"].to_string();
                let i = (0..10)
                    .find(|i| input.contains(&format!("BOOK_TASK_{i}")))
                    .unwrap();
                assert_eq!(
                    call.request["model"],
                    if !mixed || i % 2 == 0 {
                        "builder-model"
                    } else {
                        "explore-model"
                    }
                );
                let names = call.request["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t["name"].as_str().unwrap())
                    .collect::<Vec<_>>();
                if !mixed || i % 2 == 0 {
                    assert_eq!(names, ["command", "task", "edit", "write", "delete"]);
                    let declaration: serde_json::Value = serde_json::from_str(
                        call.request["instructions"]
                            .as_str()
                            .unwrap()
                            .split_once("## Workflow policy: builder\n")
                            .unwrap()
                            .1
                            .lines()
                            .next()
                            .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        declaration["workspace"],
                        serde_json::json!({
                            "root": std::fs::canonicalize(root.path().join(format!("pages/book-{i}"))).unwrap(),
                            "startup": std::fs::canonicalize(root.path()).unwrap(),
                        })
                    );
                } else {
                    assert_eq!(names, ["command"]);
                }
                assert!(call.request.get("previous_response_id").is_none());
                assert!(
                    caches.insert(
                        call.request["prompt_cache_key"]
                            .as_str()
                            .unwrap()
                            .to_string()
                    )
                );
                call.reply
                    .send(vec![message(&format!("REPORT_{i}"))])
                    .unwrap();
                seen += 1;
            }
        }
        let root_continuation = next(&mut http).await;
        assert_eq!(root_continuation.request["model"], "root-model");
        let input = root_continuation.request["input"].as_array().unwrap();
        let results = input
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .collect::<Vec<_>>();
        assert_eq!(
            call.request["instructions"],
            root_continuation.request["instructions"]
        );
        assert_eq!(call.request["tools"], root_continuation.request["tools"]);
        assert_eq!(
            call.request["prompt_cache_key"],
            root_continuation.request["prompt_cache_key"]
        );
        assert_eq!(results.len(), if separate { 10 } else { 1 });
        for i in 0..10 {
            let result = results[if separate { i } else { 0 }];
            assert_eq!(
                result["call_id"],
                if separate {
                    format!("launch-{i}")
                } else {
                    "launch-batch".into()
                }
            );
            assert!(
                result["output"]
                    .to_string()
                    .contains(&format!("REPORT_{i}"))
            );
            assert!(!result["output"].to_string().contains("queue is full"));
        }
        root_continuation
            .reply
            .send(vec![message("all done")])
            .unwrap();
        if separate {
            let correction = next(&mut http).await;
            assert!(
                correction.request["input"]
                    .to_string()
                    .contains("one engine correction")
            );
            correction
                .reply
                .send(vec![message("cannot decompose further")])
                .unwrap();
        }
        engine_task.await.unwrap().unwrap();
        let items = zevria_transcript::transcript::load(&path).unwrap();
        let metadata = zevria_transcript::subtask_launch_metadata(&items);
        assert_eq!(metadata.len(), 10);
        for child in metadata.values() {
            assert!(
                root.path()
                    .join(format!(".zevria/subsessions/root/{}.jsonl", child.id))
                    .is_file()
            );
            if let Some(path) = &child.workspace {
                assert!(
                    channels
                        .launcher
                        .reserve_workspace(root.path().join(path))
                        .is_ok()
                );
            }
        }
        supervisor.abort();
        let _ = supervisor.await;
        server.abort();
    }
}
