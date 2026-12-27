//! Offline MCP configuration, transactional edits, and one-shot CLI discovery.
use anyhow::Context as _;
use sha2::{Digest as _, Sha256};
use std::{path::PathBuf, time::Duration};
use zevria_foundation::{
    McpManagementRequest, McpManagementResult, McpManagementView, McpServerName,
};
use zevria_mcp::McpManager;
use zevria_session_api::mcp::McpSessionService;

mod store;
pub use store::LocalMcpConfigStore;
pub(crate) use store::check_main_path;
pub use zevria_mcp::{McpConfig, McpConfigPersister, McpConfigSource, McpSettings};

fn digest(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Summarize configuration without executing servers or credential helpers.
pub fn offline_view(source: &McpConfigSource) -> McpManagementView {
    let servers = source
        .config
        .servers
        .iter()
        .map(|(name, config)| {
            config.summary(
                name,
                source.origin(name),
                source.config.enabled,
                source.replaces_global(name),
            )
        })
        .collect();
    McpManagementView {
        global_file: source.global_file.clone(),
        project: source.project.clone(),
        reopen_required: false,
        revision: source.revision.clone(),
        enabled: source.config.enabled,
        servers,
        selected: None,
        diagnostics: vec![],
        prompts: vec![],
    }
}

/// Deliberately bypass model/provider setup. An explicitly disabled server is
/// never started, even for a diagnostic probe; its status is still returned.
pub async fn probe(
    mut source: McpConfigSource,
    workspace: PathBuf,
    server: Option<McpServerName>,
    inspect: bool,
) -> anyhow::Result<McpManagementView> {
    if let Some(name) = &server {
        anyhow::ensure!(
            source.config.servers.contains_key(name),
            "unknown configured MCP server '{name}'"
        );
        source.config.servers.retain(|server, _| server == name);
    } else {
        source.config.servers.retain(|_, server| server.enabled);
    }
    // Report individual failures with latency and diagnostics for CLI tests.
    let required: std::collections::BTreeSet<_> = source
        .config
        .servers
        .iter_mut()
        .filter_map(|(name, server)| std::mem::take(&mut server.required).then(|| name.clone()))
        .collect();
    let request = if inspect {
        McpManagementRequest::Inspect {
            server: server.context("inspect requires a server")?,
        }
    } else {
        McpManagementRequest::List
    };
    let tools = zevria_tool_runtime::RegistryBuilder::new().build();
    let manager = McpManager::start(source, vec![], workspace, tools, None).await?;
    let result = manager.query_view(&request);
    manager.shutdown(Duration::from_secs(5)).await;
    match result {
        McpManagementResult::View { mut view } => {
            for summary in view
                .servers
                .iter_mut()
                .chain(view.selected.iter_mut().map(|s| &mut s.summary))
            {
                summary.required = required.contains(&summary.name);
            }
            Ok(*view)
        }
        McpManagementResult::Error { message, .. } => anyhow::bail!("{message}"),
        _ => unreachable!("MCP probe only queries"),
    }
}
