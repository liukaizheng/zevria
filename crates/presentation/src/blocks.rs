//! Source-neutral transcript presentation types used by every TUI pane.
//!
//! Durable engine/provider values are adapted into these blocks before they
//! reach layout. This keeps protocol details out of the renderer and gives
//! native Zevria and ACP transcripts the same selection, copying, styling,
//! and cache invalidation rules.

use rig_core::message::{ProviderCallId, Reasoning, ToolCall, ToolResult, ToolResultContent};
use zevria_content::{CitedSource, HostedActivity, HostedActivityStatus, ImageReadSummary};
use zevria_foundation::LAUNCH_SUBTASKS_TOOL_NAME;
use zevria_foundation::ToolCallOutcome;
use zevria_foundation::ToolResultMetadata;
use zevria_foundation::subtask::{SubtaskDescriptor, SubtaskStatus};
use zevria_foundation::{
    QUESTION_TOOL_NAME, QuestionAnswer, QuestionAnswerValue, QuestionResponse,
    RECONCILE_REPORTS_TOOL_NAME, SUBMIT_FIX_RESULT_TOOL_NAME,
    SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME, SUBMIT_PLAN_TOOL_NAME, TASK_TOOL_NAME, TaskList,
    TaskStatus, WebSearchActionSummary, WebSearchResultDetail,
};
use zevria_workflow::{
    AgentRunLocation, ImplementationFindingCategory, ImplementationFixSubmission,
    ImplementationReviewSubmission, ImplementationReviewVerdict, RecordedDecisionDisposition,
    ReportDisagreementClassification, ReportDisagreementResolution, ReportReconciliation,
    SubmittedFixStatus, UnavailableDecisionDisposition,
};

use crate::status_icon::StatusIcon;

/// Shared terminal notice; renderers may style a user stop without treating it as failure.
pub const TURN_CANCELLED: &str = "Turn cancelled";

pub(crate) fn incomplete_response_marker(
    outcome: zevria_content::ResponseAttemptOutcome,
) -> Option<&'static str> {
    use zevria_content::ResponseAttemptOutcome;
    match outcome {
        ResponseAttemptOutcome::Failed => Some("Incomplete response · failed"),
        ResponseAttemptOutcome::Interrupted => Some("Incomplete response · interrupted"),
        _ => None,
    }
}

/// Recognize display-only incomplete-attempt notices without duplicating their wire text.
pub fn incomplete_response_outcome(
    kind: &PresentationBlockKind,
) -> Option<zevria_content::ResponseAttemptOutcome> {
    use zevria_content::ResponseAttemptOutcome;
    let PresentationBlockKind::Placeholder(text) = kind else {
        return None;
    };
    [
        ResponseAttemptOutcome::Failed,
        ResponseAttemptOutcome::Interrupted,
    ]
    .into_iter()
    .find(|outcome| incomplete_response_marker(*outcome) == Some(text.as_str()))
}

/// Yield only plaintext reasoning parts in their original source order.
pub fn readable_reasoning_parts(reasoning: &Reasoning) -> impl Iterator<Item = &str> {
    zevria_content::reasoning::readable_parts(reasoning)
}

/// A complete projection replacement retires every ephemeral anchor even if
/// the new source happens to reuse the same block and history positions.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ProjectionEpoch(u64);
impl Default for ProjectionEpoch {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentationAnchor {
    pub epoch: ProjectionEpoch,
    pub history: usize,
    pub block: PresentationBlockId,
}

/// Stable, pane-local identity of a semantic content block.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PresentationBlockId(pub u64);

/// One allocation domain per projection, shared by native, hosted and ACP
/// adapters. Provider call IDs and transcript positions never enter this space.
#[derive(Debug, Default)]
pub struct BlockIdAllocator {
    next: u64,
}

impl BlockIdAllocator {
    pub fn allocate(&mut self) -> PresentationBlockId {
        let id = PresentationBlockId(self.next);
        self.next = self
            .next
            .checked_add(1)
            .expect("presentation identity exhausted");
        id
    }

    /// An adapter may start with local ordinals (e.g. a streamed message).
    /// Committing the logical message gives all its blocks projection identities.
    pub fn identify(&mut self, entry: &mut ConversationEntry) {
        let mut identities = entry
            .blocks
            .iter()
            .map(|block| (block.id, self.allocate()))
            .collect::<std::collections::HashMap<_, _>>();
        for block in &mut entry.blocks {
            block.id = identities[&block.id];
            block.prompt_group = block
                .prompt_group
                .map(|id| *identities.entry(id).or_insert_with(|| self.allocate()));
            if let PresentationBlockKind::Subtask { parent, .. } = &mut block.kind {
                // Legacy/sparse projections may omit a parent. Reserve its
                // identity rather than aliasing an unrelated future block.
                *parent = *identities.entry(*parent).or_insert_with(|| self.allocate());
            }
        }
    }
}

/// Explicit pane appearance, independent of composer and diagnostics state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TranscriptAppearance {
    #[default]
    Native,
    Acp,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PromptOrigin {
    #[default]
    Initial,
    Feedback,
    Retry,
    Recovery,
    Continuation,
}

impl PromptOrigin {
    pub const fn label(self) -> Option<&'static str> {
        match self {
            Self::Initial => None,
            Self::Feedback => Some("feedback"),
            Self::Retry => Some("retry"),
            Self::Recovery => Some("recovery"),
            Self::Continuation => Some("continuation"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromptPhase {
    Queued,
    Dispatched,
    Recovering,
    Cancelling,
    Succeeded,
    Failed,
    Interrupted,
}

impl PromptPhase {
    pub const fn terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Interrupted)
    }
}

/// Display-only metadata owned by the first content block of an input. Success
/// remains explicit even though its transient badge is no longer painted.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PromptAnnotation {
    pub origin: PromptOrigin,
    pub generation: Option<u64>,
    pub request_id: Option<zevria_workflow::WorkerControlId>,
    pub phase: Option<PromptPhase>,
    pub latest_attempt: Option<u64>,
    pub cancel_requested: bool,
}

/// Conversation role whose header precedes a block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentationRole {
    User,
    Assistant,
    System,
}

/// Whether a block belongs in the polished transcript or only in the raw
/// diagnostic view.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockVisibility {
    Always,
    Diagnostics,
    /// Standard projection covered by validated ordered metadata; retained,
    /// but not rendered twice even in the diagnostic view.
    Covered,
    /// Underlying ACP action retained beneath a derived pending group.
    Grouped,
}

/// Plain user text and Markdown-aware assistant text use the same block with
/// an explicit rendering flavor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextFlavor {
    Plain,
    Markdown,
}

/// Display lifecycle for both native and ACP tool calls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentedToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Denied,
    Interrupted,
    Unknown,
}

impl PresentedToolStatus {
    pub const fn icon(self) -> StatusIcon {
        match self {
            Self::Pending => StatusIcon::Pending,
            Self::Running => StatusIcon::Running,
            Self::Completed => StatusIcon::Done,
            Self::Failed => StatusIcon::Failed,
            Self::Denied => StatusIcon::Denied,
            Self::Interrupted => StatusIcon::Interrupted,
            Self::Unknown => StatusIcon::Unknown,
        }
    }

    pub const fn unsuccessful(self) -> bool {
        matches!(self, Self::Failed | Self::Denied | Self::Interrupted)
    }
}

/// Display lifecycle retained for committed native tool-call occurrences.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeToolCallStatus {
    Executing,
    /// The assistant call was committed, but no correlated result arrived
    /// before restore or a terminal turn event.
    Interrupted,
    Finished,
}

/// Native Zevria state that is filled when its correlated result arrives.
#[derive(Clone, Debug, PartialEq)]
pub struct NativeToolState {
    /// Live display-only state; absent on resume until a new job is started.
    pub command_job: Option<zevria_foundation::CommandJobSnapshot>,
    /// Transient progress for a local web_search call, cleared at settlement.
    pub web_search_activity: Vec<HostedActivity>,
    pub status: NativeToolCallStatus,
    pub result: Option<ToolResult>,
    pub metadata: Option<ToolResultMetadata>,
    /// Decoded once at the source boundary. Raw call arguments remain intact
    /// for copying and provider correlation, including malformed JSON bytes.
    pub arguments: Option<serde_json::Value>,
    pub subtasks: std::collections::BTreeMap<usize, SubtaskDescriptor>,
}

impl NativeToolState {
    pub fn new(status: NativeToolCallStatus, arguments: &serde_json::Value) -> Self {
        Self {
            status,
            result: None,
            metadata: None,
            command_job: None,
            web_search_activity: Vec::new(),
            arguments: normalized_arguments(arguments),
            subtasks: std::collections::BTreeMap::new(),
        }
    }

    pub fn web_search_detail(&self) -> Option<&zevria_foundation::WebSearchResultDetail> {
        self.metadata
            .as_ref()
            .and_then(ToolResultMetadata::web_search)
    }

    pub fn is_background_command(&self) -> bool {
        self.command_job
            .as_ref()
            .is_some_and(|job| job.mode == zevria_foundation::CommandJobMode::Background)
            || self
                .metadata
                .as_ref()
                .and_then(ToolResultMetadata::command_job)
                .is_some()
            || self
                .arguments
                .as_ref()
                .and_then(|args| args.get("background"))
                .and_then(serde_json::Value::as_bool)
                == Some(true)
    }
}

/// What a `launch_subtasks` block shows beyond its separately rendered
/// child rows; `None` hides the block.
pub enum LaunchBatchNotice {
    Rejected { denied: bool },
    Ended(StatusIcon),
    Unlaunched { missing: usize, requested: usize },
}

pub fn launch_batch_notice(state: &NativeToolState) -> Option<LaunchBatchNotice> {
    if state.status == NativeToolCallStatus::Executing {
        return None;
    }

    let launched = state.subtasks.len();
    if launched > 0 {
        let requested = state
            .metadata
            .as_ref()
            .map(ToolResultMetadata::subtasks)
            .filter(|entries| !entries.is_empty())
            .map_or_else(
                || {
                    state
                        .arguments
                        .as_ref()
                        .and_then(|args| args.get("tasks"))
                        .and_then(serde_json::Value::as_array)
                        .map_or(0, Vec::len)
                },
                <[_]>::len,
            );
        return if launched < requested {
            Some(LaunchBatchNotice::Unlaunched {
                missing: requested - launched,
                requested,
            })
        } else {
            None
        };
    }

    Some(if state.status == NativeToolCallStatus::Interrupted {
        LaunchBatchNotice::Ended(StatusIcon::Interrupted)
    } else if tool_call_denied(state) {
        LaunchBatchNotice::Rejected { denied: true }
    } else if state
        .metadata
        .as_ref()
        .is_some_and(|metadata| metadata.outcome == ToolCallOutcome::Cancelled)
    {
        LaunchBatchNotice::Ended(StatusIcon::Interrupted)
    } else if !state
        .metadata
        .as_ref()
        .is_some_and(|metadata| metadata.outcome.is_success())
        && tool_call_failed(state)
    {
        LaunchBatchNotice::Rejected { denied: false }
    } else {
        LaunchBatchNotice::Ended(native_tool_status(state).icon())
    })
}

pub fn tool_call_denied(state: &NativeToolState) -> bool {
    state
        .metadata
        .as_ref()
        .is_some_and(|metadata| metadata.outcome == ToolCallOutcome::Denied)
}

pub fn tool_call_failed(state: &NativeToolState) -> bool {
    state.metadata.as_ref().is_some_and(|metadata| {
        matches!(
            metadata.outcome,
            ToolCallOutcome::Error | ToolCallOutcome::Skipped | ToolCallOutcome::Partial
        )
    })
}

pub fn native_tool_status(state: &NativeToolState) -> PresentedToolStatus {
    match state.status {
        NativeToolCallStatus::Executing => PresentedToolStatus::Running,
        NativeToolCallStatus::Interrupted => PresentedToolStatus::Interrupted,
        NativeToolCallStatus::Finished if tool_call_denied(state) => PresentedToolStatus::Denied,
        NativeToolCallStatus::Finished
            if state
                .metadata
                .as_ref()
                .is_some_and(|metadata| metadata.outcome == ToolCallOutcome::Cancelled) =>
        {
            PresentedToolStatus::Interrupted
        }
        NativeToolCallStatus::Finished if tool_call_failed(state) => PresentedToolStatus::Failed,
        NativeToolCallStatus::Finished
            if state
                .metadata
                .as_ref()
                .is_some_and(|metadata| metadata.outcome.is_success()) =>
        {
            PresentedToolStatus::Completed
        }
        NativeToolCallStatus::Finished => PresentedToolStatus::Unknown,
    }
}

/// Project the first text block of a successful image read, without copying the raster.
pub fn image_read_summary(state: &NativeToolState) -> Option<ImageReadSummary> {
    let result = state.result.as_ref()?;
    if result.is_error
        || state.status != NativeToolCallStatus::Finished
        || native_tool_status(state).unsuccessful()
    {
        return None;
    }
    ImageReadSummary::parse(result.content.iter().find_map(ToolResultContent::as_text)?)
}

pub fn image_facts_label(summary: &ImageReadSummary) -> String {
    let mime = summary.mime.trim_start_matches("image/");
    let (width, height) = summary.dimensions;
    let bytes = crate::jobs::byte_label(summary.bytes);
    format!("{mime} · {width}×{height} · {bytes}")
}

pub fn image_resized_label(summary: &ImageReadSummary) -> Option<String> {
    let ((width, height), bytes) = summary.original?;
    let bytes = crate::jobs::byte_label(bytes);
    Some(format!("resized from {width}×{height} · {bytes}"))
}

/// Decode the historical answer and optional choice note from the correlated tool result.
pub fn question_response(state: &NativeToolState) -> Option<QuestionResponse> {
    state
        .result
        .as_ref()
        .map(tool_result_plain_text)
        .and_then(|output| serde_json::from_str(&output).ok())
}

pub fn question_answer_text(answer: &QuestionAnswer) -> String {
    match &answer.answer {
        Some(QuestionAnswerValue::String(value)) => value.clone(),
        Some(QuestionAnswerValue::Strings(values)) => values.join(", "),
        None => "Skipped".to_string(),
    }
}

/// Plain display lines only: keep the submitted note unchanged in the result
/// and copy payload, but do not feed controls into either renderer.
pub fn question_note_lines(note: &str) -> impl Iterator<Item = String> + '_ {
    note.lines().enumerate().map(|(index, line)| {
        let prefix = if index == 0 { "  Note: " } else { "        " };
        let mut display = prefix.to_owned();
        display.extend(line.chars().map(|ch| {
            if ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                ch
            }
        }));
        display
    })
}

/// Resolved operation outcome shared by expanded headers, readable lists and
/// typed folds. Item completion is not evidence that its update succeeded.
pub fn native_header_status(call: &ToolCall, state: &NativeToolState) -> StatusIcon {
    let status = native_tool_status(state);
    if status == PresentedToolStatus::Completed {
        match call.function.name.as_str() {
            TASK_TOOL_NAME
            | RECONCILE_REPORTS_TOOL_NAME
            | SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME
            | SUBMIT_FIX_RESULT_TOOL_NAME => {
                let confirmed = state.result.is_some()
                    && state
                        .metadata
                        .as_ref()
                        .is_some_and(|metadata| metadata.outcome.is_success());
                if !confirmed {
                    return StatusIcon::Unknown;
                }
                if call.function.name == TASK_TOOL_NAME {
                    return StatusIcon::Updated;
                }
            }
            QUESTION_TOOL_NAME
                if matches!(question_response(state), Some(QuestionResponse::Dismissed)) =>
            {
                return StatusIcon::Dismissed;
            }
            _ => {}
        }
    }
    status.icon()
}

/// Provider-neutral materialized ACP tool call. Sparse updates mutate this
/// value in place; collection fields replace their previous contents.
#[derive(Clone, Debug, PartialEq)]
pub struct AcpToolPresentation {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub content: Vec<String>,
    pub locations: Vec<AgentRunLocation>,
    pub raw_input: Option<serde_json::Value>,
    pub raw_output: Option<serde_json::Value>,
    pub metadata: Option<ToolResultMetadata>,
}

impl AcpToolPresentation {
    pub fn presented_status(&self) -> PresentedToolStatus {
        if let Some(metadata) = &self.metadata {
            return match metadata.outcome {
                ToolCallOutcome::Success => PresentedToolStatus::Completed,
                ToolCallOutcome::Error | ToolCallOutcome::Skipped | ToolCallOutcome::Partial => {
                    PresentedToolStatus::Failed
                }
                ToolCallOutcome::Denied => PresentedToolStatus::Denied,
                ToolCallOutcome::Cancelled => PresentedToolStatus::Interrupted,
            };
        }
        match self.status.as_str() {
            "pending" => PresentedToolStatus::Pending,
            "in_progress" | "running" => PresentedToolStatus::Running,
            "completed" | "finished" => PresentedToolStatus::Completed,
            "failed" | "error" => PresentedToolStatus::Failed,
            "denied" | "rejected" => PresentedToolStatus::Denied,
            "interrupted" | "cancelled" => PresentedToolStatus::Interrupted,
            _ => PresentedToolStatus::Unknown,
        }
    }

    pub fn is_hosted_search(&self) -> bool {
        zevria_content::response::is_hosted_search_input(&self.id, self.raw_input.as_ref())
    }

    pub fn hosted_activity(&self) -> Option<WebActivityPresentation> {
        if !self.is_hosted_search() {
            return None;
        }
        let activity = HostedActivity {
            kind: zevria_content::HostedActivityKind::WebSearch,
            output_index: zevria_content::response::HostedSearchAddress::parse(&self.id)?
                .output_index,
            item_id: None,
            status: HostedActivityStatus::InProgress,
            action: self
                .raw_input
                .as_ref()
                .and_then(|input| input.get("action"))
                .filter(|action| !action.is_null())
                .cloned(),
        };
        let icon = self.presented_status().icon();
        Some(WebActivityPresentation {
            members: vec![activity.output_index],
            detail: (!activity.details().is_empty()).then(|| activity.label()),
            outcomes: vec![(icon, 1)],
            actions: vec![WebActionPresentation::from_activity(&activity, icon)],
        })
    }

    pub fn input_text(&self) -> String {
        if let Some(activity) = self.hosted_activity() {
            return activity.copy_text();
        }
        self.raw_input.as_ref().map_or_else(
            || {
                let mut summary = format!("{} · {}", self.title, self.kind);
                for location in &self.locations {
                    summary.push('\n');
                    summary.push_str(&location.path.display().to_string());
                    if let Some(line) = location.line {
                        summary.push_str(&format!(":{line}"));
                    }
                }
                summary
            },
            json_copy_text,
        )
    }

    pub fn output_text(&self) -> Option<String> {
        if !self.content.is_empty() {
            return Some(self.content.join("\n"));
        }
        self.raw_output.as_ref().map(json_copy_text)
    }
}

fn json_copy_text(value: &serde_json::Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string)
}

/// Display-only decoding. Never use this normalized value for dispatch.
pub fn normalized_arguments(raw: &serde_json::Value) -> Option<serde_json::Value> {
    match raw {
        serde_json::Value::String(raw) => serde_json::from_str(raw).ok(),
        value => Some(value.clone()),
    }
}

pub fn mcp_tool_label(name: &str) -> Option<String> {
    match name {
        zevria_foundation::MCP_LIST_RESOURCES_TOOL_NAME => Some("MCP resources".into()),
        zevria_foundation::MCP_READ_RESOURCE_TOOL_NAME => Some("MCP resource".into()),
        _ => zevria_foundation::parse_mcp_tool_prefix(name)
            .map(|(server, tool)| format!("MCP · {server} · {tool}")),
    }
}

pub fn tool_argument(state: &NativeToolState, key: &str) -> Option<String> {
    state
        .arguments
        .as_ref()?
        .get(key)?
        .as_str()
        .map(str::to_string)
}

/// One shared tool block. Native calls retain the Rig value needed for result
/// correlation and specialized bodies; ACP calls use their normalized state.
#[derive(Clone, Debug, PartialEq)]
pub enum PresentedTool {
    Native {
        call: Box<ToolCall>,
        state: Box<NativeToolState>,
    },
    Acp(Box<AcpToolPresentation>),
}

impl PresentedTool {
    pub fn primary_copy(&self) -> String {
        match self {
            Self::Native { call, state } => {
                if [
                    zevria_foundation::CREATE_PLAN_TOOL_NAME,
                    SUBMIT_PLAN_TOOL_NAME,
                ]
                .contains(&call.function.name.as_str())
                    && let Some(markdown) = tool_argument(state, "markdown")
                {
                    markdown
                } else {
                    zevria_content::message::raw_tool_arguments(call)
                }
            }
            Self::Acp(tool) => tool.input_text(),
        }
    }

    pub fn secondary_copy(&self) -> Option<String> {
        match self {
            Self::Native { state, .. } => state.result.as_ref().map(tool_result_plain_text),
            Self::Acp(tool) => tool.output_text(),
        }
    }

    pub fn native_call(&self) -> Option<(&ToolCall, &NativeToolState)> {
        match self {
            Self::Native { call, state } => Some((&**call, &**state)),
            Self::Acp(_) => None,
        }
    }

    pub fn native_call_mut(&mut self) -> Option<(&ToolCall, &mut NativeToolState)> {
        match self {
            Self::Native { call, state } => Some((&**call, &mut **state)),
            Self::Acp(_) => None,
        }
    }
}

/// One row of a source-neutral checklist.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChecklistItem {
    pub text: String,
    pub priority: Option<String>,
    pub status: ChecklistStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChecklistStatus {
    Pending,
    InProgress,
    Completed,
    Unknown,
}

impl ChecklistStatus {
    pub const fn icon(self) -> StatusIcon {
        match self {
            Self::Pending => StatusIcon::Pending,
            Self::InProgress => StatusIcon::Running,
            Self::Completed => StatusIcon::Done,
            Self::Unknown => StatusIcon::Unknown,
        }
    }
}

pub const fn subtask_icon(status: SubtaskStatus) -> StatusIcon {
    match status {
        SubtaskStatus::Starting | SubtaskStatus::Running => StatusIcon::Running,
        SubtaskStatus::Completed => StatusIcon::Done,
        SubtaskStatus::Failed => StatusIcon::Failed,
        SubtaskStatus::Cancelled => StatusIcon::Interrupted,
    }
}

pub const fn task_icon(status: TaskStatus) -> StatusIcon {
    match status {
        TaskStatus::Pending => StatusIcon::Pending,
        TaskStatus::InProgress => StatusIcon::Running,
        TaskStatus::Completed => StatusIcon::Done,
    }
}

pub const fn recorded_decision_icon(disposition: &RecordedDecisionDisposition) -> StatusIcon {
    match disposition {
        RecordedDecisionDisposition::Applied { .. } => StatusIcon::Done,
        RecordedDecisionDisposition::ObjectivelyInapplicable { .. } => StatusIcon::Dismissed,
    }
}

pub const fn unavailable_decision_icon(disposition: &UnavailableDecisionDisposition) -> StatusIcon {
    match disposition {
        UnavailableDecisionDisposition::RootQuestionRequired { .. } => StatusIcon::Pending,
        UnavailableDecisionDisposition::ObjectivelyInapplicable { .. } => StatusIcon::Dismissed,
    }
}

/// A complete checklist snapshot. ACP plan updates replace `items` in place.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PresentedChecklist {
    pub label: String,
    pub items: Vec<ChecklistItem>,
}

impl PresentedChecklist {
    pub fn completed_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.status == ChecklistStatus::Completed)
            .count()
    }

    pub fn copy_text(&self) -> String {
        self.items
            .iter()
            .map(|item| {
                let marker = item.status.icon().glyph(0);
                item.priority.as_ref().map_or_else(
                    || format!("{marker} {}", item.text),
                    |priority| format!("{marker} {} ({priority})", item.text),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// One replaceable worker-plan block. ACP plan operations can switch between
/// checklist and inline Markdown representations without leaving stale blocks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PresentedPlan {
    pub plan_id: Option<String>,
    pub content: PresentedPlanContent,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PresentedPlanContent {
    Checklist(PresentedChecklist),
    Markdown(String),
}

impl PresentedPlan {
    pub fn copy_text(&self) -> String {
        match &self.content {
            PresentedPlanContent::Checklist(checklist) => checklist.copy_text(),
            PresentedPlanContent::Markdown(markdown) => markdown.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticTone {
    Muted,
    Info,
    Success,
    Warning,
    Error,
}

/// A raw/lifecycle ACP item retained in chronological order but hidden from
/// the polished view by default.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PresentedDiagnostic {
    pub label: String,
    pub text: String,
    pub tone: DiagnosticTone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebActionKind {
    Search,
    OpenPage,
    FindInPage,
    Other,
}

impl WebActionKind {
    fn from_wire(kind: Option<&str>) -> Self {
        match kind {
            Some("search") => Self::Search,
            Some("open_page") => Self::OpenPage,
            Some("find_in_page") => Self::FindInPage,
            _ => Self::Other,
        }
    }
}

/// A readable provider-hosted action, with link safety checked before the URL
/// is sanitized for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebActionPresentation {
    pub output_index: u64,
    pub kind: WebActionKind,
    pub queries: Vec<String>,
    pub url: Option<String>,
    pub pattern: Option<String>,
    pub status: StatusIcon,
    safe_url: Option<String>,
}

impl WebActionPresentation {
    fn from_activity(activity: &HostedActivity, status: StatusIcon) -> Self {
        let mut kind = WebActionKind::from_wire(activity.action_kind());
        if kind == WebActionKind::Other && activity.status == HostedActivityStatus::Searching {
            kind = WebActionKind::Search;
        }
        Self {
            output_index: activity.output_index,
            kind,
            queries: activity.queries(),
            url: activity.url(),
            pattern: activity.pattern(),
            status,
            safe_url: activity.safe_url(),
        }
    }

    pub fn from_summary(index: u64, summary: &WebSearchActionSummary) -> Self {
        use zevria_content::{citations::safe_http_url, readable::sanitize_readable};
        Self {
            output_index: index,
            kind: WebActionKind::from_wire(Some(&summary.kind)),
            queries: summary
                .queries
                .iter()
                .map(|query| sanitize_readable(query))
                .filter(|query| !query.trim().is_empty())
                .collect(),
            url: summary.url.as_deref().map(sanitize_readable),
            pattern: summary.pattern.as_deref().map(sanitize_readable),
            status: StatusIcon::Done,
            safe_url: summary.url.as_deref().and_then(safe_http_url),
        }
    }

    pub fn safe_url(&self) -> Option<&str> {
        self.safe_url.as_deref()
    }
}

pub fn web_search_actions(activity: &[HostedActivity]) -> Vec<WebActionPresentation> {
    let mut actions = activity
        .iter()
        .map(|action| {
            let status = match action.status {
                HostedActivityStatus::InProgress | HostedActivityStatus::Searching => {
                    StatusIcon::Running
                }
                HostedActivityStatus::Completed => StatusIcon::Done,
                HostedActivityStatus::Failed => StatusIcon::Failed,
                HostedActivityStatus::Interrupted => StatusIcon::Interrupted,
            };
            WebActionPresentation::from_activity(action, status)
        })
        .collect::<Vec<_>>();
    actions.sort_by_key(|action| action.output_index);
    actions
}

pub fn live_web_phrase(actions: &[WebActionPresentation]) -> Option<&'static str> {
    let action = actions
        .last()
        .filter(|action| action.status == StatusIcon::Running)?;
    Some(match action.kind {
        WebActionKind::Search | WebActionKind::Other => "Searching the web",
        WebActionKind::OpenPage => "Opening a page",
        WebActionKind::FindInPage => "Finding in page",
    })
}

pub fn web_search_running_label(activity: &[HostedActivity]) -> String {
    let (phrase, action) = zevria_content::response::web_search_progress_step(activity);
    let detail = action.and_then(|action| {
        action
            .pattern()
            .map(|pattern| format!("“{}”", pattern.replace(['\n', '\t'], " ")))
            .or_else(|| {
                action
                    .safe_url()
                    .as_deref()
                    .and_then(zevria_content::citations::url_display)
                    .map(|url| url.host + &url.rest)
            })
    });
    detail.map_or_else(|| phrase.into(), |detail| format!("{phrase} · {detail}"))
}

/// Hide the appended URL list only when the same links can be shown from the sidecar.
pub fn web_search_answer(text: &str, detail: &WebSearchResultDetail) -> String {
    const TRUNCATED: &str = "\n\n[Web search output truncated.]";
    let body = text.strip_suffix(TRUNCATED).unwrap_or(text);
    if detail.sources.is_empty() {
        return text.into();
    }
    let Some((answer, sources)) = body.rsplit_once("\n\nSources:\n") else {
        return text.into();
    };
    let sidecar_urls = detail
        .sources
        .iter()
        .filter_map(|source| zevria_content::citations::safe_http_url(&source.url))
        .collect::<std::collections::HashSet<_>>();
    if sources.is_empty()
        || !sources.lines().all(|line| {
            line.strip_prefix("- <")
                .and_then(|link| link.strip_suffix('>'))
                .is_some_and(|url| sidecar_urls.contains(url))
        })
    {
        return text.into();
    }
    if body.len() != text.len() {
        format!("{answer}{TRUNCATED}")
    } else {
        answer.into()
    }
}

pub fn web_search_counts(detail: &WebSearchResultDetail) -> String {
    let mut counts = [0; 4];
    for action in &detail.actions {
        counts[match action.kind.as_str() {
            "search" => 0,
            "open_page" => 1,
            "find_in_page" => 2,
            _ => 3,
        }] += 1;
    }
    counts
        .into_iter()
        .zip([
            ("search", "searches"),
            ("page", "pages"),
            ("find", "finds"),
            ("action", "actions"),
        ])
        .filter(|(count, _)| *count != 0)
        .map(|(count, (singular, plural))| {
            format!("{count} {}", if count == 1 { singular } else { plural })
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn aggregate_web_status(statuses: impl IntoIterator<Item = StatusIcon>) -> StatusIcon {
    use StatusIcon::*;
    statuses
        .into_iter()
        .min_by_key(|status| match status {
            Running => 0,
            Pending => 1,
            Failed => 2,
            Denied => 3,
            Interrupted => 4,
            Updated => 5,
            Unknown => 6,
            Dismissed => 7,
            Done => 8,
        })
        .unwrap_or(Unknown)
}

/// Inline hosted actions, shared by native and ACP attempt projections. A
/// group's identity is its first member, so selection follows it on a split.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebActivityPresentation {
    pub members: Vec<u64>,
    pub detail: Option<String>,
    pub outcomes: Vec<(StatusIcon, usize)>,
    pub actions: Vec<WebActionPresentation>,
}
impl WebActivityPresentation {
    pub fn from_actions(
        attempt: &zevria_content::ResponseAttempt,
        actions: &[&HostedActivity],
    ) -> Self {
        let mut outcomes: Vec<(StatusIcon, usize)> = Vec::new();
        let mut presented = Vec::with_capacity(actions.len());
        for action in actions {
            let icon = match attempt.action_display_status(action) {
                "in progress" | "searching" => StatusIcon::Running,
                "completed" => StatusIcon::Done,
                "failed" => StatusIcon::Failed,
                "interrupted" => StatusIcon::Interrupted,
                _ => StatusIcon::Updated,
            };
            presented.push(WebActionPresentation::from_activity(action, icon));
            if let Some((_, count)) = outcomes.iter_mut().find(|(status, _)| *status == icon) {
                *count += 1;
            } else {
                outcomes.push((icon, 1));
            }
        }
        Self {
            members: actions.iter().map(|action| action.output_index).collect(),
            detail: (actions.len() == 1 && !actions[0].details().is_empty())
                .then(|| actions[0].label()),
            outcomes,
            actions: presented,
        }
    }
    pub fn status(&self) -> StatusIcon {
        aggregate_web_status(self.outcomes.iter().map(|(status, _)| *status))
    }
    pub fn copy_text(&self) -> String {
        let counted = self.detail.is_none();
        let label = self
            .detail
            .clone()
            .unwrap_or_else(|| format!("Web actions · {}", self.members.len()));
        let statuses = self
            .outcomes
            .iter()
            .map(|(status, count)| {
                let glyph = status.glyph(0);
                if counted {
                    format!("{count} {glyph}")
                } else {
                    glyph.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        if counted {
            format!("{label} · {statuses}")
        } else {
            format!("{label} {statuses}")
        }
    }
}

/// One independently selectable semantic unit.
#[derive(Clone, Debug, PartialEq)]
pub enum PresentationBlockKind {
    Text {
        text: String,
        flavor: TextFlavor,
        editable: bool,
        sources: Vec<CitedSource>,
    },
    Reasoning {
        parts: Vec<String>,
    },
    WebActivity(WebActivityPresentation),
    Tool(PresentedTool),
    /// Derived compact child row. Its block identity survives event reordering.
    Subtask {
        parent: PresentationBlockId,
        entry_index: usize,
        descriptor: SubtaskDescriptor,
    },
    Plan(PresentedPlan),
    Image {
        image: zevria_content::PromptImage,
        ordinal: usize,
        editable: bool,
    },
    Placeholder(String),
    Diagnostic(PresentedDiagnostic),
    Error(String),
}

/// One block inside a conversation/timeline entry.
#[derive(Clone, Debug)]
pub struct PresentationBlock {
    pub id: PresentationBlockId,
    pub revision: u64,
    pub role: Option<PresentationRole>,
    /// First content block's stable identity; decoration is never a copy target.
    pub prompt_group: Option<PresentationBlockId>,
    pub prompt: Option<PromptAnnotation>,
    pub visibility: BlockVisibility,
    pub kind: PresentationBlockKind,
}

impl PresentationBlock {
    pub fn visible(&self, diagnostics_visible: bool) -> bool {
        (self.visibility == BlockVisibility::Always
            || (self.visibility == BlockVisibility::Diagnostics && diagnostics_visible))
            && !matches!(&self.kind, PresentationBlockKind::Reasoning { parts } if parts.iter().all(|part| part.trim().is_empty()))
            && !self.native_tool().is_some_and(|(call, state)| {
                call.function.name == LAUNCH_SUBTASKS_TOOL_NAME
                    && launch_batch_notice(state).is_none()
            })
    }

    pub fn primary_copy(&self) -> String {
        match &self.kind {
            PresentationBlockKind::Text { text, .. } => text.clone(),
            PresentationBlockKind::Reasoning { parts } => parts.join("\n"),
            PresentationBlockKind::Tool(tool) => tool.primary_copy(),
            PresentationBlockKind::Subtask { descriptor, .. } => format!(
                "{} · {} {}",
                descriptor.kind,
                descriptor.title,
                subtask_icon(descriptor.status).glyph(0)
            ),
            PresentationBlockKind::WebActivity(activity) => activity.copy_text(),
            PresentationBlockKind::Plan(plan) => plan.copy_text(),
            PresentationBlockKind::Image { image, ordinal, .. } => image.label(*ordinal),
            PresentationBlockKind::Placeholder(placeholder) => placeholder.clone(),
            PresentationBlockKind::Diagnostic(diagnostic) => diagnostic.text.clone(),
            PresentationBlockKind::Error(error) => error.clone(),
        }
    }

    /// Explicit readable-list copy; never substitutes for raw native y/yy.
    pub fn readable_list_copy(&self) -> Option<String> {
        match &self.kind {
            PresentationBlockKind::Tool(PresentedTool::Native { call, state })
                if matches!(
                    call.function.name.as_str(),
                    TASK_TOOL_NAME
                        | RECONCILE_REPORTS_TOOL_NAME
                        | SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME
                        | SUBMIT_FIX_RESULT_TOOL_NAME
                ) =>
            {
                Some(
                    native_list(call, state)
                        .map_or_else(|| self.primary_copy(), |list| list.copy_text()),
                )
            }
            PresentationBlockKind::Plan(PresentedPlan {
                content: PresentedPlanContent::Checklist(checklist),
                ..
            }) => Some(checklist.copy_text()),
            _ => None,
        }
    }

    pub fn secondary_copy(&self) -> Option<String> {
        match &self.kind {
            PresentationBlockKind::Tool(tool) => tool.secondary_copy(),
            PresentationBlockKind::Text { .. }
            | PresentationBlockKind::Reasoning { .. }
            | PresentationBlockKind::WebActivity(_)
            | PresentationBlockKind::Subtask { .. }
            | PresentationBlockKind::Plan(_)
            | PresentationBlockKind::Image { .. }
            | PresentationBlockKind::Placeholder(_)
            | PresentationBlockKind::Diagnostic(_)
            | PresentationBlockKind::Error(_) => None,
        }
    }

    pub fn is_editable(&self) -> bool {
        self.editable_text().is_some()
            || matches!(
                self.kind,
                PresentationBlockKind::Image { editable: true, .. }
            )
    }

    pub fn editable_text(&self) -> Option<&str> {
        match &self.kind {
            PresentationBlockKind::Text {
                text,
                editable: true,
                ..
            } => Some(text),
            _ => None,
        }
    }

    pub fn native_tool(&self) -> Option<(&ToolCall, &NativeToolState)> {
        match &self.kind {
            PresentationBlockKind::Tool(tool) => tool.native_call(),
            _ => None,
        }
    }

    pub fn native_tool_mut(&mut self) -> Option<(&ToolCall, &mut NativeToolState)> {
        match &mut self.kind {
            PresentationBlockKind::Tool(tool) => tool.native_call_mut(),
            _ => None,
        }
    }

    pub fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

/// A pane-local, rebuildable ordinal, never an engine TurnId or an edit target.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct DisplayTurn(pub usize);

/// Native header decoration only. Never enters messages, persistence, or copy payloads.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum NativeHeader {
    Prompt(DisplayTurn),
    Assistant { turn: DisplayTurn, call: usize },
}

impl NativeHeader {
    pub const fn turn(self) -> DisplayTurn {
        match self {
            Self::Prompt(turn) | Self::Assistant { turn, .. } => turn,
        }
    }
}

impl std::fmt::Display for NativeHeader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Prompt(turn) => write!(formatter, "#{}", turn.0),
            Self::Assistant { turn, call } => write!(formatter, "#({} - {call})", turn.0),
        }
    }
}

/// A chronological group of semantic blocks. Native messages generally map
/// one-to-one; one ACP prompt cycle can contain many roles and diagnostics so
/// hidden diagnostics do not force repeated Assistant headers.
#[derive(Clone, Debug)]
pub struct ConversationEntry {
    pub header: Option<NativeHeader>,
    pub blocks: Vec<PresentationBlock>,
    pub references: Vec<zevria_foundation::SideChatReferenceAttachment>,
}

/// Provider-call identity retained only for native tool-result correlation.
pub fn provider_call_id(provider: Option<&ProviderCallId>) -> Option<&str> {
    provider.map(ProviderCallId::as_str)
}

pub fn tool_result_plain_text(result: &ToolResult) -> String {
    result
        .content
        .iter()
        .map(|content| match content {
            ToolResultContent::Text(text) => text.text.clone(),
            ToolResultContent::Image(_) => "[image]".to_string(),
            ToolResultContent::Json { value } => value.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Row-type markers are deliberately separate from lifecycle/status icons.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListMarker {
    Status(StatusIcon),
    Disagreement,
    Finding,
}

impl ListMarker {
    pub fn glyph(&self) -> &'static str {
        match self {
            Self::Status(icon) => icon.glyph(0),
            Self::Disagreement => "⚖",
            Self::Finding => "!",
        }
    }
}

pub struct PresentedListRow {
    pub marker: ListMarker,
    pub text: String,
    pub annotation: String,
    /// Optional text (e.g. the finding title) bounded only when rendered.
    pub trailing: Option<String>,
    pub muted: bool,
    /// Complete source text for readable copying, never viewport-truncated.
    copy_details: Vec<String>,
}

pub struct PresentedNativeList {
    pub label: String,
    pub status: StatusIcon,
    /// Inline explanation in both renderers (used by `task`).
    pub explanation: Option<String>,
    /// Summary for the Desktop drawer and readable copy, not the TUI rows.
    pub summary: Option<String>,
    pub rows: Vec<PresentedListRow>,
    /// Copy-only trailing lines.
    copy_footer: Vec<String>,
    /// Indented rows whose untrusted fields are sanitized and bounded on render.
    pub structured: bool,
}

impl PresentedNativeList {
    fn copy_text(&self) -> String {
        let mut lines = vec![format!("{} {}", self.label, self.status.glyph(0))];
        if let Some(explanation) = &self.explanation {
            lines.push(explanation.clone());
        }
        if let Some(summary) = &self.summary {
            lines.push(summary.clone());
        }
        for row in &self.rows {
            let mut line = format!("{} {}{}", row.marker.glyph(), row.text, row.annotation);
            if let Some(trailing) = &row.trailing {
                line.push_str(" · ");
                line.push_str(trailing);
            }
            lines.push(line);
            lines.extend(row.copy_details.iter().cloned());
        }
        lines.extend(self.copy_footer.iter().cloned());
        lines.join("\n")
    }
}

/// Replace control and direction-changing characters in a display-only list field.
/// Leave the source fields intact for readable copying.
pub fn sanitize_structured_list_field(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

/// Compact header facts from normalized review arguments, without business validation.
pub fn implementation_review_summary(arguments: Option<&serde_json::Value>) -> Option<String> {
    let review = serde_json::from_value(arguments?.clone()).ok()?;
    Some(format_implementation_review_summary(&review))
}

/// Compact header facts from normalized fix arguments, without business validation.
pub fn implementation_fix_summary(arguments: Option<&serde_json::Value>) -> Option<String> {
    let fix = serde_json::from_value(arguments?.clone()).ok()?;
    Some(format_implementation_fix_summary(&fix))
}

pub fn native_list(call: &ToolCall, state: &NativeToolState) -> Option<PresentedNativeList> {
    let status = native_header_status(call, state);
    match call.function.name.as_str() {
        TASK_TOOL_NAME => {
            let tasks = TaskList::from_tool_arguments(state.arguments.as_ref()?).ok()?;
            Some(PresentedNativeList {
                label: format!(
                    "task · {}/{} completed",
                    tasks.completed_count(),
                    tasks.tasks.len()
                ),
                status,
                explanation: tasks.explanation,
                summary: None,
                rows: tasks
                    .tasks
                    .into_iter()
                    .map(|task| PresentedListRow {
                        marker: ListMarker::Status(task_icon(task.status)),
                        text: task.step,
                        annotation: String::new(),
                        trailing: None,
                        muted: task.status == TaskStatus::Completed,
                        copy_details: Vec::new(),
                    })
                    .collect(),
                copy_footer: Vec::new(),
                structured: false,
            })
        }
        RECONCILE_REPORTS_TOOL_NAME => {
            let reconciliation: ReportReconciliation =
                serde_json::from_value(state.arguments.as_ref()?.clone()).ok()?;
            let label = format!(
                "reconcile_reports · {} · {}",
                count_label(
                    reconciliation.disagreements.len(),
                    "disagreement",
                    "disagreements"
                ),
                count_label(
                    reconciliation.decisions.len() + reconciliation.unavailable_decisions.len(),
                    "decision",
                    "decisions"
                )
            );
            let mut rows = Vec::new();
            for disagreement in reconciliation.disagreements {
                let mut copy_details = vec![disagreement.summary];
                copy_details.extend(
                    disagreement
                        .positions
                        .into_iter()
                        .map(|position| format!("{}: {}", position.label, position.position)),
                );
                copy_details.push(match &disagreement.resolution {
                    ReportDisagreementResolution::RepositoryEvidence { evidence, .. } => {
                        evidence.clone()
                    }
                    ReportDisagreementResolution::ExplicitUserRequirement { requirement } => {
                        requirement.clone()
                    }
                    ReportDisagreementResolution::RecordedUserDecisions {
                        decision_ids,
                        application,
                    } => format!(
                        "{}: {application}",
                        decision_ids
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    ReportDisagreementResolution::BaselinePrecedence {
                        worker_id,
                        application,
                    } => format!("{worker_id}: {application}"),
                    ReportDisagreementResolution::RootQuestion { reason } => reason.clone(),
                });
                rows.push(PresentedListRow {
                    marker: ListMarker::Disagreement,
                    text: disagreement.id,
                    annotation: format!(
                        " · {} · {}",
                        disagreement_classification_label(disagreement.classification),
                        disagreement_resolution_label(&disagreement.resolution)
                    ),
                    trailing: None,
                    muted: false,
                    copy_details,
                });
            }
            for decision in reconciliation.decisions {
                rows.push(PresentedListRow {
                    marker: ListMarker::Status(recorded_decision_icon(&decision.disposition)),
                    text: decision.decision_id.to_string(),
                    annotation: format!(
                        " · recorded · {}",
                        recorded_decision_disposition_label(&decision.disposition)
                    ),
                    trailing: None,
                    muted: false,
                    copy_details: vec![match decision.disposition {
                        RecordedDecisionDisposition::Applied { explanation } => explanation,
                        RecordedDecisionDisposition::ObjectivelyInapplicable { evidence } => {
                            evidence
                        }
                    }],
                });
            }
            for decision in reconciliation.unavailable_decisions {
                rows.push(PresentedListRow {
                    marker: ListMarker::Status(unavailable_decision_icon(&decision.disposition)),
                    text: decision.unavailable_decision_id.to_string(),
                    annotation: format!(
                        " · unavailable · {}",
                        unavailable_decision_disposition_label(&decision.disposition)
                    ),
                    trailing: None,
                    muted: false,
                    copy_details: vec![match decision.disposition {
                        UnavailableDecisionDisposition::RootQuestionRequired { reason } => reason,
                        UnavailableDecisionDisposition::ObjectivelyInapplicable { evidence } => {
                            evidence
                        }
                    }],
                });
            }
            Some(PresentedNativeList {
                label,
                status,
                explanation: None,
                summary: None,
                rows,
                copy_footer: Vec::new(),
                structured: true,
            })
        }
        SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME => {
            let review: ImplementationReviewSubmission =
                serde_json::from_value(state.arguments.as_ref()?.clone()).ok()?;
            let label = format!(
                "{SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME} · {}",
                format_implementation_review_summary(&review)
            );
            let mut copy_footer = Vec::new();
            if !review.inspected_files.is_empty() {
                copy_footer.push(format!(
                    "Inspected files: {}",
                    review.inspected_files.join(", ")
                ));
            }
            if !review.validation_evidence.is_empty() {
                copy_footer.push("Verification:".into());
                copy_footer.extend(
                    review
                        .validation_evidence
                        .into_iter()
                        .map(|item| format!("- {item}")),
                );
            }
            Some(PresentedNativeList {
                label,
                status,
                explanation: None,
                summary: (!review.summary.trim().is_empty()).then_some(review.summary),
                rows: review
                    .findings
                    .into_iter()
                    .map(|finding| {
                        let mut copy_details = vec![
                            finding.details,
                            format!("Plan reference: {}", finding.plan_reference),
                            format!("Evidence: {}", finding.evidence),
                        ];
                        if !finding.files.is_empty() {
                            copy_details.push(format!("Files: {}", finding.files.join(", ")));
                        }
                        PresentedListRow {
                            marker: ListMarker::Finding,
                            text: finding.id,
                            annotation: format!(" · {}", finding_category_label(finding.category)),
                            trailing: Some(finding.title),
                            muted: false,
                            copy_details,
                        }
                    })
                    .collect(),
                copy_footer,
                structured: true,
            })
        }
        SUBMIT_FIX_RESULT_TOOL_NAME => {
            let fix: ImplementationFixSubmission =
                serde_json::from_value(state.arguments.as_ref()?.clone()).ok()?;
            let label = format!(
                "{SUBMIT_FIX_RESULT_TOOL_NAME} · {}",
                format_implementation_fix_summary(&fix)
            );
            let rows = [
                (fix.addressed_finding_ids, StatusIcon::Done, " · addressed"),
                (fix.stale_finding_ids, StatusIcon::Pending, " · stale"),
            ]
            .into_iter()
            .flat_map(|(ids, icon, annotation)| {
                ids.into_iter().map(move |id| PresentedListRow {
                    marker: ListMarker::Status(icon),
                    text: id,
                    annotation: annotation.into(),
                    trailing: None,
                    muted: false,
                    copy_details: Vec::new(),
                })
            })
            .collect();
            Some(PresentedNativeList {
                label,
                status,
                explanation: None,
                summary: (!fix.summary.trim().is_empty()).then_some(fix.summary),
                rows,
                copy_footer: Vec::new(),
                structured: true,
            })
        }
        _ => None,
    }
}

fn format_implementation_review_summary(review: &ImplementationReviewSubmission) -> String {
    let mut label = match review.verdict {
        ImplementationReviewVerdict::Aligned => "aligned".to_string(),
        ImplementationReviewVerdict::NeedsFixes => "needs fixes".to_string(),
    };
    if review.verdict == ImplementationReviewVerdict::NeedsFixes || !review.findings.is_empty() {
        label.push_str(" · ");
        label.push_str(&count_label(review.findings.len(), "finding", "findings"));
    }
    label.push_str(" · ");
    label.push_str(&count_label(review.inspected_files.len(), "file", "files"));
    label
}

fn format_implementation_fix_summary(fix: &ImplementationFixSubmission) -> String {
    let mut label = match fix.status {
        SubmittedFixStatus::Applied => "applied".to_string(),
        SubmittedFixStatus::StaleNeedsRereview => "needs re-review".to_string(),
        SubmittedFixStatus::Blocked => "blocked".to_string(),
    };
    if !fix.addressed_finding_ids.is_empty() {
        label.push_str(&format!(" · {} addressed", fix.addressed_finding_ids.len()));
    }
    if !fix.stale_finding_ids.is_empty() {
        label.push_str(&format!(" · {} stale", fix.stale_finding_ids.len()));
    }
    label
}

fn finding_category_label(category: ImplementationFindingCategory) -> &'static str {
    match category {
        ImplementationFindingCategory::IncompleteItem => "incomplete item",
        ImplementationFindingCategory::PlanDeviation => "plan deviation",
        ImplementationFindingCategory::ValidationGap => "validation gap",
    }
}

fn count_label(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

fn disagreement_classification_label(
    classification: ReportDisagreementClassification,
) -> &'static str {
    match classification {
        ReportDisagreementClassification::Factual => "factual",
        ReportDisagreementClassification::PreferenceTradeoff => "preference tradeoff",
    }
}

fn disagreement_resolution_label(resolution: &ReportDisagreementResolution) -> &'static str {
    match resolution {
        ReportDisagreementResolution::RepositoryEvidence { .. } => "repository evidence",
        ReportDisagreementResolution::ExplicitUserRequirement { .. } => "user requirement",
        ReportDisagreementResolution::RecordedUserDecisions { .. } => "recorded decisions",
        ReportDisagreementResolution::BaselinePrecedence { .. } => "baseline precedence",
        ReportDisagreementResolution::RootQuestion { .. } => "root question",
    }
}

fn recorded_decision_disposition_label(disposition: &RecordedDecisionDisposition) -> &'static str {
    match disposition {
        RecordedDecisionDisposition::Applied { .. } => "applied",
        RecordedDecisionDisposition::ObjectivelyInapplicable { .. } => "objectively inapplicable",
    }
}

fn unavailable_decision_disposition_label(
    disposition: &UnavailableDecisionDisposition,
) -> &'static str {
    match disposition {
        UnavailableDecisionDisposition::RootQuestionRequired { .. } => "root question required",
        UnavailableDecisionDisposition::ObjectivelyInapplicable { .. } => {
            "objectively inapplicable"
        }
    }
}

#[cfg(test)]
mod tests {
    use rig_core::message::{CallId, ToolFunction, ToolName};
    use serde_json::{Value, json};
    use zevria_foundation::READ_IMAGE_TOOL_NAME;

    use super::*;

    fn native_list_block(name: &str, args: Value) -> PresentationBlock {
        let state = NativeToolState::new(NativeToolCallStatus::Executing, &args);
        let call = ToolCall::new(
            CallId::from_wire("list"),
            ToolFunction::new(ToolName::new(name).unwrap(), args),
        );
        PresentationBlock {
            id: PresentationBlockId(0),
            revision: 0,
            role: Some(PresentationRole::Assistant),
            prompt_group: None,
            prompt: None,
            visibility: BlockVisibility::Always,
            kind: PresentationBlockKind::Tool(PresentedTool::Native {
                call: Box::new(call),
                state: Box::new(state),
            }),
        }
    }

    #[test]
    fn implementation_review_list_preserves_findings_and_verification_in_readable_copy() {
        let findings = [
            json!({
                "id": "F1", "category": "incomplete_item", "title": "Missing checks",
                "details": "The smoke test has not run.", "plan_reference": "Verification step 2",
                "evidence": "No test output", "files": ["src/lib.rs"]
            }),
            json!({
                "id": "F2", "category": "validation_gap", "title": "Missing fixture",
                "details": "No empty fixture.", "plan_reference": "Verification step 3",
                "evidence": "Test list", "files": []
            }),
        ];
        for (verdict, count, files, expected) in [
            ("needs_fixes", 1, 1, "needs fixes · 1 finding · 1 file"),
            ("needs_fixes", 2, 2, "needs fixes · 2 findings · 2 files"),
            ("aligned", 0, 2, "aligned · 2 files"),
            // Decodable requests stay readable even if validation rejects the verdict.
            ("needs_fixes", 0, 0, "needs fixes · 0 findings · 0 files"),
            ("aligned", 1, 1, "aligned · 1 finding · 1 file"),
        ] {
            let args = json!({
                "verdict": verdict, "summary": "Review summary\nwith a second line",
                "inspected_files": &(["src/lib.rs", "src/main.rs"])[..files],
                "validation_evidence": ["cargo fmt --check", "cargo test --release"],
                "findings": &findings[..count],
            });
            for args in [json!(args.to_string()), args] {
                let block = native_list_block(SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME, args);
                let (call, state) = block.native_tool().unwrap();
                assert_eq!(
                    implementation_review_summary(state.arguments.as_ref()).as_deref(),
                    Some(expected)
                );
                let list = native_list(call, state).unwrap();
                assert_eq!(
                    list.label,
                    format!("submit_implementation_review · {expected}")
                );
                assert!(list.structured && list.explanation.is_none());
                assert_eq!(
                    list.summary.as_deref(),
                    Some("Review summary\nwith a second line")
                );
                assert_eq!(list.rows.len(), count);
                if count != 0 {
                    assert_eq!(list.rows[0].marker, ListMarker::Finding);
                    assert_eq!(list.rows[0].trailing.as_deref(), Some("Missing checks"));
                }
                if count == 2 {
                    let readable = block.readable_list_copy().unwrap();
                    assert_eq!(
                        readable,
                        concat!(
                            "submit_implementation_review · needs fixes · 2 findings · 2 files ◐\n",
                            "Review summary\nwith a second line\n",
                            "! F1 · incomplete item · Missing checks\n",
                            "The smoke test has not run.\nPlan reference: Verification step 2\n",
                            "Evidence: No test output\nFiles: src/lib.rs\n",
                            "! F2 · validation gap · Missing fixture\n",
                            "No empty fixture.\nPlan reference: Verification step 3\nEvidence: Test list\n",
                            "Inspected files: src/lib.rs, src/main.rs\n",
                            "Verification:\n- cargo fmt --check\n- cargo test --release",
                        )
                    );
                }
            }
        }
    }

    #[test]
    fn implementation_fix_list_preserves_each_submitted_status_and_id() {
        for (status, addressed, stale, expected, rows) in [
            (
                "applied",
                vec!["F1", "F2"],
                vec![],
                "applied · 2 addressed",
                "\n✓ F1 · addressed\n✓ F2 · addressed",
            ),
            (
                "stale_needs_rereview",
                vec!["F1"],
                vec!["F2"],
                "needs re-review · 1 addressed · 1 stale",
                "\n✓ F1 · addressed\n○ F2 · stale",
            ),
            (
                "stale_needs_rereview",
                vec![],
                vec!["F2"],
                "needs re-review · 1 stale",
                "\n○ F2 · stale",
            ),
            ("blocked", vec![], vec![], "blocked", ""),
        ] {
            let args = json!({
                "status": status, "summary": "Fix summary",
                "addressed_finding_ids": addressed, "stale_finding_ids": stale,
            });
            for args in [json!(args.to_string()), args] {
                let block = native_list_block(SUBMIT_FIX_RESULT_TOOL_NAME, args);
                let (call, state) = block.native_tool().unwrap();
                assert_eq!(
                    implementation_fix_summary(state.arguments.as_ref()).as_deref(),
                    Some(expected)
                );
                let list = native_list(call, state).unwrap();
                assert_eq!(list.label, format!("submit_fix_result · {expected}"));
                assert!(list.structured && list.explanation.is_none());
                assert_eq!(list.summary.as_deref(), Some("Fix summary"));
                assert_eq!(list.rows.len(), addressed.len() + stale.len());
                assert_eq!(
                    block.readable_list_copy().unwrap(),
                    format!("submit_fix_result · {expected} ◐\nFix summary{rows}")
                );
            }
        }
    }

    #[test]
    fn invalid_implementation_lists_fall_back_to_exact_arguments() {
        for name in [
            SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME,
            SUBMIT_FIX_RESULT_TOOL_NAME,
        ] {
            for args in [
                json!("  {not json"),
                json!({"summary": "missing required fields"}),
            ] {
                let block = native_list_block(name, args);
                let (call, state) = block.native_tool().unwrap();
                assert!(native_list(call, state).is_none());
                assert_eq!(
                    implementation_review_summary(state.arguments.as_ref()),
                    None
                );
                assert_eq!(implementation_fix_summary(state.arguments.as_ref()), None);
                assert_eq!(block.readable_list_copy(), Some(block.primary_copy()));
            }
        }
    }

    #[test]
    fn web_search_answer_strips_only_source_urls_replaced_by_the_sidecar() {
        use zevria_foundation::{WebSearchDepth, WebSearchSourceSummary};
        let text = "Version 2.\n\nSources:\n- <https://example.com/changelog>";
        let mut detail = WebSearchResultDetail {
            provider: "test".into(),
            model: "model".into(),
            depth: WebSearchDepth::Quick,
            actions: vec![],
            sources: vec![],
            input_tokens: None,
            output_tokens: None,
            cached_tokens: None,
            total_tokens: None,
        };
        assert_eq!(web_search_answer(text, &detail), text);
        detail.sources.push(WebSearchSourceSummary {
            title: "Invalid".into(),
            url: "javascript:alert(1)".into(),
        });
        assert_eq!(web_search_answer(text, &detail), text);
        detail.sources.push(WebSearchSourceSummary {
            title: "Changelog".into(),
            url: "https://example.com/changelog".into(),
        });
        assert_eq!(web_search_answer(text, &detail), "Version 2.");
        let truncated = format!("{text}\n\n[Web search output truncated.]");
        assert_eq!(
            web_search_answer(&truncated, &detail),
            "Version 2.\n\n[Web search output truncated.]"
        );
    }

    #[test]
    fn image_summary_requires_a_successful_result() {
        let path = "/project/capture.png";
        let args = serde_json::json!({"file_path":"capture.png"});
        let mut state = NativeToolState::new(NativeToolCallStatus::Finished, &args);
        assert_eq!(image_read_summary(&state), None);

        state.result = Some(ToolResult {
            call: CallId::from_wire("image-read"),
            name: ToolName::new(READ_IMAGE_TOOL_NAME).unwrap(),
            content: vec![ToolResultContent::text(format!(
                "image: {path}\nformat: image/png\ndimensions: 1440×900\nbytes: 312013"
            ))],
            is_error: false,
        });
        assert_eq!(image_read_summary(&state).unwrap().path, path);
        state.result.as_mut().unwrap().is_error = true;
        assert_eq!(image_read_summary(&state), None);
        state.result.as_mut().unwrap().is_error = false;

        for outcome in [
            ToolCallOutcome::Success,
            ToolCallOutcome::Error,
            ToolCallOutcome::Denied,
            ToolCallOutcome::Cancelled,
        ] {
            state.metadata = Some(ToolResultMetadata {
                id: "image-read".into(),
                call_id: None,
                tool_name: READ_IMAGE_TOOL_NAME.into(),
                outcome,
                diagnostic: None,
                detail: None,
            });
            assert_eq!(image_read_summary(&state).is_some(), outcome.is_success());
        }
        state.metadata = None;
        state.status = NativeToolCallStatus::Interrupted;
        assert_eq!(image_read_summary(&state), None);
    }

    #[test]
    fn image_labels_use_human_readable_byte_counts() {
        let mut summary = ImageReadSummary {
            path: "/project/capture.png".into(),
            mime: "image/png".into(),
            dimensions: (1440, 900),
            bytes: 312_013,
            original: None,
        };
        assert_eq!(image_facts_label(&summary), "png · 1440×900 · 304.7 KiB");
        assert_eq!(image_resized_label(&summary), None);
        summary.original = Some(((4000, 3000), 6 * 1024 * 1024));
        assert_eq!(
            image_resized_label(&summary).as_deref(),
            Some("resized from 4000×3000 · 6.0 MiB")
        );
    }
}
