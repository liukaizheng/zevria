// Matches buildUserInputRequest in the inspected @agentclientprotocol/codex-acp
// 1.13.1 package, including primary metadata, note metadata and the wire token.
fn codex_acp_1_13_1_elicitation_fixture() -> serde_json::Value {
    use serde_json::json;
    let mut properties = serde_json::Map::new();
    for index in 0..3 {
        let name = format!("question_{index}");
        properties.insert(
            name.clone(),
            json!({
                "type": "string", "title": format!("How broad should change {index} be?"),
                "description": format!("Scope {index}"),
                "_meta": {"codex": {"isOther": true, "isSecret": false}},
                "oneOf": [
                    {"const": "Focused", "title": "Focused", "description": "Keep it narrow."},
                    {"const": "Broad", "title": "Broad"},
                    {"const": "None of the above", "title": "None of the above",
                        "description": "Provide a different answer in the note field."}
                ]
            }),
        );
        properties.insert(
            format!("{name}_note"),
            json!({
                "type": "string", "title": "Additional answer or note",
                "_meta": {"codex": {"questionId": name, "role": "user_note", "isSecret": false}}
            }),
        );
    }
    json!({
        "mode": "form", "sessionId": "session-1", "toolCallId": "tool-1",
        "message": "Codex needs your input to continue.",
        "requestedSchema": {"type": "object", "properties": properties,
            "required": ["question_0", "question_1", "question_2"]},
        "_meta": {"codex": {"autoResolutionMs": null}}
    })
}

// agy 1.5.14 uses optional qN + qN_other properties without linkage metadata.
fn antigravity_acp_1_5_14_elicitation_fixture() -> serde_json::Value {
    use serde_json::json;
    json!({
        "mode": "form", "sessionId": "session-1",
        "message": "Antigravity needs your input to continue.",
        "requestedSchema": {"type": "object", "properties": {
            "q1": {"type": "string", "title": "Choose a scope", "oneOf": [
                {"const": "1", "title": "(Recommended) Focused"}, {"const": "2", "title": "Broad"}
            ]},
            "q1_other": {"type": "string", "title": "Other", "description": "Optional free-form answer to: Choose a scope"},
            "q2": {"type": "array", "title": "Choose targets", "items": {"anyOf": [
                {"const": "1", "title": "Core"}, {"const": "2", "title": "TUI"}
            ]}},
            "q2_other": {"type": "string", "title": "Other", "description": "Optional free-form answer to: Choose targets"},
            "q3": {"type": "string", "title": "Choose an output", "oneOf": [
                {"const": "1", "title": "Summary"}, {"const": "2", "title": "Full report"}
            ]},
            "q3_other": {"type": "string", "title": "Other", "description": "Optional free-form answer to: Choose an output"}
        }}
    })
}

#[test]
fn antigravity_1_5_14_folds_six_properties_and_round_trips_choice_notes_and_other() {
    use serde_json::json;
    let fixture = antigravity_acp_1_5_14_elicitation_fixture();
    assert_eq!(
        fixture["requestedSchema"]["properties"]
            .as_object()
            .unwrap()
            .len(),
        6
    );
    assert_eq!(
        elicitation_field_count(&elicitation_from_json(fixture.clone())),
        3
    );
    let converted = convert_fixture(fixture);
    assert_eq!(converted.fields.len(), 3);
    assert_eq!(converted.request.questions.len(), 3);
    for (index, (question, field)) in converted
        .request
        .questions
        .iter()
        .zip(&converted.fields)
        .enumerate()
    {
        assert_eq!(question.id, format!("q{}", index + 1));
        assert_eq!(field.property, question.id);
        assert!(!question.required && !field.required);
        let expected = if index == 1 {
            QuestionPromptKind::MultiSelect {
                min_selections: None,
                max_selections: None,
                allow_other: true,
            }
        } else {
            QuestionPromptKind::SingleSelect {
                allow_other: true,
                allow_note: true,
            }
        };
        assert_eq!(question.kind, expected);
    }
    let choice = |label: &str| Some(QuestionAnswerValue::String(label.into()));
    let targets = |labels: &[&str]| {
        Some(QuestionAnswerValue::Strings(
            labels.iter().map(|label| (*label).into()).collect(),
        ))
    };
    let exact_note = "  Only for the first release\r\n— café  ";
    for (answers, note, expected) in [
        (
            vec![choice("(Recommended) Focused"), None, None],
            None,
            json!({"q1": "1"}),
        ),
        (
            vec![
                choice("(Recommended) Focused"),
                targets(&["Core", "Custom target"]),
                None,
            ],
            Some(exact_note),
            json!({"q1": "1", "q1_other": exact_note, "q2": ["1"], "q2_other": "Custom target"}),
        ),
        (
            vec![choice("Custom scope"), targets(&["Custom target"]), None],
            None,
            json!({"q1_other": "Custom scope", "q2_other": "Custom target"}),
        ),
        (vec![None, None, None], None, json!({})),
    ] {
        let response = fixture_answers(&converted, answers.clone());
        let response = if let Some(note) = note {
            with_fixture_note(response, "q1", note)
        } else {
            response
        };
        let decision = converted.normalized_decision(&response).unwrap();
        assert_eq!(decision.answers.len(), 3);
        for (index, (decision, expected_answer)) in decision.answers.iter().zip(answers).enumerate()
        {
            assert_eq!(decision.question_id, format!("q{}", index + 1));
            assert_eq!(
                decision.note.as_deref(),
                if index == 0 { note } else { None }
            );
            assert_eq!(
                decision.answer,
                match expected_answer {
                    Some(QuestionAnswerValue::String(value)) =>
                        AgentUserDecisionValue::String { value },
                    Some(QuestionAnswerValue::Strings(values)) =>
                        AgentUserDecisionValue::Strings { values },
                    None => AgentUserDecisionValue::Skipped,
                }
            );
        }
        let wire = converted.accepted_content(response).unwrap();
        assert_eq!(serde_json::to_value(wire).unwrap(), expected);
    }
}

#[test]
fn antigravity_rejects_blank_custom_answers_and_notes_outside_predefined_single_choice() {
    let converted = convert_fixture(antigravity_acp_1_5_14_elicitation_fixture());
    let single = Some(QuestionAnswerValue::String("(Recommended) Focused".into()));
    let multi = Some(QuestionAnswerValue::Strings(vec!["Core".into()]));
    let single_other = Some(QuestionAnswerValue::String("Custom scope".into()));
    for (id, note, choices) in [
        ("q1", " \t", vec![single, None, None]),
        ("q1", "Note on Other", vec![single_other, None, None]),
        ("q1", "Note on Skip", vec![None, None, None]),
        ("q2", "Note on multi-select", vec![None, multi, None]),
    ] {
        let response = with_fixture_note(fixture_answers(&converted, choices), id, note);
        assert!(
            converted.normalized_decision(&response).is_err(),
            "{id}: {note}"
        );
        assert!(
            converted.accepted_content(response).is_err(),
            "{id}: {note}"
        );
    }
    for choices in [
        vec![Some(QuestionAnswerValue::String(" \n".into())), None, None],
        vec![
            None,
            Some(QuestionAnswerValue::Strings(vec![" \n".into()])),
            None,
        ],
    ] {
        let response = fixture_answers(&converted, choices);
        assert_eq!(
            converted.accepted_content(response).unwrap_err(),
            "the frontend returned a blank custom answer"
        );
    }
}

#[test]
fn antigravity_only_folds_exact_unmarked_optional_pairs_without_explicit_collisions() {
    use serde_json::json;
    let assert_visible = |fixture: serde_json::Value, companion: &str| {
        let field_count = elicitation_field_count(&elicitation_from_json(fixture.clone()));
        let converted = convert_fixture(fixture);
        assert_eq!(field_count, 4, "{companion}");
        assert_eq!(converted.fields.len(), field_count);
        assert!(
            converted
                .request
                .questions
                .iter()
                .any(|q| q.id == companion),
            "{companion}"
        );
    };
    for required in ["q1", "q1_other"] {
        let mut fixture = antigravity_acp_1_5_14_elicitation_fixture();
        fixture["requestedSchema"]["required"] = json!([required]);
        assert_visible(fixture, "q1_other");
    }
    for (key, value) in [
        ("title", json!("Other answer")),
        (
            "description",
            json!("Optional free-form answer to: Choose a scope "),
        ),
        ("minLength", json!(1)),
        ("default", json!("Custom scope")),
        ("_meta", json!({"provider": "other"})),
    ] {
        let mut fixture = antigravity_acp_1_5_14_elicitation_fixture();
        fixture["requestedSchema"]["properties"]["q1_other"][key] = value;
        assert_visible(fixture, "q1_other");
    }
    let mut fixture = antigravity_acp_1_5_14_elicitation_fixture();
    fixture["requestedSchema"]["properties"]["q1_other"]
        .as_object_mut()
        .unwrap()
        .remove("description");
    assert_visible(fixture, "q1_other");
    for primary in [
        json!({"type": "string", "title": "Choose a scope"}),
        json!({"type": "boolean", "title": "Choose a scope"}),
        json!({"type": "string", "title": "Choose a scope", "enum": ["Choice"], "_meta": {"provider": "other"}}),
    ] {
        let mut fixture = antigravity_acp_1_5_14_elicitation_fixture();
        fixture["requestedSchema"]["properties"]["q1"] = primary;
        assert_visible(fixture, "q1_other");
    }
    for name in ["q0", "q01", "q1x", "q1９", "scope"] {
        let mut fixture = antigravity_acp_1_5_14_elicitation_fixture();
        let props = fixture["requestedSchema"]["properties"]
            .as_object_mut()
            .unwrap();
        let primary = props.remove("q1").unwrap();
        let companion = props.remove("q1_other").unwrap();
        props.insert(name.into(), primary);
        let companion_name = format!("{name}_other");
        props.insert(companion_name.clone(), companion);
        assert_visible(fixture, &companion_name);
    }
    let mut fixture = antigravity_acp_1_5_14_elicitation_fixture();
    fixture["requestedSchema"]["properties"]["explicit"] = json!({"type": "string",
        "_meta": {"codex": {"isOtherAnswer": true, "questionId": "q1"}}
    });
    assert_visible(fixture, "q1_other");

    let mut fixture = antigravity_acp_1_5_14_elicitation_fixture();
    fixture["requestedSchema"]["properties"]["q1_other"]["_meta"] = json!({"isSecret": true});
    let error = convert_elicitation(
        &elicitation_from_json(fixture),
        Some("session-1"),
        "Antigravity CLI",
        QuestionRequestId::new("secret"),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        ElicitationConversionError::Decline { field_count: 4, .. }
    ));
    assert_eq!(error.reason(), "secret-marked elicitation is unsupported");
}

#[test]
fn required_selects_with_unrecognized_other_fields_keep_independent_answers() {
    use serde_json::json;
    let raw = json!({
        "mode": "form", "sessionId": "session-1", "toolCallId": "ask-question-1",
        "message": "Antigravity has questions before publishing a plan.",
        "requestedSchema": {"type": "object", "required": ["q1", "q2"], "properties": {
            "q1": {"type": "string", "title": "Choose a name", "oneOf": [
                {"const": "q1_a", "title": "A"}, {"const": "q1_b", "title": "B"}
            ]},
            "q1_other": {"type": "string", "title": "Other name"},
            "q2": {"type": "array", "title": "Choose targets", "items": {"anyOf": [
                {"const": "q2_a", "title": "Target A"}, {"const": "q2_b", "title": "Target B"}
            ]}},
            "q2_other": {"type": "string", "title": "Other targets"}
        }}
    });
    let request: agent_client_protocol::v1::schema::CreateElicitationRequest =
        serde_json::from_value(raw).unwrap();
    assert_eq!(elicitation_field_count(&request), 4);
    let converted = convert_elicitation(
        &request,
        Some("session-1"),
        "Antigravity CLI",
        QuestionRequestId::new("agy-question"),
    )
    .unwrap();
    let answers = converted
        .request
        .questions
        .iter()
        .map(|question| {
            let (required, answer) = match question.id.as_str() {
                "q1" => {
                    assert_eq!(
                        question.kind,
                        QuestionPromptKind::SingleSelect {
                            allow_other: false,
                            allow_note: false
                        }
                    );
                    (true, Some(QuestionAnswerValue::String("B".into())))
                }
                "q2" => {
                    assert!(matches!(
                        question.kind,
                        QuestionPromptKind::MultiSelect { .. }
                    ));
                    (
                        true,
                        Some(QuestionAnswerValue::Strings(vec![
                            "Target A".into(),
                            "Target B".into(),
                        ])),
                    )
                }
                "q1_other" => (false, None),
                "q2_other" => (
                    false,
                    Some(QuestionAnswerValue::String("Custom targets".into())),
                ),
                id => panic!("unexpected question {id}"),
            };
            assert_eq!(question.required, required);
            answer
        })
        .collect();
    let response = fixture_answers(&converted, answers);
    let decision = converted.normalized_decision(&response).unwrap();
    assert_eq!(decision.answers.len(), 4);
    assert_eq!(
        serde_json::to_value(converted.accepted_content(response).unwrap()).unwrap(),
        json!({"q1": "q1_b", "q2": ["q2_a", "q2_b"], "q2_other": "Custom targets"})
    );
}

#[test]
fn codex_1_13_1_six_properties_become_three_required_questions_and_round_trip() {
    use serde_json::json;
    let fixture = codex_acp_1_13_1_elicitation_fixture();
    assert_eq!(
        fixture["requestedSchema"]["properties"]
            .as_object()
            .unwrap()
            .len(),
        6
    );
    assert_eq!(
        elicitation_field_count(&elicitation_from_json(fixture.clone())),
        3
    );
    let converted = convert_fixture(fixture);
    assert_eq!(converted.request.questions.len(), 3);
    assert_eq!(converted.fields.len(), 3);
    for (index, (question, field)) in converted
        .request
        .questions
        .iter()
        .zip(&converted.fields)
        .enumerate()
    {
        assert_eq!(question.id, format!("question_{index}"));
        assert_eq!(field.property, question.id);
        assert!(question.required && field.required);
        assert_eq!(
            question.kind,
            QuestionPromptKind::SingleSelect {
                allow_other: true,
                allow_note: true
            }
        );
        assert_eq!(
            question
                .options
                .iter()
                .map(|option| option.label.as_str())
                .collect::<Vec<_>>(),
            ["Focused", "Broad"]
        );
        assert_eq!(question.options[0].description, "Keep it narrow.");
        let ElicitationFieldKind::Single {
            values,
            companion: Some(companion),
        } = &field.kind
        else {
            panic!("expected a token-bearing single-select companion");
        };
        assert_eq!(values.len(), 2);
        assert_eq!(companion.property, format!("question_{index}_note"));
        assert_eq!(companion.other_value.as_deref(), Some("None of the above"));
    }
    let note = "  Only for the first release\r\n— café  ";
    for (answers, choice_note, expected) in [
        (
            ["Focused", "Broad", "Focused"],
            None,
            json!({"question_0": "Focused", "question_1": "Broad", "question_2": "Focused"}),
        ),
        (
            ["Focused", "Broad", "Focused"],
            Some(note),
            json!({"question_0": "Focused", "question_0_note": note, "question_1": "Broad", "question_2": "Focused"}),
        ),
        (
            ["Focused", "  Custom\r\nscope — café  ", "Broad"],
            None,
            json!({
                "question_0": "Focused", "question_1": "None of the above",
                "question_1_note": "  Custom\r\nscope — café  ", "question_2": "Broad"
            }),
        ),
        (
            ["Custom zero", "Custom one", "Custom two"],
            None,
            json!({
                "question_0": "None of the above", "question_0_note": "Custom zero",
                "question_1": "None of the above", "question_1_note": "Custom one",
                "question_2": "None of the above", "question_2_note": "Custom two"
            }),
        ),
    ] {
        let mut response = fixture_answers(
            &converted,
            answers
                .iter()
                .map(|answer| Some(QuestionAnswerValue::String((*answer).into())))
                .collect(),
        );
        if let Some(note) = choice_note {
            response = with_fixture_note(response, "question_0", note);
        }
        // Correlate by property ID, not the frontend's response order.
        if let QuestionResponse::Answered { answers } = &mut response {
            answers.reverse();
        }
        let decision = converted.normalized_decision(&response).unwrap();
        assert_eq!(decision.request_id, converted.request.id);
        assert_eq!(decision.answers.len(), 3);
        for (index, answer) in decision.answers.iter().enumerate() {
            assert_eq!(answer.question_id, format!("question_{index}"));
            assert_eq!(
                answer.decision_id,
                AgentUserDecisionId::from_question(&converted.request.id, &answer.question_id)
            );
            assert_eq!(
                answer.answer,
                AgentUserDecisionValue::String {
                    value: answers[index].into()
                }
            );
            assert_eq!(
                answer.note.as_deref(),
                if index == 0 { choice_note } else { None }
            );
        }
        assert_eq!(
            serde_json::to_value(converted.accepted_content(response).unwrap()).unwrap(),
            expected
        );
    }
    for invalid in [
        None,
        Some(QuestionAnswerValue::String(" \n".into())),
        Some(QuestionAnswerValue::Strings(vec!["Focused".into()])),
    ] {
        assert!(
            converted
                .accepted_content(fixture_answers(
                    &converted,
                    vec![
                        invalid,
                        Some(QuestionAnswerValue::String("Focused".into())),
                        Some(QuestionAnswerValue::String("Broad".into()))
                    ]
                ))
                .is_err()
        );
    }
    assert!(
        converted
            .accepted_content(QuestionResponse::Dismissed)
            .is_err()
    );
    assert!(
        converted
            .normalized_decision(&QuestionResponse::Dismissed)
            .is_err()
    );
}

#[test]
fn codex_note_links_follow_question_ids_even_when_property_names_collide() {
    use serde_json::json;
    let mut fixture = codex_acp_1_13_1_elicitation_fixture();
    let properties = fixture["requestedSchema"]["properties"]
        .as_object_mut()
        .unwrap();
    let note = properties.remove("question_0_note").unwrap();
    properties.insert("question_0_note1".into(), note);
    let primary = properties.remove("question_1").unwrap();
    properties.insert("question_0_note".into(), primary);
    let mut note = properties.remove("question_1_note").unwrap();
    note["_meta"]["codex"]["questionId"] = json!("question_0_note");
    properties.insert("question_0_note_note".into(), note);
    // Even a name unrelated to its primary must use explicit metadata linkage.
    let note = properties.remove("question_2_note").unwrap();
    properties.insert("unrelated_property".into(), note);
    fixture["requestedSchema"]["required"] = json!(["question_0", "question_0_note", "question_2"]);
    assert_eq!(
        elicitation_field_count(&elicitation_from_json(fixture.clone())),
        3
    );
    let converted = convert_fixture(fixture);
    assert_eq!(converted.fields.len(), 3);
    assert_eq!(
        converted
            .request
            .questions
            .iter()
            .map(|question| question.id.as_str())
            .collect::<Vec<_>>(),
        ["question_0", "question_0_note", "question_2"]
    );
    let response = fixture_answers(
        &converted,
        ["Custom zero", "Broad", "Custom two"]
            .into_iter()
            .map(|answer| Some(QuestionAnswerValue::String(answer.into())))
            .collect(),
    );
    assert_eq!(
        serde_json::to_value(converted.accepted_content(response).unwrap()).unwrap(),
        json!({
            "question_0": "None of the above", "question_0_note1": "Custom zero",
            "question_0_note": "Broad", "question_2": "None of the above", "unrelated_property": "Custom two"
        })
    );
}

#[test]
fn codex_unmarked_and_unknown_role_notes_remain_real_optional_text_questions() {
    use serde_json::json;
    for marker in [
        json!({}),
        json!({"codex": {"questionId": "question_0"}}),
        json!({"codex": {"questionId": "question_0", "role": "future_role"}}),
        json!({"codex": {"questionId": "question_0", "role": "future_role", "isOtherAnswer": true}}),
    ] {
        let mut fixture = codex_acp_1_13_1_elicitation_fixture();
        fixture["requestedSchema"]["properties"]["question_0_note"]["_meta"] = marker;
        assert_eq!(
            elicitation_field_count(&elicitation_from_json(fixture.clone())),
            4
        );
        let converted = convert_fixture(fixture);
        assert_eq!(converted.request.questions.len(), 4);
        assert_eq!(converted.fields.len(), 4);
        let note = &converted.request.questions[1];
        assert_eq!(note.id, "question_0_note");
        assert_eq!(note.header, "Additional answer or note");
        assert!(!note.required);
        assert_eq!(
            note.kind,
            QuestionPromptKind::Text {
                min_length: None,
                max_length: None
            }
        );
        assert_eq!(
            converted.request.questions[0].kind,
            QuestionPromptKind::SingleSelect {
                allow_other: false,
                allow_note: false
            }
        );
        let response = fixture_answers(
            &converted,
            vec![
                Some(QuestionAnswerValue::String("Focused".into())),
                None,
                Some(QuestionAnswerValue::String("Broad".into())),
                Some(QuestionAnswerValue::String("Focused".into())),
            ],
        );
        assert_eq!(
            converted.normalized_decision(&response).unwrap().answers[1].answer,
            AgentUserDecisionValue::Skipped
        );
        assert_eq!(
            serde_json::to_value(converted.accepted_content(response).unwrap()).unwrap(),
            json!({"question_0": "Focused", "question_1": "Broad", "question_2": "Focused"})
        );
    }
    let mut fixture = codex_acp_1_13_1_elicitation_fixture();
    fixture["requestedSchema"]["required"] = json!(["question_1", "question_2"]);
    let converted = convert_fixture(fixture);
    assert!(!converted.request.questions[0].required);
    assert!(!converted.fields[0].required);
    let response = fixture_answers(
        &converted,
        vec![
            None,
            Some(QuestionAnswerValue::String("Broad".into())),
            Some(QuestionAnswerValue::String("Focused".into())),
        ],
    );
    assert_eq!(
        serde_json::to_value(converted.accepted_content(response).unwrap()).unwrap(),
        json!({"question_1": "Broad", "question_2": "Focused"})
    );
}

#[test]
fn codex_recognized_malformed_note_companions_are_declined_not_partially_folded() {
    use serde_json::json;
    for question_id in [
        None,
        Some(json!(0)),
        Some(json!(" ")),
        Some(json!("missing")),
        Some(json!("question_0_note")),
        Some(json!("question_1")),
        Some(json!("question_1_note")),
    ] {
        let mut fixture = codex_acp_1_13_1_elicitation_fixture();
        let meta = fixture["requestedSchema"]["properties"]["question_0_note"]["_meta"]["codex"]
            .as_object_mut()
            .unwrap();
        meta.remove("questionId");
        if let Some(question_id) = question_id {
            meta.insert("questionId".into(), question_id);
        }
        assert_native_declined(fixture);
    }
    let mut duplicate = codex_acp_1_13_1_elicitation_fixture();
    duplicate["requestedSchema"]["properties"]["duplicate_note"] =
        duplicate["requestedSchema"]["properties"]["question_0_note"].clone();
    assert_native_declined(duplicate);
    for (key, value) in [
        ("type", json!("boolean")),
        ("type", json!("integer")),
        ("pattern", json!(".*")),
        ("format", json!("email")),
        ("minLength", json!(0)),
        ("maxLength", json!(80)),
        ("enum", json!(["custom"])),
        ("oneOf", json!([{"const": "custom", "title": "Custom"}])),
    ] {
        let mut fixture = codex_acp_1_13_1_elicitation_fixture();
        fixture["requestedSchema"]["properties"]["question_0_note"][key] = value;
        assert_native_declined(fixture);
    }
    let mut required_note = codex_acp_1_13_1_elicitation_fixture();
    required_note["requestedSchema"]["required"]
        .as_array_mut()
        .unwrap()
        .push(json!("question_0_note"));
    assert_native_declined(required_note);
    for meta in [
        json!({}),
        json!({"codex": {}}),
        json!({"codex": {"isOther": false}}),
        json!({"codex": {"isOther": "true"}}),
    ] {
        let mut fixture = codex_acp_1_13_1_elicitation_fixture();
        fixture["requestedSchema"]["properties"]["question_0"]["_meta"] = meta;
        assert_native_declined(fixture);
    }
    let mut contradictory = codex_acp_1_13_1_elicitation_fixture();
    contradictory["requestedSchema"]["properties"]["question_0_note"]["_meta"]["codex"]["isOtherAnswer"] =
        json!(false);
    assert_native_declined(contradictory);
    // An earlier namespace must not mask malformed Codex linkage/primary metadata.
    for marker in [
        json!({"isOtherAnswer": true, "questionId": "question_0", "otherValue": "None of the above"}),
        json!({"isOtherAnswer": true, "questionId": "question_1", "otherValue": "None of the above"}),
    ] {
        let mut fixture = codex_acp_1_13_1_elicitation_fixture();
        fixture["requestedSchema"]["properties"]["question_0_note"]["_meta"]["zevria"] = marker;
        fixture["requestedSchema"]["properties"]["question_0"]["_meta"]["codex"]["isOther"] =
            json!(false);
        assert_native_declined(fixture);
    }
    for mut primary in [
        json!({"type": "string"}),
        json!({"type": "boolean"}),
        json!({"type": "array", "items": {"type": "string", "enum": ["Focused", "None of the above"]}}),
    ] {
        let mut fixture = codex_acp_1_13_1_elicitation_fixture();
        primary["_meta"] = json!({"codex": {"isOther": true}});
        fixture["requestedSchema"]["properties"]["question_0"] = primary;
        assert_native_declined(fixture);
    }
    for choices in [
        json!([]),
        json!(["Focused"]),
        json!(["None of the above"]),
        json!(["Focused", "None of the above", "None of the above"]),
        json!(["Focused", "Focused", "None of the above"]),
    ] {
        let mut fixture = codex_acp_1_13_1_elicitation_fixture();
        fixture["requestedSchema"]["properties"]["question_0"]["oneOf"] = serde_json::Value::Array(
            choices
                .as_array()
                .unwrap()
                .iter()
                .map(|value| json!({"const": value, "title": value}))
                .collect(),
        );
        assert_native_declined(fixture);
    }
    for path in [
        "",
        "/requestedSchema",
        "/requestedSchema/properties/question_0",
        "/requestedSchema/properties/question_0_note",
    ] {
        let mut fixture = codex_acp_1_13_1_elicitation_fixture();
        fixture.pointer_mut(path).unwrap()["_meta"]["codex"]["isSecret"] = json!(true);
        let error = convert_elicitation(
            &elicitation_from_json(fixture),
            Some("session-1"),
            "Any worker label",
            QuestionRequestId::new("secret"),
        )
        .unwrap_err();
        assert!(matches!(error, ElicitationConversionError::Decline { .. }));
        assert_eq!(error.field_count(), 3);
    }
}

#[test]
fn elicitation_display_normalizes_before_fallbacks_and_label_disambiguation() {
    let fixture = serde_json::json!({
        "mode": "form", "sessionId": "session-1", "message": "Form\r\nmessage\r",
        "requestedSchema": {"type": "object", "properties": {
            "a\rid": {"type": "string", "title": "\r", "description": "\r\n",
                "oneOf": [
                    {"const": "exact\r\nwire", "title": "Same\r", "description": "Line\r\ntwo\r"},
                    {"const": "other-wire", "title": "Sa\rme"},
                    {"const": "fallback\rvalue", "title": "\r"},
                    {"const": "reserved", "title": "O\rther"},
                    {"const": "\r", "title": "\r"}
                ], "default": "exact\r\nwire"},
            "b": {"type": "array", "title": "Header\r\nnext\r", "description": "Question\r\nnext\r",
                "items": {"anyOf": [
                    {"const": "one\r", "title": "S\rkip", "description": "a\r\nb\r"},
                    {"const": "two", "title": "Skip"},
                    {"const": "fallback\r\nvalue", "title": "\r"}
                ]}, "default": ["one\r", "fallback\r\nvalue"]},
            "c": {"type": "string", "enum": ["A\r", "A", "O\rther", "\r"], "default": "A"},
            "d": {"type": "array", "items": {"type": "string", "enum": ["B\r", "B", "S\rkip"]}, "default": ["B", "S\rkip"]},
            "e": {"type": "string", "default": "text\r\ndefault", "minLength": 1}
        }}
    });
    let converted = convert_fixture(fixture);
    let prompts = &converted.request.questions;
    assert_eq!(prompts[0].id, "a\rid", "protocol ID remains exact");
    assert_eq!(prompts[0].header, "aid");
    assert_eq!(prompts[0].question, "Form\nmessage");
    assert_eq!(prompts[1].header, "Header\nnext");
    assert_eq!(prompts[1].question, "Question\nnext");
    for prompt in prompts {
        assert!(!prompt.header.contains('\r'));
        assert!(!prompt.question.contains('\r'));
        assert!(
            prompt
                .options
                .iter()
                .all(|option| !option.label.contains('\r') && !option.description.contains('\r'))
        );
    }
    let labels = |index: usize| {
        prompts[index]
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        labels(0),
        [
            "Same",
            "Same (option)",
            "fallbackvalue",
            "Other (option)",
            "Option"
        ]
    );
    assert_eq!(
        labels(1),
        ["Skip (option)", "Skip (option 3)", "fallback\nvalue"]
    );
    assert_eq!(labels(2), ["A", "A (option)", "Other (option)", "Option"]);
    assert_eq!(labels(3), ["B", "B (option)", "Skip (option)"]);
    assert_eq!(prompts[0].options[0].description, "Line\ntwo");
    assert_eq!(prompts[1].options[0].description, "a\nb");
    assert_eq!(
        prompts[2].default,
        Some(QuestionAnswerValue::String("A (option)".into()))
    );
    assert_eq!(
        prompts[4].default,
        Some(QuestionAnswerValue::String("text\r\ndefault".into()))
    );
    let response = fixture_answers(
        &converted,
        prompts.iter().map(|p| p.default.clone()).collect(),
    );
    let decision = converted.normalized_decision(&response).unwrap();
    assert_eq!(decision.answers[0].question_id, "a\rid");
    assert_eq!(decision.answers[0].header, "aid");
    assert_eq!(
        decision.answers[0].answer,
        AgentUserDecisionValue::String {
            value: "Same".into()
        }
    );
    assert_eq!(
        decision.answers[4].answer,
        AgentUserDecisionValue::String {
            value: "text\r\ndefault".into()
        }
    );
    let wire = converted.accepted_content(response).unwrap();
    assert_eq!(
        serde_json::to_value(wire).unwrap(),
        serde_json::json!({
            "a\rid": "exact\r\nwire", "b": ["one\r", "fallback\r\nvalue"], "c": "A", "d": ["B", "S\rkip"], "e": "text\r\ndefault"
        })
    );
    let blank_message = convert_fixture(serde_json::json!({
        "mode": "form", "sessionId": "session-1", "message": "\r\n",
        "requestedSchema": {"type": "object", "properties": {"fallback\rid": {"type": "boolean", "title": "\r", "description": "\r"}}}
    }));
    assert_eq!(blank_message.request.questions[0].question, "fallbackid");
}

#[test]
fn elicitation_restores_option_previews_without_changing_wire_values() {
    use serde_json::json;
    let detail = "Try this:\r\n\r\n```rust\r\nfn run() {}\r\n```";
    let options = json!([
        {"const": "option_0", "title": "Core", "description": format!("Core crate\n\n{detail}"),
            "_meta": {"zevria": {"description": "Core crate", "detail": detail}}},
        {"const": "option_1", "title": "TUI", "description": "Original description",
            "_meta": {"zevria": {"description": "Ignore this", "detail": 42}}},
        {"const": "option_2", "title": "Desktop", "description": "Desktop crate"}
    ]);
    let converted = convert_fixture(json!({
        "mode": "form", "sessionId": "session-1", "message": "Choose crates",
        "requestedSchema": {"type": "object", "properties": {
            "a": {"type": "string", "oneOf": options},
            "b": {"type": "array", "minItems": 1, "items": {"anyOf": options}}
        }}
    }));
    for prompt in &converted.request.questions {
        assert_eq!(prompt.options[0].description, "Core crate");
        assert_eq!(
            prompt.options[0].detail.as_deref(),
            Some("Try this:\n\n```rust\nfn run() {}\n```")
        );
        assert_eq!(prompt.options[1].description, "Original description");
        assert!(prompt.options[1].detail.is_none());
        assert_eq!(prompt.options[2].description, "Desktop crate");
        assert!(prompt.options[2].detail.is_none());
    }
    assert!(converted.request.has_details());
    let response = fixture_answers(
        &converted,
        vec![
            Some("Core".to_string().into()),
            Some(vec!["Core".to_string(), "TUI".to_string()].into()),
        ],
    );
    let wire = converted.accepted_content(response).unwrap();
    assert_eq!(
        serde_json::to_value(wire).unwrap(),
        json!({"a": "option_0", "b": ["option_0", "option_1"]})
    );
}

#[test]
fn elicitation_normalization_preserves_validation_companions_skip_and_custom_answers() {
    let mut fixture = native_elicitation_fixture();
    fixture["requestedSchema"]["required"] = serde_json::json!(["question_1", "question_2"]);
    let properties = &mut fixture["requestedSchema"]["properties"];
    properties["question_1"]["oneOf"][2]["const"] = serde_json::json!("exact\rother\n");
    properties["question_1_other"]["_meta"]["zevria"]["otherValue"] =
        serde_json::json!("exact\rother\n");
    properties["question_2"]["oneOf"][0]["title"] = serde_json::json!("Focu\rsed");
    let converted = convert_fixture(fixture);
    assert!(!converted.request.questions[0].required);
    let response = fixture_answers(
        &converted,
        vec![
            None,
            Some(QuestionAnswerValue::String("my\r\ncustom\ranswer".into())),
            Some(QuestionAnswerValue::String("Focused".into())),
        ],
    );
    let decision = converted.normalized_decision(&response).unwrap();
    assert_eq!(decision.answers[0].answer, AgentUserDecisionValue::Skipped);
    assert_eq!(
        decision.answers[1].answer,
        AgentUserDecisionValue::String {
            value: "my\r\ncustom\ranswer".into()
        }
    );
    assert_eq!(
        serde_json::to_value(converted.accepted_content(response).unwrap()).unwrap(),
        serde_json::json!({
            "question_1": "exact\rother\n", "question_1_other": "my\r\ncustom\ranswer", "question_2": "option_0"
        })
    );
    // Validation must measure original constants, not the shorter display copy.
    for property in [
        serde_json::json!({"type": "string", "enum": ["x\r"], "maxLength": 1}),
        serde_json::json!({"type": "string", "default": "x\r", "maxLength": 1}),
        serde_json::json!({"type": "string", "enum": ["x\r"], "default": "x"}),
    ] {
        assert_native_declined(serde_json::json!({
            "mode": "form", "sessionId": "session-1", "message": "Validate exact inputs",
            "requestedSchema": {"type": "object", "properties": {"q": property}}
        }));
    }
}
