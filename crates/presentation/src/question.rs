//! Renderer-free question form state and wire-value validation.
use std::collections::BTreeMap;

use zevria_foundation::{
    QuestionAnswer, QuestionAnswerValue, QuestionPromptKind, QuestionRequest, QuestionResponse,
    TurnId,
};
#[derive(Debug, Default, Clone)]
pub struct AnswerDraft {
    pub text: String,
    pub selected: Vec<usize>,
    pub other: bool,
    pub skip: bool,
    preview: Option<usize>,
    choice_notes: BTreeMap<usize, String>,
}
#[derive(Debug)]
pub struct QuestionForm<A = Vec<AnswerDraft>> {
    pub turn_id: TurnId,
    pub request: QuestionRequest,
    pub answers: A,
    pub pending: bool,
    pub error: Option<String>,
}
impl QuestionForm {
    pub fn new(turn_id: TurnId, request: QuestionRequest) -> Self {
        let answers = request
            .questions
            .iter()
            .map(|q| {
                let mut draft = AnswerDraft::default();
                match &q.default {
                    Some(QuestionAnswerValue::String(value)) => {
                        if let Some(i) = q.options.iter().position(|o| &o.label == value) {
                            draft.selected.push(i);
                        } else {
                            draft.text = value.clone();
                            draft.other = !matches!(q.kind, QuestionPromptKind::Text { .. });
                        }
                    }
                    Some(QuestionAnswerValue::Strings(values)) => {
                        for value in values {
                            if let Some(i) = q.options.iter().position(|o| &o.label == value) {
                                draft.selected.push(i);
                            } else {
                                draft.text = value.clone();
                                draft.other = true;
                            }
                        }
                    }
                    None => {}
                }
                draft.preview = draft
                    .selected
                    .iter()
                    .copied()
                    .find(|&index| q.options[index].detail.is_some())
                    .or_else(|| q.options.iter().position(|option| option.detail.is_some()));
                draft
            })
            .collect();
        Self {
            turn_id,
            request,
            answers,
            pending: false,
            error: None,
        }
    }
    pub fn preview(&self, prompt: usize) -> Option<usize> {
        self.answers.get(prompt)?.preview
    }

    pub fn set_preview(&mut self, prompt: usize, option: usize) -> bool {
        if self.pending
            || self
                .request
                .questions
                .get(prompt)
                .and_then(|q| q.options.get(option))
                .is_none()
        {
            return false;
        }
        self.answers[prompt].preview = Some(option);
        true
    }

    pub fn choose(&mut self, prompt: usize, option: usize, checked: bool) -> bool {
        if !self.set_preview(prompt, option) {
            return false;
        }
        let draft = &mut self.answers[prompt];
        if matches!(
            self.request.questions[prompt].kind,
            QuestionPromptKind::MultiSelect { .. }
        ) {
            draft.selected.retain(|&index| index != option);
            if checked {
                draft.selected.push(option);
            }
        } else {
            draft.selected = if checked { vec![option] } else { vec![] };
            draft.other = false;
        }
        draft.skip = false;
        self.error = None;
        true
    }

    /// A draft exists only for the currently selected, note-capable radio path.
    /// An empty string denotes an eligible option with no note yet.
    pub fn choice_note_draft(&self, prompt: usize, option: usize) -> Option<&str> {
        let draft = self.answers.get(prompt)?;
        if self.request.allows_choice_note(prompt, option)
            && !draft.other
            && !draft.skip
            && draft.selected.as_slice() == [option]
        {
            Some(draft.choice_notes.get(&option).map_or("", String::as_str))
        } else {
            None
        }
    }

    pub fn set_choice_note_draft(&mut self, prompt: usize, option: usize, value: String) -> bool {
        if self.pending || self.choice_note_draft(prompt, option).is_none() {
            return false;
        }
        self.answers[prompt].choice_notes.insert(option, value);
        self.error = None;
        true
    }

    pub fn response(&self) -> anyhow::Result<QuestionResponse> {
        let mut answers = Vec::new();
        for (index, (q, draft)) in self.request.questions.iter().zip(&self.answers).enumerate() {
            if draft.skip {
                anyhow::ensure!(!q.required, "{} is required", q.header);
                answers.push(QuestionAnswer {
                    id: q.id.clone(),
                    answer: None,
                    note: None,
                });
                continue;
            }
            let mut note = None;
            let value = match &q.kind {
                QuestionPromptKind::Text {
                    min_length,
                    max_length,
                } => {
                    let text = draft.text.trim();
                    let len = text.chars().count();
                    if text.is_empty() && !q.required {
                        answers.push(QuestionAnswer {
                            id: q.id.clone(),
                            answer: None,
                            note: None,
                        });
                        continue;
                    }
                    anyhow::ensure!(
                        !text.is_empty()
                            && min_length.is_none_or(|min| len >= min)
                            && max_length.is_none_or(|max| len <= max),
                        "{}: enter a nonblank answer within the length limits",
                        q.header
                    );
                    QuestionAnswerValue::String(text.into())
                }
                QuestionPromptKind::SingleSelect { allow_other, .. } => {
                    let value = if draft.other {
                        anyhow::ensure!(*allow_other, "Other is not allowed");
                        draft.text.trim().to_string()
                    } else {
                        anyhow::ensure!(
                            draft.selected.len() == 1,
                            "{}: select one answer",
                            q.header
                        );
                        let option = draft.selected[0];
                        let choice = q
                            .options
                            .get(option)
                            .ok_or_else(|| anyhow::anyhow!("invalid choice"))?;
                        note = self
                            .choice_note_draft(index, option)
                            .filter(|value| !value.trim().is_empty())
                            .map(str::to_owned);
                        choice.label.clone()
                    };
                    anyhow::ensure!(!value.trim().is_empty(), "{}: enter an answer", q.header);
                    QuestionAnswerValue::String(value)
                }
                QuestionPromptKind::MultiSelect {
                    min_selections,
                    max_selections,
                    allow_other,
                } => {
                    let mut values = Vec::new();
                    let mut selected = draft.selected.clone();
                    selected.sort_unstable();
                    selected.dedup();
                    for i in &selected {
                        let value = &q
                            .options
                            .get(*i)
                            .ok_or_else(|| anyhow::anyhow!("invalid choice"))?
                            .label;
                        if !values.contains(value) {
                            values.push(value.clone());
                        }
                    }
                    if draft.other {
                        anyhow::ensure!(
                            *allow_other && !draft.text.trim().is_empty(),
                            "{}: enter Other",
                            q.header
                        );
                        let other = draft.text.trim();
                        if !values.iter().any(|value| value == other) {
                            values.push(other.into());
                        }
                    }
                    anyhow::ensure!(
                        (!q.required || !values.is_empty())
                            && min_selections.is_none_or(|min| values.len() >= min)
                            && max_selections.is_none_or(|max| values.len() <= max),
                        "{}: selection count is outside the limits",
                        q.header
                    );
                    QuestionAnswerValue::Strings(values)
                }
            };
            answers.push(QuestionAnswer {
                id: q.id.clone(),
                answer: Some(value),
                note,
            });
        }
        Ok(QuestionResponse::Answered { answers })
    }
    pub fn dismiss(&self) -> anyhow::Result<QuestionResponse> {
        anyhow::ensure!(
            self.request.dismissible,
            "this question cannot be dismissed"
        );
        Ok(QuestionResponse::Dismissed)
    }
}

/// Confirmed answers in prompt order. A stepwise editor owns its text and
/// cursor drafts separately; rewinding replaces a confirmed slot in place.
#[derive(Debug, Default)]
pub struct StepwiseAnswers(Vec<QuestionAnswer>);

impl QuestionForm<StepwiseAnswers> {
    pub fn stepwise(turn_id: TurnId, request: QuestionRequest) -> Self {
        Self {
            turn_id,
            request,
            answers: StepwiseAnswers::default(),
            pending: false,
            error: None,
        }
    }

    pub fn answer_at(&self, index: usize) -> Option<&QuestionAnswer> {
        self.answers.0.get(index)
    }

    /// Commit the editor's accepted value, using the shared request identity
    /// and prompt order to assemble the terminal response.
    pub fn commit_step(
        &mut self,
        index: usize,
        answer: Option<QuestionAnswerValue>,
        note: Option<String>,
    ) -> Option<QuestionResponse> {
        let confirmed = &mut self.answers.0;
        let answer = QuestionAnswer {
            id: self.request.questions[index].id.clone(),
            answer,
            note,
        };
        if index == confirmed.len() {
            confirmed.push(answer);
        } else {
            confirmed[index] = answer;
        }
        (index + 1 == self.request.questions.len()).then(|| QuestionResponse::Answered {
            answers: confirmed.clone(),
        })
    }
}
