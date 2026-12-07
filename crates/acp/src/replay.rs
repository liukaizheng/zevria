use std::path::Path;

use agent_client_protocol::schema::v1::SessionUpdate as AcpSessionUpdate;
use zevria_transcript::transcript::TranscriptItem;
use zevria_workflow::PlanRecord;

use crate::project::{
    KnownTools, complete_tool_results, diagnostic_update, implementation_fix_result,
    implementation_fix_started, implementation_review_result, implementation_review_started,
    project_completed_message, project_tool_calls,
};

/// Project durable semantic conversation history into ordered ACP updates.
/// Metadata-only records remain hidden, and direct skill invocations use only
/// their compact display form rather than persisted activation bodies.
pub(crate) fn replay_transcript(
    items: &[TranscriptItem],
    workspace: &Path,
    implementation_fixes: &[zevria_workflow::ImplementationFixRecord],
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
            TranscriptItem::ToolResults {
                message, metadata, ..
            } => {
                updates.extend(subtasks.results(metadata));
                updates.extend(complete_tool_results(
                    message, metadata, workspace, &mut tools,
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
                    review_id,
                    plan_version,
                    build_session_id,
                    ..
                } => {
                    updates.push(implementation_review_started(
                        None,
                        *review_id,
                        *plan_version,
                        build_session_id,
                    ));
                }
                PlanRecord::ImplementationReviewCompleted { review } => {
                    updates.push(implementation_review_result(review));
                    updates.extend(
                        implementation_fixes
                            .iter()
                            .filter(|fix| {
                                fix.review_id == review.review_id
                                    && fix.implementation_id == review.implementation_id
                                    && fix.plan_session_id == review.plan_session_id
                                    && fix.build_session_id == review.build_session_id
                                    && fix.plan_version == review.plan_version
                            })
                            .map(implementation_fix_result),
                    );
                }
                PlanRecord::ImplementationFixStarted {
                    fix_id,
                    plan_version,
                    build_session_id,
                    prompt,
                    ..
                } => {
                    updates.push(implementation_fix_started(
                        None,
                        *fix_id,
                        *plan_version,
                        build_session_id,
                    ));
                    updates.extend(project_completed_message(prompt, &prefix));
                }
                PlanRecord::ImplementationFixCompleted { fix } => {
                    updates.push(implementation_fix_result(fix));
                }
                _ => {}
            },
            TranscriptItem::Error { error } => {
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
        use rig_core::message::{AssistantContent, CallId, Message, ToolCall, ToolFunction};
        use zevria_foundation::ToolCallOutcome;
        use zevria_foundation::ToolResultMetadata;

        let command = format!("rtk rg {}", "long-pattern".repeat(20));
        let input = serde_json::json!({"command": command});
        let items = [
            TranscriptItem::Message(Message::Assistant(
                rig_core::message::AssistantMessage::new(vec![AssistantContent::ToolCall(
                    ToolCall::new(
                        CallId::from_wire("durable-call"),
                        ToolFunction::new(
                            rig_core::message::ToolName::new("command")
                                .expect("nonempty tool name"),
                            input.clone(),
                        ),
                    ),
                )]),
            )),
            TranscriptItem::ToolResults {
                skill_applications: Vec::new(),
                message: Message::tool_result(
                    rig_core::message::CallId::from_wire("durable-call"),
                    rig_core::message::ToolName::new("command").expect("nonempty tool name"),
                    "found",
                ),
                metadata: vec![ToolResultMetadata {
                    diagnostic: None,
                    id: "durable-call".into(),
                    call_id: None,
                    tool_name: "command".into(),
                    outcome: ToolCallOutcome::Success,
                    detail: None,
                }],
            },
        ];
        // Round-trip the durable representation before projecting the loaded session.
        let items = items
            .iter()
            .map(|item| serde_json::from_str(&serde_json::to_string(item).unwrap()).unwrap())
            .collect::<Vec<_>>();
        let updates = replay_transcript(&items, Path::new("."), &[]);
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
    fn implementation_lifecycle_replays_results_as_agent_messages_with_evidence() {
        use zevria_workflow::*;
        let review_id = PlanReviewId::new();
        let fix_id = PlanFixId::new();
        let implementation_id = PlanImplementationId::new();
        let plan_version = PlanVersion {
            id: PlanId::new(),
            revision: 1,
        };
        let review = ImplementationReviewRecord {
            review_id,
            implementation_id,
            plan_version,
            plan_session_id: "plan".into(),
            build_session_id: "build".into(),
            verdict: ImplementationReviewVerdict::NeedsFixes,
            summary: "One test missing".into(),
            findings: vec![ImplementationFinding {
                id: "F1".into(),
                category: ImplementationFindingCategory::ValidationGap,
                title: "Test the error".into(),
                details: "Test the negative case".into(),
                plan_reference: "Tests".into(),
                files: vec![],
                evidence: "Only success cases are tested".into(),
            }],
            inspected_files: vec![],
            validation_evidence: vec![],
            reviewed_code_state: Default::default(),
            explicit_target: false,
            completed_at_unix_ms: 1,
        };
        let fix = ImplementationFixRecord {
            fix_id,
            review_id,
            implementation_id,
            plan_version,
            plan_session_id: "plan".into(),
            status: ImplementationFixStatus::Applied,
            summary: "Added test".into(),
            addressed_finding_ids: vec!["F1".into()],
            stale_finding_ids: vec!["F2".into()],
            authorized_finding_ids: vec!["F1".into(), "F2".into()],
            authorized_scope: String::new(),
            changed_files: vec!["src/lib.rs".into()],
            commands_run: vec![ExecutedCommandEvidence::new(
                "cargo test",
                "success",
                "passed",
            )],
            post_fix_workspace: Default::default(),
            build_session_id: "build".into(),
            completed_at_unix_ms: 2,
        };
        let records = [
            PlanRecord::ImplementationReviewStarted {
                review_id,
                implementation_id,
                plan_version,
                build_session_id: "build".into(),
                request: zevria_foundation::RequestMetadata::new(
                    zevria_foundation::RequestBehavior::ReviewImplementation,
                ),
                prompt: rig_core::message::Message::user("Review"),
            },
            PlanRecord::ImplementationReviewCompleted { review },
            PlanRecord::ImplementationFixStarted {
                fix_id,
                review_id,
                implementation_id,
                plan_version,
                build_session_id: "build".into(),
                authorized_finding_ids: fix.authorized_finding_ids.clone(),
                authorized_scope: String::new(),
                request: zevria_foundation::RequestMetadata::new(
                    zevria_foundation::RequestBehavior::FixImplementation,
                ),
                prompt: rig_core::message::Message::user("Fix F1"),
            },
            PlanRecord::ImplementationFixCompleted { fix: fix.clone() },
        ]
        .map(|record| TranscriptItem::Plan(Box::new(record)));
        let updates = replay_transcript(&records[..2], Path::new("."), std::slice::from_ref(&fix));
        assert_eq!(updates.len(), 3);
        assert!(matches!(updates[0], AcpSessionUpdate::AgentThoughtChunk(_)));
        let build = replay_transcript(&records[2..], Path::new("."), &[]);
        assert_eq!(build.len(), 3);
        assert!(matches!(build[0], AcpSessionUpdate::AgentThoughtChunk(_)));
        assert!(matches!(build[1], AcpSessionUpdate::UserMessageChunk(_)));
        assert_eq!(
            serde_json::to_value(&build[2]).unwrap(),
            serde_json::to_value(&updates[2]).unwrap()
        );
        for (update, expected) in [
            (
                &updates[1],
                &["Needs fixes", "One test missing", "F1: Test the error"][..],
            ),
            (
                &updates[2],
                &[
                    "Applied",
                    "Addressed findings: F1",
                    "Stale findings: F2",
                    "Changed files: src/lib.rs",
                    "success: cargo test",
                ],
            ),
        ] {
            use agent_client_protocol::schema::v1::ContentBlock;
            let AcpSessionUpdate::AgentMessageChunk(chunk) = update else {
                panic!("result must be visible as an agent message")
            };
            let ContentBlock::Text(text) = &chunk.content else {
                panic!("result must contain text")
            };
            for text_fragment in expected {
                assert!(
                    text.text.contains(text_fragment),
                    "missing {text_fragment} in {}",
                    text.text
                );
            }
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
        assert!(replay_transcript(&hidden, Path::new("."), &[]).is_empty());
        assert!(
            hidden
                .iter()
                .all(|item| !zevria_transcript::transcript::is_prompt_item(item))
        );
        assert!(zevria_transcript::transcript::retained_user_candidates(&hidden).is_empty());
    }
}
