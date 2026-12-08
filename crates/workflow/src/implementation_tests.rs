use super::*;
use crate::plan::prompt_message_text;
use rig_core::message::{Message, UserContent};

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
    let mut review = Box::new(ImplementationReviewRecord {
        review_id: PlanReviewId::new(),
        implementation_id: PlanImplementationId::new(),
        plan_session_id: "plan".into(),
        build_session_id: "build".into(),
        reply: "\n# Review\n\n- One\n  continuation\n".into(),
        completed_at_unix_ms: 10,
    });
    for (time, reply) in [
        (10, "first result"),
        (5, "\n- Second result\n  continuation\n"),
    ] {
        review.review_id = PlanReviewId::new();
        review.reply = reply.into();
        review.completed_at_unix_ms = time;
        let record = PlanRecord::ImplementationReviewCompleted {
            review: review.clone(),
        };
        let json = serde_json::to_string(&record).unwrap();
        state.apply(&serde_json::from_str(&json).unwrap()).unwrap();
        assert_eq!(state.latest_review.as_ref(), Some(review.as_ref()));
    }
    state
        .apply(&PlanRecord::ImplementationReviewStarted {
            review_id: PlanReviewId::new(),
            implementation_id: review.implementation_id,
            build_session_id: "build".into(),
            prompt: Message::user(IMPLEMENTATION_REVIEW_PROMPT),
        })
        .unwrap();
    assert_eq!(state.latest_review.as_ref(), Some(review.as_ref()));
}
