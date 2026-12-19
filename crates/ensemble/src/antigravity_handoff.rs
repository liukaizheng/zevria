//! Antigravity has no exit tool: a successful turn freezes the latest
//! validated, feedback-requesting Markdown artifact for that generation.

use super::artifact_snapshot::{ArtifactEvidence, read_contained_markdown_snapshot};
use super::{RunLog, acp_error, mutating_tool_report};
use crate::config::EnsembleAgentConfig;
use crate::supervisor::attempt::WorkerEnd;
use crate::supervisor::permission::artifact_mutation_permission_option;
use agent_client_protocol::Error as AcpError;
use agent_client_protocol::v1::schema::{
    RequestPermissionRequest, SessionUpdate, ToolCallContent, ToolCallId, ToolCallLocation,
    ToolCallStatus, ToolCallUpdate, ToolKind,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use zevria_workflow::{
    ANTIGRAVITY_PLAN_HANDOFF_PLAN_ID, AgentRunEvent, AgentStructuredPlan, NativePlanCapture,
    NativePlanSource,
};

#[path = "antigravity_path.rs"]
mod artifact_path;
use artifact_path::{ArtifactTarget, BrainRoot, SessionArtifacts};

#[derive(Clone)]
pub(in crate::supervisor) struct AntigravityPlanHandoff {
    root: Arc<BrainRoot>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    accepting_live_updates: bool,
    session: Option<(String, SessionArtifacts)>,
    generation: u64,
    phase: Phase,
    recovering: bool,
    tools: HashMap<ToolCallId, ObservedTool>,
    known_plan_paths: HashSet<PathBuf>,
    next_mutation: u64,
}

#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Active,
    Settled,
    Completed,
}

#[derive(Default)]
struct ObservedTool {
    name: Option<String>,
    mutation: Option<Mutation>,
    // Keep identity and target evidence for validating delayed deltas.
    retired: bool,
}

#[derive(Default)]
struct Mutation {
    sequence: u64,
    target: Option<PathBuf>,
    explicit_plan: Option<bool>,
    is_plan: bool,
    append: Option<bool>,
    evidence: ArtifactEvidence,
    lifecycle: Lifecycle,
    granted: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    #[default]
    Active,
    Completed,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Observation {
    Call,
    Delta,
    Permission,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::supervisor) enum ArtifactPermission {
    Ordinary,
    AllowOnce,
    Deny,
}

struct Report<'a> {
    id: &'a ToolCallId,
    name: Option<&'a str>,
    kind: Option<ToolKind>,
    status: Option<ToolCallStatus>,
    input: Option<&'a Value>,
    locations: &'a [ToolCallLocation],
    content: &'a [ToolCallContent],
}

impl<'a> From<&'a ToolCallUpdate> for Report<'a> {
    fn from(update: &'a ToolCallUpdate) -> Self {
        Self {
            id: &update.tool_call_id,
            name: update.fields.name.as_deref(),
            kind: update.fields.kind,
            status: update.fields.status,
            input: update.fields.raw_input.as_ref(),
            locations: update.fields.locations.as_deref().unwrap_or_default(),
            content: update.fields.content.as_deref().unwrap_or_default(),
        }
    }
}

impl AntigravityPlanHandoff {
    pub(super) fn new(
        agent: &EnsembleAgentConfig,
        workspace: &Path,
        known_plan_paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Self, String> {
        Ok(Self {
            root: Arc::new(BrainRoot::new(agent, workspace)?),
            state: Arc::new(Mutex::new(State {
                known_plan_paths: known_plan_paths.into_iter().collect(),
                ..State::default()
            })),
        })
    }

    pub(super) fn start_attempt(&self) {
        let mut state = self.state.lock().expect("Antigravity handoff poisoned");
        state.accepting_live_updates = false;
        // Process exit can overtake any suffix of stdout, including the
        // announcement of a later edit. Even a completed write from that
        // attempt is no longer evidence of the latest plan.
        if state.phase == Phase::Active {
            state.recovering = true;
            state.retire_tools();
        }
    }

    pub(super) fn session_established(&self, session_id: &str) -> Result<(), String> {
        let artifacts = self.root.session(session_id)?;
        let mut state = self.state.lock().expect("Antigravity handoff poisoned");
        if state
            .session
            .as_ref()
            .is_some_and(|(id, _)| id != session_id)
        {
            state.tools.clear();
        }
        state.session = Some((session_id.to_owned(), artifacts));
        state.accepting_live_updates = true;
        Ok(())
    }

    pub(super) fn begin_generation_at(&self, generation: u64) {
        let mut state = self.state.lock().expect("Antigravity handoff poisoned");
        state.retire_tools();
        state.recovering = false;
        state.generation = generation;
        state.phase = Phase::Active;
    }

    pub(super) fn inspect_update(&self, update: &SessionUpdate) -> Result<(), String> {
        let (report, observation) = match update {
            SessionUpdate::ToolCall(call) => (
                Report {
                    id: &call.tool_call_id,
                    name: call.name.as_deref(),
                    kind: Some(call.kind),
                    status: Some(call.status),
                    input: call.raw_input.as_ref(),
                    locations: &call.locations,
                    content: &call.content,
                },
                Observation::Call,
            ),
            SessionUpdate::ToolCallUpdate(update) => (Report::from(update), Observation::Delta),
            _ => return Ok(()),
        };
        let mut state = self.state.lock().expect("Antigravity handoff poisoned");
        if !state.accepting_live_updates {
            return Ok(());
        }
        let result = state.observe(report, observation);
        if result.is_err() {
            // Fence permission immediately; the notification handler cancels
            // the worker and persists the safety diagnostic.
            state.accepting_live_updates = false;
        }
        result
    }

    pub(in crate::supervisor) fn permission(
        &self,
        request: &RequestPermissionRequest,
    ) -> ArtifactPermission {
        let report = Report::from(&request.tool_call);
        let mut state = self.state.lock().expect("Antigravity handoff poisoned");
        let tool = state.tools.get(report.id);
        let name = report
            .name
            .or_else(|| tool.and_then(|tool| tool.name.as_deref()));
        let mutation = is_file_mutation(name)
            || tool.is_some_and(|tool| tool.mutation.is_some())
            || mutating_tool_report(report.kind, report.content);
        if !mutation {
            return ArtifactPermission::Ordinary;
        }
        if state.accepting_live_updates
            && state.phase == Phase::Active
            && state
                .session
                .as_ref()
                .is_some_and(|(id, _)| id.as_str() == request.session_id.0.as_ref())
            && report.kind == Some(ToolKind::Edit)
            && artifact_mutation_permission_option(&request.options).is_some()
            && state.observe(report, Observation::Permission).is_ok()
        {
            ArtifactPermission::AllowOnce
        } else {
            ArtifactPermission::Deny
        }
    }

    pub(super) fn is_completed(&self) -> bool {
        self.state
            .lock()
            .expect("Antigravity handoff poisoned")
            .phase
            == Phase::Completed
    }

    pub(super) fn unresolved_violation(&self) -> Option<String> {
        self.state
            .lock()
            .expect("Antigravity handoff poisoned")
            .unresolved_violation()
    }

    pub(super) async fn finalize_end_turn(
        &self,
        log: &RunLog,
        cancellation: &CancellationToken,
    ) -> Result<Option<WorkerEnd>, AcpError> {
        let snapshot = self
            .state
            .lock()
            .expect("Antigravity handoff poisoned")
            .settle();
        let snapshot = match snapshot {
            Ok(Some(snapshot)) => snapshot,
            Ok(None) => return Ok(None),
            Err(error) => return Ok(Some(WorkerEnd::NativeHandoffFailed(error))),
        };
        let generation = snapshot.generation;
        let read = tokio::task::spawn_blocking(move || snapshot.read());
        let result = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Ok(Some(WorkerEnd::LocalCancelled)),
            result = read => result.map_err(acp_error)?,
        };
        let (markdown, source) = match result {
            Ok(result) => result,
            Err(error) => return Ok(Some(WorkerEnd::NativeHandoffFailed(error))),
        };
        let plan = AgentStructuredPlan {
            plan_id: Some(ANTIGRAVITY_PLAN_HANDOFF_PLAN_ID.into()),
            markdown: Some(markdown),
            entries: Vec::new(),
        };
        let capture = NativePlanCapture {
            generation,
            exit_tool_id: None,
            source,
        };
        capture.validate(&plan).map_err(acp_error)?;
        if cancellation.is_cancelled() {
            return Ok(Some(WorkerEnd::LocalCancelled));
        }
        log.emit(AgentRunEvent::NativePlanCaptured { plan, capture })
            .await
            .map_err(acp_error)?;
        self.state
            .lock()
            .expect("Antigravity handoff poisoned")
            .phase = Phase::Completed;
        Ok(Some(WorkerEnd::NativeHandoffCompleted))
    }
}

impl State {
    fn retire_tools(&mut self) {
        for tool in self.tools.values_mut().filter(|tool| !tool.retired) {
            tool.retired = true;
            if let Some(mutation) = &mut tool.mutation {
                // Keep identity and target checks for delayed reports, not the snapshot.
                mutation.evidence = ArtifactEvidence::default();
            }
        }
    }

    fn observe(&mut self, report: Report<'_>, observation: Observation) -> Result<(), String> {
        let grant = observation == Observation::Permission;
        let artifacts = &self.session.as_ref().expect("live artifact session").1;
        let tool = self.tools.get(report.id);
        let previous_name = tool.and_then(|tool| tool.name.as_deref());
        let name = report.name.or(previous_name);
        let previous = tool.and_then(|tool| tool.mutation.as_ref());
        // A delta for an unseen ID may finish a call lost with the old process.
        // After recovery only a new call or grant can establish a mutation.
        let orphan = self.recovering && observation == Observation::Delta && previous.is_none();
        let retired = tool.is_some_and(|tool| tool.retired);
        let live = self.phase == Phase::Active && !retired && !orphan;
        if let (Some(previous), Some(reported)) = (previous_name, report.name)
            && previous != reported
        {
            return Err(format!(
                "Antigravity tool {} changed its name from {previous:?} to {reported:?}",
                report.id
            ));
        }
        if !is_file_mutation(name) {
            return if grant || mutating_tool_report(report.kind, report.content) {
                Err(format!(
                    "unexpected Antigravity mutating tool {} ({name:?}) in read-only Plan mode",
                    report.id
                ))
            } else {
                if live && let Some(name) = report.name {
                    self.tools.entry(report.id.clone()).or_default().name = Some(name.to_owned());
                }
                Ok(())
            };
        }
        if report.id.0.trim().is_empty()
            || !matches!(report.kind, None | Some(ToolKind::Edit | ToolKind::Other))
        {
            return Err("Antigravity file mutation has an invalid tool ID or kind".into());
        }
        let target = report.target(
            artifacts,
            previous.and_then(|mutation| mutation.target.as_deref()),
        )?;
        if grant
            && (!live
                || !target.as_ref().is_some_and(|target| target.markdown)
                || previous.is_some_and(|previous| {
                    previous.granted || previous.lifecycle != Lifecycle::Active
                }))
        {
            return Err(
                "Antigravity permission is not an active direct Markdown artifact mutation".into(),
            );
        }
        if !live {
            return Ok(()); // Still validated paths, but never reuse old evidence.
        }
        let lifecycle = match (grant, report.status) {
            (false, Some(ToolCallStatus::Completed)) => Lifecycle::Completed,
            (false, Some(ToolCallStatus::Failed)) => Lifecycle::Failed,
            _ => Lifecycle::Active,
        };
        if target.is_none() && lifecycle != Lifecycle::Active {
            return Err(format!(
                "Antigravity file mutation {} ended without a validated target",
                report.id
            ));
        }
        let previous_lifecycle = previous.map_or(Lifecycle::Active, |mutation| mutation.lifecycle);
        if previous_lifecycle != Lifecycle::Active
            && lifecycle != Lifecycle::Active
            && previous_lifecycle != lifecycle
        {
            return Err(format!(
                "Antigravity file mutation {} changed terminal status",
                report.id
            ));
        }
        let input = MutationInput::validate(report.input, name == Some("write_file"), previous)?;

        // Permission denials keep the session alive. Do not install a tool or
        // modify any evidence until every validation step has succeeded.
        let tool = self.tools.entry(report.id.clone()).or_default();
        if let Some(name) = report.name {
            tool.name = Some(name.to_owned());
        }
        let mutation = tool.mutation.get_or_insert_with(|| {
            self.next_mutation += 1;
            Mutation {
                sequence: self.next_mutation,
                ..Mutation::default()
            }
        });
        mutation.explicit_plan = input.explicit_plan;
        mutation.append = input.append;
        if let Some(content) = input.new_whole_file_content {
            mutation.evidence.whole_file_content = Some(content.to_owned());
        }
        if let Some(target) = target {
            mutation.is_plan = target.markdown
                && mutation
                    .explicit_plan
                    .unwrap_or_else(|| self.known_plan_paths.contains(&target.path));
            if previous_lifecycle == Lifecycle::Active && lifecycle != Lifecycle::Active {
                mutation.evidence.directory_identity = target.directory_identity;
                mutation.evidence.file_version = target.file_version;
                mutation.lifecycle = lifecycle;
                if lifecycle == Lifecycle::Completed && mutation.is_plan {
                    self.known_plan_paths.insert(target.path.clone());
                }
            }
            mutation.target = Some(target.path);
        }
        mutation.granted |= grant;
        Ok(())
    }

    fn unresolved_violation(&self) -> Option<String> {
        self.tools.iter().find_map(|(id, tool)| {
            if tool.retired {
                return None;
            }
            let mutation = tool.mutation.as_ref()?;
            (mutation.lifecycle == Lifecycle::Active
                && (mutation.is_plan || mutation.target.is_none()))
            .then(|| {
                format!("Antigravity plan artifact mutation {id} did not reach a terminal state")
            })
        })
    }

    fn settle(&mut self) -> Result<Option<Snapshot>, String> {
        if !self.accepting_live_updates || self.phase != Phase::Active {
            return Err("Antigravity plan turn ended without an active artifact session".into());
        }
        self.phase = Phase::Settled;
        if let Some(error) = self.unresolved_violation() {
            return Err(error);
        }
        let mutations = self
            .tools
            .iter()
            .filter(|(_, tool)| !tool.retired)
            .filter_map(|(id, tool)| {
                let mutation = tool.mutation.as_ref()?;
                Some((mutation.target.as_deref()?, id, mutation))
            });
        let mut latest: HashMap<_, _> = mutations
            .clone()
            .filter(|(_, _, mutation)| mutation.is_plan)
            .map(|(path, id, mutation)| (path, (id, mutation)))
            .collect();
        // Ordinary discussion may end without a proposal. A continuation
        // of an interrupted generation must establish fresh evidence first.
        if latest.is_empty() && !self.recovering {
            return Ok(None);
        }
        for (path, id, mutation) in mutations {
            if let Some((latest_id, latest)) = latest.get_mut(path)
                && mutation.sequence > latest.sequence
            {
                (*latest_id, *latest) = (id, mutation);
            }
        }
        let mut successful = latest.into_iter().filter(|(_, (_, mutation))| {
            mutation.is_plan && mutation.lifecycle == Lifecycle::Completed
        });
        let (path, (id, mutation)) = successful
            .next()
            .ok_or("no completed latest Antigravity plan artifact mutation")?;
        if successful.next().is_some() {
            return Err(
                "ambiguous Antigravity plan handoff: multiple completed plan artifacts".into(),
            );
        }
        Ok(Some(Snapshot {
            generation: self.generation,
            path: path.to_path_buf(),
            tool_id: id.to_string(),
            evidence: mutation.evidence.clone(),
            artifacts: self
                .session
                .as_ref()
                .expect("live artifact session")
                .1
                .clone(),
        }))
    }
}

impl Report<'_> {
    fn target(
        &self,
        artifacts: &SessionArtifacts,
        previous: Option<&Path>,
    ) -> Result<Option<ArtifactTarget>, String> {
        let input_path = self
            .input
            .and_then(|input| input.get("Path"))
            .map(|path| {
                path.as_str()
                    .filter(|path| !path.is_empty())
                    .map(Path::new)
                    .ok_or("Antigravity file mutation Path must be a nonempty string")
            })
            .transpose()?;
        let paths = previous
            .into_iter()
            .chain(input_path)
            .chain(
                self.locations
                    .iter()
                    .map(|location| location.path.as_path()),
            )
            .chain(self.content.iter().filter_map(|content| match content {
                ToolCallContent::Diff(diff) => Some(diff.path.as_path()),
                _ => None,
            }));
        let mut target: Option<ArtifactTarget> = None;
        for path in paths {
            let checked = artifacts.validate_reported_target(path)?;
            if target
                .as_ref()
                .is_some_and(|target| target.path != checked.path)
            {
                return Err(format!(
                    "Antigravity file mutation {} reports conflicting target paths",
                    self.id
                ));
            }
            target = Some(checked);
        }
        Ok(target)
    }
}

struct MutationInput<'a> {
    explicit_plan: Option<bool>,
    append: Option<bool>,
    new_whole_file_content: Option<&'a str>,
}

impl<'a> MutationInput<'a> {
    fn validate(
        input: Option<&'a Value>,
        is_write: bool,
        previous: Option<&Mutation>,
    ) -> Result<Self, String> {
        let mut evidence = Self {
            explicit_plan: previous.and_then(|mutation| mutation.explicit_plan),
            append: previous.and_then(|mutation| mutation.append),
            new_whole_file_content: None,
        };
        let Some(input) = input else {
            return Ok(evidence);
        };
        let input = input
            .as_object()
            .ok_or("Antigravity file mutation rawInput must be an object")?;
        let boolean = |value: Option<&Value>| {
            value
                .map(|value| {
                    value
                        .as_bool()
                        .ok_or("expected a boolean Antigravity artifact field")
                })
                .transpose()
        };
        if let Some(metadata) = input.get("ArtifactMetadata") {
            let metadata = metadata
                .as_object()
                .ok_or("Antigravity ArtifactMetadata must be an object")?;
            let request_feedback = boolean(metadata.get("RequestFeedback"))?;
            let user_facing = boolean(metadata.get("UserFacing"))?;
            agree(
                &mut evidence.explicit_plan,
                request_feedback == Some(true) && user_facing != Some(false),
                "Antigravity file mutation changed its plan metadata",
            )?;
        }
        if is_write {
            let previous_content =
                previous.and_then(|mutation| mutation.evidence.whole_file_content.as_deref());
            if let Some(append) = boolean(input.get("Append"))? {
                agree(
                    &mut evidence.append,
                    append,
                    "Antigravity Write changed its Append setting",
                )?;
                if append && previous_content.is_some() {
                    return Err(
                        "Antigravity Write changed from complete-content evidence to append".into(),
                    );
                }
            }
            if evidence.append != Some(true)
                && let Some(content) = input.get("Content")
            {
                let content = content
                    .as_str()
                    .ok_or("Antigravity Write Content must be a string")?;
                if previous_content.is_some_and(|previous| previous != content) {
                    return Err("Antigravity Write changed its complete-content evidence".into());
                }
                if previous_content.is_none() {
                    evidence.new_whole_file_content = Some(content);
                }
            }
        }
        Ok(evidence)
    }
}

fn agree<T: PartialEq>(previous: &mut Option<T>, value: T, conflict: &str) -> Result<(), String> {
    match previous {
        Some(previous) if *previous != value => Err(conflict.into()),
        Some(_) => Ok(()),
        None => {
            *previous = Some(value);
            Ok(())
        }
    }
}

fn is_file_mutation(name: Option<&str>) -> bool {
    matches!(name, Some("write_file" | "edit_file"))
}

struct Snapshot {
    generation: u64,
    path: PathBuf,
    tool_id: String,
    evidence: ArtifactEvidence,
    artifacts: SessionArtifacts,
}

impl Snapshot {
    fn read(self) -> Result<(String, NativePlanSource), String> {
        read_contained_markdown_snapshot(
            &self.path,
            &self.tool_id,
            &self.evidence,
            || {
                self.artifacts
                    .validate_target(&self.path)
                    .map(|target| target.path)
            },
            || {},
        )
        .map_err(|error| {
            format!(
                "unsafe or unavailable Antigravity plan artifact {}: {error}",
                self.path.display()
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recovery_requires_fresh_plan_evidence_for_every_delivered_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let app = temp.path().join("app");
        let directory = app.join("brain").join("session");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("plan.md");
        std::fs::write(&path, "# Proposal\n").unwrap();
        let args = ["--app-data-dir".to_owned(), app.display().to_string()];
        let root = Arc::new(BrainRoot::resolve(&args, None, &workspace).unwrap());
        let call = |id: &str| {
            json!({
                "sessionUpdate": "tool_call", "toolCallId": id, "title": "Write plan",
                "kind": "edit", "name": "write_file", "status": "in_progress",
                "rawInput": {"Path": path, "ArtifactMetadata": {"RequestFeedback": true}}
            })
        };
        let done = |id: &str| {
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"})
        };
        let before_exit = [call("first"), done("first"), call("interrupted")];
        for delivered in 0..=before_exit.len() {
            let handoff = AntigravityPlanHandoff {
                root: root.clone(),
                state: Arc::default(),
            };
            let notify = |data| {
                let update = serde_json::from_value(data).unwrap();
                handoff.inspect_update(&update).unwrap();
            };
            handoff.start_attempt();
            handoff.session_established("session").unwrap();
            handoff.begin_generation_at(1);
            for update in &before_exit[..delivered] {
                notify(update.clone());
            }
            handoff.start_attempt();
            handoff.session_established("session").unwrap();
            notify(done("interrupted"));
            // Even a self-contained terminal delta cannot prove a new call.
            let mut late = call("unseen");
            late["sessionUpdate"] = json!("tool_call_update");
            late["status"] = json!("completed");
            notify(late);
            let result = handoff.state.lock().unwrap().settle();
            assert!(
                matches!(result, Err(error) if error.contains("no completed latest")),
                "delivered {delivered} notifications before exit"
            );

            // A later, ordinary discussion is not a continuation of the crash.
            handoff.begin_generation_at(2);
            let discussion = handoff.state.lock().unwrap().settle().unwrap();
            assert!(discussion.is_none());

            // New evidence can still be split across a call and its terminal delta.
            handoff.begin_generation_at(3);
            handoff.start_attempt();
            handoff.session_established("session").unwrap();
            notify(call("replacement"));
            notify(done("replacement"));
            let proposal = handoff.state.lock().unwrap().settle().unwrap().unwrap();
            assert_eq!(proposal.tool_id, "replacement");
            assert_eq!(proposal.generation, 3);
        }
    }
}
