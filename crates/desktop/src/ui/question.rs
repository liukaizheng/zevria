use super::{
    blocks::code_block_header,
    button::{ActionButton, ButtonRole, ButtonSize},
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions::Shortcut,
    controller::{Phase, SessionController, SlotId},
    session::question::QuestionForm,
};
use gpui_kit::base::text::TextView;
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::{InputEvent, Textarea, TextareaState},
    radio::Radio,
    text::TextViewState,
};
use gpui_kit::{prelude::*, *};
use zevria_foundation::{QuestionAnswerValue, QuestionPromptKind, QuestionRequestId, TurnId};
use zevria_presentation::question::{QuestionPage, allows_other, display_value};

const MAX_ANSWER_LINES: usize = 4;

// Keep the same per-question numbering in the answer and preview namespaces.
fn option_key(question: usize, option: usize) -> usize {
    const QUESTION_STRIDE: usize = 1_000;
    question * QUESTION_STRIDE + option
}

/// Height governs density independently of the transcript's horizontal mode.
struct QuestionLayout {
    compact: bool,
    max_height: f32,
    preview_height: f32,
    spacing: f32,
    inset_x: f32,
    inset_y: f32,
}

impl QuestionLayout {
    const CHOICES_WIDTH: f32 = 320.;

    fn compute(height: f32, has_details: bool, compact: bool) -> Self {
        const SHORT_VIEWPORT: f32 = 640.;
        const NORMAL_RATIO: f32 = 0.60;
        const ROOMY_RATIO: f32 = 0.70;
        const SURROUNDING_HEIGHT: f32 = 150.; // leave the session visible
        const MIN_BUDGET: f32 = 140.;
        let short = height < SHORT_VIEWPORT;
        let ratio = if has_details || short {
            ROOMY_RATIO
        } else {
            NORMAL_RATIO
        };
        Self {
            compact,
            max_height: (height * ratio).min((height - SURROUNDING_HEIGHT).max(MIN_BUDGET)),
            // A stacked preview must share the vertical budget with the choices.
            preview_height: if compact { 208. } else { 288. },
            spacing: if short {
                style::SPACE_M
            } else {
                style::SPACE_XL
            },
            inset_x: if compact {
                style::SPACE_M
            } else {
                style::COLUMN_INSET
            },
            inset_y: if short {
                style::SPACE_XS
            } else {
                style::SPACE_L
            },
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ChoiceNoteTarget {
    slot: SlotId,
    request_id: QuestionRequestId,
    turn: TurnId,
    prompt: usize,
    option: usize,
}

impl ChoiceNoteTarget {
    fn draft<'a>(&self, form: &'a QuestionForm) -> Option<&'a str> {
        if form.request.id != self.request_id
            || form.turn_id != self.turn
            || form.current != self.prompt
            || form.reviewing()
        {
            return None;
        }
        form.choice_note_draft(self.prompt, self.option)
    }
}

pub(super) struct ChoiceNoteEditor {
    target: ChoiceNoteTarget,
    pub(super) input: Entity<TextareaState>,
    _subscription: Subscription,
}

#[derive(Default)]
pub(super) struct QuestionView {
    id: Option<(SlotId, TurnId, QuestionRequestId)>,
    page: Option<(usize, QuestionPage)>,
    fields: ScrollHandle,
    navigation: ScrollHandle,
    pub(super) inputs: Vec<Entity<TextareaState>>,
    details: Vec<Vec<Option<Entity<TextViewState>>>>,
    subscriptions: Vec<Subscription>,
    pub(super) note_editor: Option<ChoiceNoteEditor>,
}

fn active_question_mut<'a>(
    controller: &'a mut SessionController,
    slot: SlotId,
    turn: TurnId,
    request: &QuestionRequestId,
) -> Option<&'a mut QuestionForm> {
    if controller.capturing_dialog() {
        return None;
    }
    let slot = controller
        .active_mut()
        .filter(|active| active.id == slot && active.phase == Phase::Live)?;
    slot.model
        .controls
        .question
        .as_mut()
        .filter(|form| form.turn_id == turn && &form.request.id == request)
}

impl DesktopWindow {
    pub(super) fn sync_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        let target = controller
            .active()
            .filter(|slot| slot.phase == Phase::Live)
            .and_then(|slot| {
                slot.model
                    .controls
                    .question
                    .as_ref()
                    .map(|form| (slot.id, form))
            });
        let Some((slot_id, form)) = target else {
            if !self.shortcuts_open()
                && !controller.capturing_dialog()
                && self.question_ui.id.is_some()
                && *controller.phase() == Phase::Live
                && controller.model().controls.selected_child.is_none()
                && !self.jobs_ui.visible
                && !self.subtasks_ui.visible
                && !self.mcp_ui.visible
            {
                self.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            }
            self.question_ui = QuestionView::default();
            return;
        };
        let turn = form.turn_id;
        let can_focus = !self.shortcuts_open() && !controller.capturing_dialog();
        let page = (form.current, form.page);
        if self
            .question_ui
            .id
            .as_ref()
            .is_some_and(|(slot, id_turn, id)| {
                *slot == slot_id && *id_turn == turn && *id == form.request.id
            })
        {
            let drop_note = self
                .question_ui
                .note_editor
                .as_ref()
                .is_some_and(|editor| editor.target.draft(form).is_none());
            if self.question_ui.page != Some(page) {
                self.question_ui.page = Some(page);
                self.question_ui.fields = ScrollHandle::new();
                self.question_ui.navigation.scroll_to_item(form.current);
                if can_focus {
                    window.focus(&self.question_focus, cx);
                }
            }
            if let Some(editor) = &self.question_ui.note_editor
                && drop_note
            {
                if editor.input.focus_handle(cx).is_focused(window) {
                    window.focus(&self.question_focus, cx);
                }
                self.question_ui.note_editor = None;
            }
            return;
        }
        // Draft text and Markdown are only copied on a new request. The
        // retained text views survive preview and selection changes.
        let request_id = form.request.id.clone();
        self.question_ui = QuestionView {
            id: Some((slot_id, turn, request_id.clone())),
            page: Some(page),
            ..Default::default()
        };
        self.question_ui.navigation.scroll_to_item(form.current);
        let values = form
            .answers
            .iter()
            .map(|draft| draft.text.clone())
            .collect::<Vec<_>>();
        let details = form
            .request
            .questions
            .iter()
            .map(|prompt| {
                prompt
                    .options
                    .iter()
                    .map(|option| option.detail.clone())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        self.question_ui.details = details
            .into_iter()
            .map(|options| {
                options
                    .into_iter()
                    .map(|detail| {
                        detail.map(|markdown| cx.new(|cx| TextViewState::markdown(&markdown, cx)))
                    })
                    .collect()
            })
            .collect();
        if can_focus {
            window.focus(&self.question_focus, cx);
        }
        for (index, value) in values.into_iter().enumerate() {
            let request_id = request_id.clone();
            let input = cx.new(|cx| {
                let mut input = TextareaState::new(window, cx).auto_grow(1, MAX_ANSWER_LINES);
                let end = value.len();
                input.set_value(value, window, cx);
                input.set_selected_range(end..end, cx);
                input
            });
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let value = input.read(cx).value().to_string();
                        this.controller.update(cx, |this, cx| {
                            if let Some(question) =
                                active_question_mut(this, slot_id, turn, &request_id)
                                && !question.pending
                                && question.set_text(index, value)
                            {
                                cx.notify();
                            }
                        });
                    }
                },
            );
            self.question_ui.inputs.push(input);
            self.question_ui.subscriptions.push(subscription);
        }
    }
    fn open_choice_note(
        &mut self,
        target: ChoiceNoteTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self
            .controller
            .read(cx)
            .active()
            .filter(|slot| slot.id == target.slot)
            .and_then(|slot| slot.model.controls.question.as_ref())
            .filter(|form| !form.pending)
            .and_then(|form| target.draft(form))
            .map(str::to_owned)
        else {
            return;
        };
        let input = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx)
                .auto_grow(1, MAX_ANSWER_LINES)
                .placeholder("Add a note to this choice");
            let end = draft.len();
            input.set_value(draft, window, cx);
            input.set_selected_range(end..end, cx);
            input
        });
        let request_target = target.clone();
        let subscription = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::Change)
                    || this
                        .question_ui
                        .note_editor
                        .as_ref()
                        .is_none_or(|editor| editor.input.entity_id() != input.entity_id())
                {
                    return;
                }
                let value = input.read(cx).value().to_string();
                this.controller.update(cx, |this, cx| {
                    if let Some(form) = active_question_mut(
                        this,
                        request_target.slot,
                        request_target.turn,
                        &request_target.request_id,
                    ) && form.set_choice_note_draft(
                        request_target.prompt,
                        request_target.option,
                        value,
                    ) {
                        cx.notify();
                    }
                });
            },
        );
        input.update(cx, |input, cx| input.focus(window, cx));
        self.question_ui.note_editor = Some(ChoiceNoteEditor {
            target,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn question_composing(&self, window: &mut Window, cx: &mut App) -> bool {
        self.question_ui
            .inputs
            .iter()
            .chain(self.question_ui.note_editor.iter().map(|e| &e.input))
            .any(|input| {
                input.focus_handle(cx).is_focused(window)
                    && super::window::textarea_is_composing(input, window, cx)
            })
    }

    pub(super) fn back_from_question_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.question_ui.note_editor.take().is_some() {
            window.focus(&self.question_focus, cx);
            cx.notify();
            return true;
        }
        if self
            .controller
            .read(cx)
            .model()
            .controls
            .question
            .as_ref()
            .is_some_and(|q| q.reviewing())
        {
            self.controller.update(cx, |c, cx| {
                if let Some(form) = c
                    .active_mut()
                    .and_then(|s| s.model.controls.question.as_mut())
                {
                    form.previous();
                    cx.notify();
                }
            });
            return true;
        }
        false
    }

    fn question_preview(
        &self,
        layout: &QuestionLayout,
        prompt: usize,
        option: Option<usize>,
        label: Option<&str>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = palette(cx);
        let pane = div()
            .id(("question-preview-pane", prompt))
            .test_support()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(style::SPACE_M))
            .border_color(tones(cx).hairline);
        let pane = if layout.compact {
            pane.w_full().border_t_1().pt(px(style::SPACE_L))
        } else {
            pane.flex_1().border_l_1().pl(px(style::SPACE_XL))
        };
        let state =
            option.and_then(|option| self.question_ui.details.get(prompt)?.get(option)?.as_ref());
        let content = div()
            .id(SharedString::from(format!(
                "preview-{:?}-{prompt}-{option:?}",
                self.question_ui.id
            )))
            .max_h(px(layout.preview_height))
            .min_w_0()
            .overflow_y_scroll();
        pane.when(layout.compact, |pane| {
            pane.child(
                Button::new("return-to-choices")
                    .small()
                    .ghost()
                    .label("Back to choices")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.question_ui.fields.scroll_to_item(1);
                        cx.notify();
                    })),
            )
        })
        .child(
            style::SECONDARY
                .apply(div())
                .font_weight(FontWeight::SEMIBOLD)
                .child(label.unwrap_or("Preview").to_owned()),
        )
        .child(if let Some(state) = state {
            content.child(
                style::READING
                    .apply(TextView::new(state))
                    .style(style::markdown(cx, false))
                    .code_block_actions(code_block_header)
                    .scrollable(false)
                    .font_family(style::UI_FONT),
            )
        } else {
            content.child(
                style::meta()
                    .text_color(t.text.muted)
                    .child("No additional detail."),
            )
        })
    }

    pub(super) fn question_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let slot = self.controller.read(cx).active()?;
        let slot_id = slot.id;
        let form = slot.model.controls.question.as_ref()?;
        let turn = form.turn_id;
        let t = palette(cx);
        let pending = form.pending || slot.cancelling;
        let count = form.answers.len();
        let index = form.current;
        let reviewing = form.reviewing();
        let page = form.page;
        let height = f32::from(window.viewport_size().height);
        let layout = QuestionLayout::compute(height, form.request.has_details(), self.compact);
        let scroll = &self.question_ui.fields;
        let mut fields = div()
            .id(SharedString::from(format!(
                "question-fields-{slot_id:?}-{turn:?}-{}-{page:?}-{index}",
                form.request.id
            )))
            .test_support()
            .track_scroll(scroll)
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(style::SPACE_M));
        let jump = |target: usize| {
            let request = form.request.id.clone();
            move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.controller.update(cx, |c, cx| {
                    if let Some(form) = active_question_mut(c, slot_id, turn, &request)
                        && form.page == page
                        && form.current == index
                    {
                        form.jump(target);
                        cx.notify();
                    }
                })
            }
        };
        let mut navigation = div()
            .flex()
            .items_center()
            .min_w_0()
            .flex_shrink_0()
            .gap(px(style::SPACE_M));
        if reviewing {
            navigation = navigation.child(
                style::HEADINGS[0]
                    .apply(div())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Review answers ({count})")),
            );
            for (i, q) in form.request.questions.iter().enumerate() {
                let answer = form.answer_at(i)?;
                let mut block = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(style::SPACE_XS))
                    .child(
                        style::CHROME
                            .apply(div())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{}. {}", i + 1, q.header)),
                    );
                let values = match &answer.answer {
                    None => vec!["Skipped".to_string()],
                    Some(QuestionAnswerValue::String(value)) => vec![display_value(value)],
                    Some(QuestionAnswerValue::Strings(values)) if values.is_empty() => {
                        vec!["No selections".to_string()]
                    }
                    Some(QuestionAnswerValue::Strings(values)) => values.clone(),
                };
                for value in values {
                    block = block.child(style::READING.apply(div()).child(value));
                }
                if let Some(note) = &answer.note {
                    block = block.child(
                        style::SECONDARY
                            .apply(div())
                            .text_color(t.text.secondary)
                            .child(format!("Note: {note}")),
                    );
                }
                fields = fields.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_start()
                        .gap(px(style::SPACE_M))
                        .child(block)
                        .child(
                            Button::new(("revise-question", i))
                                .ghost()
                                .small()
                                .disabled(pending)
                                .label("Edit")
                                .accessibility_label(format!("Edit answer {}", i + 1))
                                .on_click(cx.listener(jump(i))),
                        ),
                );
            }
        } else {
            let question = &form.request.questions[index];
            let answer = &form.answers[index];
            let done = (0..count).filter(|&i| form.answer_at(i).is_some()).count();
            navigation = navigation.child(
                style::SECONDARY
                    .apply(div())
                    .flex_shrink_0()
                    .child(format!("{} / {count} · {done} answered", index + 1)),
            );
            if count > 1 {
                let mut numbers = div()
                    .id("question-numbers")
                    .track_scroll(&self.question_ui.navigation)
                    .overflow_x_scroll()
                    .min_w_0()
                    .flex()
                    .gap(px(style::SPACE_XS));
                for i in 0..count {
                    let status = match form.answer_at(i) {
                        Some(a) if a.answer.is_none() => " –",
                        Some(_) => " ✓",
                        None => "",
                    };
                    let number = format!("{}{status}", i + 1);
                    numbers = numbers.child(
                        Button::new(("jump-question", i))
                            .ghost()
                            .small()
                            .flex_shrink_0()
                            .disabled(pending)
                            .label(if i == index {
                                format!("[{number}]")
                            } else {
                                number
                            })
                            .accessibility_label(format!(
                                "Question {}: {}",
                                i + 1,
                                form.request.questions[i].header
                            ))
                            .on_click(cx.listener(jump(i))),
                    );
                }
                navigation = navigation.child(numbers);
            }
            let mut field = div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(style::SPACE_M));
            field = field.child(
                style::HEADINGS[0]
                    .apply(div())
                    .id("question-title")
                    .test_support()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(question.header.clone()),
            );
            if let Some(source) = &form.request.source_label {
                const MAX_NAV_QUESTIONS: usize = 4;
                const MAX_NAV_SOURCE_CHARS: usize = 24;
                let inline = layout.compact
                    || count > MAX_NAV_QUESTIONS
                    || source.chars().count() > MAX_NAV_SOURCE_CHARS
                    || source.contains('\n');
                let source = style::SECONDARY
                    .apply(div())
                    .text_color(t.text.secondary)
                    .min_w_0()
                    .child(format!("Asked by {source}"));
                if inline {
                    field = field.child(source);
                } else {
                    navigation = navigation.child(div().flex_1()).child(source);
                }
            }
            if question.header != question.question {
                field = field.child(style::READING.apply(div()).child(question.question.clone()));
            }
            field = field.child(
                style::SECONDARY
                    .apply(div())
                    .text_color(t.text.secondary)
                    .child(form.constraints()),
            );
            fields = fields.child(field);
            let multiple = matches!(question.kind, QuestionPromptKind::MultiSelect { .. });
            let has_details = question.has_details();
            let preview = form.preview(index);
            let mut choices = div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(style::SPACE_M))
                .min_w_0();
            for (option_index, option) in question.options.iter().enumerate() {
                let label = div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .min_w_0()
                    .flex_1()
                    .gap(px(style::SPACE_XS))
                    .child(
                        style::CHROME
                            .apply(div())
                            .font_weight(FontWeight::MEDIUM)
                            .child(option.label.clone()),
                    )
                    .child(
                        style::SECONDARY
                            .apply(div())
                            .text_color(t.text.secondary)
                            .child(option.description.clone()),
                    );
                let checked = !answer.skip
                    && answer.selected.contains(&option_index)
                    && (multiple || !answer.other);
                let request_id = form.request.id.clone();
                let on_change = cx.listener(move |this, value: &bool, _: &mut Window, cx| {
                    this.controller.update(cx, |this, cx| {
                        if let Some(form) = active_question_mut(this, slot_id, turn, &request_id)
                            && form.choose(index, option_index, *value)
                        {
                            cx.notify();
                        }
                    })
                });
                let key = option_key(index, option_index);
                let choice = if multiple {
                    Checkbox::new(("question-option", key))
                        .checked(checked)
                        .disabled(pending)
                        .w_full()
                        .py(px(style::SPACE_XS))
                        .accessibility_label(option.label.clone())
                        .child(label)
                        .on_change(on_change)
                        .into_any_element()
                } else {
                    Radio::new(("question-option", key))
                        .checked(checked)
                        .disabled(pending)
                        .w_full()
                        .py(px(style::SPACE_XS))
                        .accessibility_label(option.label.clone())
                        .child(label)
                        .on_change(on_change)
                        .into_any_element()
                };
                if has_details {
                    let mut row = div()
                        .flex()
                        .items_center()
                        .gap(px(style::SPACE_XS))
                        .flex_shrink_0()
                        .child(div().flex_1().min_w_0().child(choice));
                    if option.detail.is_some() {
                        let request_id = form.request.id.clone();
                        row = row.child(
                            Button::new(("question-preview-option", key))
                                .ghost()
                                .small()
                                .flex_shrink_0()
                                .label(if preview == Some(option_index) {
                                    "Previewing"
                                } else {
                                    "Preview"
                                })
                                .accessibility_label(format!("Preview {}", option.label))
                                .disabled(pending)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.compact {
                                        this.question_ui.fields.scroll_to_item(2);
                                    }
                                    this.controller.update(cx, |this, cx| {
                                        if let Some(form) =
                                            active_question_mut(this, slot_id, turn, &request_id)
                                            && form.set_preview(index, option_index)
                                        {
                                            cx.notify();
                                        }
                                    });
                                })),
                        );
                    }
                    choices = choices.child(row);
                } else {
                    choices = choices.child(choice);
                }
                if let Some(draft) = form.choice_note_draft(index, option_index) {
                    let target = ChoiceNoteTarget {
                        slot: slot_id,
                        turn,
                        request_id: form.request.id.clone(),
                        prompt: index,
                        option: option_index,
                    };
                    let inline = div().flex().flex_col().items_start().pl(px(24.));
                    choices = choices.child(
                        if let Some(editor) = &self.question_ui.note_editor
                            && editor.target == target
                        {
                            inline.child(
                                Textarea::new(&editor.input)
                                    .small()
                                    .w_full()
                                    .aria_label("Choice note")
                                    .accessibility_id("choice-note-input")
                                    .disabled(pending),
                            )
                        } else {
                            inline
                                .when(!draft.trim().is_empty(), |row| {
                                    row.child(
                                        style::SECONDARY
                                            .apply(div())
                                            .text_color(t.text.secondary)
                                            .child(draft.to_owned()),
                                    )
                                })
                                .child(
                                    Button::new(("question-note", index))
                                        .ghost()
                                        .small()
                                        .label(if draft.trim().is_empty() {
                                            "Add note"
                                        } else {
                                            "Edit note"
                                        })
                                        .disabled(pending)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_choice_note(target.clone(), window, cx)
                                        })),
                                )
                        },
                    );
                }
            }
            if allows_other(question) {
                let request = form.request.id.clone();
                let change = cx.listener(move |this, value: &bool, window, cx| {
                    let changed = this.controller.update(cx, |c, cx| {
                        let changed = active_question_mut(c, slot_id, turn, &request)
                            .is_some_and(|form| form.set_other(index, *value));
                        if changed {
                            cx.notify();
                        }
                        changed
                    });
                    if changed
                        && *value
                        && let Some(input) = this.question_ui.inputs.get(index)
                    {
                        input.update(cx, |input, cx| input.focus(window, cx));
                    }
                });
                let checked = !answer.skip && answer.other;
                let id = ("question-other", index);
                choices = if multiple {
                    choices.child(
                        Checkbox::new(id)
                            .label("Other")
                            .checked(checked)
                            .disabled(pending)
                            .on_change(change),
                    )
                } else {
                    choices.child(
                        Radio::new(id)
                            .label("Other")
                            .checked(checked)
                            .disabled(pending)
                            .on_change(change),
                    )
                };
            }
            if !answer.skip
                && (matches!(question.kind, QuestionPromptKind::Text { .. }) || answer.other)
                && let Some(input) = self.question_ui.inputs.get(index)
            {
                choices = choices.child(
                    Textarea::new(input)
                        .w_full()
                        .aria_label(question.header.clone())
                        .disabled(pending),
                );
            }
            if !question.required {
                let request = form.request.id.clone();
                choices = choices.child(
                    Checkbox::new(("question-skip", index))
                        .label("Skip this question")
                        .checked(answer.skip)
                        .disabled(pending)
                        .on_change(cx.listener(move |this, value, _, cx| {
                            this.controller.update(cx, |c, cx| {
                                if let Some(form) = active_question_mut(c, slot_id, turn, &request)
                                    && form.set_skip(index, *value)
                                {
                                    cx.notify();
                                }
                            })
                        })),
                );
            }
            if has_details {
                let option = preview.and_then(|i| question.options.get(i));
                let pane = self.question_preview(
                    &layout,
                    index,
                    preview,
                    option.map(|o| o.label.as_str()),
                    cx,
                );
                fields = if layout.compact {
                    fields.child(choices.w_full()).child(pane)
                } else {
                    fields.child(
                        div()
                            .id(("question-master-detail", index))
                            .flex()
                            .flex_shrink_0()
                            .items_start()
                            .gap(px(style::SPACE_XL))
                            .child(choices.w(px(QuestionLayout::CHOICES_WIDTH)))
                            .child(pane),
                    )
                };
            } else {
                fields = fields.child(choices);
            }
        }
        let mut dialog = style::sheet(cx)
            .w_full()
            .max_w(px(style::COLUMN))
            .max_h(px(layout.max_height))
            .p(px(layout.spacing))
            .gap(px(layout.spacing))
            .track_focus(&self.question_focus)
            .child(navigation)
            .child(fields);
        if let Some(error) = &form.error {
            dialog = dialog.child(
                style::SECONDARY
                    .apply(div())
                    .flex_shrink_0()
                    .text_color(t.feedback.error)
                    .child(format!("Question {}: {error}", index + 1)),
            );
        }
        let action = |dismiss: bool| {
            let request = form.request.id.clone();
            move |this: &mut Self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>| {
                if this.shortcuts_open() || this.question_composing(window, cx) {
                    return;
                }
                this.controller.update(cx, |c, cx| {
                    if let Some(form) = active_question_mut(c, slot_id, turn, &request)
                        && form.page == page
                        && form.current == index
                    {
                        c.answer_question(dismiss, cx);
                    }
                });
            }
        };
        let label = form.primary_label();
        let mode = match slot.model.root.display_role() {
            zevria_foundation::ModelRole::Plan => zevria_foundation::SessionMode::Plan,
            _ => zevria_foundation::SessionMode::Build,
        };
        let answer_button = ActionButton::new("answer-question", ButtonRole::Mode(mode))
            .size(ButtonSize::Action)
            .label(label)
            .disabled(pending)
            .tooltip(format!("{label} {}", Shortcut::CONFIRM.label()))
            .on_click(cx.listener(action(false)));
        let cancelling = slot.cancelling;
        let request = form.request.id.clone();
        let mut buttons = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(px(style::SPACE_M))
            .child(
                Button::new("stop-question-turn")
                    .ghost()
                    .small()
                    .label(if cancelling { "Stopping" } else { "Stop" })
                    .tooltip(format!("Stop the current turn {}", Shortcut::STOP.label()))
                    .disabled(cancelling)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.controller.update(cx, |c, cx| {
                            if active_question_mut(c, slot_id, turn, &request).is_some() {
                                c.cancel(cx);
                            }
                        })
                    })),
            )
            .child(div().flex_1());
        if form.request.dismissible {
            buttons = buttons.child(
                Button::new("dismiss-question")
                    .small()
                    .ghost()
                    .label("Dismiss all")
                    .disabled(pending)
                    .on_click(cx.listener(action(true))),
            );
        }
        if index > 0 || reviewing {
            buttons = buttons.child(
                Button::new("previous-question")
                    .small()
                    .ghost()
                    .label("Previous")
                    .disabled(pending)
                    .on_click(cx.listener(jump(if reviewing { count - 1 } else { index - 1 }))),
            );
        }
        if !layout.compact {
            buttons = buttons.child(style::key_hint(Shortcut::CONFIRM, "", cx));
        }
        Some(
            div()
                .id("question-dialog")
                .test_support()
                .flex_shrink_0()
                .px(px(layout.inset_x))
                .py(px(layout.inset_y))
                .child(style::Measure::column().child(dialog.child(buttons.child(answer_button))))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn question_density_is_independent_of_stacked_details() {
    let short = QuestionLayout::compute(639., false, false);
    assert_eq!((short.spacing, short.preview_height), (8., 288.));
    assert_eq!(short.max_height, 639. * 0.70);
    let narrow = QuestionLayout::compute(640., false, true);
    assert_eq!((narrow.spacing, narrow.preview_height), (16., 208.));
    assert_eq!(narrow.max_height, 384.);
    assert_eq!(QuestionLayout::compute(640., true, false).max_height, 448.);
    assert_eq!(QuestionLayout::compute(480., true, true).max_height, 330.);
}
