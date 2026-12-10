//! Question schemas, identities and outcomes; no execution channels.
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::fmt;
use uuid::Uuid;

/// The registered name of the interactive question tool.
pub use crate::tool_names::QUESTION_TOOL_NAME;

/// Correlation identity for one live question batch.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QuestionRequestId(String);

impl QuestionRequestId {
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for QuestionRequestId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One predefined answer shown beneath a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
    /// Optional Markdown shown separately from the short description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The input control and validation supported by a provider-neutral prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestionPromptKind {
    Text {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_length: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<usize>,
    },
    SingleSelect {
        allow_other: bool,
        /// Whether predefined choices can carry a note.
        #[serde(default, skip_serializing_if = "is_false")]
        allow_note: bool,
    },
    MultiSelect {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_selections: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_selections: Option<usize>,
        allow_other: bool,
    },
}

/// A value returned by the shared question UI. `String` is used for text and
/// single-select prompts; `Strings` is used for multi-select prompts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum QuestionAnswerValue {
    String(String),
    Strings(Vec<String>),
}

impl QuestionAnswerValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            Self::Strings(_) => None,
        }
    }

    pub fn as_strings(&self) -> Option<&[String]> {
        match self {
            Self::String(_) => None,
            Self::Strings(values) => Some(values),
        }
    }
}

impl From<String> for QuestionAnswerValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<Vec<String>> for QuestionAnswerValue {
    fn from(value: Vec<String>) -> Self {
        Self::Strings(value)
    }
}

/// One prompt within a batch. `id` is stable model-facing correlation data;
/// `header` is the terminal label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionPrompt {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub kind: QuestionPromptKind,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<QuestionAnswerValue>,
}

impl QuestionPrompt {
    pub fn has_details(&self) -> bool {
        self.options.iter().any(|option| option.detail.is_some())
    }

    pub fn allows_choice_note(&self) -> bool {
        matches!(
            self.kind,
            QuestionPromptKind::SingleSelect {
                allow_note: true,
                ..
            }
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuestionPromptWire {
    id: String,
    header: String,
    question: String,
    #[serde(default)]
    options: Vec<QuestionOption>,
    kind: QuestionPromptKind,
    #[serde(default = "default_true")]
    required: bool,
    #[serde(default)]
    default: Option<QuestionAnswerValue>,
}

impl<'de> Deserialize<'de> for QuestionPrompt {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = QuestionPromptWire::deserialize(deserializer)?;
        let kind = wire.kind;
        match &kind {
            QuestionPromptKind::Text { .. } if !wire.options.is_empty() => {
                return Err(D::Error::custom(
                    "text question prompts cannot contain select options",
                ));
            }
            QuestionPromptKind::SingleSelect { .. } | QuestionPromptKind::MultiSelect { .. }
                if wire.options.is_empty() =>
            {
                return Err(D::Error::custom(
                    "select question prompts must contain at least one option",
                ));
            }
            QuestionPromptKind::Text { .. }
            | QuestionPromptKind::SingleSelect { .. }
            | QuestionPromptKind::MultiSelect { .. } => {}
        }
        Ok(Self {
            id: wire.id,
            header: wire.header,
            question: wire.question,
            options: wire.options,
            kind,
            required: wire.required,
            default: wire.default,
        })
    }
}

const fn default_true() -> bool {
    true
}

const fn is_true(value: &bool) -> bool {
    *value
}

const fn is_false(value: &bool) -> bool {
    !*value
}

/// A live batch announced to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionRequest {
    pub id: QuestionRequestId,
    pub questions: Vec<QuestionPrompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_label: Option<String>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub dismissible: bool,
}

impl QuestionRequest {
    pub fn has_details(&self) -> bool {
        self.questions.iter().any(QuestionPrompt::has_details)
    }

    pub fn allows_choice_note(&self, prompt: usize, option: usize) -> bool {
        self.questions.get(prompt).is_some_and(|question| {
            question.allows_choice_note() && option < question.options.len()
        })
    }
}

/// One answer correlated by the model-provided question id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionAnswer {
    pub id: String,
    /// `None` means that an optional field was explicitly skipped.
    pub answer: Option<QuestionAnswerValue>,
    /// Qualification attached to the selected predefined option, not a replacement answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The frontend's terminal resolution. Both variants are successful tool
/// results: dismissal is information for the model, not a cancelled turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestionResponse {
    Answered { answers: Vec<QuestionAnswer> },
    Dismissed,
}

/// Durable terminal meaning of a root `question` tool result. Invalid model
/// arguments intentionally produce no disposition because the question was
/// never validly attempted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionTerminalDisposition {
    Answered,
    Dismissed,
    Unavailable,
    InvalidFrontendResponse,
}

/// Why a registered question could not produce an ordinary response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionRequestError {
    AlreadyPending,
    FrontendUnavailable,
    ResponseChannelClosed,
    Cancelled,
}

impl fmt::Display for QuestionRequestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::AlreadyPending => "another question batch is already waiting for the user",
            Self::FrontendUnavailable => {
                "the frontend stopped before it could display the question batch"
            }
            Self::ResponseChannelClosed => {
                "the question response channel closed before the user answered"
            }
            Self::Cancelled => "the parent turn was cancelled while waiting for the user",
        })
    }
}

impl std::error::Error for QuestionRequestError {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn choice_note_capability_is_opt_in_per_prompt_and_only_for_predefined_choices() {
        let legacy = json!({"id": "req", "questions": [
            {"id": "scope", "header": "Scope", "question": "Which scope?",
             "kind": {"type": "single_select", "allow_other": true},
             "options": [{"label": "Core", "description": "Core crate"}]},
            {"id": "target", "header": "Target", "question": "Which target?",
             "kind": {"type": "single_select", "allow_other": false},
             "options": [{"label": "Desktop", "description": "Desktop app"}]}
        ]});
        let mut request: QuestionRequest = serde_json::from_value(legacy.clone()).unwrap();
        assert!(!request.allows_choice_note(0, 0));
        assert_eq!(serde_json::to_value(&request).unwrap(), legacy);

        request.questions[0].kind = QuestionPromptKind::SingleSelect {
            allow_other: true,
            allow_note: true,
        };
        assert!(request.allows_choice_note(0, 0));
        assert!(!request.allows_choice_note(0, 1));
        assert!(!request.allows_choice_note(1, 0));
        assert!(!request.allows_choice_note(2, 0));
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(wire["questions"][0]["kind"]["allow_note"], true);
        assert_eq!(
            serde_json::from_value::<QuestionRequest>(wire).unwrap(),
            request
        );
    }

    #[test]
    fn option_detail_is_optional_and_round_trips_markdown() {
        let legacy = json!({"id": "req", "questions": [{
            "id": "scope", "header": "Scope", "question": "Which scope?",
            "kind": {"type": "single_select", "allow_other": true},
            "options": [{"label": "Core", "description": "Core crate"}]
        }]});
        let mut request: QuestionRequest = serde_json::from_value(legacy.clone()).unwrap();
        assert!(!request.has_details());
        assert_eq!(serde_json::to_value(&request).unwrap(), legacy);

        let detail = "Core only.\n\n```rust\nfn run() {}\n```";
        request.questions[0].options[0].detail = Some(detail.into());
        assert!(request.has_details());
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(wire["questions"][0]["options"][0]["detail"], detail);
        assert_eq!(
            serde_json::from_value::<QuestionRequest>(wire).unwrap(),
            request
        );
    }

    #[test]
    fn optional_note_round_trips_beside_the_full_answer_without_changing_legacy_json() {
        let legacy = json!({"status": "answered", "answers": [
            {"id": "scope", "answer": "Focused (Recommended)"}
        ]});
        let mut response: QuestionResponse = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(&response).unwrap(), legacy);

        let QuestionResponse::Answered { answers } = &mut response else {
            unreachable!()
        };
        answers[0].note = Some("Only for the first release".into());
        let with_note = serde_json::to_value(&response).unwrap();
        assert_eq!(
            with_note["answers"][0],
            json!({
                "id": "scope", "answer": "Focused (Recommended)", "note": "Only for the first release"
            })
        );
        assert_eq!(
            serde_json::from_value::<QuestionResponse>(with_note).unwrap(),
            response
        );
    }
}
