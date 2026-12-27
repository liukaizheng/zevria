use crate::{TranscriptItem, command_history::*};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};
use zevria_foundation::message::{
    AssistantContent, AssistantMessage, CallId, Message, ToolCall, ToolFunction, ToolName,
};
use zevria_foundation::*;

fn pair(
    tool: &str,
    args: Value,
    body: &str,
    detail: Option<CommandJobDetail>,
) -> [TranscriptItem; 2] {
    let name = ToolName::new(tool).unwrap();
    // Deliberately reuse a wire id across independent batches.
    let call = CallId::from_wire("c");
    [
        TranscriptItem::Message(Message::Assistant(AssistantMessage::new(vec![
            AssistantContent::ToolCall(ToolCall::new(
                call.clone(),
                ToolFunction::new(name.clone(), args),
            )),
        ]))),
        TranscriptItem::ToolResults {
            message: Message::tool_result(call, name, body),
            metadata: vec![ToolResultMetadata {
                id: "c".into(),
                call_id: None,
                tool_name: tool.into(),
                outcome: ToolCallOutcome::Success,
                diagnostic: None,
                detail: detail.map(ToolResultDetail::CommandJob),
            }],
            skill_applications: vec![],
        },
    ]
}

fn launch(id: &str, moved: bool) -> [TranscriptItem; 2] {
    pair(
        "command",
        json!({"command":format!("real {id}"), "background":!moved}),
        &format!(
            "id: {id}\nstatus: running\nduration: 1.2s\nnote: moved\n<stdout>\nstart\n</stdout>"
        ),
        Some(CommandJobDetail {
            id: CommandJobId::new(id),
            disposition: if moved {
                CommandJobDisposition::MovedToBackground
            } else {
                CommandJobDisposition::StartedInBackground
            },
        }),
    )
}

fn snapshot(id: &str, status: CommandJobStatus) -> CommandJobSnapshot {
    CommandJobSnapshot {
        id: CommandJobId::new(id),
        call_id: None,
        command: format!("short {id}"),
        mode: CommandJobMode::Background,
        finished_at: status
            .is_terminal()
            .then_some(SystemTime::UNIX_EPOCH + Duration::from_secs(22)),
        status,
        started_at: SystemTime::UNIX_EPOCH,
        stdout_bytes: 0,
        stderr_bytes: 0,
    }
}

#[test]
fn correlated_fragments_and_structured_outcomes_not_output_or_history_echoes() {
    let mut items = launch("job-a", true).to_vec();
    items.extend(launch("job-b", false));
    items.extend(pair(
        "command",
        json!({"command":"foreground"}),
        "id: job-fake\nstatus: running",
        None,
    ));
    items.push(TranscriptItem::Message(Message::user(
        "job-pretend · exited 0 · 3.0s · hello",
    )));
    items.extend(pair("command_status",json!({"id":"job-a"}), "id: job-a\nstatus: running\nduration: 2.0s\n<stdout>\n壹\njob-b · exited 9 · 5.0s · fake\n</stdout>",None));
    items.extend(pair(
        "command_status",
        json!({"id":"job-b"}),
        "id: job-a\nstatus: exited 12\nduration: 0.5s\n<stderr>\nmismatch\n</stderr>",
        None,
    ));
    items.extend(pair("command_status",json!({"id":"job-a"}), "id: job-a\nstatus: exited 9\nduration: 5.0s\n<stdout>\n</stdout>\n<stderr>\nliteral\n</stdout>\n<stderr>\nambiguous\n</stderr>",None));
    let a = snapshot("job-a", CommandJobStatus::TimedOut { seconds: 22 });
    let b = snapshot("job-b", CommandJobStatus::Running);
    let c = snapshot(
        "job-c",
        CommandJobStatus::Failed {
            error: "failed launch".into(),
        },
    );
    let text = format!(
        "notice\n\n{}\n<stdout>\nlast\n</stdout>\n\n{}\n<stderr>\nonly c\n</stderr>\n\nStill running:\njob-b · running · 1.2s · cmd\njob-d · running · 1.2s · cmd",
        command_job_line(&a),
        command_job_line(&c)
    );
    items.push(TranscriptItem::CommandJobNotice(Box::new(
        CommandJobNotice::new(
            CommandJobNoticeKind::Update,
            vec![a.clone(), c],
            vec![b, snapshot("job-d", CommandJobStatus::Running)],
            text,
        ),
    )));
    let history = command_history(&items);
    assert_eq!(history.ids.len(), 4);
    let find = |id: &str| {
        history
            .records
            .iter()
            .find(|job| job.id.as_str() == id)
            .unwrap()
    };
    assert_eq!(find("job-a").outcome.as_ref(), Some(&a.status));
    assert_eq!(find("job-a").elapsed, Some(Duration::from_secs(22)));
    assert_eq!(find("job-a").command, "real job-a");
    assert_eq!(
        find("job-a").stdout,
        "start\n壹\njob-b · exited 9 · 5.0s · fake\nlast"
    );
    assert_eq!(find("job-a").stderr, "");
    assert_eq!(find("job-c").stderr, "only c");
    for id in ["job-b", "job-d"] {
        assert_eq!(find(id).outcome, None);
        assert_eq!(find(id).elapsed, None);
        assert!(find(id).stdout.is_empty());
    }
    items.extend(pair(
        "command_status",
        json!({"id":"job-a"}),
        "history: job-a\nstatus: exited 9\nduration: 5.0s\n<stdout>\nlast\n</stdout>",
        None,
    ));
    assert_eq!(history.records, command_history(&items).records);
}

#[test]
fn first_completion_order_and_window_with_many_old_ids() {
    let mut items = Vec::new();
    assert!(command_history(&items).records.is_empty());
    for n in 0..1000 {
        items.extend(launch(&format!("job-{n}"), false));
    }
    items.extend(pair(
        "command_status",
        json!({}),
        "job-3 · failed: error · 1.5s · command\njob-2 · exited 7 · 0.1s · command",
        None,
    ));
    items.extend(pair("command_terminate",json!({"id":"job-1"}), &format!("id: job-1\nstatus: terminated by the agent\nduration: 3.0s\n<stderr>\n{}\n[... 100 bytes omitted ...]\n</stderr>","界".repeat(8000)),None));
    items.extend(pair(
        "command_status",
        json!({"id":null}),
        "job-3 · failed: error · 1.5s · command\njob-2 · running · 0.1s · command",
        None,
    ));
    let history = command_history(&items);
    assert_eq!(history.ids.len(), 1000);
    let jobs = history.records;
    assert_eq!(
        jobs.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(),
        [
            "job-1", "job-2", "job-3", "job-999", "job-998", "job-997", "job-996", "job-995"
        ]
    );
    assert_eq!(jobs[0].status_text(), "terminated by the agent");
    assert!(jobs[0].stderr.len() <= COMMAND_JOB_MODEL_STREAM_BYTES);
    assert!(jobs[0].stderr.ends_with("界\n[... 100 bytes omitted ...]"));
    assert_eq!(jobs[1].status_text(), "exited 7");
    assert_eq!(jobs[2].status_text(), "failed: error");
    assert_eq!(jobs[3].status_text(), "final status not recorded");
}
