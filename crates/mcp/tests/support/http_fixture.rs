//! Loopback Streamable HTTP fixture shared by transport and CLI tests.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use axum::{
    Router,
    extract::Request,
    http::{Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::*,
    service::{Peer, RequestContext},
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::json;
use tokio::sync::Notify;

#[derive(Clone, Default)]
pub(crate) struct Fixture {
    pub(crate) peer: Arc<Mutex<Option<Peer<RoleServer>>>>,
    pub(crate) requests: Arc<AtomicUsize>,
    pub(crate) extra: Arc<AtomicBool>,
    pub(crate) started: Arc<Notify>,
    pub(crate) stopped: Arc<Notify>,
    pub(crate) deletes: Arc<AtomicUsize>,
}

fn image() -> String {
    zevria_content::PromptImage::from_rgba(1, 1, &[0, 0, 0, 255])
        .unwrap()
        .base64()
}

impl ServerHandler for Fixture {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_protocol_version(ProtocolVersion::V_2025_11_25)
        .with_instructions("  Use the sample catalog.  ")
        .with_server_info(Implementation::new("mcp-fixture", "1"))
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        *self.peer.lock().unwrap() = Some(context.peer.clone());
        let tool = |name| {
            Tool::new(
                name,
                "An example tool",
                Arc::new(
                    json!({"type":"object","properties":{"option":{"type":"string"}}})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
        };
        let mut tools = vec![
            tool("read").with_annotations(ToolAnnotations::new().read_only(true)),
            tool("fail"),
            tool("slow"),
        ];
        if self.extra.load(Ordering::Relaxed) {
            tools.push(tool("added"));
        }
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let result = match params.name.as_ref() {
            "slow" => {
                self.started.notify_one();
                context.ct.cancelled().await;
                self.stopped.notify_one();
                CallToolResult::success(vec![ContentBlock::text("cancelled")])
            }
            "fail" => CallToolResult::error(vec![ContentBlock::text("fixture tool error")]),
            _ => {
                let mut result = CallToolResult::success(vec![
                    ContentBlock::text(format!("start {} end", "abc".repeat(1000))),
                    ContentBlock::image(image(), "image/png"),
                ]);
                result.structured_content = Some(json!({ "fixture": true }));
                result
            }
        };
        Ok(result.into())
    }

    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(vec![Resource::new(
            "fixture://index",
            "Index",
        )]))
    }

    async fn list_resource_templates(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(ListResourceTemplatesResult::with_all_items(vec![
            ResourceTemplate::new("fixture://{id}", "By id"),
        ]))
    }

    async fn read_resource(
        &self,
        p: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text("Fixture content", p.uri),
            ResourceContents::blob(image(), "fixture://image").with_mime_type("image/png"),
        ])
        .into())
    }

    async fn list_prompts(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        Ok(ListPromptsResult::with_all_items(vec![Prompt::new(
            "summarize",
            Some("Summarize an entry"),
            None,
        )]))
    }

    async fn get_prompt(
        &self,
        _: GetPromptRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        Ok(GetPromptResult::new(vec![
            PromptMessage::new_text(Role::User, "Summarize this."),
            PromptMessage::new(Role::Assistant, ContentBlock::image(image(), "image/png")),
        ])
        .into())
    }
}

pub(crate) async fn server(
    fixture: Fixture,
    require_auth: bool,
    legacy: bool,
) -> (String, tokio::task::JoinHandle<()>) {
    let service = StreamableHttpService::<_, LocalSessionManager>::new(
        {
            let fixture = fixture.clone();
            move || Ok(fixture.clone())
        },
        Default::default(),
        StreamableHttpServerConfig::default().with_legacy_session_mode(legacy),
    );
    let router = Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn(move |req: Request, next: Next| {
            let fixture = fixture.clone();
            async move {
                fixture.requests.fetch_add(1, Ordering::Relaxed);
                if require_auth
                    && req
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        != Some("Bearer xx")
                {
                    return (StatusCode::UNAUTHORIZED, "should not appear in diagnostics")
                        .into_response();
                }
                if req.method() == Method::DELETE {
                    fixture.deletes.fetch_add(1, Ordering::Relaxed);
                }
                let result: Response = next.run(req).await;
                result
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (url, task)
}
