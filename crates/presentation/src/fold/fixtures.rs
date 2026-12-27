//! A single live/replay corpus for both renderers' turn folding tests.
use crate::conversation::ConversationState;
use zevria_foundation::message::Message;
pub fn indexed_response() -> zevria_transcript::TranscriptItem {
    use serde_json::json;
    zevria_transcript::TranscriptItem::provider_message(zevria_model::ProviderReplay::openai_responses(
            zevria_foundation::ModelProfileRef::new("fixture", "model"),
            vec![
                json!({"type":"message","role":"assistant","status":"completed","id":"commentary","content":[{"type":"output_text","text":"Interim prose"}]}),
                json!({"type":"web_search_call","id":"search","status":"completed","action":{"type":"search","query":"cats"}}),
                json!({"type":"message","role":"assistant","status":"completed","id":"final","content":[
                    {"type":"output_text","text":"First part"},
                    {"type":"output_text","text":"Second part","annotations":[{"type":"url_citation","url":"https://example.com/reference","title":"Reference","start_index":0,"end_index":6}]}
                ]}),
                json!({"type":"web_search_call","id":"open","status":"completed","action":{"type":"open_page","url":"https://example.net/page"}}),
                json!({"type":"web_search_call","id":"find","status":"completed","action":{"type":"find_in_page","url":"https://example.net/page","pattern":"needle"}}),
            ],
        )).unwrap()
}

pub fn tool_round() -> Message {
    use zevria_foundation::message::{AssistantContent, CallId, ToolCall, ToolFunction, ToolName};
    Message::from(vec![
        AssistantContent::text("Tool preamble"),
        AssistantContent::ToolCall(ToolCall::new(
            CallId::from_wire("call"),
            ToolFunction::new(ToolName::new("tool").unwrap(), serde_json::json!({})),
        )),
    ])
}

pub fn live_and_restored() -> [(ConversationState, [usize; 2]); 2] {
    use crate::session_model::SessionModel;
    use zevria_content::ResponseAttemptOutcome;
    use zevria_foundation::{SessionMode, TurnId};
    use zevria_session_api::{SessionEvent as E, TurnEvent};
    use zevria_transcript::{IncompleteResponse, TranscriptItem, restored_attempt};

    let item = indexed_response();
    let canonical = item.display_message().unwrap();
    let mut live = SessionModel::default();
    let mut saved = Vec::new();
    for i in 1..=2 {
        let turn_id = TurnId::new(i);
        let prompt = Message::user(format!("turn {i}"));
        let mut attempt = restored_attempt(&item, i as usize).unwrap();
        let mut trailing = attempt.clone();
        trailing.id = format!("interrupted-{i}");
        trailing.close_uncommitted(ResponseAttemptOutcome::Interrupted);
        live.reduce(E::Turn(TurnEvent::Started {
            turn_id,
            message: prompt.clone(),
            mode: SessionMode::Build,
            file_selections: Default::default(),
            references: Vec::new(),
        }));
        live.reduce(E::Turn(TurnEvent::ModelCallStarted { turn_id, call: 1 }));
        live.reduce(E::Turn(TurnEvent::Intermediate {
            turn_id,
            message: tool_round(),
            attempt_id: None,
        }));
        live.reduce(E::Turn(TurnEvent::ModelCallStarted { turn_id, call: 2 }));
        attempt.touch();
        live.reduce(E::Turn(TurnEvent::ResponseAttemptUpdated {
            turn_id,
            attempt: Box::new(attempt.clone()),
        }));
        live.reduce(E::Turn(TurnEvent::Completed {
            turn_id,
            message: canonical.clone(),
            attempt_id: Some(attempt.id),
        }));
        live.conversation.update_response_attempt(trailing.clone());
        live.conversation.push_error("trailing notice".into());
        live.conversation
            .push_entry(crate::conversation::HistoryEntry::Compaction(
                crate::compaction::TEST_CHECKPOINT,
            ));
        saved.extend([
            TranscriptItem::Message(prompt),
            TranscriptItem::Message(tool_round()),
            item.clone(),
            TranscriptItem::IncompleteResponse(Box::new(
                IncompleteResponse::from_attempt(&trailing)
                    .unwrap()
                    .unwrap(),
            )),
            TranscriptItem::Error {
                error: "trailing notice".into(),
            },
        ]);
    }
    let mut restored = ConversationState::default();
    restored.restore(saved);
    [(live.conversation, [2, 8]), (restored, [2, 7])]
}
