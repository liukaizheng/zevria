use std::path::Path;

use agent_client_protocol::v1::schema::SessionUpdate as AcpSessionUpdate;
use zevria_transcript::transcript::TranscriptItem;
use zevria_workflow::PlanRecord;

use crate::project::{
    KnownTools, complete_tool_results, diagnostic_update, implementation_prompt_update,
    project_completed_message, project_tool_calls,
};

/// Project durable semantic conversation history into ordered ACP updates.
/// Metadata-only records remain hidden, and direct skill invocations use only
/// their compact display form rather than persisted activation bodies.
pub(crate) fn replay_transcript(
    items: &[TranscriptItem],
    workspace: &Path,
) -> Vec<AcpSessionUpdate> {
    let mut updates = Vec::new();
    let mut tools = KnownTools::new();
    let mut hosted = crate::project::HostedSearchProjection::default();
    let mut subtasks = crate::project::SubtaskProjection::default();

    for (index, item) in items.iter().enumerate() {
        let prefix = format!("zevria-replay-{index}");
        match item {
            TranscriptItem::IncompleteResponse(record) => {
                let attempt = record.to_attempt();
                let mut projected = hosted.update(&attempt);
                if let Some(message) = crate::stream::display_message(&attempt) {
                    projected.extend(project_completed_message(&message, &prefix));
                }
                if let Some(display) = crate::stream::replay_display(&attempt, &projected) {
                    projected.push(display);
                }
                updates.extend(projected);
            }
            TranscriptItem::RequestPrompt { .. } => {
                if let Some(message) = item.display_message() {
                    updates.extend(project_completed_message(&message, &prefix));
                }
            }
            TranscriptItem::Message(message) => {
                updates.extend(project_completed_message(message, &prefix));
                updates.extend(project_tool_calls(message, workspace, &mut tools));
            }
            TranscriptItem::ProviderMessage(_) => {
                if let Some(message) = item.message() {
                    let attempt = zevria_transcript::restored_attempt(item, index);
                    let mut projected = attempt
                        .as_ref()
                        .map_or_else(Vec::new, |attempt| hosted.update(attempt));
                    // Use the same sanitized/citation-rendered text as live commit.
                    let display = attempt.as_ref().and_then(crate::stream::display_message);
                    projected.extend(project_completed_message(
                        display.as_ref().unwrap_or(message),
                        &prefix,
                    ));
                    projected.extend(project_tool_calls(message, workspace, &mut tools));
                    if let Some(attempt) = &attempt
                        && !attempt.hosted_activity.is_empty()
                        && let Some(display) = crate::stream::replay_display(attempt, &projected)
                    {
                        projected.push(display);
                    }
                    updates.extend(projected);
                }
            }
            TranscriptItem::ToolResults(results) => {
                let metadata = results.display_metadata();
                let message = results.message();
                updates.extend(subtasks.results(&metadata));
                updates.extend(complete_tool_results(
                    message, &metadata, workspace, &mut tools,
                ));
            }
            TranscriptItem::CommandJobNotice(notice) => {
                updates.push(diagnostic_update(
                    None,
                    &format!("{prefix}-jobs"),
                    notice.summary_lines().join("\n"),
                ));
            }
            TranscriptItem::SkillInvocation(invocation) => {
                updates.extend(project_completed_message(
                    &invocation.display_message(),
                    &format!("{prefix}-skill"),
                ));
            }
            TranscriptItem::Plan(record) => match record.as_ref() {
                PlanRecord::Handoff { handoff } => {
                    updates.extend(project_completed_message(&handoff.prompt, &prefix));
                }
                PlanRecord::ImplementationReviewStarted {
                    review_id, prompt, ..
                } => {
                    updates.push(implementation_prompt_update(
                        &zevria_workflow::plan::prompt_message_text(prompt),
                        review_id,
                    ));
                }
                PlanRecord::ImplementationFixStarted { fix_id, prompt, .. } => {
                    updates.push(implementation_prompt_update(
                        &zevria_workflow::plan::prompt_message_text(prompt),
                        fix_id,
                    ));
                }
                _ => {}
            },
            TranscriptItem::CompactionError { error } | TranscriptItem::Error { error } => {
                updates.push(diagnostic_update(
                    None,
                    &format!("replay-error-{index}"),
                    error,
                ));
            }
            TranscriptItem::SessionModels(_)
            | TranscriptItem::SideChatOrigin(_)
            | TranscriptItem::SideChatForkBoundary
            | TranscriptItem::SessionMode(_)
            | TranscriptItem::Directive(_)
            | TranscriptItem::RequestDirective(_)
            | TranscriptItem::ToolDeclarations(_)
            | TranscriptItem::Ensemble(_)
            | TranscriptItem::Compaction(_) => {}
        }
    }

    updates
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn durable_command_replay_keeps_the_bounded_initial_title_and_full_payloads() {
        use zevria_foundation::ToolCallOutcome;
        use zevria_foundation::ToolResultMetadata;
        use zevria_foundation::message::{
            AssistantContent, CallId, Message, ToolCall, ToolFunction,
        };

        let command = format!("rtk rg {}", "long-pattern".repeat(20));
        let input = serde_json::json!({"command": command});
        let items = [
            TranscriptItem::Message(Message::Assistant(
                zevria_foundation::message::AssistantMessage::new(vec![
                    AssistantContent::ToolCall(ToolCall::new(
                        CallId::from_wire("durable-call"),
                        ToolFunction::new(
                            zevria_foundation::message::ToolName::new("command")
                                .expect("nonempty tool name"),
                            input.clone(),
                        ),
                    )),
                ]),
            )),
            TranscriptItem::fixture_results(
                Message::tool_result(
                    zevria_foundation::message::CallId::from_wire("durable-call"),
                    zevria_foundation::message::ToolName::new("command")
                        .expect("nonempty tool name"),
                    "found",
                ),
                vec![ToolResultMetadata {
                    diagnostic: None,
                    id: "durable-call".into(),
                    call_id: None,
                    tool_name: "command".into(),
                    outcome: ToolCallOutcome::Success,
                    detail: None,
                }],
                Vec::new(),
            ),
        ];
        // Round-trip the durable representation before projecting the loaded session.
        let items = items
            .iter()
            .map(|item| {
                zevria_transcript::fixture_event::from_slice(
                    &zevria_transcript::fixture_event::to_vec(item).unwrap(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        let updates = replay_transcript(&items, Path::new("."));
        assert_eq!(updates.len(), 2);
        let initial = serde_json::to_value(&updates[0]).unwrap();
        let result = serde_json::to_value(&updates[1]).unwrap();
        let title = initial["title"].as_str().unwrap();
        assert!(title.starts_with("command: rtk rg "));
        assert!(title.len() < command.len());
        assert_eq!(initial["toolCallId"], "durable-call");
        assert_eq!(result["toolCallId"], initial["toolCallId"]);
        assert_eq!(initial["rawInput"], input);
        assert_eq!(result["rawInput"], input);
        assert_eq!(result["rawOutput"], "found");
        assert_eq!(result["kind"], "execute");
        assert_eq!(result["status"], "completed");
        assert!(result.get("title").is_none());
    }

    #[test]
    fn implementation_lifecycle_replays_only_exact_task_messages() {
        use zevria_foundation::message::Message;
        use zevria_workflow::{
            IMPLEMENTATION_REVIEW_PROMPT, PlanFixId, PlanImplementationId, PlanReviewId,
        };
        let review_id = PlanReviewId::new();
        let implementation_id = PlanImplementationId::new();
        let reply = "
# Review

- Repair test
  continuation
";
        let items = vec![
            TranscriptItem::Plan(Box::new(PlanRecord::ImplementationReviewStarted {
                review_id,
                implementation_id,
                build_session_id: "build".into(),
                prompt: Message::user(IMPLEMENTATION_REVIEW_PROMPT),
                review_context: None,
            })),
            TranscriptItem::Plan(Box::new(PlanRecord::ImplementationFixStarted {
                fix_id: PlanFixId::new(),
                review_id,
                implementation_id,
                build_session_id: "build".into(),
                prompt: Message::user(reply),
            })),
        ];
        let updates = replay_transcript(&items, Path::new("."));
        assert_eq!(updates.len(), 2);
        for (update, expected) in updates
            .into_iter()
            .zip([IMPLEMENTATION_REVIEW_PROMPT, reply])
        {
            let AcpSessionUpdate::UserMessageChunk(chunk) = update else {
                panic!("expected user task");
            };
            assert!(
                matches!(chunk.content, agent_client_protocol::v1::schema::ContentBlock::Text(text) if text.text == expected)
            );
        }
    }

    #[test]
    fn session_metadata_and_directives_emit_no_acp_updates() {
        let models = zevria_model::models::SessionModels::new(
            zevria_model::models::ModelSelection::new(
                zevria_foundation::ModelProfileRef::new("provider", "build"),
                zevria_foundation::ReasoningLevel::Medium,
            ),
            zevria_model::models::ModelSelection::new(
                zevria_foundation::ModelProfileRef::new("other", "plan"),
                zevria_foundation::ReasoningLevel::Medium,
            ),
        )
        .unwrap();
        let hidden = [
            TranscriptItem::SessionMode(zevria_foundation::SessionMode::Build),
            TranscriptItem::SessionModels(Box::new(models)),
            TranscriptItem::Directive(Box::new(zevria_instructions::DirectiveContent::skill(
                &zevria_instructions::SkillSnapshot::new(
                    "hidden".parse().unwrap(),
                    "Hidden",
                    "HIDDEN_SKILL_BODY",
                )
                .unwrap(),
            ))),
            TranscriptItem::Directive(Box::new(
                zevria_instructions::DirectiveContent::new(
                    zevria_instructions::DirectivePayload::SkillRevocation {
                        name: "hidden".parse().unwrap(),
                        reason: "disabled".into(),
                    },
                )
                .unwrap(),
            )),
        ];
        assert!(replay_transcript(&hidden, Path::new(".")).is_empty());
        assert!(
            hidden
                .iter()
                .all(|item| !zevria_transcript::transcript::is_prompt_item(item))
        );
        assert!(zevria_transcript::transcript::retained_user_candidates(&hidden).is_empty());
    }
}
