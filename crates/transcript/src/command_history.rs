//! Read-only projection of original root transcript evidence. No model input,
//! process handles, delivery cursors or wall clock are involved in replay.
use crate::TranscriptItem;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use zevria_foundation::message::{
    AssistantContent, Message, ToolCall, ToolResult, ToolResultContent, UserContent,
};
use zevria_foundation::{
    COMMAND_JOB_MODEL_STREAM_BYTES, COMMAND_STATUS_TOOL_NAME, COMMAND_TERMINATE_TOOL_NAME,
    COMMAND_TOOL_NAME, CommandJobDisposition, CommandJobId, CommandJobMode, CommandJobNotice,
    CommandJobNoticeKind, CommandJobStatus, RETAINED_FINISHED_COMMAND_JOBS, RecordedCommandJob,
    TerminationOrigin, ToolResultMetadata,
};

#[derive(Default)]
pub struct CommandHistory {
    pub ids: HashSet<CommandJobId>,
    /// Newest first. Only these records own copies of command and output text.
    pub records: Vec<RecordedCommandJob>,
}

/// Borrowed raw occurrences. A frontend editing an already restored prefix can
/// reuse the original paired call values in its native blocks, not screen text.
#[derive(Clone, Copy)]
pub enum JobEvidence<'a> {
    Result(&'a ToolCall, &'a ToolResult, &'a ToolResultMetadata),
    Notice(&'a CommandJobNotice),
}

pub fn command_history(items: &[TranscriptItem]) -> CommandHistory {
    let mut pending = Vec::new();
    let mut evidence = Vec::new();
    let mut ids = HashSet::new();
    for item in items {
        match item {
            TranscriptItem::CommandJobNotice(notice) => evidence.push(JobEvidence::Notice(notice)),
            TranscriptItem::ToolResults {
                message: Message::User { content },
                metadata,
                ..
            } => {
                ids.extend(
                    metadata
                        .iter()
                        .filter_map(|m| m.command_job().map(|job| job.id.clone())),
                );
                let mut available = (0..metadata.len()).collect::<Vec<_>>();
                for part in content {
                    let UserContent::ToolResult(result) = part else {
                        continue;
                    };
                    let Some(index) = pending.iter().position(|call: &&ToolCall| {
                        call.id == result.call && call.function.name == result.name
                    }) else {
                        continue;
                    };
                    let call = pending.remove(index);
                    let Some(meta) =
                        crate::transcript::take_matching_metadata(metadata, &mut available, result)
                    else {
                        continue;
                    };
                    evidence.push(JobEvidence::Result(call, result, meta));
                }
            }
            _ => match item.message() {
                Some(Message::Assistant(message)) => {
                    pending.clear();
                    for part in &message.content {
                        if let AssistantContent::ToolCall(call) = part
                            && matches!(
                                call.function.name.as_str(),
                                COMMAND_TOOL_NAME
                                    | COMMAND_STATUS_TOOL_NAME
                                    | COMMAND_TERMINATE_TOOL_NAME
                            )
                        {
                            pending.push(call);
                        }
                    }
                }
                Some(Message::User { .. }) => pending.clear(),
                _ => {}
            },
        }
    }
    let mut history = project_evidence(&evidence);
    history.ids.extend(ids);
    history
}

#[derive(Default)]
struct Candidate {
    order: usize,
    outcome: Option<CommandJobStatus>,
    elapsed: Option<Duration>,
}

impl Candidate {
    fn observe(
        &mut self,
        order: usize,
        status: CommandJobStatus,
        elapsed: Option<Duration>,
        structured: bool,
    ) {
        if !status.is_terminal() {
            return;
        }
        if self.outcome.is_none() {
            self.order = order;
        } else if !structured {
            return;
        }
        self.elapsed = elapsed.or(self.elapsed);
        self.outcome = Some(status);
    }
}

/// First rank identities by first completion (or first observation); only
/// revisit stream blocks and command arguments for the selected window.
pub fn project_evidence(evidence: &[JobEvidence<'_>]) -> CommandHistory {
    let mut candidates = HashMap::<CommandJobId, Candidate>::new();
    let mut order = 0;
    for &entry in evidence {
        match entry {
            JobEvidence::Notice(notice) => {
                for job in notice.jobs().iter().chain(notice.running()) {
                    if job.mode != CommandJobMode::Background {
                        continue;
                    }
                    order += 1;
                    let candidate = candidates
                        .entry(job.id.clone())
                        .or_insert_with(|| Candidate {
                            order,
                            ..Default::default()
                        });
                    candidate.observe(
                        order,
                        job.status.clone(),
                        job.finished_at
                            .and_then(|at| at.duration_since(job.started_at).ok()),
                        true,
                    );
                }
            }
            JobEvidence::Result(call, result, meta) => {
                if !meta.outcome.is_success() {
                    continue;
                }
                if let Some(detail) = meta
                    .command_job()
                    .filter(|_| result.name == COMMAND_TOOL_NAME)
                {
                    order += 1;
                    candidates
                        .entry(detail.id.clone())
                        .or_insert_with(|| Candidate {
                            order,
                            ..Default::default()
                        });
                } else if let Some(report) = report(call, result) {
                    match report {
                        Report::Single {
                            id,
                            status,
                            elapsed,
                            ..
                        } => {
                            if let Some(job) = candidates.get_mut(&CommandJobId::new(id)) {
                                order += 1;
                                job.observe(order, status, Some(elapsed), false);
                            }
                        }
                        Report::List(text) => {
                            // List output has no streams. Do not scan single-job bodies.
                            for line in text.lines() {
                                let Some((id, rest)) = line.split_once(" · ") else {
                                    continue;
                                };
                                let Some(job) = candidates.get_mut(&CommandJobId::new(id)) else {
                                    continue;
                                };
                                let Some((status, rest)) = rest.split_once(" · ") else {
                                    continue;
                                };
                                let Some((duration, _)) = rest.split_once(" · ") else {
                                    continue;
                                };
                                if let (Some(status), Some(duration)) =
                                    (parse_status(status), seconds(duration))
                                {
                                    order += 1;
                                    job.observe(order, status, Some(duration), false);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut selected = candidates.iter().collect::<Vec<_>>();
    selected.sort_unstable_by_key(|(_, job)| std::cmp::Reverse(job.order));
    let mut records = selected
        .into_iter()
        .take(RETAINED_FINISHED_COMMAND_JOBS)
        .map(|(id, job)| RecordedCommandJob {
            id: id.clone(),
            command: String::new(),
            outcome: job.outcome.clone(),
            elapsed: job.elapsed,
            stdout: String::new(),
            stderr: String::new(),
        })
        .collect::<Vec<_>>();
    for &entry in evidence {
        match entry {
            JobEvidence::Notice(notice) => {
                for snapshot in notice.jobs().iter().chain(notice.running()) {
                    if let Some(job) = records
                        .iter_mut()
                        .find(|j| j.id == snapshot.id && j.command.is_empty())
                    {
                        job.command.clone_from(&snapshot.command);
                    }
                }
                if notice
                    .jobs()
                    .iter()
                    .any(|s| records.iter().any(|j| j.id == s.id))
                {
                    for (id, body) in notice_sections(notice) {
                        if let Some(job) = records.iter_mut().find(|j| j.id.as_str() == id) {
                            append_streams(job, body);
                        }
                    }
                }
            }
            JobEvidence::Result(call, result, meta) => {
                if !meta.outcome.is_success() {
                    continue;
                }
                if let Some(detail) = meta
                    .command_job()
                    .filter(|_| result.name == COMMAND_TOOL_NAME)
                {
                    let Some(job) = records.iter_mut().find(|j| j.id == detail.id) else {
                        continue;
                    };
                    if let Some(command) = call
                        .function
                        .arguments_value()
                        .get("command")
                        .and_then(|v| v.as_str())
                    {
                        job.command = command.to_owned();
                    }
                    if detail.disposition == CommandJobDisposition::MovedToBackground
                        && let Some(text) = text_result(result)
                        && let Some((_, _, body)) = report_header(text, detail.id.as_str())
                    {
                        append_streams(job, body);
                    }
                } else if let Some(Report::Single { id, body, .. }) = report(call, result)
                    && let Some(job) = records.iter_mut().find(|j| j.id.as_str() == id)
                {
                    append_streams(job, body);
                }
            }
        }
    }
    CommandHistory {
        ids: candidates.into_keys().collect(),
        records,
    }
}

enum Report<'a> {
    List(&'a str),
    Single {
        id: &'a str,
        status: CommandJobStatus,
        elapsed: Duration,
        body: &'a str,
    },
}

fn text_result(result: &ToolResult) -> Option<&str> {
    let mut parts = result.content.iter();
    let ToolResultContent::Text(text) = parts.next()? else {
        return None;
    };
    parts.next().is_none().then_some(text.text.as_str())
}

fn report<'a>(call: &ToolCall, result: &'a ToolResult) -> Option<Report<'a>> {
    if result.name != COMMAND_STATUS_TOOL_NAME && result.name != COMMAND_TERMINATE_TOOL_NAME {
        return None;
    }
    let args = call.function.arguments_value();
    let text = text_result(result)?;
    let Some(id) = args.get("id").filter(|v| !v.is_null()) else {
        return (result.name == COMMAND_STATUS_TOOL_NAME && args.is_object())
            .then_some(Report::List(text));
    };
    let (status, elapsed, body) = report_header(text, id.as_str()?)?;
    Some(Report::Single {
        id: text.lines().next()?.strip_prefix("id: ")?,
        status,
        elapsed,
        body,
    })
}

fn report_header<'a>(text: &'a str, id: &str) -> Option<(CommandJobStatus, Duration, &'a str)> {
    let mut lines = text.splitn(4, '\n');
    if lines.next()?.strip_prefix("id: ")? != id {
        return None;
    }
    let status = parse_status(lines.next()?.strip_prefix("status: ")?)?;
    let elapsed = seconds(lines.next()?.strip_prefix("duration: ")?)?;
    Some((status, elapsed, lines.next().unwrap_or_default()))
}

fn seconds(text: &str) -> Option<Duration> {
    Duration::try_from_secs_f64(text.strip_suffix('s')?.parse().ok()?).ok()
}

fn parse_status(text: &str) -> Option<CommandJobStatus> {
    use CommandJobStatus::*;
    if text == "running" {
        return Some(Running);
    }
    if let Some(value) = text.strip_prefix("exited ") {
        let code = if value == "(code unavailable)" {
            None
        } else {
            Some(value.parse().ok()?)
        };
        return Some(Exited {
            code,
            success: code == Some(0),
            signal: None,
        });
    }
    if let Some(value) = text.strip_prefix("killed by signal ") {
        let signal = value
            .split_once(" (")
            .map_or(value, |(number, _)| number)
            .parse()
            .ok()?;
        return Some(Exited {
            code: None,
            success: false,
            signal: Some(signal),
        });
    }
    if let Some(value) = text.strip_prefix("timed out after ") {
        return Some(TimedOut {
            seconds: value.strip_suffix('s')?.parse().ok()?,
        });
    }
    if let Some(error) = text.strip_prefix("failed: ") {
        return Some(Failed {
            error: error.into(),
        });
    }
    use TerminationOrigin::*;
    [Model, User, TurnCancelled, Aborted, Shutdown]
        .into_iter()
        .map(|origin| Terminated { origin })
        .find(|status| status.to_string() == text)
}

fn append_streams(job: &mut RecordedCommandJob, body: &str) {
    let (_, body) = split_notes(body);
    let Some((stdout, stderr)) = notice_streams(body) else {
        return;
    };
    // Legacy output isn't escaped. Never assign a dubious split to either stream.
    if [stdout, stderr].into_iter().flatten().any(|text| {
        text.lines()
            .any(|line| matches!(line, "<stdout>" | "<stderr>" | "</stdout>" | "</stderr>"))
    }) {
        return;
    }
    for (stream, fragment) in [(&mut job.stdout, stdout), (&mut job.stderr, stderr)] {
        let Some(text) = fragment.filter(|text| !text.is_empty()) else {
            continue;
        };
        if !stream.is_empty() {
            stream.push('\n');
        }
        stream.push_str(text);
        limit_fragment(stream, COMMAND_JOB_MODEL_STREAM_BYTES);
    }
}

/// Keep a UTF-8 tail and explicitly distinguish local clipping from markers
/// already present in the model-visible fragment.
pub fn limit_fragment(text: &mut String, limit: usize) {
    const MARKER: &str = "[... earlier session output omitted ...]\n";
    if text.len() > limit {
        let start = text.ceil_char_boundary(text.len() - limit.saturating_sub(MARKER.len()));
        text.replace_range(..start, MARKER);
    }
}

// The legacy model footer is only structural at the very end of a continuation.
pub const CONTINUATION_FOOTER: &str = "\n\nEvaluate these results against the conversation so far. Continue any work they affect; otherwise report them briefly. Do not start unrelated work.";

fn finished_notice_text(notice: &CommandJobNotice) -> &str {
    let text = notice.text().trim_end_matches('\n');
    let text = if notice.kind() == CommandJobNoticeKind::Continuation {
        text.strip_suffix(CONTINUATION_FOOTER).unwrap_or(text)
    } else {
        text
    };
    if !notice.running().is_empty()
        && let Some((finished, tail)) = text.rsplit_once("\n\nStill running:\n")
    {
        // A command can print the heading itself. Only remove a trailing
        // section whose list matches the recorded running jobs.
        let ids = tail.lines().map(|line| {
            line.split_once(" · ")
                .filter(|(_, summary)| summary.starts_with("running · "))
                .map(|(id, _)| id)
        });
        if ids.eq(notice.running().iter().map(|job| Some(job.id.as_str()))) {
            return finished;
        }
    }
    text
}

/// Split only at paragraph headers for known jobs, in their recorded order.
/// Duplicate or out-of-order headings may be printed output: never transfer
/// their bodies to a different job. A malformed notice still provides status.
pub fn notice_sections(notice: &CommandJobNotice) -> Vec<(&str, &str)> {
    let text = finished_notice_text(notice);
    let ids: HashSet<_> = notice.jobs().iter().map(|job| job.id.as_str()).collect();
    let headers: Vec<_> = std::iter::once(0)
        .chain(text.match_indices("\n\n").map(|(i, _)| i + 2))
        .filter_map(|start| {
            let line = text[start..].split('\n').next()?;
            let (id, rest) = line.split_once(" · ")?;
            (ids.contains(id) && rest.contains(" · ")).then_some((start, start + line.len(), id))
        })
        .collect();
    if !headers
        .iter()
        .map(|h| h.2)
        .eq(notice.jobs().iter().map(|job| job.id.as_str()))
    {
        return Vec::new();
    }
    headers
        .iter()
        .enumerate()
        .map(|(i, &(_, body, id))| {
            let end = headers.get(i + 1).map_or(text.len(), |h| h.0);
            (id, text[body..end].trim_matches('\n'))
        })
        .collect()
}

pub fn split_notes(mut body: &str) -> (Vec<&str>, &str) {
    let mut notes = Vec::new();
    while let Some(rest) = body.strip_prefix("note: ") {
        let (note, remaining) = rest.split_once('\n').unwrap_or((rest, ""));
        notes.push(note);
        body = remaining;
    }
    (notes, body)
}

pub fn notice_streams(body: &str) -> Option<(Option<&str>, Option<&str>)> {
    // The actual closing tag is last. A complete stream boundary printed in
    // stdout must not end a stdout-only stream or steal the real split point.
    if let Some(stdout) = body.strip_prefix("<stdout>\n") {
        if let Some(stdout) = stdout.strip_suffix("\n</stdout>") {
            return Some((Some(stdout), None));
        }
        let pair = stdout.strip_suffix("\n</stderr>")?;
        let (stdout, stderr) = pair.rsplit_once("\n</stdout>\n<stderr>\n")?;
        Some((Some(stdout), Some(stderr)))
    } else {
        let stderr = body
            .strip_prefix("<stderr>\n")?
            .strip_suffix("\n</stderr>")?;
        Some((None, Some(stderr)))
    }
}
