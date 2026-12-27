//! Staged composition shared by interactive roots and restricted native workers.
//! Read/validate every dependency before preparing a writable transcript. Root
//! capabilities and dependent-task lifetime remain explicit profile choices.
use super::tools::with_web_search_policy;
use super::{
    MCP_SHUTDOWN_GRACE, RestoredAgentRun, RestoredSession, RestoredSubtask, RunningSession,
    SessionIdentity, SessionStart, StartedSession, SubtaskSupervisor, append_guidance_notices,
    build_explore_tools, build_session_policies, build_tools, canonical_workspace,
    command_job_limits, ensure_worker_ignore_guard, guidance_roots, load_session_skills,
    preflight_restoration, prepare_session_lease, sessions_dir, spawn_observed,
    transcript_recovery_notice, worker_policies, worker_tools,
};
use crate::{
    config::Config,
    ensemble::EnsembleSupervisor,
    session_lease::RootSessionLease,
    session_models::ResolvedSessionModels,
    skills::LocalSkillService,
    subtasks::{SubtaskSupervisorConfig, run_supervisor},
};
use anyhow::Context as _;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::mpsc::{Receiver, unbounded_channel};
use zevria_acp::ExecutionProfile;
use zevria_core::SessionEngine;
use zevria_foundation::{AcpMcpServerSpec, McpToolAccess, ModelRole, SessionMode, SessionPolicies};
use zevria_instructions::{SkillCatalog, SkillContext};
use zevria_mcp::{McpConfigPersister, McpConfigSource, McpManager};
use zevria_provider::{OpenAiWebSearchExecutor, ProviderRouter, ProviderRouterFactory};
use zevria_session_api::mcp::McpSessionService;
use zevria_session_api::{
    CommandJobs, PlanImplementationService, QuestionRequester, QuestionResponder, SessionCommand,
    SessionEventReceiver, SessionEventSender, SubtaskLaunchRequest, SubtaskLauncher, TurnCommand,
    WebSearchExecutor, question_channels, session_event_channel, subtask_channels_with_capacity,
};
use zevria_tool_runtime::Registry;
use zevria_transcript::{
    agent_runs_dir,
    transcript::{self, TranscriptItem, TranscriptLoadOutcome, TranscriptWriter},
};

struct ResolvedStartup<'a> {
    config: &'a Config,
    refreshed_models: Option<Config>,
    workspace: PathBuf,
    profile: ExecutionProfile,
    start: SessionStart,
    directory: PathBuf,
    id: String,
    path: PathBuf,
}
impl ResolvedStartup<'_> {
    fn model_config(&self) -> &Config {
        self.refreshed_models.as_ref().unwrap_or(self.config)
    }
}

struct OpenedStorage<'a> {
    resolved: ResolvedStartup<'a>,
    lease: Arc<RootSessionLease>,
    loaded: Option<TranscriptLoadOutcome>,
    models: ResolvedSessionModels,
    initial_items: Vec<TranscriptItem>,
    restored_subtasks: Vec<RestoredSubtask>,
    restored_agent_runs: Vec<RestoredAgentRun>,
    restored_side_chats: Vec<crate::side_chats::Restore>,
}
impl OpenedStorage<'_> {
    fn original_items(&self) -> transcript::Items<'_> {
        self.loaded
            .as_ref()
            .map_or((&self.initial_items).into(), TranscriptLoadOutcome::items)
    }
}

struct RootServices {
    requests: Receiver<SubtaskLaunchRequest>,
    keepalive: SubtaskLauncher,
    ensemble_questions: QuestionRequester,
    skill_service: Arc<LocalSkillService>,
    web_search: Option<Arc<dyn WebSearchExecutor>>,
}
struct SessionServices {
    provider: ProviderRouter,
    tools: Registry,
    policies: SessionPolicies,
    skill_catalog: Arc<SkillCatalog>,
    event_tx: SessionEventSender,
    event_rx: SessionEventReceiver,
    responder: QuestionResponder,
    command_jobs: Option<CommandJobs>,
    startup_notices: Vec<String>,
    mcp: Option<McpStartup>,
    root: Option<RootServices>,
}
struct McpStartup {
    store: Option<Arc<dyn McpConfigPersister>>,
    execution: bool,
    source: McpConfigSource,
    delegated: Vec<AcpMcpServerSpec>,
    tools: Registry,
}
struct RootTasks {
    requests: Receiver<SubtaskLaunchRequest>,
    keepalive: SubtaskLauncher,
}
struct BuiltEngine {
    engine: SessionEngine<ProviderRouter>,
    skill_context: SkillContext,
    event_tx: SessionEventSender,
    event_rx: SessionEventReceiver,
    command_jobs: Option<CommandJobs>,
    startup_notices: Vec<String>,
    mcp: Option<Arc<McpManager>>,
    model_snapshots: Vec<zevria_model::ContextTokenSnapshot>,
    root: Option<(RootTasks, Arc<SubtaskSupervisorConfig>)>,
}

pub(super) async fn start(
    config: &Config,
    workspace: &Path,
    start: SessionStart,
    profile: ExecutionProfile,
    mcp_servers: Vec<AcpMcpServerSpec>,
    include_children: bool,
    workspace_is_canonical: bool,
) -> anyhow::Result<StartedSession> {
    anyhow::ensure!(
        !profile.is_worker() || mcp_servers.is_empty(),
        "ensemble workers cannot connect to delegated MCP servers"
    );
    let resolved = resolve(config, workspace, start, profile, workspace_is_canonical).await?;
    let mut storage = open_storage(resolved, include_children).await?;
    let services = build_services(&storage, mcp_servers).await?;
    let mut built = build_engine(&mut storage, services).await?;
    let fresh_handoff_pending = built.engine.has_pending_fresh_handoff().await;
    let session = spawn(storage, built, fresh_handoff_pending)?;
    finish_startup(session).await
}

/// Keep the command endpoint private until the first handoff commit. A rejected
/// opening must never leave an empty, writable runtime on the reserved ID.
async fn finish_startup(mut session: StartedSession) -> anyhow::Result<StartedSession> {
    if session.restored.opening_work == Some(zevria_session_api::OpeningWork::PlanHandoff) {
        let running = &mut session.running;
        let events = running.event_rx.as_mut().expect("startup owns events");
        let exits = running.exit_rx.as_mut().expect("startup owns exits");
        let admission = tokio::select! {
            biased;
            result = events.wait_for_plan_handoff() => result,
            exit = exits.recv() => Err(anyhow::anyhow!("Build stopped during Plan handoff: {exit:?}")),
        };
        if let Err(error) = admission {
            // All lease holders must retire before the source probes for retry.
            if let Err(shutdown) = session.running.shutdown().await {
                return Err(error.context(format!("Build shutdown also failed: {shutdown:#}")));
            }
            return Err(error);
        }
    }
    Ok(session)
}

async fn resolve<'a>(
    config: &'a Config,
    workspace: &Path,
    start: SessionStart,
    profile: ExecutionProfile,
    workspace_is_canonical: bool,
) -> anyhow::Result<ResolvedStartup<'a>> {
    if profile.is_worker() {
        match &start {
            SessionStart::New {
                inherited_models: Some(_),
            } => anyhow::bail!(
                "model inheritance is only supported for interactive root replacements"
            ),
            SessionStart::FromPlan { .. } => {
                anyhow::bail!("ensemble workers cannot implement a Plan handoff")
            }
            SessionStart::ResumeWithCommand { .. } => {
                anyhow::bail!("ensemble workers cannot accept Plan implementation routing")
            }
            _ => {}
        }
    }
    if matches!(
        &start,
        SessionStart::ResumeWithCommand {
            command: TurnCommand::StartFromPlan { .. },
            ..
        }
    ) {
        anyhow::bail!("StartFromPlan requires a fresh reserved Build, not a resumed session");
    }
    zevria_foundation::shell::prepare_native().await?;
    zevria_foundation::shell::prepare_environment(config.command.shell_environment).await;
    let workspace = workspace.to_path_buf();
    let config_paths = config.source_path.clone().map(|path| {
        let models = config
            .models_path
            .clone()
            .unwrap_or_else(|| zevria_foundation::config::models_path_for(&path));
        (path, models)
    });
    let resume = start.resume_path().map(Path::to_path_buf);
    let (workspace, directory, refreshed_models) =
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let workspace = if workspace_is_canonical {
                workspace
            } else {
                canonical_workspace(&workspace)?
            };
            let directory = sessions_dir(&workspace, profile);
            if let Some(path) = resume {
                {
                    let parent = path.parent().context("missing transcript directory")?;
                    anyhow::ensure!(
                        std::fs::symlink_metadata(parent)?.is_dir()
                            && std::fs::symlink_metadata(&directory)?.is_dir()
                            && parent.canonicalize()? == directory.canonicalize()?,
                        if profile.is_worker() {
                            "worker transcript must be in the ensemble-sessions namespace"
                        } else {
                            "target transcript must be in the runtime's session namespace"
                        }
                    );
                }
                let metadata = std::fs::symlink_metadata(&path).with_context(|| {
                    format!("failed to inspect session transcript at {}", path.display())
                })?;
                anyhow::ensure!(
                    metadata.is_file(),
                    "session transcript at {} is not a regular file",
                    path.display()
                );
            }
            if profile.is_worker() {
                ensure_worker_ignore_guard(&directory)?;
            }
            let models = config_paths
                .map(|(path, models)| Config::load_existing(&path, &models))
                .transpose()?;
            Ok((workspace, directory, models))
        })
        .await
        .context("startup configuration and workspace task failed")??;
    let (id, path) = match start.resume_path() {
        Some(path) => {
            let id = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .with_context(|| {
                    if profile.is_worker() {
                        "unreadable worker session ID".into()
                    } else {
                        format!("the session file {} has no readable name", path.display())
                    }
                })?
                .to_string();
            // A caller may have supplied e.g. sessions/subdir/../id.jsonl.
            // Use the workspace namespace, not the caller's spelling, for
            // the lease, family preflight, writer and eventual cleanup.
            anyhow::ensure!(
                path.extension().is_some_and(|ext| ext == "jsonl"),
                "expected a .jsonl session transcript"
            );
            let path = directory.join(format!("{id}.jsonl"));
            (id, path)
        }
        None => {
            let id = match &start {
                SessionStart::FromPlan { handoff, .. } => {
                    let service = crate::implementations::LocalPlanImplementationService {
                        workspace: workspace.clone(),
                    };
                    let handoff = handoff.clone();
                    tokio::task::spawn_blocking(move || service.check_handoff(&handoff, None))
                        .await
                        .context("Plan reservation lookup failed")??
                }
                SessionStart::New { .. } => transcript::pick_session_id(),
                _ => unreachable!("resume always supplies a path"),
            };
            let path = directory.join(format!("{id}.jsonl"));
            (id, path)
        }
    };
    Ok(ResolvedStartup {
        config,
        refreshed_models,
        workspace,
        profile,
        start,
        directory,
        id,
        path,
    })
}

async fn open_storage(
    resolved: ResolvedStartup<'_>,
    include_children: bool,
) -> anyhow::Result<OpenedStorage<'_>> {
    let lease = prepare_session_lease(&resolved.path).await?;
    let (loaded, sides) = if resolved.start.resume_path().is_some() {
        let path = resolved.path.clone();
        let worker = resolved.profile.is_worker();
        let (outcome, sides) = tokio::task::spawn_blocking(move || {
            if worker {
                Ok((transcript::load_report(&path)?, Vec::new()))
            } else {
                transcript::load_family(&path)
            }
        })
        .await
        .context("transcript family preflight failed")??;
        (Some(outcome), sides)
    } else {
        (None, Vec::new())
    };
    anyhow::ensure!(
        !loaded.as_ref().is_some_and(|outcome| matches!(
            outcome.items().first(),
            Some(TranscriptItem::SideChatOrigin(_))
        )),
        "a Side Chat transcript must be opened through its parent session"
    );
    if let (Some(report), SessionStart::ResumeWithCommand { command, .. }) =
        (&loaded, &resolved.start)
        && matches!(
            command,
            TurnCommand::ReviewImplementation { .. } | TurnCommand::ExecuteImplementationFix { .. }
        )
    {
        crate::implementations::validate_linked_target(report, command.mode())?;
    }
    let inherited = match &resolved.start {
        SessionStart::New { inherited_models }
        | SessionStart::FromPlan {
            inherited_models, ..
        } => inherited_models.as_ref(),
        SessionStart::Resume(_) | SessionStart::ResumeWithCommand { .. } => None,
    };
    let models = crate::session_models::resolve(
        resolved.model_config(),
        &resolved.id,
        loaded.as_ref(),
        inherited,
    )?;
    let mut restored_side_chats = Vec::new();
    let (restored_subtasks, restored_agent_runs) =
        if include_children && !resolved.profile.is_worker() {
            match &loaded {
                Some(outcome) => {
                    let children = transcript::subsessions_dir(&resolved.workspace, &resolved.id);
                    let agents = agent_runs_dir(&resolved.workspace, &resolved.id);
                    restored_side_chats = sides
                        .into_iter()
                        .map(crate::side_chats::restored)
                        .collect::<anyhow::Result<_>>()?;
                    preflight_restoration(&children, &agents, outcome.items()).await?
                }
                None => (Vec::new(), Vec::new()),
            }
        } else {
            (Vec::new(), Vec::new())
        };
    let mut initial_items = Vec::new();
    if loaded.is_none() {
        initial_items.push(TranscriptItem::SessionModels(Box::new(
            models.selections.clone(),
        )));
        if !resolved.profile.is_worker() {
            initial_items.push(TranscriptItem::SessionMode(SessionMode::Build));
        }
    }
    Ok(OpenedStorage {
        resolved,
        lease,
        loaded,
        models,
        initial_items,
        restored_subtasks,
        restored_agent_runs,
        restored_side_chats,
    })
}

async fn build_services(
    storage: &OpenedStorage<'_>,
    mcp_servers: Vec<AcpMcpServerSpec>,
) -> anyhow::Result<SessionServices> {
    let resolved = &storage.resolved;
    let config = resolved.config;
    let (event_tx, event_rx) = session_event_channel(config.session.event_queue_capacity);
    let questions = question_channels(event_tx.clone());
    let web_search = resolved
        .model_config()
        .web_search
        .clone()
        .map(|search| OpenAiWebSearchExecutor::new(search, &resolved.id))
        .transpose()?
        .map(|executor| Arc::new(executor) as Arc<dyn WebSearchExecutor>);
    let search_enabled = web_search.is_some();
    if resolved.profile.is_worker() {
        // Restricted workers never discover/manage skills, mutate models,
        // launch subtasks/ensembles, or project Markdown Plans.
        let skill_catalog = Arc::new(SkillCatalog::default());
        let tools = worker_tools(&resolved.workspace, questions.requester, config, web_search)?;
        let provider = ProviderRouter::root(
            &storage.models.routing,
            &resolved.model_config().session.preamble,
            &resolved.id,
        )?;
        return Ok(SessionServices {
            provider,
            tools,
            policies: with_web_search_policy(worker_policies(), search_enabled),
            skill_catalog,
            event_tx,
            event_rx,
            responder: questions.responder,
            command_jobs: None,
            startup_notices: Vec::new(),
            mcp: None,
            root: None,
        });
    }
    let channels = subtask_channels_with_capacity(
        resolved.id.clone(),
        event_tx.clone(),
        config.session.max_concurrent_subtasks,
    );
    let ensemble_questions = questions.requester.clone();
    let skill_workspace = resolved.workspace.clone();
    let skill_config_path = match &config.source_path {
        Some(path) => path.clone(),
        None => zevria_foundation::config::config_path()?,
    };
    let settings = resolved.model_config().skills.clone();
    let skill_catalog = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let discovery = load_session_skills(&skill_workspace);
        Ok(Arc::new(SkillCatalog::from_discovery(discovery, settings)?))
    })
    .await
    .context("skill catalog loader failed")??;
    let command_jobs = (config.command.max_background_jobs > 0)
        .then(|| CommandJobs::new(command_job_limits(config.command), Some(event_tx.clone())));
    if let Some(jobs) = &command_jobs {
        let history = zevria_transcript::command_history::command_history(storage.original_items());
        jobs.restore_history(history.ids, history.records);
    }
    let mut policies = with_web_search_policy(
        build_session_policies(config.session.plan, command_jobs.is_some()),
        search_enabled,
    );
    let skill_service = Arc::new(LocalSkillService {
        roots: skill_catalog
            .roots
            .clone()
            .expect("startup discovery captured fixed roots"),
        config_path: skill_config_path,
    });
    let keepalive = channels.launcher.clone();
    let tools = build_tools(
        &resolved.workspace,
        channels.launcher,
        questions.requester,
        config.command,
        config.session.plan.max_artifact_bytes,
        command_jobs.clone(),
        web_search.clone(),
    )?;
    let provider = ProviderRouter::root(
        &storage.models.routing,
        &resolved.model_config().session.preamble,
        &resolved.id,
    )?;
    let mut startup_notices = startup_preflight(storage, &provider);
    let store = config
        .source_path
        .as_ref()
        .map(|main| {
            crate::mcp::LocalMcpConfigStore::new(main, &resolved.workspace)
                .map(|store| Arc::new(store) as Arc<dyn McpConfigPersister>)
        })
        .transpose()?;
    let source = if let Some(store) = store.clone() {
        tokio::task::spawn_blocking(move || store.load()).await??
    } else {
        McpConfigSource::from_settings(config.mcp)
    };
    if let Some(error) = source.project.as_ref().and_then(|p| p.error.as_ref()) {
        startup_notices.push(format!("{error} See /mcp."));
    }
    let configured = !source.config.servers.is_empty() || !mcp_servers.is_empty();
    let execution = source.config.enabled && configured;
    if execution {
        policies.policy_mut(SessionMode::Build).mcp_access = McpToolAccess::AllEnabled;
        policies.policy_mut(SessionMode::Plan).mcp_access = McpToolAccess::PlanScoped;
    }
    let mcp =
        (configured || source.project.is_some() || !source.config.enabled).then(|| McpStartup {
            source,
            store,
            execution,
            delegated: mcp_servers,
            tools: tools.clone(),
        });
    Ok(SessionServices {
        provider,
        tools,
        policies,
        skill_catalog,
        event_tx,
        event_rx,
        responder: questions.responder,
        command_jobs,
        startup_notices,
        mcp,
        root: Some(RootServices {
            requests: channels.requests,
            keepalive,
            ensemble_questions,
            skill_service,
            web_search,
        }),
    })
}

fn startup_preflight(storage: &OpenedStorage<'_>, provider: &ProviderRouter) -> Vec<String> {
    let roles = [ModelRole::Build, ModelRole::Plan, ModelRole::Review];
    let assessments = startup_assessments(
        provider,
        storage.original_items(),
        roles
            .iter()
            .map(|role| &storage.models.routing.for_role(*role).profile),
    );
    let mut notices = Vec::new();
    for role in roles {
        let profile = &storage.models.routing.for_role(role).profile;
        let origin = match (&storage.resolved.start, role) {
            (
                SessionStart::Resume(_) | SessionStart::ResumeWithCommand { .. },
                ModelRole::Build | ModelRole::Plan,
            ) => "restored selection",
            (
                SessionStart::New {
                    inherited_models: Some(_),
                }
                | SessionStart::FromPlan {
                    inherited_models: Some(_),
                    ..
                },
                ModelRole::Build | ModelRole::Plan,
            ) => "inherited selection",
            _ => "global default",
        };
        match &assessments[profile] {
            Ok(zevria_model::models::ReplayPreflight::Compatible(_)) => {},
            Ok(zevria_model::models::ReplayPreflight::ConversionRequired { sources }) => notices.push(format!("{} {origin} {} cannot read the checkpoint from {}. History remains inspectable. Use /model to select its source or confirm conversion, or start a fresh session. No conversion call was made.", role.name(), profile, sources.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))),
            Err(error) => notices.push(format!("{} replay preflight failed; generation is blocked until the history is repaired: {error}", role.name())),
        }
    }
    notices
}

fn startup_assessments<'a, 'h>(
    provider: &impl zevria_session_api::ModelProvider,
    items: impl Into<transcript::Items<'h>>,
    profiles: impl IntoIterator<Item = &'a zevria_foundation::ModelProfileRef>,
) -> std::collections::BTreeMap<
    zevria_foundation::ModelProfileRef,
    Result<zevria_model::models::ReplayPreflight, String>,
> {
    let input = transcript::model_input(items);
    let mut assessments = std::collections::BTreeMap::new();
    for profile in profiles {
        assessments.entry(profile.clone()).or_insert_with(|| {
            provider
                .preflight_input(profile, &input)
                .map_err(|error| format!("{error:#}"))
        });
    }
    assessments
}

async fn prepare_writer(
    storage: &mut OpenedStorage<'_>,
) -> anyhow::Result<(TranscriptWriter, Option<TranscriptLoadOutcome>)> {
    let lease = storage.lease.clone();
    match storage.loaded.take() {
        Some(outcome) => tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let _lease = lease;
            let writer = TranscriptWriter::append_loaded(&outcome)?;
            if let Err(error) = outcome.reclaim_orphans(&writer) {
                tracing::warn!(%error,"leaving orphan snapshots in place");
            }
            Ok((writer, Some(outcome)))
        })
        .await
        .context(if storage.resolved.profile.is_worker() {
            "worker writer preparation failed"
        } else {
            "transcript writer preparation failed"
        })?,
        None => {
            let directory = storage.resolved.directory.clone();
            let id = storage.resolved.id.clone();
            let writer = tokio::task::spawn_blocking(move || {
                TranscriptWriter::allocate_with_id(&directory, &id)
            })
            .await
            .context("transcript allocation task failed")??;
            Ok((writer, None))
        }
    }
}

async fn build_engine(
    storage: &mut OpenedStorage<'_>,
    services: SessionServices,
) -> anyhow::Result<BuiltEngine> {
    let (writer, loaded) = prepare_writer(storage).await?;
    let resolved = &storage.resolved;
    let config = resolved.config;
    let SessionServices {
        provider,
        tools,
        policies,
        skill_catalog,
        event_tx,
        event_rx,
        responder,
        command_jobs,
        mut startup_notices,
        mcp,
        root,
    } = services;
    #[cfg(feature = "cache-diagnostics")]
    let provider = provider.with_cache_diagnostics(zevria_provider::CacheDiagnosticContext::new(
        writer.path(),
        &resolved.id,
    ));
    startup_notices.extend(transcript_recovery_notice(
        writer.path(),
        writer.recovered_malformed_lines(),
    ));
    if !resolved.profile.is_worker() {
        tracing::info!(target: "zevria::runtime", session_id = writer.session_id(), path = %writer.path().display(), pending = writer.is_pending(), "opened session transcript storage");
    }
    // The ensemble validates after writer preparation, at the same boundary as
    // before staging. It is never constructed for a restricted worker.
    let root = if let Some(root) = root {
        let ensemble_config = config.ensemble.clone();
        let workspace = resolved.workspace.clone();
        let agent_runs_root = agent_runs_dir(&workspace, &resolved.id);
        let ensemble = tokio::task::spawn_blocking(move || {
            EnsembleSupervisor::new(
                ensemble_config,
                &workspace,
                agent_runs_root,
                root.ensemble_questions,
            )
        })
        .await
        .context("ensemble setup task failed")??;
        Some((
            Arc::new(ensemble),
            root.requests,
            root.keepalive,
            root.skill_service,
            root.web_search,
        ))
    } else {
        None
    };
    let engine = match loaded {
        Some(outcome) => SessionEngine::builder_from_loaded(
            provider,
            tools,
            policies,
            writer,
            skill_catalog,
            outcome,
        )?,
        None => SessionEngine::builder(provider, tools, policies, writer, skill_catalog)?
            .with_transcript_items(std::mem::take(&mut storage.initial_items))?,
    };
    let workspace = resolved.workspace.clone();
    let guidance = tokio::task::spawn_blocking(move || {
        zevria_instructions::load_guidance(&guidance_roots(&workspace))
    })
    .await
    .context("workspace guidance loader failed")?;
    let (engine, root) = match root {
        Some((ensemble, requests, keepalive, skill_service, web_search)) => {
            let mut engine = engine
                .with_incremental_tools(
                    config.session.incremental_tools || mcp.as_ref().is_some_and(|m| m.execution),
                )
                .with_mode_management()
                .with_idle_notifications()
                .with_subtask_concurrency(config.session.max_concurrent_subtasks)
                .with_loaded_guidance(guidance)
                .with_skill_management(skill_service, [true, config.session.plan.allow_skills])?
                .with_compaction_policy(storage.models.compaction.clone())
                .with_question_responder(responder)
                .with_ensemble_launcher(ensemble)
                .with_implementation_service(Arc::new(
                    crate::implementations::LocalPlanImplementationService {
                        workspace: resolved.workspace.clone(),
                    },
                ))
                .with_plans_dir(transcript::plans_dir(&resolved.workspace));
            if let Some(jobs) = &command_jobs {
                engine = engine
                    .with_command_jobs(jobs.clone())
                    .with_job_continuations(config.command.max_automatic_continuations);
            }
            if let Some(path) = &config.source_path {
                engine = engine.with_model_management(
                    Arc::new(crate::models::LocalModelSettings {
                        config_path: path.clone(),
                        models_path: resolved
                            .model_config()
                            .models_path
                            .clone()
                            .unwrap_or_else(|| zevria_foundation::config::models_path_for(path)),
                    }),
                    crate::models::revision(resolved.model_config())?,
                );
            }
            (
                engine,
                Some((
                    RootTasks {
                        requests,
                        keepalive,
                    },
                    web_search,
                )),
            )
        }
        None => (
            engine
                .with_incremental_tools(config.session.incremental_tools)
                .with_loaded_guidance(guidance)
                .with_compaction_policy(storage.models.compaction.clone())
                .with_question_responder(responder),
            None,
        ),
    };
    let mut engine = engine.build()?;
    append_guidance_notices(&mut startup_notices, engine.refresh_application_guidance()?);
    let skill_context = engine.management_skill_context()?;
    if root.is_some() {
        for diagnostic in skill_context.pin_diagnostics() {
            tracing::warn!(target: "zevria::runtime", "{}", diagnostic.message);
        }
    }
    let root = root
        .map(|(root, web_search)| -> anyhow::Result<_> {
            let model_config = resolved.model_config();
            let routing = model_config.routing();
            let factory = |role| {
                let selection = routing.selection_for_role(role);
                ProviderRouterFactory::new(
                    role,
                    routing.for_role(role).clone(),
                    selection.reasoning_level,
                    selection.service_tier,
                    &model_config.session.preamble,
                )
            };
            let config = SubtaskSupervisorConfig {
                explore_factory: factory(ModelRole::Explore),
                builder_factory: factory(ModelRole::Builder),
                explore_tools: build_explore_tools(
                    &resolved.workspace,
                    config.command,
                    web_search.clone(),
                )?,
                web_search,
                startup_workspace: resolved.workspace.clone(),
                empty_skills: Arc::new(SkillCatalog::default()),
                command_config: config.command,
                events: event_tx.clone(),
                subsessions_dir: transcript::subsessions_dir(&resolved.workspace, &resolved.id),
                compaction: storage.models.compaction.clone(),
                max_concurrent_subtasks: config.session.max_concurrent_subtasks,
                incremental_tools: config.session.incremental_tools,
                guidance: engine
                    .guidance_snapshot()
                    .expect("root captured guidance")
                    .clone(),
            };
            Ok((root, Arc::new(config)))
        })
        .transpose()?;
    // Validate MCP configuration and construct the lazy manager after local
    // setup. External processes and HTTP connections open on the first prompt
    // (or explicit /mcp connect/reload) rather than blocking session opening.
    let mcp = if let Some(McpStartup {
        source,
        delegated,
        tools,
        store,
        ..
    }) = mcp
    {
        let manager = McpManager::new(source, delegated, resolved.workspace.clone(), tools, store)?;
        engine = engine.with_mcp(manager.clone());
        Some(manager)
    } else {
        None
    };
    let model_snapshots = match engine.restored_model_contexts() {
        Ok(snapshots) => snapshots,
        Err(error) => {
            if let Some(mcp) = &mcp {
                mcp.shutdown(MCP_SHUTDOWN_GRACE).await;
            }
            return Err(error.into());
        }
    };

    Ok(BuiltEngine {
        engine,
        skill_context,
        event_tx,
        event_rx,
        command_jobs,
        startup_notices,
        mcp,
        model_snapshots,
        root,
    })
}

fn spawn(
    storage: OpenedStorage<'_>,
    built: BuiltEngine,
    fresh_handoff_pending: bool,
) -> anyhow::Result<StartedSession> {
    let OpenedStorage {
        resolved,
        lease,
        models,
        restored_subtasks,
        restored_agent_runs,
        restored_side_chats,
        ..
    } = storage;
    let BuiltEngine {
        mut engine,
        skill_context,
        event_tx,
        event_rx,
        command_jobs,
        startup_notices,
        mcp,
        model_snapshots,
        root,
    } = built;
    let transcript_items = engine.conversation().items().to_vec();
    let plan_state = engine.plan_state()?.clone();
    let selected_mode = engine.selected_mode();
    let (command_tx, command_rx) = unbounded_channel();
    let cleanup_abandoned_history = resolved.start.resume_path().is_some();
    let opening = match resolved.start {
        SessionStart::FromPlan { handoff, .. } => Some(TurnCommand::StartFromPlan {
            handoff: Box::new(handoff),
        }),
        SessionStart::ResumeWithCommand { command, .. } => Some(command),
        _ => None,
    };
    let opening_work = opening.as_ref().and_then(TurnCommand::opening_work);
    if let Some(command) = opening {
        // Queue while we still own the receiver and have not started any services.
        command_tx
            .send(SessionCommand::Turn(command))
            .expect("opening command receiver is still held");
    }

    let (exit_tx, exit_rx) = unbounded_channel();
    let (side_view, side_loaded): (Vec<_>, Vec<_>) = restored_side_chats.into_iter().unzip();
    let (side_chats, side_guard) = if let Some((_, config)) = root.as_ref() {
        let side_stop = tokio_util::sync::CancellationToken::new();
        let (tx, rx) = unbounded_channel();
        let parent = engine.enable_side_chats(tx.clone());
        let task = spawn_observed(
            "Side Chat supervisor",
            crate::side_chats::run(
                parent,
                rx,
                event_tx.clone(),
                crate::side_chats::SideChatServices {
                    lease: lease.clone(),
                    workspace: resolved.workspace.clone(),
                    profiles: models.routing.catalog().cloned().collect(),
                    models: models.selections.clone(),
                    command: config.command_config,
                    web_search: config.web_search.clone(),
                    mcp: mcp.clone().filter(|manager| manager.execution_available()),
                    mcp_tools: engine.side_chat_mcp_tools(),
                },
                side_loaded,
                config.max_concurrent_subtasks.max(4),
                side_stop.clone(),
            ),
            exit_tx.clone(),
            (),
        );
        // Keep the supervisor from seeing EOF before the root engine reports its exit.
        let guard = (side_stop.clone().drop_guard(), tx);
        let supervisor = crate::side_chats::SideChatSupervisor {
            stop: side_stop,
            task,
        };
        (Some(supervisor), Some(guard))
    } else {
        (None, None)
    };
    let (supervisor, child_guard) = if let Some((root, config)) = root {
        let shutdown = tokio_util::sync::CancellationToken::new();
        let task = spawn_observed(
            "subtask supervisor",
            run_supervisor(root.requests, config, shutdown.clone()),
            exit_tx.clone(),
            (),
        );
        // An engine exit (including panic/abort) cancels children even when
        // another owner retains a launcher or the original turn token.
        let guard = (shutdown.clone().drop_guard(), root.keepalive);
        (Some(SubtaskSupervisor { shutdown, task }), Some(guard))
    } else {
        (None, None)
    };
    let engine_events = event_tx.clone();
    let engine_task = spawn_observed(
        "session engine",
        engine.run(command_rx, engine_events),
        exit_tx,
        (child_guard, side_guard, lease.clone()),
    );
    let mcp_prompts = mcp
        .as_ref()
        .map_or_else(Vec::new, |mcp| mcp.prompt_catalog());
    let identity = SessionIdentity {
        session_id: resolved.id.clone(),
        transcript_path: resolved.path.clone(),
    };
    Ok(StartedSession {
        restored: RestoredSession {
            opening_work,
            fresh_handoff_pending,
            model_contexts: models.routing.context_policies(),
            reasoning_levels: std::array::from_fn(|index| {
                models
                    .routing
                    .selection_for_role(ModelRole::ALL[index])
                    .reasoning_level
            }),
            service_tiers: std::array::from_fn(|index| {
                models
                    .routing
                    .selection_for_role(ModelRole::ALL[index])
                    .service_tier
            }),
            model_snapshots,
            sessions_dir: resolved.directory,
            session_id: resolved.id.clone(),
            subsessions_dir: transcript::subsessions_dir(&resolved.workspace, &resolved.id),
            agent_runs_root: agent_runs_dir(&resolved.workspace, &resolved.id),
            transcript_path: resolved.path,
            transcript_items,
            skill_context,
            startup_notices,
            mcp_prompts,
            plan_state,
            selected_mode,
            side_chats: side_view,
            subtasks: restored_subtasks,
            agent_runs: restored_agent_runs,
        },
        running: RunningSession {
            side_chats,
            command_jobs,
            mcp,
            cleanup_abandoned_history,
            identity,
            _lease: Some(lease),
            command_tx: Some(command_tx),
            event_tx: Some(event_tx),
            event_rx: Some(event_rx),
            exit_rx: Some(exit_rx),
            engine_task: Some(engine_task),
            supervisor,
        },
    })
}

#[cfg(test)]
#[path = "startup_tests.rs"]
mod tests;
