#[path = "support/http_fixture.rs"]
mod http_fixture;

use std::{sync::atomic::Ordering, time::Duration};

use http_fixture::{Fixture, server};
use rig_agent::tool::server::ToolServer;
use rig_core::{
    message::ToolResultContent,
    tool::{ToolContext, ToolResult},
};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;
use zevria_foundation::*;
use zevria_mcp::{McpConfigSource, McpManager};
use zevria_session_api::{TurnContext, mcp::McpSessionService};

async fn execute(
    tools: &rig_agent::tool::server::ToolServerHandle,
    name: &str,
    args: &str,
    cancel: CancellationToken,
) -> (ToolResult, ToolContext) {
    let mut context = ToolContext::new();
    context.insert_scope(TurnContext::new(TurnId::new(1), SessionMode::Build, cancel));
    context.insert_scope(McpToolAccess::AllEnabled);
    let tool = tools.snapshot().get(name).unwrap().clone();
    let result = tool.execute(args.to_owned(), &mut context).await;
    (result, context)
}

#[tokio::test]
async fn http_discovery_calls_policy_notifications_and_cleanup() {
    let fixture = Fixture::default();
    let (url, server) = server(fixture.clone(), false, true).await;
    let dir = tempfile::tempdir().unwrap();
    let tools = ToolServer::new().run();
    let source = McpConfigSource {
        revision: "fixture".into(),
        config: serde_json::from_value(json!({
            "max_output_bytes":1024, "startup_timeout_seconds":10, "tool_timeout_seconds":1,
            "servers":{"fixture":{"url":url,"required":true}}
        }))
        .unwrap(),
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
    let (result, context) = execute(&tools, "mcp__fixture__read", "{}", cancel.clone()).await;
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
        matches!(context.result::<ToolResultDetail>().unwrap(), Some(ToolResultDetail::Mcp(detail)) if detail.truncated)
    );
    let (result, _) = execute(&tools, "mcp__fixture__fail", "{}", cancel.clone()).await;
    assert!(!result.is_success());
    assert!(result.output().render().contains("fixture tool error"));
    let (result, _) = execute(&tools, MCP_LIST_RESOURCES_TOOL_NAME, "{}", cancel.clone()).await;
    assert!(result.output().render().contains("fixture://index"));
    let (result, _) = execute(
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
    let ((result, context), ()) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(
            execute(&tools, "mcp__fixture__slow", "{}", cancel.clone()),
            cancellation
        )
    })
    .await
    .expect("slow request reached the fixture and cancelled");
    assert!(!result.is_success());
    assert!(context.result::<ToolCancelled>().unwrap().is_some());
    tokio::time::timeout(Duration::from_secs(4), fixture.stopped.notified())
        .await
        .unwrap();
    let (result, _) = execute(&tools, "mcp__fixture__slow", "{}", CancellationToken::new()).await;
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
        };
        let startup = tokio::spawn(McpManager::start(
            source,
            vec![],
            workspace.path().into(),
            ToolServer::new().run(),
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

#[cfg(unix)]
#[tokio::test]
async fn http_refreshes_command_credentials_after_401_and_hides_url_query() {
    let fixture = Fixture::default();
    let (url, server) = server(fixture, true, false).await;
    let dir = tempfile::tempdir().unwrap();
    let mut source = McpConfigSource { revision: "fixture".into(), config: serde_json::from_value(json!({
        "startup_timeout_seconds": 10,
        "servers":{"fixture":{"url":format!("{url}?secret=url-private"),"required":true,"bearer_token":{
            "command":"/bin/sh", "args":["-c","printf x >> count; cat count"]
        }}}
    })).unwrap() };
    source.config.bind_config_directory(dir.path());
    assert!(!format!("{source:?}").contains("url-private"));
    let manager = McpManager::start(
        source,
        vec![],
        dir.path().into(),
        ToolServer::new().run(),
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
    };
    let manager = McpManager::new(
        source,
        vec![],
        workspace.path().into(),
        ToolServer::new().run(),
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
