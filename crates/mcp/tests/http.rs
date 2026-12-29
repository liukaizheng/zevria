#[path = "support/http_fixture.rs"]
mod http_fixture;

use std::{sync::atomic::Ordering, time::Duration};

use http_fixture::{Fixture, server};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;
use zevria_foundation::message::ToolResultContent;
use zevria_foundation::*;
use zevria_mcp::{McpConfigSource, McpManager};
use zevria_session_api::{TurnContext, mcp::McpSessionService};
use zevria_tool_runtime::RegistryBuilder;
use zevria_tool_runtime::{Execution, ToolContext};

async fn execute(
    tools: &zevria_tool_runtime::Registry,
    name: &str,
    args: &str,
    cancel: CancellationToken,
) -> Execution {
    let mut context = ToolContext::default();
    context.turn = Some(TurnContext::new(TurnId::new(1), SessionMode::Build, cancel));
    context.access = Some(McpToolAccess::AllEnabled);
    let tool = tools.snapshot().get(name).unwrap().clone();
    tool.execute(args.to_owned(), context).await
}

#[tokio::test]
async fn http_discovery_calls_policy_notifications_and_cleanup() {
    let fixture = Fixture::default();
    let (url, server) = server(fixture.clone(), false, true).await;
    let dir = tempfile::tempdir().unwrap();
    let tools = RegistryBuilder::new().build();
    let source = McpConfigSource {
        revision: "fixture".into(),
        config: serde_json::from_value(json!({
            "max_output_bytes":1024, "startup_timeout_seconds":10, "tool_timeout_seconds":1,
            "servers":{"fixture":{"url":url,"required":true}}
        }))
        .unwrap(),
        ..Default::default()
    };
    let manager = McpManager::start(source, vec![], dir.path().into(), tools.clone(), None)
        .await
        .unwrap();
    let name: McpServerName = "fixture".parse().unwrap();
    assert!(manager.tool_allowed(McpToolAccess::PlanScoped, "mcp__fixture__read"));
    assert!(!manager.tool_allowed(McpToolAccess::PlanScoped, "mcp__fixture__fail"));
    assert!(manager.tool_allowed(McpToolAccess::PlanScoped, MCP_READ_RESOURCE_TOOL_NAME));
    assert_eq!(
        manager.active_instructions(McpToolAccess::AllEnabled)[0].body,
        "Use the sample catalog."
    );
    let McpManagementResult::View { view } = manager.query_view(&McpManagementRequest::Inspect {
        server: name.clone(),
    }) else {
        panic!("inspect")
    };
    assert_eq!(
        view.selected.unwrap().templates[0].uri_template,
        "fixture://{id}"
    );
    let cancel = CancellationToken::new();
    let result = execute(&tools, "mcp__fixture__read", "{}", cancel.clone()).await;
    assert!(result.is_success());
    assert!(result.output().render().contains("MCP output truncated"));
    assert!(
        result
            .output()
            .as_content()
            .iter()
            .any(|block| matches!(block, ToolResultContent::Image(_)))
    );
    assert!(
        matches!(result.effects.detail.clone(), Some(ToolResultDetail::Mcp(detail)) if detail.truncated)
    );
    let result = execute(&tools, "mcp__fixture__fail", "{}", cancel.clone()).await;
    assert!(!result.is_success());
    assert!(result.output().render().contains("fixture tool error"));
    let result = execute(&tools, MCP_LIST_RESOURCES_TOOL_NAME, "{}", cancel.clone()).await;
    assert!(result.output().render().contains("fixture://index"));
    let result = execute(
        &tools,
        MCP_READ_RESOURCE_TOOL_NAME,
        r#"{"server":"fixture","uri":"fixture://index"}"#,
        cancel.clone(),
    )
    .await;
    assert!(result.output().render().contains("Fixture content"));
    assert!(
        result
            .output()
            .as_content()
            .iter()
            .any(|block| matches!(block, ToolResultContent::Image(_)))
    );
    let prompt = manager
        .get_prompt(
            McpToolAccess::PlanScoped,
            name,
            "summarize".into(),
            Default::default(),
            cancel.clone(),
        )
        .await
        .unwrap();
    assert!(
        prompt
            .text_projection()
            .starts_with("[MCP prompt: fixture:summarize]")
    );
    assert_eq!(prompt.images().count(), 1);

    let cancellation = async {
        fixture.started.notified().await;
        cancel.cancel();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(
            execute(&tools, "mcp__fixture__slow", "{}", cancel.clone()),
            cancellation
        )
    })
    .await
    .expect("slow request reached the fixture and cancelled");
    assert!(!result.is_success());
    assert!(result.effects.cancelled);
    tokio::time::timeout(Duration::from_secs(4), fixture.stopped.notified())
        .await
        .unwrap();
    let result = execute(&tools, "mcp__fixture__slow", "{}", CancellationToken::new()).await;
    assert!(result.output().render().contains("timed out"));
    tokio::time::timeout(Duration::from_secs(4), fixture.stopped.notified())
        .await
        .unwrap();

    let mut changes = manager.changes();
    fixture.extra.store(true, Ordering::Relaxed);
    let peer = fixture.peer.lock().unwrap().clone().unwrap();
    peer.notify_tool_list_changed().await.unwrap();
    tokio::time::timeout(Duration::from_secs(4), changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert!(!tools.snapshot().contains("mcp__fixture__added"));
    assert!(!manager.tool_allowed(McpToolAccess::AllEnabled, "mcp__fixture__added"));
    assert!(manager.sync_pending_updates().await.is_some());
    assert!(tools.snapshot().contains("mcp__fixture__added"));
    assert!(manager.tool_allowed(McpToolAccess::AllEnabled, "mcp__fixture__added"));
    assert!(!manager.tool_allowed(McpToolAccess::PlanScoped, "mcp__fixture__added"));
    assert!(manager.tool_allowed(McpToolAccess::PlanScoped, "mcp__fixture__read"));
    assert!(manager.tool_allowed(McpToolAccess::PlanScoped, MCP_READ_RESOURCE_TOOL_NAME));
    manager.shutdown(Duration::from_secs(5)).await;
    assert!(!tools.snapshot().contains("mcp__fixture__read"));
    assert_eq!(fixture.deletes.load(Ordering::Relaxed), 1);
    server.abort();
}

#[tokio::test]
async fn aborting_startup_closes_a_parked_http_handshake_socket() {
    for sse in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let source = McpConfigSource {
            revision: "parked".into(),
            config: serde_json::from_value(json!({
                "servers": { "parked": { "url": format!("http://{address}/mcp") } }
            }))
            .unwrap(),
            ..Default::default()
        };
        let startup = tokio::spawn(McpManager::start(
            source,
            vec![],
            workspace.path().into(),
            RegistryBuilder::new().build(),
            None,
        ));
        let mut socket = tokio::time::timeout(Duration::from_secs(5), async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            assert!(socket.read_line(&mut line).await.unwrap() > 0);
            assert!(line.starts_with("POST "));
            loop {
                line.clear();
                assert!(socket.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
            }
            socket
        })
        .await
        .expect("HTTP handshake reached the server");
        if sse {
            socket.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
            // Let the client enter the event stream without an initialize response.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        startup.abort();
        assert!(matches!(startup.await, Err(error) if error.is_cancelled()));
        let closed =
            tokio::time::timeout(Duration::from_secs(2), socket.read_to_end(&mut Vec::new()))
                .await
                .expect("aborting startup must drop the HTTP request, not only its observer");
        assert!(
            closed.is_ok()
                || closed.is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionReset)
        );
    }
}

#[tokio::test]
async fn http_refreshes_command_credentials_after_401_and_hides_url_query() {
    #[cfg(windows)]
    let shell = zevria_foundation::shell::frozen()
        .unwrap()
        .executable()
        .to_owned();
    #[cfg(not(windows))]
    let shell = "/bin/sh";
    let fixture = Fixture::default();
    let (url, server) = server(fixture, true, false).await;
    let dir = tempfile::tempdir().unwrap();
    let mut source = McpConfigSource { revision: "fixture".into(), config: serde_json::from_value(json!({
        "startup_timeout_seconds": 10,
        "servers":{"fixture":{"url":format!("{url}?secret=url-private"),"required":true,"bearer_token":{
            "command":shell, "args":["-c","printf x >> count; read -r value < count; printf %s \"$value\""]
        }}}
    })).unwrap(), ..Default::default() };
    source.config.bind_config_directory(dir.path());
    assert!(!format!("{source:?}").contains("url-private"));
    let manager = McpManager::start(
        source,
        vec![],
        dir.path().into(),
        RegistryBuilder::new().build(),
        None,
    )
    .await
    .unwrap();
    let view = serde_json::to_string(&manager.query_view(&McpManagementRequest::List)).unwrap();
    assert!(!view.contains("url-private") && !view.contains("printf"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("count")).unwrap(),
        "xx"
    );
    manager.shutdown(Duration::from_secs(5)).await;
    server.abort();
}

#[tokio::test]
async fn lazy_http_manager_defers_connection_until_ensure_connected_and_cancellation_closes_socket()
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let source = McpConfigSource {
        revision: "lazy-http".into(),
        config: serde_json::from_value(json!({
            "servers": { "parked": { "url": format!("http://{address}/mcp") } }
        }))
        .unwrap(),
        ..Default::default()
    };
    let manager = McpManager::new(
        source,
        vec![],
        workspace.path().into(),
        RegistryBuilder::new().build(),
        None,
    )
    .unwrap();
    assert_eq!(manager.pending_server_count(), 1);
    assert!(
        tokio::time::timeout(Duration::from_millis(80), listener.accept())
            .await
            .is_err(),
        "McpManager::new must not connect over HTTP"
    );

    let cancel = tokio_util::sync::CancellationToken::new();
    let connect = tokio::spawn({
        let manager = manager.clone();
        let cancel = cancel.clone();
        async move { manager.ensure_connected(cancel, true).await }
    });
    let mut socket = tokio::time::timeout(Duration::from_secs(5), async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut line = String::new();
        assert!(socket.read_line(&mut line).await.unwrap() > 0);
        assert!(line.starts_with("POST "));
        loop {
            line.clear();
            assert!(socket.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
        }
        socket
    })
    .await
    .expect("ensure_connected must open the HTTP handshake");
    cancel.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), connect)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    let closed = tokio::time::timeout(Duration::from_secs(2), socket.read_to_end(&mut Vec::new()))
        .await
        .expect("cancelling ensure_connected must drop the HTTP request");
    assert!(
        closed.is_ok()
            || closed.is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionReset)
    );
    assert_eq!(manager.pending_server_count(), 1);
    manager.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn project_conflicts_with_acp_and_removal_retires_live_http_catalog() {
    struct Reload(McpConfigSource);
    impl zevria_mcp::McpConfigPersister for Reload {
        fn load(&self) -> anyhow::Result<McpConfigSource> {
            Ok(self.0.clone())
        }
        fn set_enabled(
            &self,
            _: &str,
            _: &McpServerName,
            _: bool,
        ) -> anyhow::Result<McpConfigSource> {
            unreachable!()
        }
    }
    let fixture = Fixture::default();
    let (url, task) = server(fixture.clone(), false, true).await;
    let dir = tempfile::tempdir().unwrap();
    let mut active = McpConfigSource {
        config: serde_json::from_value(json!({"servers":{"fixture":{"url":url, "required":true}}}))
            .unwrap(),
        ..Default::default()
    };
    let name: McpServerName = "fixture".parse().unwrap();
    active.project = Some(McpProjectView {
        file: "project".into(),
        error: None,
    });
    active.project_servers.insert(name.clone(), false);
    let empty = McpConfigSource::default();
    let tools = RegistryBuilder::new().build();
    let new = |source, next, delegated| {
        McpManager::new(
            source,
            delegated,
            dir.path().into(),
            tools.clone(),
            Some(std::sync::Arc::new(Reload(next))),
        )
    };
    let delegation = || {
        vec![AcpMcpServerSpec::Http {
            name: name.clone(),
            url: url.clone(),
            headers: Default::default(),
        }]
    };
    assert!(new(active.clone(), empty.clone(), delegation()).is_err());
    let acp = new(empty.clone(), empty.clone(), delegation()).unwrap();
    assert_eq!(acp.pending_server_count(), 1);
    acp.shutdown(Duration::from_secs(1)).await;
    let dormant = new(empty.clone(), active.clone(), vec![]).unwrap();
    dormant.manage(McpManagementRequest::Reload).await;
    let McpManagementResult::View { view } = dormant.query_view(&McpManagementRequest::List) else {
        panic!()
    };
    assert!(view.reopen_required);
    assert_eq!(dormant.pending_server_count(), 0);
    assert!(matches!(
        dormant
            .manage(McpManagementRequest::Reconnect {
                server: name.clone()
            })
            .await,
        McpManagementResult::Error { .. }
    ));
    dormant.shutdown(Duration::from_secs(1)).await;
    assert_eq!(fixture.requests.load(Ordering::Relaxed), 0);
    let manager = new(active, empty, vec![]).unwrap();
    manager
        .ensure_connected(CancellationToken::new(), true)
        .await
        .unwrap();
    assert!(!manager.prompt_catalog().is_empty());
    assert!(manager.tool_allowed(McpToolAccess::PlanScoped, "mcp__fixture__read"));
    manager.manage(McpManagementRequest::Reload).await;
    assert!(manager.prompt_catalog().is_empty());
    assert!(
        manager
            .active_instructions(McpToolAccess::AllEnabled)
            .is_empty()
    );
    assert!(!manager.tool_allowed(McpToolAccess::AllEnabled, "mcp__fixture__read"));
    assert!(!tools.snapshot().contains(MCP_READ_RESOURCE_TOOL_NAME));
    assert!(!tools.snapshot().contains("mcp__fixture__read"));
    manager.shutdown(Duration::from_secs(1)).await;
    task.abort();
}
