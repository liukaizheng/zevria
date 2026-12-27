//! Durable native-child launch correlation for frontend restoration.
use crate::TranscriptItem;
use std::collections::HashMap;

/// Full durable launch correlation; restore is presentation only.
pub fn subtask_launch_metadata<'a>(
    items: impl Into<crate::Items<'a>>,
) -> HashMap<String, zevria_foundation::SubtaskLaunchMetadata> {
    let mut launches = HashMap::new();
    for item in items.into() {
        if let TranscriptItem::ToolResults(results) = item {
            for entry in results.metadata() {
                for subtask in entry
                    .subtasks()
                    .iter()
                    .filter_map(|entry| entry.launch.as_ref())
                {
                    launches.insert(subtask.id.as_str().to_string(), subtask.clone());
                }
            }
        }
    }
    launches
}

#[cfg(test)]
mod tests {
    use super::*;
    use zevria_foundation::SubtaskId;
    #[test]
    fn full_subtask_launch_metadata_from_the_root_transcript() {
        use zevria_foundation::SubtaskKind;
        use zevria_foundation::SubtaskLaunchMetadata;
        use zevria_foundation::ToolCallOutcome;
        use zevria_foundation::ToolResultDetail;
        use zevria_foundation::ToolResultMetadata;
        use zevria_foundation::message::Message;

        for outcome in [
            ToolCallOutcome::Success,
            ToolCallOutcome::Error,
            ToolCallOutcome::Cancelled,
        ] {
            let items = vec![
                TranscriptItem::Message(Message::user("kick off")),
                TranscriptItem::fixture_results(
                    Message::tool_result_with_outcome(
                        zevria_foundation::message::CallId::from_wire("call-1"),
                        zevria_foundation::message::ToolName::new("launch_subtasks")
                            .expect("nonempty tool name"),
                        "status: launched",
                        outcome,
                    ),
                    vec![ToolResultMetadata {
                        diagnostic: None,
                        id: "call-1".to_string(),
                        call_id: None,
                        tool_name: "launch_subtasks".to_string(),
                        outcome,
                        detail: Some(ToolResultDetail::Subtasks(vec![
                            zevria_foundation::SubtaskEntryMetadata {
                                index: 0,
                                status: zevria_foundation::SubtaskStatus::Completed,
                                launch: Some(SubtaskLaunchMetadata {
                                    id: SubtaskId::new("child-a"),
                                    title: "map config loading".to_string(),
                                    kind: SubtaskKind::Build,
                                    workspace: Some("landing-pages/book-1".into()),
                                }),
                            },
                        ])),
                    }],
                    Vec::new(),
                ),
            ];

            let mut items: Vec<TranscriptItem> =
                crate::decode_fixture_commit(crate::fixture_commit(&items).as_bytes());
            let launches = subtask_launch_metadata(&items);
            let metadata = launches.get("child-a").unwrap();
            assert_eq!(metadata.title, "map config loading");
            assert_eq!(metadata.kind, SubtaskKind::Build);
            assert_eq!(metadata.workspace.as_deref(), Some("landing-pages/book-1"));
            assert_eq!(launches.len(), 1);

            let TranscriptItem::ToolResults(results) = &mut items[1] else {
                unreachable!()
            };
            results.entries_mut()[0].metadata.detail = None;
            assert!(
                subtask_launch_metadata(&items).is_empty(),
                "tool name alone cannot restore a child"
            );
        }
    }
}

#[cfg(test)]
#[test]
fn plural_mixed_terminal_metadata_restores_every_accepted_identity_in_input_order() {
    use zevria_foundation::{
        SubtaskEntryMetadata, SubtaskId, SubtaskKind, SubtaskLaunchMetadata, SubtaskStatus,
        ToolCallOutcome, ToolResultDetail, ToolResultMetadata,
    };
    let entries: Vec<_> = [
        SubtaskStatus::Completed,
        SubtaskStatus::Failed,
        SubtaskStatus::Cancelled,
        SubtaskStatus::Cancelled,
    ]
    .into_iter()
    .enumerate()
    .map(|(index, status)| SubtaskEntryMetadata {
        index,
        status,
        launch: (index < 3).then(|| SubtaskLaunchMetadata {
            id: SubtaskId::new(format!("child-{index}")),
            title: "Duplicate title".into(),
            kind: SubtaskKind::Explore,
            workspace: None,
        }),
    })
    .collect();
    let item = TranscriptItem::fixture_results(
        zevria_foundation::message::Message::tool_result_with_outcome(
            zevria_foundation::message::CallId::from_wire("outer"),
            zevria_foundation::message::ToolName::new("launch_subtasks")
                .expect("nonempty tool name"),
            "entry 0: completed report; entry 1: failed; entry 2/3: cancelled",
            ToolCallOutcome::Cancelled,
        ),
        vec![ToolResultMetadata {
            diagnostic: None,
            id: "outer".into(),
            call_id: Some("outer".into()),
            tool_name: "launch_subtasks".into(),
            outcome: ToolCallOutcome::Cancelled,
            detail: Some(ToolResultDetail::Subtasks(entries.clone())),
        }],
        vec![],
    );
    let restored: TranscriptItem =
        crate::fixture_event::from_str(&crate::fixture_event::to_string(&item).unwrap()).unwrap();
    let launches = subtask_launch_metadata(std::slice::from_ref(&restored));
    assert_eq!(launches.len(), 3);
    for index in 0..3 {
        assert!(launches.contains_key(&format!("child-{index}")));
    }
    let TranscriptItem::ToolResults(results) = restored else {
        unreachable!()
    };
    let metadata = results.display_metadata();
    let message = results.message();
    assert_eq!(metadata.len(), 1);
    assert_eq!(metadata[0].subtasks(), entries);
    let zevria_foundation::message::Message::User { content } = message else {
        unreachable!()
    };
    assert_eq!(
        content.len(),
        1,
        "one result for the real provider call, not one per child"
    );
}
