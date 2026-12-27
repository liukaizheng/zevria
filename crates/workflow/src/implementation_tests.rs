use super::*;
use crate::plan::prompt_message_text;
use zevria_foundation::message::{Message, UserContent};

#[test]
fn prompt_message_text_concatenates_segments_without_new_whitespace() {
    let prompt = Message::User {
        content: vec![
            UserContent::text("  # Heading\r\n\r\nFirst"),
            UserContent::text(" line\n\n```\n  code\n```\n "),
        ],
    };
    assert_eq!(
        prompt_message_text(&prompt),
        "  # Heading\r\n\r\nFirst line\n\n```\n  code\n```\n "
    );
    assert_eq!(prompt_message_text(&Message::assistant("not a prompt")), "");
}

#[test]
fn latest_review_is_read_from_completion_order_not_timestamps_or_starts() {
    let mut state = PlanImplementationLedger::default();
    let first_impl = PlanImplementationId::new();
    let second_impl = PlanImplementationId::new();
    let new_review = |implementation_id, completed_at_unix_ms, reply: &str| {
        Box::new(ImplementationReviewRecord {
            review_id: PlanReviewId::new(),
            implementation_id,
            plan_session_id: "plan".into(),
            build_session_id: "build".into(),
            reply: reply.into(),
            completed_at_unix_ms,
        })
    };
    let complete = |state: &mut PlanImplementationLedger, review: &ImplementationReviewRecord| {
        let json = serde_json::to_string(&PlanRecord::ImplementationReviewCompleted {
            review: Box::new(review.clone()),
        })
        .unwrap();
        state.apply(&serde_json::from_str(&json).unwrap()).unwrap();
        assert_eq!(state.latest_review.as_ref(), Some(review));
        assert_eq!(
            state.latest_review_for(review.implementation_id),
            Some(review)
        );
    };
    let first = new_review(first_impl, 10, "first result");
    complete(&mut state, &first);
    assert_eq!(state.latest_review_for(second_impl), None);
    let second = new_review(second_impl, 8, "new implementation result");
    complete(&mut state, &second);

    let follow_up = new_review(first_impl, 5, "\n- Follow-up result\n  continuation\n");
    state
        .apply(&PlanRecord::ImplementationReviewStarted {
            review_id: follow_up.review_id,
            implementation_id: first_impl,
            build_session_id: "build".into(),
            prompt: Message::user(IMPLEMENTATION_REREVIEW_PROMPT),
            review_context: None,
        })
        .unwrap();
    assert_eq!(state.latest_review.as_ref(), Some(second.as_ref()));
    assert_eq!(state.latest_review_for(first_impl), Some(first.as_ref()));
    complete(&mut state, &follow_up);
    assert_eq!(state.latest_review_for(second_impl), Some(second.as_ref()));
}
