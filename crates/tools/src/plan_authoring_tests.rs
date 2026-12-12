use super::*;
use rig_agent::tool::{Tool, ToolContext};
use zevria_foundation::{ToolContextRuntimeExt, ToolResultDetail, TurnId};
use zevria_workflow::{
    DirectWorkerPlan, PlanCandidate, PlanDraft, PlanEdit, PlanId, PlanRecord, PlanVersion,
    PlanWorkflowState, apply_plan_record,
};

fn markdown() -> String {
    "# Draft\n\n## Goal\nShip.\n\n## Decisions\nRust.\n\n## Implementation\nBuild.\n\n## Validation\nTest.\n\n## Risks\nNone.".into()
}
fn scoped(state: &PlanWorkflowState) -> ToolContext {
    let mut context = ToolContext::new();
    context.insert_scope(state.draft_scope(TurnId::new(1)).unwrap());
    context
}
fn initial() -> PlanWorkflowState {
    apply_plan_record(
        PlanWorkflowState::Idle,
        &PlanRecord::Started { id: PlanId::new() },
    )
    .unwrap()
}
#[tokio::test]
async fn lifecycle_and_scope_contract() {
    let create = CreatePlanTool::new(usize::MAX);
    let update = UpdatePlanTool::new(usize::MAX);
    let submit = SubmitPlanTool::new(usize::MAX);
    let args = CreatePlanArgs {
        markdown: markdown(),
        replace: false,
    };
    let body_edit = PlanEdit::Replace {
        old_string: "Ship.".into(),
        new_string: "Ship drafts.".into(),
        replace_all: false,
    };
    let updated_title = "This Plan keeps the full title  after an edit";
    let new_heading = format!("# {updated_title}");
    let edits = UpdatePlanArgs {
        edits: vec![
            body_edit.clone(),
            PlanEdit::Replace {
                old_string: "# Draft".into(),
                new_string: new_heading.clone(),
                replace_all: false,
            },
        ],
    };
    let mut unscoped = ToolContext::new();
    assert!(create.call(&mut unscoped, args.clone()).await.is_err());
    assert!(update.call(&mut unscoped, edits.clone()).await.is_err());
    assert!(
        ReadPlanTool
            .call(&mut unscoped, ReadPlanArgs {})
            .await
            .is_err()
    );
    assert!(submit.call(&mut unscoped, SubmitPlanArgs {}).await.is_err());
    let state = initial();
    let mut context = scoped(&state);
    assert!(update.call(&mut context, edits.clone()).await.is_err());
    let message = create.call(&mut context, args.clone()).await.unwrap();
    assert_eq!(
        message,
        format!(
            "Plan draft 1 for revision 1 saved ({} bytes). Submission check: ready to submit.",
            markdown().len()
        )
    );
    let draft = context.result::<PlanDraft>().unwrap().unwrap();
    assert_eq!(draft.markdown, markdown());
    assert_eq!(
        context
            .result::<ToolResultDetail>()
            .unwrap()
            .unwrap()
            .file_changes(),
        &[]
    );
    let state = apply_plan_record(state, &PlanRecord::DraftSaved { draft }).unwrap();
    let mut context = scoped(&state);
    assert!(create.call(&mut context, args.clone()).await.is_err());
    assert!(
        create
            .call(
                &mut context,
                CreatePlanArgs {
                    replace: true,
                    ..args
                }
            )
            .await
            .is_ok()
    );
    let mut context = scoped(&state);
    let error = update
        .call(
            &mut context,
            UpdatePlanArgs {
                edits: vec![
                    body_edit,
                    PlanEdit::Replace {
                        old_string: "# Draft".into(),
                        new_string: "# \t ".into(),
                        replace_all: false,
                    },
                ],
            },
        )
        .await
        .expect_err("a blank title must reject the entire edit batch");
    assert!(error.to_string().contains("title must not be blank"));
    assert!(context.result::<PlanDraft>().unwrap().is_none());
    assert!(context.result::<ToolResultDetail>().unwrap().is_none());
    assert_eq!(
        ReadPlanTool
            .call(&mut context, ReadPlanArgs {})
            .await
            .unwrap(),
        format!(
            "Plan draft 1 for revision 1 ({} bytes).\n{}",
            markdown().len(),
            markdown()
        )
    );
    let result = update.call(&mut context, edits).await.unwrap();
    assert!(result.starts_with("Plan draft 2 for revision 1 saved"));
    let detail = context.result::<ToolResultDetail>().unwrap().unwrap();
    let detail = detail.plan_draft().unwrap();
    assert_eq!(detail.sequence, Some(2));
    assert_eq!(detail.title, updated_title);
    assert!(
        matches!(&detail.change, Some(zevria_foundation::FileChange::Update { unified_diff, .. }) if unified_diff.contains("+Ship drafts."))
    );
    let draft = context.result::<PlanDraft>().unwrap().unwrap();
    let expected =
        markdown()
            .replacen("# Draft", &new_heading, 1)
            .replacen("Ship.", "Ship drafts.", 1);
    assert_eq!(draft.markdown, expected);
    let state = apply_plan_record(state, &PlanRecord::DraftSaved { draft }).unwrap();
    let mut context = scoped(&state);
    submit.call(&mut context, SubmitPlanArgs {}).await.unwrap();
    let candidate = context.result::<PlanCandidate>().unwrap().unwrap();
    assert_eq!(candidate.title(), updated_title);
    assert_eq!(candidate.markdown(), expected);
}
#[tokio::test]
async fn loose_worker_markdown_is_read_exactly_and_validated_only_on_edit_or_submit() {
    let source = "\r\nNo H1 — worker notes.  \r\n- Keep these bytes  ";
    let version = PlanVersion {
        id: PlanId::new(),
        revision: 1,
    };
    let artifact = DirectWorkerPlan::validate(source.into())
        .unwrap()
        .into_artifact(version, TurnId::new(1));
    let state = apply_plan_record(
        PlanWorkflowState::Published {
            artifact: artifact.clone(),
        },
        &PlanRecord::RevisionRequested { artifact },
    )
    .unwrap();
    let mut context = scoped(&state);
    let expected = format!(
        "Plan submitted revision 1 ({} bytes).\n{source}",
        source.len()
    );
    assert_eq!(
        ReadPlanTool
            .call(&mut context, ReadPlanArgs {})
            .await
            .unwrap(),
        expected
    );
    assert!(context.result::<ToolResultDetail>().unwrap().is_none());
    let submit = SubmitPlanTool::new(1024);
    assert!(
        submit
            .call(&mut context, SubmitPlanArgs {})
            .await
            .unwrap_err()
            .to_string()
            .contains("# <title>")
    );
    assert!(context.result::<PlanCandidate>().unwrap().is_none());
    let replace = |old: &str, new: &str| UpdatePlanArgs {
        edits: vec![PlanEdit::Replace {
            old_string: old.into(),
            new_string: new.into(),
            replace_all: false,
        }],
    };
    let update = UpdatePlanTool::new(1024);
    assert!(
        update
            .call(&mut context, replace("Keep", "Preserve"))
            .await
            .is_err()
    );
    assert!(context.result::<PlanDraft>().unwrap().is_none());
    assert_eq!(
        ReadPlanTool
            .call(&mut context, ReadPlanArgs {})
            .await
            .unwrap(),
        expected
    );

    let repaired = format!("# Repaired title{source}");
    update
        .call(&mut context, replace(source, &repaired))
        .await
        .unwrap();
    let draft = context.result::<PlanDraft>().unwrap().unwrap();
    assert_eq!(
        draft.target,
        PlanVersion {
            revision: 2,
            ..version
        }
    );
    assert_eq!(
        (draft.sequence, draft.markdown.as_str()),
        (1, repaired.as_str())
    );
    let state = apply_plan_record(state, &PlanRecord::DraftSaved { draft }).unwrap();
    let mut context = scoped(&state);
    let missing = submit
        .call(&mut context, SubmitPlanArgs {})
        .await
        .unwrap_err()
        .to_string();
    for section in ["Goal", "Decisions", "Implementation", "Validation", "Risks"] {
        assert!(missing.contains(section));
    }
    assert!(context.result::<PlanCandidate>().unwrap().is_none());

    let canonical = markdown().replace('\n', "\r\n") + "  \r\n";
    update
        .call(&mut context, replace(&repaired, &canonical))
        .await
        .unwrap();
    let draft = context.result::<PlanDraft>().unwrap().unwrap();
    let state = apply_plan_record(state, &PlanRecord::DraftSaved { draft }).unwrap();
    let mut context = scoped(&state);
    assert!(
        SubmitPlanTool::new(canonical.len() - 1)
            .call(&mut context, SubmitPlanArgs {})
            .await
            .is_err()
    );
    assert!(context.result::<PlanCandidate>().unwrap().is_none());
    submit.call(&mut context, SubmitPlanArgs {}).await.unwrap();
    assert_eq!(
        context
            .result::<PlanCandidate>()
            .unwrap()
            .unwrap()
            .markdown(),
        canonical
    );
}

#[tokio::test]
async fn incomplete_drafts_and_submission_checks() {
    let mut context = scoped(&initial());
    let text = "# Durable plan authoring workflow\n\n## Risks\n".to_owned();
    let message = CreatePlanTool::new(1000)
        .call(
            &mut context,
            CreatePlanArgs {
                markdown: text,
                replace: false,
            },
        )
        .await
        .unwrap();
    assert!(message.contains("Goal") && message.contains("Risks"));
    let draft = context.result::<PlanDraft>().unwrap().unwrap();
    let mut context = scoped(
        &apply_plan_record(
            initial_with_id(draft.target.id),
            &PlanRecord::DraftSaved { draft },
        )
        .unwrap(),
    );
    let error = SubmitPlanTool::new(1000)
        .call(&mut context, SubmitPlanArgs {})
        .await
        .unwrap_err();
    assert!(error.to_string().contains("update_plan"));
    assert!(context.result::<PlanCandidate>().unwrap().is_none());
    let mut context = scoped(&initial());
    assert!(
        CreatePlanTool::new(20)
            .call(
                &mut context,
                CreatePlanArgs {
                    markdown: markdown(),
                    replace: false
                }
            )
            .await
            .is_err()
    );
}
fn initial_with_id(id: PlanId) -> PlanWorkflowState {
    apply_plan_record(PlanWorkflowState::Idle, &PlanRecord::Started { id }).unwrap()
}
#[test]
fn strict_schemas_and_static_descriptions() {
    let create = CreatePlanTool::new(1234);
    let update = UpdatePlanTool::new(1234);
    let read = ReadPlanTool;
    let submit = SubmitPlanTool::new(1234);
    for schema in [
        create.parameters(),
        update.parameters(),
        read.parameters(),
        submit.parameters(),
    ] {
        assert_eq!(schema["additionalProperties"], false);
    }
    assert_eq!(
        create.parameters()["required"],
        serde_json::json!(["markdown", "replace"])
    );
    assert_eq!(
        update.parameters()["required"],
        serde_json::json!(["edits"])
    );
    assert_eq!(update.parameters()["properties"]["edits"]["minItems"], 1);
    assert_eq!(update.parameters()["properties"]["edits"]["maxItems"], 32);
    assert!(
        submit.parameters()["properties"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    for value in [
        serde_json::json!({"markdown":"legacy"}),
        serde_json::json!(null),
        serde_json::json!("text"),
    ] {
        assert!(
            serde_json::from_value::<SubmitPlanArgs>(value)
                .unwrap_err()
                .to_string()
                .contains("submit_plan submits the stored draft; change it with update_plan first")
        );
    }
    assert_eq!(
        create.description(),
        "Save the initial Plan draft in engine storage; it persists across turns, restarts and context compaction and is not submitted. `markdown` must begin with exactly `# <title>` (one line; nonblank title with no leading or trailing whitespace). Other sections may be incomplete; limit 1234 bytes. Prefer 3–8 words for the title. Fails when a draft or a submitted plan under revision already exists unless `replace` is true; prefer update_plan for changes."
    );
    assert_eq!(
        update.description(),
        "Revise the stored Plan working copy with 1–32 atomic, ordered edits. `replace` uses literal old_string/new_string matching: exactly one match unless replace_all is true; old_string must not be empty. `replace_section` replaces the body under one exact ATX heading line of level 2 or deeper, outside fenced code, up to the next heading of the same or higher level; the heading line is kept. Any failure changes nothing; identical results are errors. The result must begin with exactly `# <title>` (one line; nonblank title with no leading or trailing whitespace) and fit 1234 bytes; other sections may be incomplete. Prefer 3–8 words for the title. Call read_plan after a match failure to get the exact stored text."
    );
    assert_eq!(
        read.description(),
        "Return the exact stored Plan draft (or the submitted plan under revision) with its draft number."
    );
    let description = submit.description();
    assert!(description.starts_with("Submit the stored Plan draft unchanged; takes no arguments."));
    assert!(description.contains("1234 bytes"));
    assert!(
        description.contains(
            "`# <title>` (one line; nonblank title with no leading or trailing whitespace)"
        )
    );
    assert!(description.contains("Prefer 3–8 words for the title."));
    let schema = update.parameters();
    let variants = schema["$defs"]["PlanEdit"]["oneOf"].as_array().unwrap();
    assert_eq!(variants.len(), 2);
    for variant in variants {
        assert_eq!(variant["additionalProperties"], false);
    }
}
