//! Root command jobs: a live inspector and a separate window of read-only evidence.
use crate::{shell, status_icon::StatusIcon};
use std::{
    borrow::Cow,
    collections::HashMap,
    time::{Duration, Instant, SystemTime},
};
use zevria_foundation::{
    COMMAND_JOB_FRONTEND_TAIL_BYTES, CommandJobEntry, CommandJobId, CommandJobMode,
    CommandJobNotice, CommandJobSnapshot, CommandJobStatus, CommandJobView, RecordedCommandJob,
    command_job_elapsed_at, command_job_line_for, command_job_window,
};
use zevria_session_api::JobEvent;
pub use zevria_session_api::JobOutputDelivery;
use zevria_session_api::{
    CommandControl, CommandControlAction as Request, CommandControlResult as Reply, ControlCommand,
    SessionCommand, SessionEvent,
};

pub const fn job_status_icon(status: &CommandJobStatus) -> StatusIcon {
    match status {
        CommandJobStatus::Running => StatusIcon::Running,
        CommandJobStatus::Exited { success: true, .. } => StatusIcon::Done,
        CommandJobStatus::Exited { .. }
        | CommandJobStatus::TimedOut { .. }
        | CommandJobStatus::Failed { .. } => StatusIcon::Failed,
        CommandJobStatus::Terminated { .. } => StatusIcon::Interrupted,
    }
}

pub fn format_job_duration(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    match seconds {
        0..60 => format!("{:.1}s", elapsed.as_secs_f64()),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

pub fn job_status_text(status: &CommandJobStatus) -> String {
    status
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobRow {
    pub id: CommandJobId,
    pub icon: StatusIcon,
    pub command: shell::ShellDisplay,
    pub mode: &'static str,
    pub duration: Option<String>,
    pub status: String,
}

impl From<&CommandJobSnapshot> for JobRow {
    fn from(job: &CommandJobSnapshot) -> Self {
        Self::from_snapshot_at(job, SystemTime::now())
    }
}

impl From<CommandJobEntry<'_>> for JobRow {
    fn from(entry: CommandJobEntry<'_>) -> Self {
        match entry {
            CommandJobEntry::Runtime(job) => Self::from(job),
            CommandJobEntry::History(job) => Self {
                id: job.id.clone(),
                icon: job
                    .outcome
                    .as_ref()
                    .map_or(StatusIcon::Unknown, job_status_icon),
                command: compact_command(&job.command),
                mode: "history",
                duration: job.elapsed.map(format_job_duration),
                status: job
                    .outcome
                    .as_ref()
                    .map_or_else(|| job.status_text(), job_status_text),
            },
        }
    }
}

impl JobRow {
    pub fn from_snapshot_at(job: &CommandJobSnapshot, reference: SystemTime) -> Self {
        let duration = (job.finished_at.is_some() || !job.status.is_terminal())
            .then(|| format_job_duration(command_job_elapsed_at(job, reference)));
        Self::with_duration(job, duration)
    }

    fn with_duration(job: &CommandJobSnapshot, duration: Option<String>) -> Self {
        Self {
            id: job.id.clone(),
            icon: job_status_icon(&job.status),
            command: compact_command(&job.command),
            mode: match job.mode {
                CommandJobMode::Foreground => "fg",
                CommandJobMode::Background => "bg",
            },
            duration,
            status: job_status_text(&job.status),
        }
    }
}

/// Collapse the display text without re-lexing multi-line commands as a single shell statement.
fn compact_command(command: &str) -> shell::ShellDisplay {
    let display = shell::display(command);
    let mut text = String::new();
    let mut spans = Vec::new();
    let mut space = false;
    let mut append = |text: &mut String, part: &str| {
        for ch in part.chars() {
            if ch.is_whitespace() {
                space = !text.is_empty();
            } else if !ch.is_control() {
                if std::mem::take(&mut space) {
                    text.push(' ');
                }
                text.push(ch);
            }
        }
    };
    let mut cursor = 0;
    for (range, token) in display.spans {
        append(&mut text, &display.text[cursor..range.start]);
        let mut start = text.len();
        append(&mut text, &display.text[range.clone()]);
        if text.as_bytes().get(start) == Some(&b' ') {
            start += 1;
        }
        if start < text.len() {
            spans.push((start..text.len(), token));
        }
        cursor = range.end;
    }
    append(&mut text, &display.text[cursor..]);
    shell::ShellDisplay { text, spans }
}

fn notice_row(notice: &CommandJobNotice, job: &CommandJobSnapshot) -> JobRow {
    let elapsed = notice.recorded_elapsed(job).or_else(|| {
        // Legacy model text uses decimal seconds. Never substitute the wall clock.
        let duration = notice.recorded_duration_text(job)?;
        Duration::try_from_secs_f64(duration.strip_suffix('s')?.parse().ok()?).ok()
    });
    JobRow::with_duration(job, elapsed.map(format_job_duration))
}

pub fn notice_rows(notice: &CommandJobNotice) -> (Vec<JobRow>, Vec<JobRow>) {
    let row = |job| notice_row(notice, job);
    (
        notice.jobs().iter().map(row).collect(),
        notice.running().iter().map(row).collect(),
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoticeJobOutput {
    pub note: Option<String>,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeJobRow {
    pub id: CommandJobId,
    pub icon: StatusIcon,
    pub command: shell::ShellDisplay,
    pub mode: &'static str,
    pub status: String,
    pub status_kind: CommandJobStatus,
    pub started_at: SystemTime,
    pub recorded_duration: Option<String>,
    pub output: Option<NoticeJobOutput>,
    pub delivery: Option<JobOutputDelivery>,
}

/// The notice is verbatim evidence. Only this display projection carries live
/// delivery metadata; replay cannot infer a missing stream from byte counts.
#[derive(Debug)]
pub struct NoticeProjection {
    notice: CommandJobNotice,
    delivery: Option<Vec<JobOutputDelivery>>,
}
impl From<CommandJobNotice> for NoticeProjection {
    fn from(notice: CommandJobNotice) -> Self {
        Self {
            notice,
            delivery: None,
        }
    }
}
impl std::ops::Deref for NoticeProjection {
    type Target = CommandJobNotice;
    fn deref(&self) -> &Self::Target {
        &self.notice
    }
}
impl NoticeProjection {
    pub(crate) fn live(notice: CommandJobNotice, delivery: Vec<JobOutputDelivery>) -> Self {
        Self {
            notice,
            delivery: Some(delivery),
        }
    }
    pub fn restored(&self) -> bool {
        self.delivery.is_none()
    }
    pub fn rows(&self) -> (Vec<NoticeJobRow>, Vec<NoticeJobRow>) {
        let (mut finished, running) = structured_notice_rows(self);
        if let Some(delivery) = &self.delivery
            && delivery.len() == finished.len()
        {
            for (row, &kind) in finished.iter_mut().zip(delivery) {
                row.delivery = Some(kind);
            }
        }
        (finished, running)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct JobSummary {
    pub succeeded: usize,
    pub failed: usize,
    pub terminated: usize,
    pub unknown: usize,
    pub first_failure: Option<usize>,
}
impl JobSummary {
    pub fn new(rows: &[NoticeJobRow]) -> Self {
        let mut summary = Self::default();
        for (index, row) in rows.iter().enumerate() {
            match row.icon {
                StatusIcon::Done => summary.succeeded += 1,
                StatusIcon::Failed => {
                    summary.failed += 1;
                    summary.first_failure.get_or_insert(index);
                }
                StatusIcon::Interrupted => summary.terminated += 1,
                _ => summary.unknown += 1,
            }
        }
        summary
    }
    pub fn title(&self) -> String {
        [
            (self.failed, "failed"),
            (self.succeeded, "succeeded"),
            (self.terminated, "terminated"),
            (self.unknown, "unknown"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

pub const RESUMED: &str = "Agent resumed automatically";
impl NoticeJobRow {
    pub fn has_fragment(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|o| o.stdout.is_some() || o.stderr.is_some())
    }
    pub fn delivery_label(&self) -> Option<&'static str> {
        Some(match self.delivery? {
            JobOutputDelivery::Included => "Output included",
            JobOutputDelivery::NoNewOutput => "No new output",
            JobOutputDelivery::BudgetOmitted => "Output omitted · notice limit",
            JobOutputDelivery::StatusOnly => "Status only",
        })
    }
    pub fn preview(&self) -> Option<String> {
        let o = self.output.as_ref()?;
        let line = [o.stderr.as_deref(), o.stdout.as_deref()]
            .into_iter()
            .flatten()
            .find_map(|s| s.lines().rev().map(str::trim).find(|s| !s.is_empty()))?;
        Some(line.chars().take(160).collect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputSource {
    CurrentTail,
    HistoryFragment,
    NoticeFragment,
    Unavailable,
}

/// An entry starts a group at these two positions only. Headers are never jobs.
pub fn group_heading(entries: &[CommandJobEntry<'_>], index: usize) -> Option<&'static str> {
    let running = entries.get(index)?.running();
    if index != 0 && entries[index - 1].running() == running {
        return None;
    }
    Some(if running { "Running" } else { "Recent" })
}

pub fn structured_notice_rows(notice: &CommandJobNotice) -> (Vec<NoticeJobRow>, Vec<NoticeJobRow>) {
    let mut outputs = notice_outputs(notice);
    let row = |job: &CommandJobSnapshot, output: Option<NoticeJobOutput>| {
        let display = notice_row(notice, job);
        NoticeJobRow {
            id: display.id,
            icon: display.icon,
            command: display.command,
            mode: display.mode,
            status: display.status,
            status_kind: job.status.clone(),
            started_at: job.started_at,
            recorded_duration: display.duration,
            delivery: output.as_ref().and_then(|o| {
                if o.stdout.is_some() || o.stderr.is_some() {
                    Some(JobOutputDelivery::Included)
                } else if o.note.as_ref().is_some_and(|notes| {
                    notes
                        .lines()
                        .any(|line| line == "output not included; use command_status to read it")
                }) {
                    Some(JobOutputDelivery::BudgetOmitted)
                } else {
                    None
                }
            }),
            output,
        }
    };
    (
        notice
            .jobs()
            .iter()
            .map(|job| row(job, outputs.remove(job.id.as_str())))
            .collect(),
        notice.running().iter().map(|job| row(job, None)).collect(),
    )
}

#[cfg(test)]
use zevria_foundation::CommandJobNoticeKind;
#[cfg(test)]
use zevria_transcript::command_history::CONTINUATION_FOOTER;
use zevria_transcript::command_history::{notice_sections, notice_streams, split_notes};

fn notice_outputs(notice: &CommandJobNotice) -> HashMap<&str, NoticeJobOutput> {
    notice_sections(notice)
        .into_iter()
        .filter_map(|(id, body)| notice_output(body).map(|output| (id, output)))
        .collect()
}

fn notice_output(body: &str) -> Option<NoticeJobOutput> {
    let (notes, body) = split_notes(body);
    let notes: Vec<_> = notes.into_iter().map(terminal_tail_text).collect();
    let (stdout, stderr) = notice_streams(body).unwrap_or_default();
    let stdout = stdout.map(terminal_tail_text);
    let stderr = stderr.map(terminal_tail_text);
    (!notes.is_empty() || stdout.is_some() || stderr.is_some()).then(|| NoticeJobOutput {
        note: (!notes.is_empty()).then(|| notes.join("\n")),
        stdout,
        stderr,
    })
}

pub fn summary_title(jobs: &[CommandJobEntry<'_>]) -> String {
    let running = jobs.iter().filter(|job| job.running()).count();
    let count = jobs.len() - running;
    let label = if jobs
        .iter()
        .any(|job| matches!(job, CommandJobEntry::History(_)))
    {
        "history"
    } else {
        "finished"
    };
    format!("Jobs · {running} running · {count} {label}")
}

#[derive(Debug)]
enum Purpose {
    Inspect(Option<CommandJobId>, u64),
    Control(u64),
}

#[derive(Debug)]
pub enum JobsMessage {
    Accepted,
    Rejected(String),
}

/// Tails are the only per-inspection data kept outside the snapshot store.
#[derive(Debug)]
pub struct JobOutput {
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub stdout_bytes: usize,
    pub stderr_bytes: usize,
}

impl From<&CommandJobView> for JobOutput {
    fn from(view: &CommandJobView) -> Self {
        Self {
            stdout_tail: view.stdout_tail.clone(),
            stderr_tail: view.stderr_tail.clone(),
            stdout_bytes: view.snapshot.stdout_bytes,
            stderr_bytes: view.snapshot.stderr_bytes,
        }
    }
}

impl From<&RecordedCommandJob> for JobOutput {
    fn from(job: &RecordedCommandJob) -> Self {
        let clipped = |s: &str| {
            let mut text = s.to_owned();
            zevria_transcript::command_history::limit_fragment(
                &mut text,
                COMMAND_JOB_FRONTEND_TAIL_BYTES,
            );
            text
        };
        Self {
            stdout_tail: clipped(&job.stdout),
            stderr_tail: clipped(&job.stderr),
            stdout_bytes: job.stdout.len(),
            stderr_bytes: job.stderr.len(),
        }
    }
}

/// The session-global command control surface shared by the desktop and TUI.
/// Inspect reads bounded, non-consuming tails; controls only target the given job.
#[derive(Debug)]
pub struct JobsInspector {
    prefix: &'static str,
    open: bool,
    jobs: Vec<CommandJobSnapshot>, // Running and retained background jobs.
    foreground: Vec<CommandJobSnapshot>, // Running foreground jobs, for inline controls only.
    history: Vec<RecordedCommandJob>,
    selection_expired: bool,
    inspect: Option<CommandJobId>,
    detail: Option<JobOutput>,
    pending: HashMap<String, Purpose>,
    // Correlate replies against newer runtime events independently of list invalidation.
    event_generation: u64,
    generation: u64,
    last_refresh: Option<Instant>,
    refresh_again: bool,
    message: Option<JobsMessage>,
    pub commands: crate::outbox::CommandOutbox,
}

impl Default for JobsInspector {
    fn default() -> Self {
        Self::new("jobs-")
    }
}

impl JobsInspector {
    pub fn new(prefix: &'static str) -> Self {
        Self {
            prefix,
            open: false,
            jobs: Vec::new(),
            foreground: Vec::new(),
            history: Vec::new(),
            selection_expired: false,
            inspect: None,
            detail: None,
            pending: HashMap::new(),
            event_generation: 0,
            generation: 0,
            last_refresh: None,
            refresh_again: false,
            message: None,
            commands: Default::default(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn entries(&self) -> Vec<CommandJobEntry<'_>> {
        command_job_window(&self.jobs, &self.history)
    }

    pub fn entry(&self, id: &CommandJobId) -> Option<CommandJobEntry<'_>> {
        self.job(id).map(CommandJobEntry::Runtime).or_else(|| {
            self.history
                .iter()
                .find(|j| &j.id == id)
                .map(CommandJobEntry::History)
        })
    }

    pub fn notice_source(&self, row: &NoticeJobRow, restored: bool) -> OutputSource {
        match self.entry(&row.id) {
            Some(CommandJobEntry::Runtime(job))
                if !restored && job.started_at == row.started_at =>
            {
                OutputSource::CurrentTail
            }
            Some(CommandJobEntry::History(_)) if restored => OutputSource::HistoryFragment,
            _ if row.has_fragment() => OutputSource::NoticeFragment,
            _ => OutputSource::Unavailable,
        }
    }

    pub fn inspecting_history(&self) -> bool {
        self.inspected()
            .is_some_and(|id| matches!(self.entry(id), Some(CommandJobEntry::History(_))))
    }

    pub(crate) fn default_selection(&self) -> Option<CommandJobId> {
        if self.open && self.inspect.is_none() && !self.selection_expired {
            self.entries().first().map(|job| job.id().clone())
        } else {
            None
        }
    }

    pub(crate) fn replace_history(&mut self, history: Vec<RecordedCommandJob>) {
        if self.inspecting_history() {
            self.expire_selection();
        }
        self.history = history;
        self.prune();
        self.generation = self.generation.wrapping_add(1);
        self.event_generation = self.event_generation.wrapping_add(1);
    }

    fn expire_selection(&mut self) {
        self.inspect = None;
        self.detail = None;
        self.selection_expired = true;
    }

    /// Runtime-only snapshots, never including restored records.
    pub fn jobs(&self) -> &[CommandJobSnapshot] {
        &self.jobs
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn job(&self, id: &CommandJobId) -> Option<&CommandJobSnapshot> {
        self.jobs.iter().find(|job| &job.id == id)
    }

    /// Look up a command for inline display and controls, including live foreground jobs.
    pub fn runtime_job(&self, id: &CommandJobId) -> Option<&CommandJobSnapshot> {
        self.all_jobs().find(|job| &job.id == id)
    }

    pub(crate) fn all_jobs(&self) -> impl Iterator<Item = &CommandJobSnapshot> {
        self.jobs.iter().chain(self.foreground.iter())
    }

    pub fn has_running_runtime_jobs(&self) -> bool {
        !self.foreground.is_empty() || self.jobs.iter().any(Self::can_terminate)
    }

    pub fn running_count(&self) -> usize {
        self.jobs
            .iter()
            .filter(|job| !job.status.is_terminal())
            .count()
    }

    pub fn job_for_call(&self, call: &str) -> Option<&CommandJobSnapshot> {
        self.jobs
            .iter()
            .rev()
            .find(|job| job.call_id.as_deref() == Some(call))
    }

    pub fn disconnect(&mut self) {
        self.open = false;
        self.inspect = None;
        self.detail = None;
        self.pending.clear();
        self.commands.clear();
        self.refresh_again = false;
        self.last_refresh = None;
        self.message = None;
        if !self.jobs.is_empty() || !self.foreground.is_empty() || !self.history.is_empty() {
            self.history.clear();
            self.jobs.clear();
            self.foreground.clear();
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn inspected(&self) -> Option<&CommandJobId> {
        self.inspect.as_ref()
    }

    pub fn detail(&self) -> Option<&JobOutput> {
        self.detail.as_ref()
    }

    pub fn message(&self) -> Option<&JobsMessage> {
        self.message.as_ref()
    }

    pub fn show(&mut self) {
        if !self.open {
            self.open = true;
            self.selection_expired = false;
            self.message = None;
            self.refresh();
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.back();
        self.message = None;
        self.refresh_again = false;
    }

    pub fn inspect(&mut self, id: CommandJobId) {
        if self.open
            && self.inspect.as_ref() != Some(&id)
            && !self.foreground.iter().any(|job| job.id == id)
        {
            self.selection_expired = false;
            self.detail = match self.entry(&id) {
                Some(CommandJobEntry::History(job)) => Some(JobOutput::from(job)),
                _ => None,
            };
            self.inspect = Some(id);
            self.refresh();
        }
    }

    pub fn back(&mut self) {
        if self.inspect.take().is_some() {
            self.detail = None;
            self.refresh();
        }
    }

    pub fn can_terminate(job: &CommandJobSnapshot) -> bool {
        !job.status.is_terminal()
    }

    pub fn can_background(job: &CommandJobSnapshot) -> bool {
        Self::can_terminate(job) && job.mode == CommandJobMode::Foreground
    }

    pub fn terminate(&mut self, id: CommandJobId) -> Option<String> {
        if matches!(self.entry(&id), Some(CommandJobEntry::History(_))) {
            return None;
        }
        self.control(Request::Terminate { id })
    }

    pub fn move_to_background(&mut self, id: CommandJobId) -> Option<String> {
        if matches!(self.entry(&id), Some(CommandJobEntry::History(_))) {
            return None;
        }
        self.control(Request::MoveToBackground { id })
    }

    fn control(&mut self, action: Request) -> Option<String> {
        if self.send(action, Purpose::Control(self.event_generation)) {
            return None;
        }
        self.reject("Too many pending job controls; wait for their results".into())
    }

    fn reject(&mut self, message: String) -> Option<String> {
        if self.open {
            self.message = Some(JobsMessage::Rejected(message));
            None
        } else {
            Some(message)
        }
    }

    fn send(&mut self, action: Request, purpose: Purpose) -> bool {
        if self.pending.len() >= 32 {
            return false;
        }
        let request_id = crate::outbox::RequestIdAllocator::allocate(self.prefix);
        self.pending.insert(request_id.clone(), purpose);
        self.commands
            .push_back(SessionCommand::Control(ControlCommand::Command(
                CommandControl { request_id, action },
            )));
        true
    }

    pub fn refresh(&mut self) {
        self.refresh_at(Instant::now());
    }

    fn refresh_at(&mut self, now: Instant) {
        if !self.open || self.inspecting_history() {
            self.refresh_again = false;
            return;
        }
        if self
            .pending
            .values()
            .any(|p| matches!(p, Purpose::Inspect(..)))
        {
            self.refresh_again = true;
            return;
        }
        self.last_refresh = Some(now);
        self.refresh_again = !self.send(
            Request::Inspect {
                id: self.inspect.clone(),
            },
            Purpose::Inspect(self.inspect.clone(), self.event_generation),
        );
    }

    pub fn tick(&mut self, now: Instant) {
        if self
            .last_refresh
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(1))
        {
            self.refresh_at(now);
        }
    }

    fn remove_foreground(&mut self, id: &CommandJobId) -> bool {
        let before = self.foreground.len();
        self.foreground.retain(|job| &job.id != id);
        self.foreground.len() != before
    }

    fn update(&mut self, job: &CommandJobSnapshot, observe: &mut impl FnMut(&CommandJobSnapshot)) {
        if job.mode == CommandJobMode::Background {
            self.remove_foreground(&job.id);
            if let Some(old) = self.jobs.iter_mut().find(|j| j.id == job.id) {
                if old.status.is_terminal() && !job.status.is_terminal() {
                    return;
                }
                if old == job {
                    observe(job);
                    return;
                }
                old.clone_from(job);
            } else {
                self.jobs.push(job.clone());
            }
            observe(job);
            self.jobs.sort_by_key(|j| j.started_at);
            self.prune();
        } else {
            // Once moved to the background, a late foreground update cannot move it back.
            if self.job(&job.id).is_some() {
                return;
            }
            let changed = if job.status.is_terminal() {
                self.remove_foreground(&job.id)
            } else if let Some(old) = self.foreground.iter_mut().find(|j| j.id == job.id) {
                let changed = old != job;
                if changed {
                    old.clone_from(job);
                }
                changed
            } else {
                self.foreground.push(job.clone());
                true
            };
            observe(job);
            if !changed {
                return;
            }
        }
        self.generation = self.generation.wrapping_add(1);
    }

    fn retain_jobs(&mut self, keep: impl FnMut(&CommandJobSnapshot) -> bool) {
        let before = self.jobs.len();
        self.jobs.retain(keep);
        if self.jobs.len() != before {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn prune(&mut self) {
        let visible: std::collections::HashSet<_> = self
            .entries()
            .into_iter()
            .map(|entry| entry.id().clone())
            .collect();
        if self
            .inspected()
            .is_some_and(|id| self.entry(id).is_some() && !visible.contains(id))
        {
            self.expire_selection();
        }
        self.jobs.retain(|job| visible.contains(&job.id));
        self.history.retain(|job| {
            visible.contains(&job.id) && !self.jobs.iter().any(|live| live.id == job.id)
        });
    }

    /// Apply job events and correlated replies. Closed-surface control failures
    /// go back to the caller for display in the conversation.
    #[cfg(test)]
    fn event(&mut self, event: &SessionEvent) -> Option<String> {
        self.reduce(event, |_| {})
    }

    pub(crate) fn reduce(
        &mut self,
        event: &SessionEvent,
        mut observe: impl FnMut(&CommandJobSnapshot),
    ) -> Option<String> {
        match event {
            SessionEvent::Job(JobEvent::Updated { job }) => {
                self.event_generation = self.event_generation.wrapping_add(1);
                self.update(job, &mut observe);
                if job.mode == CommandJobMode::Background {
                    self.refresh();
                }
            }
            SessionEvent::Job(JobEvent::ControlResult { request_id, result }) => {
                let purpose = self.pending.remove(request_id)?;
                let mut notice = None;
                match (&purpose, result.as_ref()) {
                    (Purpose::Inspect(id, generation), Reply::Inspected(views))
                        if *generation == self.event_generation =>
                    {
                        if id.is_none() {
                            self.retain_jobs(|j| {
                                views.iter().any(|v| {
                                    v.snapshot.id == j.id
                                        && v.snapshot.mode == CommandJobMode::Background
                                })
                            });
                            let before = self.foreground.len();
                            self.foreground.retain(|j| {
                                views.iter().any(|v| {
                                    v.snapshot.id == j.id && Self::can_background(&v.snapshot)
                                })
                            });
                            if self.foreground.len() != before {
                                self.generation = self.generation.wrapping_add(1);
                            }
                        }
                        for view in views {
                            self.update(&view.snapshot, &mut observe);
                        }
                        if self.open
                            && id == &self.inspect
                            && let Some(id) = id
                        {
                            self.detail = views
                                .iter()
                                .find(|v| {
                                    &v.snapshot.id == id
                                        && v.snapshot.mode == CommandJobMode::Background
                                })
                                .map(JobOutput::from);
                            if self.detail.is_none() {
                                self.back();
                            }
                        }
                    }
                    (Purpose::Inspect(..), Reply::Inspected(_)) => {
                        self.refresh_again = true;
                    }
                    (Purpose::Control(generation), Reply::Accepted(job)) => {
                        if *generation == self.event_generation {
                            self.event_generation = self.event_generation.wrapping_add(1);
                            self.update(job, &mut observe);
                        }
                        if self.open {
                            self.message = Some(JobsMessage::Accepted);
                        }
                    }
                    (Purpose::Control(_), Reply::Rejected { message }) => {
                        notice = self.reject(message.clone());
                    }
                    (Purpose::Inspect(id, _), Reply::Rejected { message })
                        if self.open && id == &self.inspect =>
                    {
                        self.message = Some(JobsMessage::Rejected(message.clone()));
                        if let Some(id) = id {
                            self.retain_jobs(|job| &job.id != id);
                            self.back();
                        }
                    }
                    _ => {}
                }
                if matches!(purpose, Purpose::Control(_)) || self.refresh_again {
                    self.refresh();
                }
                return notice;
            }
            _ => {}
        }
        None
    }
}

/// Frontend-only compact lines; never used for the notice's model message.
pub fn display_job_line(snapshot: &CommandJobSnapshot) -> String {
    command_job_line_for(snapshot, &crate::shell::display(&snapshot.command).text)
}
pub fn display_notice_lines(notice: &CommandJobNotice) -> Vec<String> {
    notice.summary_lines_with(|command| Cow::Owned(shell::display(command).text))
}
/// Sanitize a terminal tail for plain frontend display, not as a terminal emulator.
/// Model output, copies, and persisted transcripts retain their original bytes.
pub fn terminal_tail_text(raw: &str) -> String {
    let mut plain = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            plain.push(ch);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for ch in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&ch) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(ch) = chars.next() {
                    if ch == '\u{7}' {
                        break;
                    }
                    if ch == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {} // Two-character escapes and an unterminated final ESC.
        }
    }
    let mut text = String::with_capacity(plain.len());
    for (index, line) in plain.split('\n').enumerate() {
        if index > 0 {
            text.push('\n');
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        let line = line.rsplit('\r').next().unwrap_or_default();
        text.extend(line.chars().filter(|ch| !ch.is_control() || *ch == '\t'));
    }
    text
}

pub fn byte_label(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn tail_byte_label(bytes: usize) -> String {
    if bytes > COMMAND_JOB_FRONTEND_TAIL_BYTES {
        format!(
            "last {} KiB of {}",
            COMMAND_JOB_FRONTEND_TAIL_BYTES / 1024,
            byte_label(bytes)
        )
    } else {
        byte_label(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;
    use zevria_foundation::TerminationOrigin;

    fn running(mode: CommandJobMode) -> CommandJobSnapshot {
        CommandJobSnapshot {
            id: CommandJobId::new("job-test"),
            call_id: None,
            command: "rtk proxy cargo\n test".into(),
            mode,
            status: CommandJobStatus::Running,
            started_at: SystemTime::UNIX_EPOCH,
            finished_at: None,
            stdout_bytes: 0,
            stderr_bytes: 0,
        }
    }

    fn exited(job: &mut CommandJobSnapshot, code: i32) {
        job.status = CommandJobStatus::Exited {
            code: Some(code),
            success: code == 0,
            signal: None,
        };
        job.finished_at = Some(job.started_at + Duration::from_millis(1234));
    }

    fn request(inspector: &mut JobsInspector) -> CommandControl {
        let SessionCommand::Control(ControlCommand::Command(request)) = inspector
            .commands
            .pop_front()
            .expect("expected job request")
        else {
            panic!("expected command control")
        };
        request
    }

    fn reply(
        inspector: &mut JobsInspector,
        request: CommandControl,
        result: Reply,
    ) -> Option<String> {
        inspector.event(&SessionEvent::Job(JobEvent::ControlResult {
            request_id: request.request_id,
            result: Box::new(result),
        }))
    }

    fn view(snapshot: CommandJobSnapshot, stdout: &str) -> CommandJobView {
        CommandJobView {
            snapshot,
            stdout_tail: stdout.into(),
            stderr_tail: String::new(),
        }
    }

    #[test]
    fn inspector_retains_eight_most_recent_finishes() {
        let mut inspector = JobsInspector::new("tui.jobs.");
        for n in 0..10 {
            let mut job = running(CommandJobMode::Background);
            job.id = CommandJobId::new(format!("job-{n}"));
            job.started_at += Duration::from_secs(10 - n);
            exited(&mut job, 0);
            inspector.event(&SessionEvent::Job(JobEvent::Updated { job: Box::new(job) }));
        }
        assert_eq!(inspector.jobs().len(), 8);
        assert_eq!(inspector.jobs()[0].id, CommandJobId::new("job-7"));
    }

    #[test]
    fn foreground_updates_feed_inline_controls_without_refreshing_jobs() {
        let mut inspector = JobsInspector::default();
        inspector.show();
        let list = request(&mut inspector);
        reply(&mut inspector, list, Reply::Inspected(Vec::new()));

        let mut job = running(CommandJobMode::Foreground);
        job.call_id = Some("call-foreground".into());
        let updated = |job: &CommandJobSnapshot| {
            SessionEvent::Job(JobEvent::Updated {
                job: Box::new(job.clone()),
            })
        };
        let mut observed = Vec::new();
        let generation = inspector.generation();
        inspector.reduce(&updated(&job), |job| observed.push(job.clone()));
        assert_ne!(inspector.generation(), generation);
        assert!(inspector.jobs().is_empty());
        assert_eq!(inspector.running_count(), 0);
        assert!(inspector.job(&job.id).is_none());
        assert!(inspector.job_for_call("call-foreground").is_none());
        assert_eq!(inspector.runtime_job(&job.id), Some(&job));
        assert!(inspector.has_running_runtime_jobs());

        inspector.inspect(job.id.clone());
        assert!(inspector.inspected().is_none());
        assert!(inspector.commands.is_empty());

        let generation = inspector.generation();
        inspector.reduce(&updated(&job), |job| observed.push(job.clone()));
        assert_eq!(inspector.generation(), generation);
        let mut done = job.clone();
        exited(&mut done, 0);
        inspector.reduce(&updated(&done), |job| observed.push(job.clone()));
        assert_ne!(inspector.generation(), generation);
        assert!(inspector.runtime_job(&job.id).is_none());
        assert!(!inspector.has_running_runtime_jobs());
        assert!(inspector.commands.is_empty());
        assert_eq!(observed, [job.clone(), job, done]);
    }

    #[test]
    fn inspecting_an_uncached_foreground_job_returns_to_the_list_without_output() {
        let mut inspector = JobsInspector::default();
        let job = running(CommandJobMode::Foreground);
        inspector.show();
        let list = request(&mut inspector);
        reply(&mut inspector, list, Reply::Inspected(Vec::new()));
        inspector.inspect(job.id.clone());
        let inspect = request(&mut inspector);
        assert_eq!(
            inspect.action,
            Request::Inspect {
                id: Some(job.id.clone())
            }
        );
        reply(
            &mut inspector,
            inspect,
            Reply::Inspected(vec![view(job.clone(), "foreground output")]),
        );

        assert!(inspector.is_open());
        assert!(inspector.inspected().is_none());
        assert!(inspector.detail().is_none());
        assert!(inspector.jobs().is_empty());
        assert_eq!(inspector.runtime_job(&job.id), Some(&job));
        assert_eq!(
            request(&mut inspector).action,
            Request::Inspect { id: None }
        );
    }

    #[test]
    fn list_inspection_reconciles_visible_and_inline_jobs_separately() {
        let mut inspector = JobsInspector::default();
        let foreground = running(CommandJobMode::Foreground);
        let mut background = running(CommandJobMode::Background);
        background.id = CommandJobId::new("job-background");
        inspector.show();
        let list = request(&mut inspector);
        reply(
            &mut inspector,
            list,
            Reply::Inspected(vec![
                view(foreground.clone(), ""),
                view(background.clone(), ""),
            ]),
        );
        assert_eq!(inspector.jobs(), std::slice::from_ref(&background));
        assert_eq!(inspector.runtime_job(&foreground.id), Some(&foreground));

        let generation = inspector.generation();
        inspector.refresh();
        let list = request(&mut inspector);
        reply(
            &mut inspector,
            list,
            Reply::Inspected(vec![view(background.clone(), "")]),
        );
        assert_eq!(inspector.jobs(), std::slice::from_ref(&background));
        assert!(inspector.runtime_job(&foreground.id).is_none());
        assert_ne!(inspector.generation(), generation);

        inspector.event(&SessionEvent::Job(JobEvent::Updated {
            job: Box::new(foreground),
        }));
        let generation = inspector.generation();
        inspector.disconnect();
        assert!(!inspector.is_open());
        assert_eq!(inspector.all_jobs().count(), 0);
        assert_ne!(inspector.generation(), generation);
    }

    #[test]
    fn stale_inspection_cannot_resurrect_a_finished_foreground_job_or_reopen_surface() {
        let mut inspector = JobsInspector::new("tui.jobs.");
        inspector.show();
        let first = request(&mut inspector);
        let stale = running(CommandJobMode::Foreground);
        inspector.event(&SessionEvent::Job(JobEvent::Updated {
            job: Box::new(stale.clone()),
        }));
        let mut job = stale.clone();
        exited(&mut job, 0);
        inspector.event(&SessionEvent::Job(JobEvent::Updated { job: Box::new(job) }));
        reply(
            &mut inspector,
            first,
            Reply::Inspected(vec![view(stale.clone(), "stale")]),
        );
        assert!(inspector.jobs().is_empty());
        assert!(inspector.runtime_job(&stale.id).is_none());
        assert_eq!(inspector.commands.len(), 1);
        inspector.close();
        let next = request(&mut inspector);
        reply(&mut inspector, next, Reply::Inspected(Vec::new()));
        assert!(!inspector.is_open());
        assert!(inspector.detail().is_none());
    }

    #[test]
    fn controls_are_correlated_while_closed_and_do_not_open_or_refresh_the_surface() {
        let mut inspector = JobsInspector::new("desktop.jobs.");
        let foreground = running(CommandJobMode::Foreground);
        assert!(JobsInspector::can_background(&foreground));
        inspector.event(&SessionEvent::Job(JobEvent::Updated {
            job: Box::new(foreground.clone()),
        }));
        inspector.move_to_background(foreground.id.clone());
        let background = request(&mut inspector);
        assert!(background.request_id.starts_with("desktop.jobs."));
        let background_id = background.request_id.clone();
        assert!(
            matches!(&background.action, Request::MoveToBackground { id } if id == &foreground.id)
        );
        let mut job = foreground.clone();
        job.mode = CommandJobMode::Background;
        assert!(reply(&mut inspector, background, Reply::Accepted(job.clone())).is_none());
        assert_eq!(inspector.jobs(), std::slice::from_ref(&job));
        assert_eq!(inspector.running_count(), 1);
        assert_eq!(inspector.all_jobs().count(), 1);
        assert!(!JobsInspector::can_background(&inspector.jobs()[0]));
        assert!(JobsInspector::can_terminate(&inspector.jobs()[0]));

        let generation = inspector.generation();
        inspector.reduce(
            &SessionEvent::Job(JobEvent::Updated {
                job: Box::new(foreground),
            }),
            |_| {
                panic!("a late foreground update must not overwrite the transcript snapshot");
            },
        );
        assert_eq!(inspector.runtime_job(&job.id), Some(&job));
        assert_eq!(inspector.generation(), generation);

        inspector.terminate(job.id.clone());
        let stop = request(&mut inspector);
        assert_ne!(stop.request_id, background_id);
        assert!(matches!(&stop.action, Request::Terminate { id } if id == &job.id));
        let rejected = Reply::Rejected {
            message: "job unavailable".into(),
        };
        assert!(
            inspector
                .event(&SessionEvent::Job(JobEvent::ControlResult {
                    request_id: "tui.jobs.2".into(),
                    result: Box::new(rejected.clone()),
                }))
                .is_none()
        );
        assert_eq!(
            reply(&mut inspector, stop, rejected).as_deref(),
            Some("job unavailable")
        );
        assert!(!inspector.is_open());
        assert!(inspector.message().is_none());
        assert!(inspector.commands.is_empty());
    }

    #[test]
    fn changing_inspection_waits_for_one_request_and_never_shows_another_jobs_tail() {
        let mut inspector = JobsInspector::new("tui.jobs.");
        let job = running(CommandJobMode::Background);
        inspector.show();
        inspector.tick(Instant::now() + Duration::from_secs(2));
        assert_eq!(inspector.commands.len(), 1);
        let list = request(&mut inspector);
        inspector.inspect(job.id.clone());
        reply(
            &mut inspector,
            list,
            Reply::Inspected(vec![view(job.clone(), "not the tail")]),
        );
        assert!(inspector.detail().is_none());
        let detail = request(&mut inspector);
        assert!(matches!(&detail.action, Request::Inspect { id: Some(id) } if id == &job.id));
        let other = CommandJobId::new("job-other");
        inspector.inspect(other.clone());
        reply(
            &mut inspector,
            detail,
            Reply::Inspected(vec![view(job, "old tail")]),
        );
        assert!(inspector.detail().is_none());
        let detail = request(&mut inspector);
        assert!(matches!(detail.action, Request::Inspect { id: Some(id) } if id == other));
        inspector.close();
        assert!(inspector.commands.is_empty());
    }

    #[test]
    fn job_durations_use_human_units() {
        for (ms, expected) in [
            (32_200, "32.2s"),
            (60_000, "1m 00s"),
            (78_000, "1m 18s"),
            (8_100_000, "2h 15m"),
            (75_600_000, "21h 00m"),
        ] {
            assert_eq!(format_job_duration(Duration::from_millis(ms)), expected);
        }
    }

    #[test]
    fn notice_rows_keep_captured_output_separate_and_freeze_legacy_times() {
        let mut done = running(CommandJobMode::Background);
        done.id = CommandJobId::new("job-done");
        exited(&mut done, 0);
        let mut second = done.clone();
        second.id = CommandJobId::new("job-second");
        let running = running(CommandJobMode::Background);
        let text = format!(
            "Command job update: these background jobs finished.\n\n{}\nnote: capture closed\n<stdout>\n\u{1b}[32mBuild succeeded\u{1b}[0m\n</stdout>\nliteral closing tag above\n</stdout>\n<stderr>\ntrace\n</stderr>\n\n{}\n<stderr>\nsecond job\n</stderr>\n\nStill running:\n{} · running · 78.4s · cargo test",
            zevria_foundation::command_job_line(&done),
            zevria_foundation::command_job_line(&second),
            running.id,
        );
        let notice = CommandJobNotice::new(
            zevria_foundation::CommandJobNoticeKind::Update,
            vec![done, second],
            vec![running.clone()],
            text.clone(),
        );
        let (finished, also_running) = structured_notice_rows(&notice);
        assert_eq!(finished[0].recorded_duration.as_deref(), Some("1.2s"));
        let first = finished[0].output.as_ref().unwrap();
        assert_eq!(first.note.as_deref(), Some("capture closed"));
        assert_eq!(
            first.stdout.as_deref(),
            Some("Build succeeded\n</stdout>\nliteral closing tag above")
        );
        assert_eq!(first.stderr.as_deref(), Some("trace"));
        assert_eq!(
            finished[1].output.as_ref().unwrap().stderr.as_deref(),
            Some("second job")
        );
        assert!(finished[1].output.as_ref().unwrap().stdout.is_none());
        assert_eq!(also_running[0].recorded_duration.as_deref(), Some("1m 18s"));
        assert_eq!(
            notice_rows(&notice).1[0].duration.as_deref(),
            Some("1m 18s")
        );
        assert!(also_running[0].output.is_none());
        assert_eq!(notice.text(), text);
        let timed = notice
            .clone()
            .with_reported_at(running.started_at + Duration::from_millis(14_200));
        assert_eq!(
            structured_notice_rows(&timed).1[0]
                .recorded_duration
                .as_deref(),
            Some("14.2s")
        );
        let unstructured = CommandJobNotice::new(
            notice.kind(),
            notice.jobs().to_vec(),
            vec![running],
            "Exact unstructured notice".into(),
        );
        let (finished, running) = structured_notice_rows(&unstructured);
        assert!(finished.iter().all(|row| row.output.is_none()));
        assert!(running[0].recorded_duration.is_none());
        assert!(notice_rows(&unstructured).1[0].duration.is_none());
    }

    #[test]
    fn notice_streams_preserve_literal_boundaries_and_exclude_trailing_sections() {
        use zevria_foundation::{command_job_line, command_job_line_at};
        use zevria_session_api::{StreamText, command_render::stream_blocks};

        let running = running(CommandJobMode::Background);
        let mut done = running.clone();
        done.id = CommandJobId::new("job-finished");
        exited(&mut done, 0);
        let mut without_output = done.clone();
        without_output.id = CommandJobId::new("job-quiet");
        let running_summary = command_job_line_at(&running, running.started_at);
        let stdout = format!(
            "first line\n</stdout>\n<stderr>\nthis is still stdout\n\nStill running:\n{running_summary}{CONTINUATION_FOOTER}"
        );
        let stream = |text: &str| StreamText {
            head: text.into(),
            ..StreamText::default()
        };
        for (kind, stderr, running_section, quiet_job) in [
            (CommandJobNoticeKind::Update, "", true, false),
            (
                CommandJobNoticeKind::Continuation,
                "real stderr",
                true,
                false,
            ),
            (CommandJobNoticeKind::Continuation, "", false, false),
            (CommandJobNoticeKind::Update, "real stderr", false, true),
        ] {
            let streams = stream_blocks(&stream(&stdout), &stream(stderr));
            let mut text = format!(
                "Command job update: fixture\n\n{}\n{streams}",
                command_job_line(&done)
            );
            let mut finished = vec![done.clone()];
            if quiet_job {
                text.push_str("\n\n");
                text.push_str(&command_job_line(&without_output));
                finished.push(without_output.clone());
            }
            if running_section {
                text.push_str("\n\nStill running:\n");
                text.push_str(&running_summary);
            }
            if kind == CommandJobNoticeKind::Continuation {
                text.push_str(CONTINUATION_FOOTER);
            }
            let notice = CommandJobNotice::new(
                kind,
                finished,
                running_section
                    .then(|| running.clone())
                    .into_iter()
                    .collect(),
                text.clone(),
            );
            let (finished, _) = structured_notice_rows(&notice);
            let output = finished[0].output.as_ref().unwrap();
            assert_eq!(output.stdout.as_deref(), Some(stdout.as_str()));
            assert_eq!(
                output.stderr.as_deref(),
                (!stderr.is_empty()).then_some(stderr)
            );
            assert!(finished[1..].iter().all(|row| row.output.is_none()));
            assert_eq!(notice.text(), text);
        }
    }

    #[test]
    fn inspector_generation_tracks_snapshot_changes_and_removals() {
        let mut inspector = JobsInspector::default();
        let mut job = running(CommandJobMode::Background);
        let update = |job: &CommandJobSnapshot| {
            SessionEvent::Job(JobEvent::Updated {
                job: Box::new(job.clone()),
            })
        };
        let generation = inspector.generation();
        inspector.event(&update(&job));
        assert_ne!(inspector.generation(), generation);
        assert_eq!(inspector.job(&job.id), Some(&job));
        let generation = inspector.generation();
        inspector.event(&update(&job));
        assert_eq!(inspector.generation(), generation);
        exited(&mut job, 0);
        inspector.event(&update(&job));
        assert_ne!(inspector.generation(), generation);
        assert_eq!(inspector.job(&job.id), Some(&job));
        let generation = inspector.generation();
        inspector.show();
        let list = request(&mut inspector);
        reply(&mut inspector, list, Reply::Inspected(Vec::new()));
        assert_ne!(inspector.generation(), generation);
        assert!(inspector.job(&job.id).is_none());
    }

    #[test]
    fn job_rows_share_shell_spans_and_status_tones() {
        let mut job = running(CommandJobMode::Background);
        job.command = "rtk proxy cargo --release\n echo 'hello  world'".into();
        exited(&mut job, 2);
        let row = JobRow::from(&job);
        assert_eq!(row.command.text, "cargo --release echo 'hello world'");
        assert!(row.command.spans.iter().any(|(range, token)| {
            &row.command.text[range.clone()] == "echo" && *token == shell::ShellToken::Program
        }));
        assert_eq!(
            (
                row.icon,
                row.mode,
                row.duration.as_deref(),
                row.status.as_str()
            ),
            (StatusIcon::Failed, "bg", Some("1.2s"), "exited 2")
        );
        assert_eq!(
            summary_title(&command_job_window(
                &[running(CommandJobMode::Foreground), job],
                &[]
            )),
            "Jobs · 0 running · 1 finished"
        );
        for (status, icon) in [
            (CommandJobStatus::Running, StatusIcon::Running),
            (
                CommandJobStatus::Exited {
                    code: Some(0),
                    success: true,
                    signal: None,
                },
                StatusIcon::Done,
            ),
            (
                CommandJobStatus::Terminated {
                    origin: TerminationOrigin::User,
                },
                StatusIcon::Interrupted,
            ),
            (
                CommandJobStatus::TimedOut { seconds: 60 },
                StatusIcon::Failed,
            ),
            (
                CommandJobStatus::Failed {
                    error: "launch failed".into(),
                },
                StatusIcon::Failed,
            ),
        ] {
            assert_eq!(job_status_icon(&status), icon);
        }
    }

    #[test]
    fn terminal_tails_strip_escapes_and_keep_final_progress_state() {
        for (raw, expected) in [
            ("\u{1b}[31mred\u{1b}[0m", "red"),
            (
                "\u{1b}]8;;https://example.test\u{1b}\\label\u{1b}]8;;\u{1b}\\",
                "label",
            ),
            ("\u{1b}]title\u{7}body", "body"),
            ("first\r\nsecond\r\n", "first\nsecond\n"),
            ("10%\r20%\r30%", "30%"),
            ("10%\r20%\r\nnext", "20%\nnext"),
            ("kept\u{1b}[", "kept"),
            ("kept\u{1b}[31", "kept"),
            ("kept\u{1b}]unterminated", "kept"),
            ("kept\u{1b}", "kept"),
            ("a\u{1b}Mb", "ab"),
            ("a\tb\n", "a\tb\n"),
            ("a\0\u{1}\u{7}\u{8}\u{b}\u{c}\u{7f}b", "ab"),
            ("你好\u{1b}[32m🐚\u{1b}[0m", "你好🐚"),
        ] {
            assert_eq!(terminal_tail_text(raw), expected, "{raw:?}");
        }
    }

    #[test]
    fn byte_labels_use_binary_units() {
        for (bytes, expected) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536 * 1024, "1.5 MiB"),
        ] {
            assert_eq!(byte_label(bytes), expected);
        }
    }

    #[test]
    fn background_classification_does_not_confuse_live_foreground_snapshots() {
        use crate::blocks::{NativeToolCallStatus, NativeToolState};
        use zevria_foundation::{
            CommandJobDetail, CommandJobDisposition, ToolCallOutcome, ToolResultDetail,
            ToolResultMetadata,
        };
        let mut state = NativeToolState::new(
            NativeToolCallStatus::Finished,
            &serde_json::json!({"command":"test"}),
        );
        let job = CommandJobSnapshot {
            id: CommandJobId::new("job-classify"),
            call_id: Some("call".into()),
            command: "test".into(),
            mode: CommandJobMode::Foreground,
            status: CommandJobStatus::Running,
            started_at: std::time::SystemTime::UNIX_EPOCH,
            finished_at: None,
            stdout_bytes: 0,
            stderr_bytes: 0,
        };
        assert!(!state.is_background_command());
        state.command_job = Some(job.clone());
        assert!(!state.is_background_command());
        state.command_job.as_mut().unwrap().mode = CommandJobMode::Background;
        assert!(state.is_background_command());
        state.command_job = None;
        state.metadata = Some(ToolResultMetadata {
            id: "call".into(),
            call_id: None,
            tool_name: "command".into(),
            outcome: ToolCallOutcome::Success,
            diagnostic: None,
            detail: Some(ToolResultDetail::CommandJob(CommandJobDetail {
                id: job.id,
                disposition: CommandJobDisposition::MovedToBackground,
            })),
        });
        assert!(state.is_background_command());
        state.metadata = None;
        state.arguments = Some(serde_json::json!({"background":true}));
        assert!(state.is_background_command());
        state.arguments = Some(serde_json::json!({"background":false}));
        assert!(!state.is_background_command());
    }

    #[test]
    fn notice_display_elides_routing_without_changing_default_summary_or_model_text() {
        let job = CommandJobSnapshot {
            id: CommandJobId::new("job-display"),
            call_id: None,
            command: "rtk proxy cargo test".into(),
            mode: CommandJobMode::Background,
            status: CommandJobStatus::Running,
            started_at: std::time::SystemTime::UNIX_EPOCH,
            finished_at: Some(std::time::SystemTime::UNIX_EPOCH),
            stdout_bytes: 0,
            stderr_bytes: 0,
        };
        let notice = CommandJobNotice::new(
            zevria_foundation::CommandJobNoticeKind::Update,
            vec![job.clone()],
            vec![job],
            "model sees rtk proxy cargo test".into(),
        );
        let lines = display_notice_lines(&notice);
        assert_eq!(
            lines,
            [
                "job-display · running · 0.0s · cargo test",
                "Also running at the time:",
                "job-display · running · 0.0s · cargo test"
            ]
        );
        assert!(notice.summary_lines()[0].ends_with("rtk proxy cargo test"));
        assert_eq!(notice.text(), "model sees rtk proxy cargo test");
    }

    #[test]
    fn history_is_local_survives_empty_refresh_and_expires_even_with_a_late_reply() {
        let mut inspector = JobsInspector::default();
        let records = (0..8)
            .map(|n| RecordedCommandJob {
                id: CommandJobId::new(format!("old-{n}")),
                command: "echo".into(),
                outcome: None,
                elapsed: None,
                stdout: "界".repeat(4800),
                stderr: String::new(),
            })
            .collect();
        inspector.replace_history(records);
        inspector.show();
        let list = request(&mut inspector);
        reply(&mut inspector, list, Reply::Inspected(vec![]));
        assert_eq!(inspector.running_count(), 0);
        assert_eq!(inspector.entries().len(), 8);
        let id = CommandJobId::new("old-7");
        inspector.refresh();
        let late = request(&mut inspector);
        inspector.inspect(id.clone());
        assert!(inspector.inspecting_history());
        let tail = &inspector.detail().unwrap().stdout_tail;
        assert!(tail.len() <= COMMAND_JOB_FRONTEND_TAIL_BYTES && tail.ends_with('界'));
        inspector.terminate(id.clone());
        inspector.move_to_background(id.clone());
        inspector.tick(Instant::now() + Duration::from_secs(10));
        assert!(inspector.commands.is_empty());
        let mut live = running(CommandJobMode::Background);
        let update = |job: &CommandJobSnapshot| {
            SessionEvent::Job(JobEvent::Updated {
                job: Box::new(job.clone()),
            })
        };
        inspector.event(&update(&live));
        assert_eq!(inspector.entries().len(), 9);
        assert!(inspector.entries()[0].running());
        assert_eq!(inspector.inspected(), Some(&id));
        let stale = live.clone();
        exited(&mut live, 0);
        inspector.event(&update(&live));
        assert!(inspector.inspected().is_none() && inspector.detail().is_none());
        reply(
            &mut inspector,
            late,
            Reply::Inspected(vec![view(stale, "old")]),
        );
        assert_eq!(inspector.entries().len(), 8);
        assert_eq!(inspector.entries()[0].id(), &live.id);
        assert_eq!(inspector.running_count(), 0);
        assert!(inspector.entry(&id).is_none());
        assert!(inspector.default_selection().is_none());
    }

    #[test]
    fn updates_are_runtime_only_and_retention_is_bounded() {
        let mut model = crate::SessionModel::default();
        for n in 0..10 {
            let job = CommandJobSnapshot {
                id: CommandJobId::new(format!("job-{n}")),
                call_id: Some(format!("call-{n}")),
                command: "test".into(),
                mode: CommandJobMode::Background,
                status: CommandJobStatus::Running,
                started_at: std::time::SystemTime::now(),
                finished_at: None,
                stdout_bytes: 0,
                stderr_bytes: 0,
            };
            model.reduce(zevria_session_api::SessionEvent::Job(JobEvent::Updated {
                job: Box::new(job.clone()),
            }));
            assert_eq!(model.running_job_count(), 1);
            let mut done = job;
            done.status = CommandJobStatus::Exited {
                code: Some(0),
                success: true,
                signal: None,
            };
            done.finished_at = Some(std::time::SystemTime::now());
            model.reduce(zevria_session_api::SessionEvent::Job(JobEvent::Updated {
                job: Box::new(done),
            }));
        }
        assert_eq!(model.running_job_count(), 0);
        assert_eq!(model.jobs().iter().count(), 8);
        assert!(model.job_for_call("call-0").is_none());
    }
}
