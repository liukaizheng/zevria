//! One root session owns its connections and stages catalog changes until a turn boundary.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, RwLock, Weak},
    time::Duration,
};

use futures_util::FutureExt as _;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use zevria_foundation::{
    AcpMcpServerSpec, McpManagementRequest, McpManagementResult, McpServerName, McpServerOrigin,
    McpServerStatus, McpToolAccess,
};
use zevria_session_api::mcp::{McpEnsureOutcome, McpSessionService, McpSyncSummary};
use zevria_tool_runtime::Registration;
use zevria_tool_runtime::Registry;

use crate::{
    catalog::Catalog,
    config::{McpConfig, McpConfigPersister, McpConfigSource, McpServerConfig},
    resource_tools,
    transport::StderrTail,
};

mod connection;
mod service;
mod state;

use connection::{Connection, close_connections, signal};
pub(crate) use state::Target;
use state::{Entry, State};

pub struct McpManager {
    state: RwLock<State>,
    http: tokio::sync::OnceCell<reqwest::Client>,
    mutations: tokio::sync::Mutex<()>,
    changes: watch::Sender<u64>,
    tools: Registry,
    workspace: PathBuf,
    root: Option<String>,
    execution: bool,
    delegated: BTreeMap<McpServerName, McpServerConfig>,
    store: Option<Arc<dyn McpConfigPersister>>,
    this: Weak<Self>,
    stop: CancellationToken,
}

impl McpManager {
    /// Validate configuration and build a lazy manager without opening any
    /// subprocesses, HTTP connections, or credential helpers.
    pub fn new(
        source: McpConfigSource,
        delegated: Vec<AcpMcpServerSpec>,
        workspace: PathBuf,
        tools: Registry,
        store: Option<Arc<dyn McpConfigPersister>>,
    ) -> anyhow::Result<Arc<Self>> {
        let mut specs = BTreeMap::new();
        for spec in delegated {
            let (name, spec) = McpServerConfig::delegated(spec);
            spec.validate()
                .map_err(|error| anyhow::anyhow!("delegated MCP server {name}: {error}"))?;
            anyhow::ensure!(
                specs.insert(name, spec).is_none(),
                "duplicate ACP MCP server name"
            );
        }
        source.config.validate()?;
        let root = std::path::absolute(&workspace)
            .ok()
            .and_then(|path| url::Url::from_directory_path(path).ok())
            .map(|url| url.to_string());
        let (changes, _) = watch::channel(0);
        let manager = Arc::new_cyclic(|this| Self {
            state: RwLock::new(State {
                source: source.clone(),
                entries: BTreeMap::new(),
                managed: None,
                wire_index: HashMap::new(),
                resource_access: Vec::new(),
                generation: 0,
                sync_needed: false,
                pending_diagnostics: Vec::new(),
            }),
            http: tokio::sync::OnceCell::new(),
            mutations: tokio::sync::Mutex::new(()),
            changes,
            tools,
            workspace,
            root,
            execution: source.config.enabled
                && (!source.config.servers.is_empty() || !specs.is_empty()),
            delegated: specs,
            store,
            this: this.clone(),
            stop: CancellationToken::new(),
        });
        manager.validate_delegation(&source.config)?;
        let entries = manager
            .server_configs(&source)
            .map(|(name, spec, origin)| {
                (
                    name.clone(),
                    Entry::initial(name.clone(), origin, spec.clone(), source.config.enabled),
                )
            })
            .collect();
        manager.state.write().unwrap().entries = entries;
        Ok(manager)
    }

    /// Validate and eagerly connect all enabled servers (used by CLI probes and tests).
    pub async fn start(
        source: McpConfigSource,
        delegated: Vec<AcpMcpServerSpec>,
        workspace: PathBuf,
        tools: Registry,
        store: Option<Arc<dyn McpConfigPersister>>,
    ) -> anyhow::Result<Arc<Self>> {
        let manager = Self::new(source, delegated, workspace, tools, store)?;
        let outcome = manager
            .ensure_connected_inner(CancellationToken::new(), true, false)
            .boxed()
            .await?;
        if !outcome.required_failures.is_empty() {
            manager.shutdown(Duration::from_secs(5)).await;
            anyhow::bail!(
                "required MCP servers failed: {}",
                outcome.required_failures.join(", ")
            );
        }
        Ok(manager)
    }

    pub fn execution_available(&self) -> bool {
        self.execution
    }

    pub(super) fn pending_count(&self) -> usize {
        let state = self.state.read().unwrap();
        if !self.execution || self.stop.is_cancelled() || !state.source.config.enabled {
            return 0;
        }
        state
            .entries
            .values()
            .filter(|entry| entry.needs_initial_connect(true))
            .count()
    }

    pub(super) async fn ensure_connected_inner(
        &self,
        cancellation: CancellationToken,
        mark_synced: bool,
        bump_generation: bool,
    ) -> anyhow::Result<McpEnsureOutcome> {
        if self.pending_count() == 0 {
            return Ok(McpEnsureOutcome::default());
        }
        let _operation = tokio::select! {
            biased;
            () = self.stop.cancelled() => anyhow::bail!("The MCP session is shutting down."),
            () = cancellation.cancelled() => anyhow::bail!("MCP startup cancelled."),
            guard = self.mutations.lock() => guard,
        };
        let (source, to_open, previous_statuses) = {
            let mut state = self.state.write().unwrap();
            if self.stop.is_cancelled() {
                anyhow::bail!("The MCP session is shutting down.");
            }
            if cancellation.is_cancelled() {
                anyhow::bail!("MCP startup cancelled.");
            }
            let global_enabled = state.source.config.enabled;
            let mut to_open = Vec::new();
            let mut previous_statuses = Vec::new();
            for (name, entry) in &mut state.entries {
                if entry.needs_initial_connect(global_enabled) {
                    previous_statuses.push((name.clone(), entry.status.clone()));
                    entry.status = McpServerStatus::Connecting;
                    to_open.push((name.clone(), entry.config.clone(), entry.origin));
                }
            }
            if to_open.is_empty() {
                return Ok(McpEnsureOutcome::default());
            }
            (state.source.clone(), to_open, previous_statuses)
        };
        struct RollbackConnecting<'a> {
            manager: &'a McpManager,
            previous: Vec<(McpServerName, McpServerStatus)>,
            armed: bool,
        }
        impl Drop for RollbackConnecting<'_> {
            fn drop(&mut self) {
                if self.armed {
                    let mut state = self.manager.state.write().unwrap();
                    for (name, status) in std::mem::take(&mut self.previous) {
                        if let Some(entry) = state.entries.get_mut(&name)
                            && matches!(entry.status, McpServerStatus::Connecting)
                        {
                            entry.status = status;
                        }
                    }
                }
            }
        }
        let mut rollback = RollbackConnecting {
            manager: self,
            previous: previous_statuses,
            armed: true,
        };
        let opened = self
            .open_servers_cancellable(
                &source.config,
                to_open
                    .iter()
                    .map(|(name, spec, origin)| (name, spec, *origin)),
                Some(&cancellation),
            )
            .boxed()
            .await;
        if cancellation.is_cancelled() || self.stop.is_cancelled() {
            let retiring = opened
                .into_values()
                .filter_map(|entry| entry.connection)
                .map(|conn| (conn.stop.clone(), conn.closed.clone()));
            close_connections(retiring, Duration::from_secs(2)).await;
            if self.stop.is_cancelled() {
                anyhow::bail!("The MCP session is shutting down.");
            }
            anyhow::bail!("MCP startup cancelled.");
        }
        let (summary, required_failures, notify_root) = {
            let mut state = self.state.write().unwrap();
            if self.stop.is_cancelled() {
                drop(state);
                let retiring = opened
                    .into_values()
                    .filter_map(|entry| entry.connection)
                    .map(|conn| (conn.stop.clone(), conn.closed.clone()));
                close_connections(retiring, Duration::from_secs(2)).await;
                anyhow::bail!("The MCP session is shutting down.");
            }
            rollback.armed = false;
            let mut diagnostics = Vec::new();
            for (name, entry) in opened {
                if !entry.config.required
                    && let McpServerStatus::Failed { error, .. } = entry.status()
                {
                    diagnostics.push(format!("MCP '{name}': {error}"));
                }
                state.entries.insert(name, entry);
            }
            let required_failures: Vec<_> = state
                .entries
                .values()
                .filter_map(|entry| {
                    (state.source.config.enabled
                        && entry.config.enabled
                        && entry.config.required
                        && matches!(
                            entry.status(),
                            McpServerStatus::Failed { .. }
                                | McpServerStatus::Disconnected
                                | McpServerStatus::Pending
                        ))
                    .then_some(entry.server.to_string())
                })
                .collect();
            if bump_generation {
                state.generation += 1;
            }
            state.rebuild_access_index();
            if mark_synced {
                state.sync_needed = false;
                let mut combined = std::mem::take(&mut state.pending_diagnostics);
                combined.extend(diagnostics);
                let summary = state.sync_summary(combined);
                (Some(summary), required_failures, false)
            } else {
                state.sync_needed = true;
                state.pending_diagnostics.extend(diagnostics);
                (None, required_failures, true)
            }
        };
        self.publish_registry();
        if notify_root {
            signal(&self.changes);
        }
        Ok(McpEnsureOutcome {
            summary,
            required_failures,
        })
    }

    fn validate_delegation(&self, config: &McpConfig) -> anyhow::Result<()> {
        if let Some(name) = self
            .delegated
            .keys()
            .find(|name| config.servers.contains_key(*name))
        {
            anyhow::bail!("ACP MCP server '{name}' conflicts with a configured server");
        }
        Ok(())
    }

    fn server_configs<'a>(
        &'a self,
        source: &'a McpConfigSource,
    ) -> impl Iterator<Item = (&'a McpServerName, &'a McpServerConfig, McpServerOrigin)> {
        source
            .config
            .servers
            .iter()
            .map(|(name, spec)| (name, spec, source.origin(name)))
            .chain(
                self.delegated
                    .iter()
                    .map(|(name, spec)| (name, spec, McpServerOrigin::Acp)),
            )
    }

    /// Called with mutation ownership. Build definitions under a read lock so
    /// concurrent authorization and picker queries do not wait for schema work.
    fn publish_registry(&self) {
        let mut tools = {
            let state = self.state.read().unwrap();
            let mut tools = Vec::<Registration>::new();
            if !self.stop.is_cancelled() && state.source.config.enabled {
                if state
                    .resource_access
                    .iter()
                    .any(|flags| flags.allows(McpToolAccess::AllEnabled))
                {
                    // Keep the built-ins before wire tools to preserve the
                    // advertised order and the cacheable prefix.
                    tools.extend(resource_tools::helpers(self.this.clone()));
                }
                for entry in state.entries.values() {
                    let Some(target) = entry.target(&state.source.config) else {
                        continue;
                    };
                    for (name, wire) in &entry.wire_names {
                        if entry.config.tool_enabled(name) {
                            let tool = &entry.catalog.tools[name];
                            tools.push(resource_tools::external_tool(target.clone(), tool, wire));
                        }
                    }
                }
            }
            tools
        };
        let mut state = self.state.write().unwrap();
        if self.stop.is_cancelled() {
            tools.clear();
        }
        match self.tools.publish(state.managed.as_ref(), tools) {
            Ok(token) => state.managed = token,
            Err(error) => tracing::warn!(%error,"rejected MCP tool registration"),
        }
    }

    fn sync(&self) -> Option<McpSyncSummary> {
        let mut state = self.state.write().unwrap();
        if self.stop.is_cancelled() {
            // Leave connection handles for shutdown to await.
            return None;
        }
        let mut changed = false;
        for entry in state.entries.values_mut() {
            let Some(conn) = &entry.connection else {
                continue;
            };
            if !conn.live() {
                entry.connection = None;
                entry.status = McpServerStatus::Disconnected;
                entry.set_catalog(Catalog::default());
                changed = true;
                continue;
            }
            let staged = conn.staged.lock().unwrap().take();
            if let Some(catalog) = staged
                && catalog != entry.catalog
            {
                entry.set_catalog(catalog);
                changed = true;
            }
        }
        if changed {
            state.generation += 1;
            state.rebuild_access_index();
        }
        let diagnostics = std::mem::take(&mut state.pending_diagnostics);
        let summary =
            (std::mem::take(&mut state.sync_needed) || changed || !diagnostics.is_empty())
                .then(|| state.sync_summary(diagnostics));
        drop(state);
        if changed {
            self.publish_registry();
        }
        summary
    }

    async fn commit_opened(
        &self,
        entries: impl IntoIterator<Item = (McpServerName, Entry)>,
        update: impl FnOnce(&mut State),
    ) -> McpManagementResult {
        {
            let mut state = self.state.write().unwrap();
            if !self.stop.is_cancelled() {
                update(&mut state);
                state.entries.extend(entries);
                state.generation += 1;
                // Changed already tells the engine to invalidate its plan.
                state.sync_needed = false;
                state.rebuild_access_index();
                let changed = state.changed(false);
                drop(state);
                self.publish_registry();
                return changed;
            }
        }
        // Other servers may already have opened successfully while one was
        // cancelled. Await their closure; they were never installed in state.
        let retiring = entries
            .into_iter()
            .filter_map(|(_, entry)| entry.connection)
            .map(|conn| (conn.stop.clone(), conn.closed.clone()));
        close_connections(retiring, Duration::from_secs(5)).await;
        closed()
    }

    // Update a management-only session or retire an invalid configuration
    // without starting any connections.
    async fn install_offline(&self, source: McpConfigSource) -> McpManagementResult {
        let (retiring, changed) = {
            let mut state = self.state.write().unwrap();
            if self.stop.is_cancelled() {
                return closed();
            }
            let mut previous = std::mem::take(&mut state.entries);
            for (name, spec, origin) in self.server_configs(&source) {
                let same = previous.get(name).is_some_and(|entry| {
                    entry.origin == origin
                        && entry.config == *spec
                        && source.config.enabled == state.source.config.enabled
                        && spec.startup_timeout(&source.config)
                            == spec.startup_timeout(&state.source.config)
                });
                let entry = if same {
                    previous.remove(name).unwrap()
                } else {
                    Entry::initial(name.clone(), origin, spec.clone(), source.config.enabled)
                };
                state.entries.insert(name.clone(), entry);
            }
            let retiring = previous
                .into_values()
                .filter_map(|entry| entry.connection)
                .map(|conn| {
                    conn.stop.cancel();
                    (conn.stop.clone(), conn.closed.clone())
                })
                .collect::<Vec<_>>();
            state.source = source;
            state.pending_diagnostics.clear();
            state.generation += 1;
            state.rebuild_access_index();
            state.sync_needed = true;
            (retiring, state.changed(false))
        };
        self.publish_registry();
        signal(&self.changes);
        close_connections(retiring, Duration::from_secs(5)).await;
        self.state.write().unwrap().sync_needed = false;
        changed
    }

    async fn invalidate(&self, message: String) -> McpManagementResult {
        // A broken reload must not keep an obsolete project or re-enable ACP.
        let mut source = McpConfigSource::default();
        source.config.enabled = false;
        self.install_offline(source).await;
        self.state.write().unwrap().sync_needed = true;
        McpManagementResult::error("config", message)
    }

    async fn mutate(&self, request: McpManagementRequest) -> McpManagementResult {
        let _operation = self.mutations.lock().await;
        if self.stop.is_cancelled() {
            return closed();
        }
        match request {
            McpManagementRequest::Reload => {
                let source = if let Some(store) = self.store.clone() {
                    match tokio::task::spawn_blocking(move || store.load()).await {
                        Ok(Ok(source)) => source,
                        Ok(Err(error)) => {
                            return self
                                .invalidate(format!("Could not reload MCP configuration: {error}"))
                                .await;
                        }
                        Err(_) => {
                            return self
                                .invalidate("Could not reload MCP configuration.".into())
                                .await;
                        }
                    }
                } else {
                    self.state.read().unwrap().source.clone()
                };
                if let Err(error) = source
                    .config
                    .validate()
                    .and_then(|()| self.validate_delegation(&source.config))
                {
                    return self
                        .invalidate(format!("Could not reload MCP configuration: {error}"))
                        .await;
                }
                if !self.execution {
                    return self.install_offline(source).await;
                }
                let mut preserved = BTreeSet::new();
                let mut reopen = Vec::new();
                let retiring = {
                    let state = self.state.read().unwrap();
                    for (name, spec, origin) in self.server_configs(&source) {
                        if source.config.enabled
                            && state.entries.get(name).is_some_and(|entry| {
                                entry.config == *spec
                                    && entry.origin == origin
                                    && spec.startup_timeout(&source.config)
                                        == spec.startup_timeout(&state.source.config)
                                    && entry.connection.as_ref().is_some_and(Connection::live)
                            })
                        {
                            preserved.insert(name.clone());
                        } else {
                            reopen.push((name, spec, origin));
                        }
                    }
                    state
                        .entries
                        .iter()
                        .filter(|(name, _)| !preserved.contains(*name))
                        .filter_map(|(_, entry)| entry.connection.as_ref())
                        .map(|conn| (conn.stop.clone(), conn.closed.clone()))
                        .collect::<Vec<_>>()
                };
                close_connections(retiring, Duration::from_secs(5)).await;
                let entries = self.open_servers(&source.config, reopen).await;
                self.commit_opened(entries, |state| {
                    state.source = source;
                    state.entries.retain(|name, _| preserved.contains(name));
                })
                .await
            }
            McpManagementRequest::Reconnect { server } => {
                if !self.execution {
                    return McpManagementResult::error(
                        "inactive_session",
                        "Start or reopen a session to connect MCP servers.",
                    );
                }
                let (source, config, origin) = {
                    let state = self.state.read().unwrap();
                    let Some(entry) = state.entries.get(&server) else {
                        return McpManagementResult::error(
                            "not_found",
                            format!("Unknown MCP server '{server}'."),
                        );
                    };
                    (state.source.clone(), entry.config.clone(), entry.origin)
                };
                if !source.config.enabled || !config.enabled {
                    return McpManagementResult::error(
                        "disabled",
                        format!("MCP server '{server}' is disabled."),
                    );
                }
                let entry = self
                    .reconnect(&source.config, server.clone(), config, origin)
                    .await;
                self.commit_opened([(server, entry)], |_| {}).await
            }
            McpManagementRequest::SetEnabled {
                expected_revision,
                server,
                enabled,
            } => {
                let revision = {
                    let state = self.state.read().unwrap();
                    if state.revision() != expected_revision {
                        return conflict();
                    }
                    let Some(entry) = state.entries.get(&server) else {
                        return McpManagementResult::error(
                            "not_found",
                            format!("Unknown MCP server '{server}'."),
                        );
                    };
                    if entry.origin == McpServerOrigin::Acp {
                        return McpManagementResult::error(
                            "read_only",
                            "Edit this delegated server in the ACP client.",
                        );
                    }
                    state.source.revision.clone()
                };
                let Some(store) = self.store.clone() else {
                    return McpManagementResult::error(
                        "read_only",
                        "MCP configuration is read-only.",
                    );
                };
                let result = tokio::task::spawn_blocking({
                    let server = server.clone();
                    let revision = revision.clone();
                    move || store.set_enabled(&revision, &server, enabled)
                })
                .await;
                let source = match result {
                    Ok(Ok(source)) => source,
                    Ok(Err(error)) => {
                        return McpManagementResult::error(
                            "config",
                            format!("Could not change MCP configuration: {error}"),
                        );
                    }
                    Err(_) => {
                        return McpManagementResult::error(
                            "config",
                            "Could not change MCP configuration.",
                        );
                    }
                };
                if source.revision == revision {
                    let state = self.state.read().unwrap();
                    return if self.stop.is_cancelled() {
                        closed()
                    } else {
                        state.changed(true)
                    };
                }
                let origin = source.origin(&server);
                let ordinary_edit = {
                    let state = self.state.read().unwrap();
                    let mut expected = state.source.config.clone();
                    expected.servers.get_mut(&server).unwrap().enabled = enabled;
                    expected == source.config && origin == state.entries[&server].origin
                };
                if !ordinary_edit {
                    return self
                        .invalidate("MCP changed during update; reload to review.".into())
                        .await;
                }
                if !self.execution {
                    return self.install_offline(source).await;
                }
                let config = source.config.servers[&server].clone();
                let retiring = {
                    // The write has committed. Publish the persisted revision
                    // and configuration before waiting on any network work.
                    let mut state = self.state.write().unwrap();
                    state.source = source.clone();
                    let entry = state.entries.get_mut(&server).expect("validated server");
                    entry.config = config.clone();
                    if self.stop.is_cancelled() {
                        // Keep the committed configuration, but let shutdown
                        // own the old connection and registry cleanup.
                        return closed();
                    }
                    let conn = entry.connection.take();
                    let active = source.config.enabled && config.enabled;
                    entry.status = if active {
                        McpServerStatus::Disconnected
                    } else {
                        McpServerStatus::Disabled
                    };
                    entry.initialized = !active;
                    entry.connect_ms = None;
                    entry.stderr = StderrTail::default();
                    entry.set_catalog(Catalog::default());
                    state.rebuild_access_index();
                    if conn.is_some() {
                        // A cancelled request won't return Changed. Keep the
                        // catalog invalidation pending for the next engine sync.
                        state.generation += 1;
                        state.sync_needed = true;
                    }
                    conn
                };
                self.publish_registry();
                if let Some(conn) = retiring {
                    signal(&self.changes);
                    close_connections(
                        [(conn.stop.clone(), conn.closed.clone())],
                        Duration::from_secs(5),
                    )
                    .await;
                }
                let entry = self
                    .open(server.clone(), config, origin, &source.config)
                    .await;
                self.commit_opened([(server, entry)], |_| {}).await
            }
            query => self.query_view(&query),
        }
    }
}

impl Drop for McpManager {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn closed() -> McpManagementResult {
    McpManagementResult::error("closed", "The MCP session is shutting down.")
}

fn conflict() -> McpManagementResult {
    McpManagementResult::error(
        "conflict",
        "The MCP configuration or catalog changed. Refresh the view and try again.",
    )
}
