//! The model-facing format for all shell results, lists, and completion notices.
use crate::StreamText;
use std::fmt::Write as _;
use zevria_foundation::{CommandJobId, CommandJobSnapshot, CommandJobStatus};
pub use zevria_foundation::{command_job_duration as duration, command_job_line as job_line};

pub use zevria_foundation::COMMAND_JOB_MODEL_STREAM_BYTES as MAX_OUTPUT_STREAM_BYTES;
pub const MOVED_TO_BACKGROUND_NOTE: &str = "the user moved this command to the background; use command_status for later output and command_terminate to stop it";
pub const DETACHED_OUTPUT_NOTE: &str = "a detached process still held stdout/stderr after the command exited; capture stopped, and that process may get SIGPIPE on later writes (redirect its output to a file)";
const STARTED_IN_BACKGROUND_NOTE: &str = "started in the background; use command_status to read output or wait, and command_terminate to stop it";

/// Account for capture gaps and model elision in exactly one marker per stream.
pub fn elide(stream: &StreamText) -> Option<String> {
    if stream.is_empty() {
        return None;
    }
    let retained = stream.head.len() + stream.tail.len();
    // Contiguous segments must be considered together, including when retention
    // left a segment shorter than the model's half-budget.
    let contiguous;
    let (head, tail) = if stream.discarded == 0 {
        contiguous = format!("{}{}", stream.head, stream.tail);
        if retained <= MAX_OUTPUT_STREAM_BYTES {
            return Some(contiguous);
        }
        (contiguous.as_str(), contiguous.as_str())
    } else {
        (stream.head.as_str(), stream.tail.as_str())
    };
    let mut head_end = head.len().min(MAX_OUTPUT_STREAM_BYTES / 2);
    while !head.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = tail.len().saturating_sub(MAX_OUTPUT_STREAM_BYTES / 2);
    while !tail.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let head = &head[..head_end];
    let tail = &tail[tail_start..];
    let omitted = stream.discarded + retained - head.len() - tail.len();
    let mut result = head.to_owned();
    if !result.is_empty() && !result.ends_with('\n') {
        result.push('\n');
    }
    write!(result, "[... {omitted} bytes omitted; narrow the command or redirect its output to a file to see them ...]")
        .expect("writing to a string cannot fail");
    if !tail.is_empty() {
        result.push('\n');
        result.push_str(tail);
    }
    Some(result)
}

pub fn stream_blocks(stdout: &StreamText, stderr: &StreamText) -> String {
    let mut result = String::new();
    for (name, stream) in [("stdout", stdout), ("stderr", stderr)] {
        if let Some(text) = elide(stream) {
            if !result.is_empty() {
                result.push('\n');
            }
            writeln!(result, "<{name}>").expect("writing to a string cannot fail");
            result.push_str(&text);
            if !text.ends_with('\n') {
                result.push('\n');
            }
            write!(result, "</{name}>").expect("writing to a string cannot fail");
        }
    }
    result
}

pub fn exit_lines(status: &CommandJobStatus) -> String {
    match status {
        CommandJobStatus::Exited {
            signal: Some(signal),
            ..
        } => {
            #[cfg(unix)]
            if let Some(name) = zevria_foundation::signal_name(*signal) {
                return format!("signal: {signal} ({name})");
            }
            format!("signal: {signal}")
        }
        CommandJobStatus::Exited {
            code: Some(code), ..
        } => format!("exit_code: {code}"),
        _ => "exit_code: unavailable".into(),
    }
}

fn with_streams(
    mut header: String,
    streams: &(StreamText, StreamText),
    note: Option<&str>,
) -> String {
    if let Some(note) = note {
        write!(header, "\nnote: {note}").expect("writing to a string cannot fail");
    }
    let blocks = stream_blocks(&streams.0, &streams.1);
    if !blocks.is_empty() {
        header.push('\n');
        header.push_str(&blocks);
    }
    header
}

pub fn foreground_result(
    snapshot: &CommandJobSnapshot,
    streams: &(StreamText, StreamText),
    note: Option<&str>,
) -> String {
    with_streams(
        format!(
            "{}\nduration: {}",
            exit_lines(&snapshot.status),
            duration(snapshot)
        ),
        streams,
        note,
    )
}

/// Core supplies the unchanged `status: error\nerror:` envelope and message.
/// An interrupted foreground command must not add a second status or exit code.
pub fn interrupted_body(
    snapshot: &CommandJobSnapshot,
    streams: &(StreamText, StreamText),
    note: Option<&str>,
) -> String {
    with_streams(format!("duration: {}", duration(snapshot)), streams, note)
}

/// An immediate background acknowledgement has no output read or duration yet.
pub fn background_start(id: &CommandJobId) -> String {
    format!(
        "id: {id}\nstatus: {}\nnote: {STARTED_IN_BACKGROUND_NOTE}",
        CommandJobStatus::Running
    )
}

pub fn job_report(
    snapshot: &CommandJobSnapshot,
    streams: &(StreamText, StreamText),
    note: Option<&str>,
) -> String {
    with_streams(
        format!(
            "id: {}\nstatus: {}\nduration: {}",
            snapshot.id,
            snapshot.status,
            duration(snapshot)
        ),
        streams,
        note,
    )
}

/// Distinct from both live report headers and live list lines: a subsequent
/// resume must not ingest its own historical replies as fresh observations.
pub fn history_line(job: &zevria_foundation::RecordedCommandJob) -> String {
    let elapsed = job
        .elapsed
        .map(|d| format!(" · {:.1}s", d.as_secs_f64()))
        .unwrap_or_default();
    let command = job.command.split_whitespace().collect::<Vec<_>>().join(" ");
    let status = job
        .status_text()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "history: {} · {status}{elapsed} · {}",
        job.id,
        command.chars().take(120).collect::<String>()
    )
}

pub fn history_report(job: &zevria_foundation::RecordedCommandJob) -> String {
    let mut report = history_line(job);
    report.push_str("\nRead-only session fragments, not a complete log.");
    if job.stdout.is_empty() && job.stderr.is_empty() {
        report.push_str("\nNo output recorded in this session.");
    }
    for (name, text) in [("stdout", &job.stdout), ("stderr", &job.stderr)] {
        if !text.is_empty() {
            write!(report, "\n<{name}>\n{text}\n</{name}>").unwrap();
        }
    }
    report
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
