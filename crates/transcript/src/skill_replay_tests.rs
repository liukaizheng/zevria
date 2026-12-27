use crate::replay_active_skills;
use crate::skill::*;
use crate::{
    CompactionBackend, CompactionCheckpoint, CompactionTrigger, OwnedModelRequestItem,
    ToolCallOutcome, ToolResultMetadata,
    transcript::{TranscriptItem, model_history},
};
use serde_json::json;
use zevria_foundation::SKILL_TOOL_NAME;
use zevria_foundation::message::{
    AssistantContent, CallId, Message, ToolCall, ToolFunction, UserContent,
};

fn snapshot(description: &str) -> SkillSnapshot {
    SkillSnapshot::new(
        "review".parse().unwrap(),
        description,
        "PRIVATE PINNED BODY",
    )
    .unwrap()
}

fn batch(applications: Vec<SkillApplication>) -> Vec<TranscriptItem> {
    let calls = applications
        .iter()
        .enumerate()
        .map(|(index, application)| {
            AssistantContent::ToolCall(ToolCall::new(
                CallId::from_wire(format!("call-{index}")),
                ToolFunction::new(
                    zevria_foundation::message::ToolName::new(SKILL_TOOL_NAME)
                        .expect("nonempty tool name"),
                    json!({"skill": application.name(), "args": "inspect"}),
                ),
            ))
        })
        .collect();
    let message = Message::User {
        content: applications
            .iter()
            .enumerate()
            .map(|(index, _)| {
                UserContent::tool_result(
                    zevria_foundation::message::CallId::from_wire(format!("call-{index}")),
                    zevria_foundation::message::ToolName::new(SKILL_TOOL_NAME)
                        .expect("nonempty tool name"),
                    vec![zevria_foundation::message::ToolResultContent::text(
                        "Arbitrary bodyless acknowledgement.",
                    )],
                )
            })
            .collect(),
    };
    let metadata = applications
        .iter()
        .enumerate()
        .map(|(index, _)| ToolResultMetadata {
            diagnostic: None,
            id: format!("call-{index}"),
            call_id: None,
            tool_name: SKILL_TOOL_NAME.into(),
            outcome: ToolCallOutcome::Success,
            detail: None,
        })
        .collect();
    let skill_applications = applications
        .into_iter()
        .enumerate()
        .map(|(index, application)| SkillToolApplication {
            call_id: format!("call-{index}"),
            application,
        })
        .collect();
    vec![
        TranscriptItem::Message(Message::Assistant(
            zevria_foundation::message::AssistantMessage::new(calls),
        )),
        TranscriptItem::fixture_results(message, metadata, skill_applications),
    ]
}

#[test]
fn skill_replay_acknowledgement_wording_is_not_lifecycle_evidence() {
    let snapshot = snapshot("Original metadata");
    let items = batch(vec![
        SkillApplication::Activate(snapshot.clone()),
        SkillApplication::Reapply(snapshot.name().clone()),
    ]);
    let pins = replay_active_skills(&items).unwrap();
    assert_eq!(pins.snapshots().collect::<Vec<_>>(), [&snapshot]);
    let encoded = crate::fixture_commit(&items);
    assert!(encoded.contains("PRIVATE PINNED BODY"));
    let restored: Vec<TranscriptItem> = crate::decode_fixture_commit(encoded.as_bytes());
    assert_eq!(replay_active_skills(&restored).unwrap(), pins);
    assert!(
        !serde_json::to_string(&model_history(&restored))
            .unwrap()
            .contains("PRIVATE PINNED BODY")
    );
    let mut changed = items.clone();
    let TranscriptItem::ToolResults(results) = &mut changed[1] else {
        panic!()
    };
    for entry in results.entries_mut() {
        std::sync::Arc::make_mut(&mut entry.result).content =
            vec![zevria_foundation::message::ToolResultContent::text(
                "Different prose; no status parser can authorize this.",
            )];
    }
    assert_eq!(replay_active_skills(&changed).unwrap(), pins);
    let TranscriptItem::ToolResults(results) = &mut changed[1] else {
        panic!()
    };
    results.entries_mut()[0].skill = None;
    assert!(
        replay_active_skills(&changed).is_err(),
        "prose alone supplies no authority"
    );
}

#[test]
fn skill_replay_requires_one_to_one_correlated_accepted_applications() {
    let valid = batch(vec![SkillApplication::Activate(snapshot("Original"))]);
    for mutation in 0..10 {
        let mut items = valid.clone();
        let TranscriptItem::ToolResults(results) = &mut items[1] else {
            panic!()
        };
        let mut entry = results.entries()[0].clone();
        let mut duplicate = false;
        match mutation {
            0 => entry.skill = None,
            1 => duplicate = true,
            2 => entry.skill.as_mut().unwrap().call_id = "forged-call".into(),
            3 => entry.metadata.tool_name = "other".into(),
            4 => entry.metadata.id = "unmatched-metadata".into(),
            5 => entry.metadata.outcome = ToolCallOutcome::Denied,
            6 => entry.metadata.outcome = ToolCallOutcome::Error,
            7 => entry.metadata.call_id = Some("wrong-alias".into()),
            8 => std::sync::Arc::make_mut(&mut entry.result).content.clear(),
            9 => {
                std::sync::Arc::make_mut(&mut entry.result).name =
                    zevria_foundation::message::ToolName::new("other").unwrap()
            }
            _ => unreachable!(),
        }
        *results = crate::ToolResults::new(if duplicate {
            vec![entry.clone(), entry]
        } else {
            vec![entry]
        });
        let pin_error = replay_active_skills(&items).unwrap_err();
        let combined_error = crate::InstructionReplayState::replay(&items).unwrap_err();
        assert_eq!(
            format!("{combined_error:#}"),
            format!("{pin_error:#}"),
            "mutation {mutation}"
        );
        let prefix = crate::InstructionReplayState::replay(&items[..1]).unwrap();
        let suffix_error = prefix.apply_suffix(&items[1..]).unwrap_err();
        assert_eq!(
            format!("{suffix_error:#}"),
            format!("{pin_error:#}"),
            "suffix mutation {mutation}"
        );
    }
    // Applications are reduced in result order, not sidecar or metadata order.
    let pin = snapshot("Ordered");
    let mut ordered = batch(vec![
        SkillApplication::Activate(pin.clone()),
        SkillApplication::Reapply(pin.name().clone()),
    ]);
    assert_eq!(replay_active_skills(&ordered).unwrap().len(), 1);
    let TranscriptItem::ToolResults(results) = &mut ordered[1] else {
        unreachable!()
    };
    results.entries_mut().reverse();
    assert!(replay_active_skills(&ordered).is_err());
}

#[test]
fn skill_replay_reapplication_requires_pin_and_checkpoints_preserve_all_history() {
    let original = snapshot("Original");
    let changed = snapshot("Changed metadata");
    assert_eq!(original.body(), changed.body());
    assert_ne!(original.digest(), changed.digest());
    assert!(
        replay_active_skills(&batch(vec![SkillApplication::Reapply(
            original.name().clone()
        )]))
        .is_err()
    );
    assert!(
        replay_active_skills(&batch(vec![
            SkillApplication::Activate(original.clone()),
            SkillApplication::Activate(changed)
        ]))
        .is_err()
    );
    let mut items = batch(vec![SkillApplication::Activate(original.clone())]);
    items.push(TranscriptItem::Compaction(Box::new(
        CompactionCheckpoint::new(
            CompactionTrigger::Manual,
            CompactionBackend::LocalSummary,
            vec![OwnedModelRequestItem::message(Message::user("summary"))],
            vec![],
        )
        .unwrap(),
    )));
    assert_eq!(
        replay_active_skills(&items).unwrap().get(original.name()),
        Some(&original)
    );
    assert!(
        crate::fixture_event::to_value(items.last().unwrap()).unwrap()["zevria_compaction"]
            .get("active_skill_identities")
            .is_none()
    );
}

#[test]
fn skill_owning_records_reject_snapshot_and_invocation_tampering() {
    let snapshot = snapshot("Original");
    let direct = TranscriptItem::SkillInvocation(Box::new(SkillInvocation::new(
        snapshot.name().clone(),
        "inspect",
        SkillApplication::Activate(snapshot.clone()),
    )));
    let mut value = crate::fixture_event::to_value(&direct).unwrap();
    value["invocation"]["application"]["activate"]["body"] = json!("corrupt");
    assert!(crate::fixture_event::from_value(value).is_err());
    let mut value = crate::fixture_event::to_value(direct).unwrap();
    value["invocation"]["name"] = json!("other");
    assert!(crate::fixture_event::from_value(value).is_err());
    let mut value =
        crate::fixture_event::to_value(&batch(vec![SkillApplication::Activate(snapshot)])[1])
            .unwrap();
    value["results"][0]["skill"]["activate"]["metadata"]["description"] = json!("corrupt metadata");
    assert!(crate::fixture_event::from_value(value).is_err());
}
