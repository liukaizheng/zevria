//! Renderer-free drafts, confirmation and wire values for a live question batch.
use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use zevria_foundation::{
    QuestionAnswer, QuestionAnswerValue, QuestionPrompt, QuestionPromptKind as Kind,
    QuestionRequest, QuestionResponse, TurnId,
};

#[derive(Debug, Default, Clone)]
pub struct AnswerDraft {
    pub text: String,
    pub selected: Vec<usize>,
    pub other: bool,
    pub skip: bool,
    preview: Option<usize>,
    choice_notes: BTreeMap<usize, String>,
    // Presence means explicitly confirmed. An answer with no value is an explicit Skip.
    confirmed: Option<QuestionAnswer>,
}

/// Make a deliberately empty or whitespace-only external answer visible in review.
pub fn display_value(value: &str) -> String {
    if value.trim().is_empty() {
        format!("{value:?}")
    } else {
        value.to_owned()
    }
}

pub fn allows_other(prompt: &QuestionPrompt) -> bool {
    matches!(
        prompt.kind,
        Kind::SingleSelect {
            allow_other: true,
            ..
        } | Kind::MultiSelect {
            allow_other: true,
            ..
        }
    )
}

impl AnswerDraft {
    pub fn new(q: &QuestionPrompt) -> Self {
        let mut draft = Self::default();
        let mut add = |value: &String| {
            if let Some(i) = q.options.iter().position(|o| &o.label == value) {
                if !draft.selected.contains(&i) {
                    draft.selected.push(i);
                }
            } else if allows_other(q) && !draft.other && !value.trim().is_empty() {
                draft.text.clone_from(value);
                draft.other = true;
            }
        };
        match (&q.kind, &q.default) {
            (Kind::Text { .. }, Some(QuestionAnswerValue::String(value))) => {
                draft.text.clone_from(value)
            }
            (Kind::SingleSelect { .. }, Some(QuestionAnswerValue::String(value))) => add(value),
            (Kind::MultiSelect { .. }, Some(QuestionAnswerValue::Strings(values))) => {
                values.iter().for_each(add)
            }
            _ => {}
        }
        draft.preview = draft
            .selected
            .iter()
            .copied()
            .find(|&index| q.options[index].detail.is_some())
            .or_else(|| q.options.iter().position(|option| option.detail.is_some()));
        draft
    }

    fn custom_value(&self, external: bool) -> &str {
        if external {
            &self.text
        } else {
            self.text.trim()
        }
    }

    fn values(&self, q: &QuestionPrompt, external: bool) -> Vec<String> {
        let mut values = Vec::new();
        for (i, option) in q.options.iter().enumerate() {
            if self.selected.contains(&i) && !values.contains(&option.label) {
                values.push(option.label.clone());
            }
        }
        let other = self.custom_value(external);
        if self.other && !other.trim().is_empty() && !values.iter().any(|v| v == other) {
            values.push(other.to_owned());
        }
        values
    }

    fn constraints(&self, q: &QuestionPrompt, external: bool) -> String {
        let required = if q.required { "Required" } else { "Optional" };
        let limits = |min, max| match (min, max) {
            (Some(a), Some(b)) if a == b => format!("exactly {a}"),
            (Some(a), Some(b)) => format!("{a}–{b}"),
            (Some(a), None) => format!("at least {a}"),
            (None, Some(b)) => format!("up to {b}"),
            _ => "any number of choices".to_owned(),
        };
        if self.skip {
            return "Optional · Skipped".to_owned();
        }
        let rule = match q.kind {
            Kind::Text {
                min_length,
                max_length,
            } => {
                let n = self.text.chars().count();
                if min_length.is_none() && max_length.is_none() {
                    format!("{n} characters")
                } else {
                    format!("{n} characters · {}", limits(min_length, max_length))
                }
            }
            Kind::SingleSelect { .. } => "Select one".into(),
            Kind::MultiSelect {
                min_selections,
                max_selections,
                ..
            } => {
                format!(
                    "{} selected · Select {}",
                    self.values(q, external).len(),
                    limits(min_selections, max_selections)
                )
            }
        };
        format!("{required} · {rule}")
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum QuestionPage {
    Answer,
    Review,
    Revise,
}

#[derive(Debug)]
pub struct QuestionForm {
    pub turn_id: TurnId,
    pub request: QuestionRequest,
    pub answers: Vec<AnswerDraft>,
    pub current: usize,
    pub page: QuestionPage,
    pub pending: bool,
    /// Errors belong to `current`; navigation clears them and validation moves to the failing prompt.
    pub error: Option<String>,
}

impl QuestionForm {
    pub fn new(turn_id: TurnId, request: QuestionRequest) -> Self {
        let answers = request.questions.iter().map(AnswerDraft::new).collect();
        Self {
            turn_id,
            request,
            answers,
            current: 0,
            page: QuestionPage::Answer,
            pending: false,
            error: None,
        }
    }

    pub fn constraints(&self) -> String {
        self.answers[self.current].constraints(
            &self.request.questions[self.current],
            self.request.source_label.is_some(),
        )
    }

    pub fn reviewing(&self) -> bool {
        self.page == QuestionPage::Review
    }

    pub fn answer_at(&self, index: usize) -> Option<&QuestionAnswer> {
        self.answers.get(index)?.confirmed.as_ref()
    }

    pub fn preview(&self, prompt: usize) -> Option<usize> {
        self.answers.get(prompt)?.preview
    }

    fn editable(&self, index: usize) -> bool {
        !self.pending && !self.reviewing() && index == self.current && index < self.answers.len()
    }

    pub fn set_preview(&mut self, prompt: usize, option: usize) -> bool {
        if !self.editable(prompt) || option >= self.request.questions[prompt].options.len() {
            return false;
        }
        self.answers[prompt].preview = Some(option);
        true
    }

    fn change(&mut self, prompt: usize) -> &mut AnswerDraft {
        self.error = None;
        let draft = &mut self.answers[prompt];
        draft.confirmed = None;
        draft.skip = false;
        draft
    }

    pub fn choose(&mut self, prompt: usize, option: usize, checked: bool) -> bool {
        if !self.set_preview(prompt, option) {
            return false;
        }
        let multi = matches!(
            self.request.questions[prompt].kind,
            Kind::MultiSelect { .. }
        );
        let draft = self.change(prompt);
        if multi {
            draft.selected.retain(|&i| i != option);
        } else {
            draft.selected.clear();
            draft.other = false;
        }
        if checked {
            draft.selected.push(option);
        }
        true
    }

    pub fn set_text(&mut self, prompt: usize, value: String) -> bool {
        if !self.editable(prompt) {
            return false;
        }
        if self.answers[prompt].text != value {
            self.change(prompt).text = value;
        }
        true
    }

    pub fn set_other(&mut self, prompt: usize, checked: bool) -> bool {
        if !self.editable(prompt) || !allows_other(&self.request.questions[prompt]) {
            return false;
        }
        let single = matches!(
            self.request.questions[prompt].kind,
            Kind::SingleSelect { .. }
        );
        let draft = self.change(prompt);
        if single && checked {
            draft.selected.clear();
        }
        draft.other = checked;
        true
    }

    pub fn set_skip(&mut self, prompt: usize, checked: bool) -> bool {
        if !self.editable(prompt) || self.request.questions[prompt].required {
            return false;
        }
        if self.answers[prompt].skip != checked {
            self.change(prompt).skip = checked;
        }
        true
    }

    pub fn choice_note_draft(&self, prompt: usize, option: usize) -> Option<&str> {
        let draft = self.answers.get(prompt)?;
        (self.request.allows_choice_note(prompt, option)
            && !draft.other
            && !draft.skip
            && draft.selected.as_slice() == [option])
        .then(|| draft.choice_notes.get(&option).map_or("", String::as_str))
    }

    pub fn set_choice_note_draft(&mut self, prompt: usize, option: usize, value: String) -> bool {
        if !self.editable(prompt) || self.choice_note_draft(prompt, option).is_none() {
            return false;
        }
        self.change(prompt).choice_notes.insert(option, value);
        true
    }

    fn validate(&self, index: usize) -> Result<QuestionAnswer> {
        let q = &self.request.questions[index];
        let draft = &self.answers[index];
        let mut answer = QuestionAnswer {
            id: q.id.clone(),
            answer: None,
            note: None,
        };
        if draft.skip {
            ensure!(!q.required, "This question is required.");
            return Ok(answer);
        }
        if draft.other {
            ensure!(allows_other(q), "Other is not allowed.");
            ensure!(
                !draft.text.trim().is_empty(),
                "Enter a nonblank answer for Other."
            );
        }
        answer.answer = Some(match q.kind {
            Kind::Text {
                min_length,
                max_length,
            } => {
                let length = draft.text.chars().count();
                if let Some(min) = min_length {
                    ensure!(length >= min, "Enter at least {min} characters.");
                }
                if let Some(max) = max_length {
                    ensure!(length <= max, "Enter no more than {max} characters.");
                }
                // The native requester has no source label. Ensemble elicitation always
                // carries one and its schema counts scalars, including whitespace.
                ensure!(
                    self.request.source_label.is_some()
                        || !q.required
                        || !draft.text.trim().is_empty(),
                    "Enter a nonblank answer."
                );
                draft.text.clone().into()
            }
            Kind::SingleSelect { .. } => {
                if draft.other {
                    draft
                        .custom_value(self.request.source_label.is_some())
                        .to_owned()
                        .into()
                } else {
                    ensure!(draft.selected.len() == 1, "Select one answer.");
                    let option = draft.selected[0];
                    let choice = q
                        .options
                        .get(option)
                        .ok_or_else(|| anyhow::anyhow!("Invalid choice."))?;
                    answer.note = self
                        .choice_note_draft(index, option)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned);
                    choice.label.clone().into()
                }
            }
            Kind::MultiSelect {
                min_selections,
                max_selections,
                ..
            } => {
                ensure!(
                    draft.selected.iter().all(|&i| i < q.options.len()),
                    "Invalid choice."
                );
                let values = draft.values(q, self.request.source_label.is_some());
                if let Some(min) = min_selections {
                    ensure!(
                        min != 1 || !values.is_empty(),
                        "Select at least one choice."
                    );
                    ensure!(values.len() >= min, "Select at least {min} choices.");
                }
                if let Some(max) = max_selections {
                    ensure!(values.len() <= max, "Select no more than {max} choices.");
                }
                values.into()
            }
        });
        Ok(answer)
    }

    pub fn response(&self) -> Result<QuestionResponse> {
        let answers = (0..self.answers.len())
            .map(|i| self.validate(i))
            .collect::<Result<_>>()?;
        Ok(QuestionResponse::Answered { answers })
    }

    pub fn dismiss(&self) -> Result<QuestionResponse> {
        ensure!(
            self.request.dismissible && !self.pending,
            "This question cannot be dismissed."
        );
        Ok(QuestionResponse::Dismissed)
    }

    pub fn jump(&mut self, index: usize) {
        if self.pending || index >= self.answers.len() {
            return;
        }
        if self.reviewing() {
            self.page = QuestionPage::Revise;
        }
        self.current = index;
        self.error = None;
    }

    pub fn previous(&mut self) {
        if self.reviewing() {
            self.jump(self.answers.len().saturating_sub(1));
        } else if self.current > 0 {
            self.jump(self.current - 1);
        }
    }

    pub fn primary_label(&self) -> &'static str {
        if self.pending {
            "Sending…"
        } else if self.reviewing() {
            "Send all"
        } else if self.answers.len() == 1 {
            "Send answer"
        } else if self.page == QuestionPage::Revise || self.current + 1 == self.answers.len() {
            "Review answers"
        } else {
            "Next"
        }
    }

    /// The only transition which produces a command payload. Entering review
    /// and revising an answer are local, even for a Plan-mode question.
    pub fn advance(&mut self, dismiss: bool) -> Option<QuestionResponse> {
        if self.pending || self.answers.is_empty() {
            return None;
        }
        if dismiss {
            let response = self.dismiss().ok()?;
            self.pending = true;
            return Some(response);
        }
        self.error = None;
        if !self.reviewing() {
            match self.validate(self.current) {
                Ok(answer) => self.answers[self.current].confirmed = Some(answer),
                Err(error) => {
                    self.error = Some(error.to_string());
                    return None;
                }
            }
            if self.page == QuestionPage::Answer && self.current + 1 < self.answers.len() {
                self.jump(self.current + 1);
                return None;
            }
        }
        let mut answers = Vec::with_capacity(self.answers.len());
        for index in 0..self.answers.len() {
            match self.validate(index) {
                Ok(value) if self.answer_at(index) == Some(&value) => answers.push(value),
                invalid => {
                    self.jump(index);
                    self.answers[index].confirmed = None;
                    self.error = Some(
                        invalid
                            .err()
                            .map_or_else(|| "Confirm this answer first.".into(), |e| e.to_string()),
                    );
                    return None;
                }
            }
        }
        if answers.len() > 1 && !self.reviewing() {
            self.page = QuestionPage::Review;
            return None;
        }
        self.pending = true;
        Some(QuestionResponse::Answered { answers })
    }
}
