//! Blocking structured questions for Plan-mode user decisions.

use std::collections::HashSet;
#[cfg(test)]
use zevria_foundation::ToolContextRuntimeExt;
#[cfg(test)]
use zevria_session_api::QuestionEvent;

use rig_agent::tool::{Tool, ToolContext};
use rig_core::tool::ToolExecutionError;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use zevria_foundation::QUESTION_TOOL_NAME;
use zevria_foundation::QuestionAnswerValue;
use zevria_foundation::QuestionOption;
use zevria_foundation::QuestionPrompt;
use zevria_foundation::QuestionPromptKind;
use zevria_foundation::QuestionRequestError;
use zevria_foundation::QuestionResponse;
use zevria_foundation::QuestionTerminalDisposition;
use zevria_foundation::ToolCancelled;
use zevria_foundation::ToolResultDetail;
use zevria_session_api::QuestionRequester;
use zevria_session_api::TurnContext;

const DESCRIPTION: &str = r#"Ask the user for one to three consequential Plan decisions and continue this turn with their answers.

Use this only for a consequential user preference or tradeoff that remains unresolved after repository inspection and any recorded user decisions are applied. Repository evidence should settle factual claims, feasibility, equivalence, and objectively invalid alternatives, but the status quo, existing tests, a smaller diff, worker consensus, or model preference cannot choose what the user wants among multiple viable options. Prefer one batch of related questions over repeated interruptions.

Each question needs a stable snake_case `id`, a non-blank `header` label of any length, clear question text, and zero or more options. Options are mutually exclusive unless `multi_select` is true. A multi-select question needs at least one option and returns an array of selected labels (including any free-form Other answer). Put the recommended option first and suffix its label with `(Recommended)`. Do not add an Other option; the frontend adds a free-form Other choice automatically.

Keep option labels and descriptions short. Put code, diffs, mockups, and longer rationale in the option's optional Markdown `detail`. Use language-tagged fences for code and diffs.

The call blocks until the entire batch is answered or dismissed. Issue exactly one `question` call in an assistant response and do not mix it with other tool calls. A dismissal is a successful structured result; respect it and continue without repeating the same question."#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuestionArgs {
    pub questions: Vec<QuestionSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuestionSpec {
    /// Stable snake_case identifier used to correlate the answer.
    pub id: String,
    /// Terminal label shown with the question progress.
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOptionArgs>,
    /// Allow the user to choose one or more options. Requires at least one option.
    #[serde(default)]
    pub multi_select: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuestionOptionArgs {
    /// Answer label must be nonblank after trimming and unique within the question (case-insensitive). Prefer 1–5 words for brevity.
    pub label: String,
    /// One short sentence explaining the impact or tradeoff.
    pub description: String,
    /// Markdown preview for longer explanations, code, diffs, or mockups. Use language-tagged code fences.
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug)]
pub enum QuestionError {
    InvalidArguments(String),
    InvalidResponse(String),
    Unavailable(String),
    Cancelled(String),
}

impl std::fmt::Display for QuestionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidArguments(message)
            | Self::InvalidResponse(message)
            | Self::Unavailable(message)
            | Self::Cancelled(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for QuestionError {}

#[derive(Clone)]
pub struct QuestionTool {
    requester: QuestionRequester,
}

impl QuestionTool {
    pub fn new(requester: QuestionRequester) -> Self {
        Self { requester }
    }

    async fn execute(
        &self,
        args: QuestionArgs,
        turn: TurnContext,
    ) -> Result<String, QuestionError> {
        let questions = validate_questions(args)?;
        let response = self
            .requester
            .ask(questions.clone(), turn)
            .await
            .map_err(|error| match error {
                QuestionRequestError::Cancelled => QuestionError::Cancelled(error.to_string()),
                QuestionRequestError::AlreadyPending
                | QuestionRequestError::FrontendUnavailable
                | QuestionRequestError::ResponseChannelClosed => {
                    QuestionError::Unavailable(error.to_string())
                }
            })?;
        validate_response(&questions, &response)?;
        serde_json::to_string(&response)
            .map_err(|error| QuestionError::InvalidResponse(error.to_string()))
    }
}

impl Tool for QuestionTool {
    const NAME: &'static str = QUESTION_TOOL_NAME;
    type Error = QuestionError;
    type Args = QuestionArgs;
    type Output = String;

    fn description(&self) -> String {
        DESCRIPTION.to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for!(QuestionArgs).to_value()
    }

    fn map_error(&self, error: Self::Error) -> ToolExecutionError {
        match &error {
            QuestionError::InvalidArguments(_) => {
                ToolExecutionError::invalid_args(error.to_string())
            }
            QuestionError::InvalidResponse(_)
            | QuestionError::Unavailable(_)
            | QuestionError::Cancelled(_) => ToolExecutionError::other(error.to_string()),
        }
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let turn = context
            .scope::<TurnContext>()
            .map(|turn| turn.as_ref().clone())
            .ok_or_else(|| {
                QuestionError::Unavailable(
                    "question requires an active session turn context".to_string(),
                )
            })?;
        let result = self.execute(args, turn).await;
        match &result {
            Ok(output) => {
                let disposition = match serde_json::from_str::<QuestionResponse>(output) {
                    Ok(QuestionResponse::Answered { .. }) => {
                        Some(QuestionTerminalDisposition::Answered)
                    }
                    Ok(QuestionResponse::Dismissed) => Some(QuestionTerminalDisposition::Dismissed),
                    Err(_) => None,
                };
                if let Some(disposition) = disposition {
                    context
                        .insert_result(ToolResultDetail::QuestionDisposition(disposition))
                        .expect("question dispositions serialize");
                }
            }
            Err(QuestionError::InvalidResponse(_)) => {
                context
                    .insert_result(ToolResultDetail::QuestionDisposition(
                        QuestionTerminalDisposition::InvalidFrontendResponse,
                    ))
                    .expect("question dispositions serialize");
            }
            Err(QuestionError::Unavailable(_)) => {
                context
                    .insert_result(ToolResultDetail::QuestionDisposition(
                        QuestionTerminalDisposition::Unavailable,
                    ))
                    .expect("question dispositions serialize");
            }
            Err(QuestionError::Cancelled(_)) => {
                context
                    .insert_result(ToolCancelled)
                    .expect("cancellation markers serialize");
            }
            Err(QuestionError::InvalidArguments(_)) => {}
        }
        result
    }
}

fn validate_questions(args: QuestionArgs) -> Result<Vec<QuestionPrompt>, QuestionError> {
    if !(1..=3).contains(&args.questions.len()) {
        return Err(QuestionError::InvalidArguments(format!(
            "questions must contain 1-3 items, got {}",
            args.questions.len()
        )));
    }

    let mut ids = HashSet::new();
    args.questions
        .into_iter()
        .enumerate()
        .map(|(index, question)| {
            let id = question.id.trim().to_string();
            if !is_snake_case_identifier(&id) {
                return Err(QuestionError::InvalidArguments(format!(
                    "questions[{index}].id must be a non-empty snake_case identifier"
                )));
            }
            if !ids.insert(id.clone()) {
                return Err(QuestionError::InvalidArguments(format!(
                    "question id {id:?} is duplicated"
                )));
            }

            let header = question.header.trim().to_string();
            if header.is_empty() {
                return Err(QuestionError::InvalidArguments(format!(
                    "questions[{index}].header must not be blank"
                )));
            }
            let text = question.question.trim().to_string();
            if text.is_empty() {
                return Err(QuestionError::InvalidArguments(format!(
                    "questions[{index}].question must not be blank"
                )));
            }
            let mut labels = HashSet::new();
            let options = question
                .options
                .into_iter()
                .enumerate()
                .map(|(option_index, option)| {
                    let label = option.label.trim().to_string();
                    if label.is_empty() {
                        return Err(QuestionError::InvalidArguments(format!(
                            "questions[{index}].options[{option_index}].label must not be blank"
                        )));
                    }
                    if !labels.insert(label.to_lowercase()) {
                        return Err(QuestionError::InvalidArguments(format!(
                            "questions[{index}] contains duplicate option label {label:?}"
                        )));
                    }
                    let description = option.description.trim().to_string();
                    if description.is_empty() {
                        return Err(QuestionError::InvalidArguments(format!(
                            "questions[{index}].options[{option_index}].description must not be blank"
                        )));
                    }
                    let detail = option.detail.filter(|detail| !detail.trim().is_empty());
                    Ok(QuestionOption {
                        label,
                        description,
                        detail,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;

            let kind = if question.multi_select {
                if options.is_empty() {
                    return Err(QuestionError::InvalidArguments(format!(
                        "questions[{index}].multi_select requires at least one option"
                    )));
                }
                QuestionPromptKind::MultiSelect {
                    min_selections: Some(1),
                    max_selections: None,
                    allow_other: true,
                }
            } else if options.is_empty() {
                QuestionPromptKind::Text {
                    min_length: Some(1),
                    max_length: None,
                }
            } else {
                QuestionPromptKind::SingleSelect {
                    allow_other: true,
                    allow_note: true,
                }
            };
            Ok(QuestionPrompt {
                id,
                header,
                question: text,
                options,
                kind,
                required: true,
                default: None,
            })
        })
        .collect()
}

fn is_snake_case_identifier(id: &str) -> bool {
    let mut segments = id.split('_');
    let valid_segment = |segment: &str| {
        let mut characters = segment.chars();
        characters
            .next()
            .is_some_and(|first| first.is_ascii_lowercase())
            && characters
                .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
    };
    let has_segment = segments.clone().next().is_some();
    has_segment && segments.all(valid_segment)
}

fn validate_response(
    questions: &[QuestionPrompt],
    response: &QuestionResponse,
) -> Result<(), QuestionError> {
    let QuestionResponse::Answered { answers } = response else {
        return Ok(());
    };
    if answers.len() != questions.len() {
        return Err(QuestionError::InvalidResponse(format!(
            "the frontend returned {} answers for {} questions",
            answers.len(),
            questions.len()
        )));
    }
    for (index, (question, answer)) in questions.iter().zip(answers).enumerate() {
        if answer.id != question.id {
            return Err(QuestionError::InvalidResponse(format!(
                "answer {index} has id {:?}, expected {:?}",
                answer.id, question.id
            )));
        }
        if matches!(question.kind, QuestionPromptKind::MultiSelect { .. }) {
            if answer
                .answer
                .as_ref()
                .and_then(QuestionAnswerValue::as_strings)
                .is_none_or(|values| {
                    values.is_empty() || values.iter().any(|v| v.trim().is_empty())
                })
            {
                return Err(QuestionError::InvalidResponse(format!(
                    "answer for {:?} must contain an array of one or more nonblank strings",
                    question.id
                )));
            }
            if answer.note.is_some() {
                return Err(QuestionError::InvalidResponse(format!(
                    "multi-select answer for {:?} cannot have a note",
                    question.id
                )));
            }
            continue;
        }
        let Some(QuestionAnswerValue::String(value)) = &answer.answer else {
            return Err(QuestionError::InvalidResponse(format!(
                "answer for {:?} must contain exactly one string",
                question.id
            )));
        };
        if value.trim().is_empty() {
            return Err(QuestionError::InvalidResponse(format!(
                "answer for {:?} must not be blank",
                question.id
            )));
        }
        if let Some(note) = &answer.note {
            if note.trim().is_empty() {
                return Err(QuestionError::InvalidResponse(format!(
                    "note for {:?} must not be blank",
                    question.id
                )));
            }
            if !question.allows_choice_note()
                || !question.options.iter().any(|option| option.label == *value)
            {
                return Err(QuestionError::InvalidResponse(format!(
                    "note for {:?} requires a predefined choice",
                    question.id
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;
    use zevria_foundation::QuestionAnswer;
    use zevria_foundation::SessionMode;
    use zevria_foundation::TurnId;
    use zevria_session_api::SessionEvent;
    use zevria_session_api::SessionUpdate;
    use zevria_session_api::question_channels;
    use zevria_session_api::session_event_channel;

    const LONG_RECOMMENDED_LABEL: &str =
        "Change only this workflow and leave everything else alone (Recommended)";

    fn args() -> QuestionArgs {
        QuestionArgs {
            questions: vec![QuestionSpec {
                id: "scope_choice".to_string(),
                header: "Scope".to_string(),
                question: "How broad should this be?".to_string(),
                multi_select: false,
                options: vec![
                    QuestionOptionArgs {
                        label: "Focused (Recommended)".to_string(),
                        description: "Change only the requested workflow.".to_string(),
                        detail: None,
                    },
                    QuestionOptionArgs {
                        label: "Broad".to_string(),
                        description: "Include adjacent cleanup.".to_string(),
                        detail: None,
                    },
                ],
            }],
        }
    }

    fn turn(cancellation: CancellationToken) -> TurnContext {
        TurnContext::new(TurnId::new(3), SessionMode::Plan, cancellation)
    }

    #[test]
    fn schema_is_strict_and_description_pins_blocking_usage() {
        let (events, _receiver) = session_event_channel(8);
        let tool = QuestionTool::new(question_channels(events).requester);
        let schema = tool.parameters();
        assert_eq!(QuestionTool::NAME, "question");
        assert_eq!(schema["required"], serde_json::json!(["questions"]));
        assert_eq!(schema["additionalProperties"], false);
        let schema_text = schema.to_string();
        assert!(schema_text.contains("header"));
        assert!(schema_text.contains("options"));
        let spec = &schema["$defs"]["QuestionSpec"];
        assert_eq!(
            spec["required"],
            serde_json::json!(["id", "header", "question", "options"])
        );
        assert_eq!(spec["properties"]["multi_select"]["default"], false);
        let option = &schema["$defs"]["QuestionOptionArgs"];
        assert_eq!(
            option["required"],
            serde_json::json!(["label", "description"])
        );
        assert_eq!(
            option["properties"]["detail"]["type"],
            serde_json::json!(["string", "null"])
        );
        assert!(!schema_text.contains("note"));
        assert!(!tool.description().contains("note"));
        assert!(tool.description().contains("blocks until"));
        assert!(tool.description().contains("Do not add an Other option"));
        assert!(tool.description().contains("exactly one `question` call"));
        assert!(tool.description().contains("any length"));
        assert!(tool.description().contains("zero or more"));
    }

    #[test]
    fn validation_rejects_bad_batch_shapes_duplicate_ids_and_blank_headers() {
        let error = validate_questions(QuestionArgs { questions: vec![] })
            .expect_err("empty batch must fail");
        assert!(error.to_string().contains("1-3"));

        let mut duplicate = args();
        duplicate.questions.push(duplicate.questions[0].clone());
        let error = validate_questions(duplicate).expect_err("duplicate ids must fail");
        assert!(error.to_string().contains("duplicated"));

        let mut blank_header = args();
        blank_header.questions[0].header = " \t ".to_string();
        let error = validate_questions(blank_header).expect_err("blank header must fail");
        assert!(error.to_string().contains("must not be blank"));
    }

    #[test]
    fn validation_rejects_blank_and_duplicate_option_labels() {
        for label in ["", " \t\u{2003}"] {
            let mut blank = args();
            blank.questions[0].options[0].label = label.into();
            let error = validate_questions(blank).expect_err("blank option label must fail");
            assert!(
                error
                    .to_string()
                    .contains("options[0].label must not be blank")
            );
        }

        let mut duplicate = args();
        duplicate.questions[0].options[0].label = LONG_RECOMMENDED_LABEL.into();
        duplicate.questions[0].options[1].label =
            format!("  {}\t", LONG_RECOMMENDED_LABEL.to_uppercase());
        let error =
            validate_questions(duplicate).expect_err("case-insensitive duplicate must fail");
        assert!(error.to_string().contains("duplicate option label"));
    }

    #[test]
    fn validation_accepts_unbounded_headers_and_option_counts() {
        let mut zero_options = args();
        zero_options.questions[0].header =
            "This header is intentionally much longer than twelve characters".to_string();
        zero_options.questions[0].options.clear();
        let validated = validate_questions(zero_options).expect("zero options must be valid");
        assert!(validated[0].options.is_empty());
        assert_eq!(
            validated[0].header,
            "This header is intentionally much longer than twelve characters"
        );

        let mut one_option = args();
        one_option.questions[0].options.truncate(1);
        let validated = validate_questions(one_option).expect("one option must be valid");
        assert_eq!(validated[0].options.len(), 1);

        let mut many_options = args();
        many_options.questions[0]
            .options
            .extend((0..4).map(|index| QuestionOptionArgs {
                label: format!("Alternative {index}"),
                description: format!("Use alternative {index}."),
                detail: None,
            }));
        let validated = validate_questions(many_options).expect("many options must be valid");
        assert_eq!(validated[0].options.len(), 6);
    }

    #[test]
    fn multi_select_requires_options_and_preserves_nonblank_markdown() {
        let mut args = args();
        let spec = &mut args.questions[0];
        spec.multi_select = true;
        let markdown = "Use **Core**.  \n\n```rust\nfn run() {}\n```\n";
        spec.options[0].detail = Some(markdown.into());
        spec.options[1].detail = Some(" \t\n".into());
        let validated = validate_questions(args.clone()).unwrap();
        assert_eq!(validated[0].options[0].detail.as_deref(), Some(markdown));
        assert!(validated[0].options[1].detail.is_none());
        assert!(matches!(
            validated[0].kind,
            QuestionPromptKind::MultiSelect {
                min_selections: Some(1),
                max_selections: None,
                allow_other: true
            }
        ));
        args.questions[0].options.clear();
        assert!(matches!(
            validate_questions(args),
            Err(QuestionError::InvalidArguments(_))
        ));
    }

    #[tokio::test]
    async fn multi_select_round_trips_arrays_and_dismissal_and_rejects_malformed_answers() {
        let answered = |answer, note| QuestionResponse::Answered {
            answers: vec![QuestionAnswer {
                id: "scope_choice".into(),
                answer,
                note,
            }],
        };
        let values = Some(vec!["Core".to_string(), "TUI".to_string()].into());
        for (response, expected) in [
            (
                answered(values.clone(), None),
                QuestionTerminalDisposition::Answered,
            ),
            (
                QuestionResponse::Dismissed,
                QuestionTerminalDisposition::Dismissed,
            ),
            (
                answered(None, None),
                QuestionTerminalDisposition::InvalidFrontendResponse,
            ),
            (
                answered(Some("Core".to_string().into()), None),
                QuestionTerminalDisposition::InvalidFrontendResponse,
            ),
            (
                answered(Some(Vec::<String>::new().into()), None),
                QuestionTerminalDisposition::InvalidFrontendResponse,
            ),
            (
                answered(
                    Some(vec!["Core".to_string(), " \t".to_string()].into()),
                    None,
                ),
                QuestionTerminalDisposition::InvalidFrontendResponse,
            ),
            (
                answered(values, Some("Unexpected qualification".into())),
                QuestionTerminalDisposition::InvalidFrontendResponse,
            ),
        ] {
            let (events, mut updates) = session_event_channel(8);
            let channels = question_channels(events);
            let tool = QuestionTool::new(channels.requester);
            let mut args = args();
            let spec = &mut args.questions[0];
            spec.multi_select = true;
            spec.options[0].label = "Core".into();
            spec.options[1].label = "TUI".into();
            let call = tokio::spawn(async move {
                let mut context = ToolContext::new();
                context.insert_scope(turn(CancellationToken::new()));
                let result = tool.call(&mut context, args).await;
                (result, context)
            });
            let Some(SessionUpdate::Lifecycle(SessionEvent::Question(QuestionEvent::Asked {
                request,
                ..
            }))) = updates.recv().await
            else {
                panic!("expected question request");
            };
            assert!(!request.allows_choice_note(0, 0));
            assert!(channels.responder.respond(&request.id, response.clone()));
            let (result, context) = call.await.unwrap();
            assert_eq!(
                context
                    .result::<ToolResultDetail>()
                    .unwrap()
                    .as_ref()
                    .and_then(ToolResultDetail::question_disposition),
                Some(expected)
            );
            if expected == QuestionTerminalDisposition::InvalidFrontendResponse {
                assert!(matches!(result, Err(QuestionError::InvalidResponse(_))));
            } else {
                let output = result.unwrap();
                assert_eq!(
                    serde_json::from_str::<QuestionResponse>(&output).unwrap(),
                    response
                );
                if expected == QuestionTerminalDisposition::Answered {
                    let wire: serde_json::Value = serde_json::from_str(&output).unwrap();
                    assert_eq!(
                        wire["answers"][0]["answer"],
                        serde_json::json!(["Core", "TUI"])
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn answered_and_dismissed_batches_preserve_long_option_labels_and_notes() {
        for response in [
            QuestionResponse::Answered {
                answers: vec![QuestionAnswer {
                    id: "scope_choice".to_string(),
                    answer: Some(QuestionAnswerValue::String(LONG_RECOMMENDED_LABEL.into())),
                    note: Some(" Only for the first release ".into()),
                }],
            },
            QuestionResponse::Dismissed,
        ] {
            let (events_tx, mut events_rx) = session_event_channel(8);
            let channels = question_channels(events_tx);
            let tool = QuestionTool::new(channels.requester);
            let expected = response.clone();
            let mut args = args();
            args.questions[0].options[0].label = format!(" \t{LONG_RECOMMENDED_LABEL}  ");
            let call =
                tokio::spawn(
                    async move { tool.execute(args, turn(CancellationToken::new())).await },
                );
            let request = match events_rx.recv().await.expect("question event") {
                SessionUpdate::Lifecycle(SessionEvent::Question(QuestionEvent::Asked {
                    request,
                    ..
                })) => request,
                update => panic!("unexpected update: {update:?}"),
            };
            assert!(request.allows_choice_note(0, 0));
            assert_eq!(
                request.questions[0].options[0].label,
                LONG_RECOMMENDED_LABEL
            );
            assert!(channels.responder.respond(&request.id, response));
            let output = call.await.expect("join").expect("tool output");
            assert_eq!(
                serde_json::from_str::<QuestionResponse>(&output).expect("response json"),
                expected
            );
            if matches!(expected, QuestionResponse::Answered { .. }) {
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&output).unwrap(),
                    serde_json::json!({
                        "status": "answered",
                        "answers": [{"id": "scope_choice", "answer": LONG_RECOMMENDED_LABEL,
                            "note": " Only for the first release "}]
                    })
                );
            }
        }
    }

    #[test]
    fn native_response_rejects_skipped_and_multi_value_answers() {
        let questions = validate_questions(args()).expect("valid native questions");
        for answer in [
            None,
            Some(QuestionAnswerValue::Strings(vec!["Focused".to_string()])),
        ] {
            let error = validate_response(
                &questions,
                &QuestionResponse::Answered {
                    answers: vec![QuestionAnswer {
                        id: "scope_choice".to_string(),
                        answer,
                        note: None,
                    }],
                },
            )
            .expect_err("non-string native answer must fail");
            assert!(error.to_string().contains("exactly one string"));
        }
    }

    #[test]
    fn native_notes_require_nonblank_text_and_an_exact_single_select_label() {
        let select = args();
        let mut text = args();
        text.questions[0].options.clear();
        for (args, value, note) in [
            (select.clone(), "Focused (Recommended)", " \t\u{2003}"),
            (select.clone(), "Focused", "First release only"),
            (
                select.clone(),
                "focused (Recommended)",
                "First release only",
            ),
            (select, " Focused (Recommended) ", "First release only"),
            (text, "Focused (Recommended)", "First release only"),
        ] {
            let questions = validate_questions(args).unwrap();
            assert!(matches!(
                validate_response(
                    &questions,
                    &QuestionResponse::Answered {
                        answers: vec![QuestionAnswer {
                            id: "scope_choice".into(),
                            answer: Some(value.to_string().into()),
                            note: Some(note.into()),
                        }],
                    }
                ),
                Err(QuestionError::InvalidResponse(_))
            ));
        }
    }

    #[tokio::test]
    async fn call_records_terminal_dispositions_for_answer_dismissal_and_invalid_frontend_data() {
        for (response, expected) in [
            (
                QuestionResponse::Answered {
                    answers: vec![QuestionAnswer {
                        id: "scope_choice".to_string(),
                        answer: Some(QuestionAnswerValue::String(
                            "Focused (Recommended)".to_string(),
                        )),
                        note: Some("Only for the first release".into()),
                    }],
                },
                QuestionTerminalDisposition::Answered,
            ),
            (
                QuestionResponse::Dismissed,
                QuestionTerminalDisposition::Dismissed,
            ),
            (
                QuestionResponse::Answered {
                    answers: Vec::new(),
                },
                QuestionTerminalDisposition::InvalidFrontendResponse,
            ),
            (
                QuestionResponse::Answered {
                    answers: vec![QuestionAnswer {
                        id: "scope_choice".into(),
                        answer: Some("A custom answer".to_string().into()),
                        note: Some("Only for the first release".into()),
                    }],
                },
                QuestionTerminalDisposition::InvalidFrontendResponse,
            ),
        ] {
            let (events_tx, mut events_rx) = session_event_channel(8);
            let channels = question_channels(events_tx);
            let tool = QuestionTool::new(channels.requester);
            let call = tokio::spawn(async move {
                let mut context = ToolContext::new();
                context.insert_scope(turn(CancellationToken::new()));
                let result = tool.call(&mut context, args()).await;
                (result, context)
            });
            let request = match events_rx.recv().await.expect("question event") {
                SessionUpdate::Lifecycle(SessionEvent::Question(QuestionEvent::Asked {
                    request,
                    ..
                })) => request,
                update => panic!("unexpected update: {update:?}"),
            };
            assert!(channels.responder.respond(&request.id, response));
            let (result, context) = call.await.expect("join");
            assert_eq!(
                result.is_err(),
                expected == QuestionTerminalDisposition::InvalidFrontendResponse
            );
            assert_eq!(
                context
                    .result::<ToolResultDetail>()
                    .expect("result metadata decodes")
                    .as_ref()
                    .and_then(ToolResultDetail::question_disposition),
                Some(expected)
            );
        }
    }

    #[tokio::test]
    async fn unavailable_frontend_records_a_terminal_disposition() {
        let (events_tx, events_rx) = session_event_channel(8);
        drop(events_rx);
        let tool = QuestionTool::new(question_channels(events_tx).requester);
        let mut context = ToolContext::new();
        context.insert_scope(turn(CancellationToken::new()));
        assert!(matches!(
            tool.call(&mut context, args()).await,
            Err(QuestionError::Unavailable(_))
        ));
        assert_eq!(
            context
                .result::<ToolResultDetail>()
                .expect("result metadata decodes")
                .as_ref()
                .and_then(ToolResultDetail::question_disposition),
            Some(QuestionTerminalDisposition::Unavailable)
        );
    }

    #[tokio::test]
    async fn malformed_arguments_produce_no_detail() {
        let (events_tx, mut events_rx) = session_event_channel(8);
        let tool = QuestionTool::new(question_channels(events_tx).requester);
        let mut context = ToolContext::new();
        context.insert_scope(turn(CancellationToken::new()));
        assert!(matches!(
            tool.call(
                &mut context,
                QuestionArgs {
                    questions: Vec::new()
                }
            )
            .await,
            Err(QuestionError::InvalidArguments(_))
        ));
        assert!(
            context
                .result::<ToolResultDetail>()
                .expect("result metadata decodes")
                .is_none()
        );
        assert!(events_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn cancellation_is_distinct_from_dismissal() {
        let (events_tx, mut events_rx) = session_event_channel(8);
        let channels = question_channels(events_tx);
        let tool = QuestionTool::new(channels.requester);
        let cancellation = CancellationToken::new();
        let child_cancellation = cancellation.clone();
        let call = tokio::spawn(async move {
            let mut context = ToolContext::new();
            context.insert_scope(turn(child_cancellation));
            let result = tool.call(&mut context, args()).await;
            (result, context)
        });
        let _ = events_rx.recv().await.expect("question event");
        cancellation.cancel();
        let (result, context) = call.await.expect("join");
        assert!(matches!(result, Err(QuestionError::Cancelled(_))));
        assert!(
            context
                .result::<ToolCancelled>()
                .expect("result metadata decodes")
                .is_some()
        );
        assert!(
            context
                .result::<ToolResultDetail>()
                .expect("result metadata decodes")
                .is_none()
        );
    }
}
