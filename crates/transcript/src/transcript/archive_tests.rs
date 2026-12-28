use super::*;
use crate::SideChatFork;
use std::{fs, path::Path};
use zevria_foundation::{
    ModelProfileRef, ModelRole, ReasoningLevel, RequestBehavior, RequestMetadata, SessionMode,
    SideChatId, SideChatOrigin, message::Message,
};
use zevria_model::models::{ModelSelection, SessionModels};

fn root(workspace: &Path) -> Conversation {
    let writer = TranscriptWriter::allocate_with_id(&sessions_dir(workspace), "parent").unwrap();
    let mut root = Conversation::new(writer);
    let selection = ModelSelection::new(ModelProfileRef::new("p", "m"), ReasoningLevel::Medium);
    root.replace_session_models(SessionModels::new(selection.clone(), selection).unwrap())
        .unwrap();
    root.replace_session_mode(SessionMode::Build).unwrap();
    root.commit_anchored(
        None,
        vec![
            TranscriptItem::Message(Message::user("parent secret")),
            TranscriptItem::Message(Message::assistant("inherited")),
        ],
        None,
    )
    .unwrap();
    root
}
fn extend(root: &mut Conversation) {
    root.commit_anchored(
        None,
        vec![
            TranscriptItem::Message(Message::user("second secret")),
            TranscriptItem::Message(Message::assistant("second answer")),
            TranscriptItem::Error {
                error: "first generation".into(),
            },
        ],
        None,
    )
    .unwrap();
}
fn draft(workspace: &Path, root: &Conversation) -> Conversation {
    let fork = SideChatFork {
        origin: SideChatOrigin {
            version: 1,
            id: SideChatId::random(),
            parent_session_id: root.session_id().into(),
            title: "question".into(),
            forked_mode: SessionMode::Build,
            forked_model_role: ModelRole::Build,
            forked_profile: ModelProfileRef::new("p", "m"),
            forked_reasoning: ReasoningLevel::Medium,
            forked_service_tier: None,
            inherited_turn_count: root.replay().unwrap().instructions.fork_cursor().1,
            quoted_excerpt: None,
        },
        instructions: "frozen".into(),
        initial_tools: Default::default(),
        skills_enabled: false,
    };
    let bound = root.parent_prefix().unwrap().bind(&fork, None).unwrap();
    let mut side = Conversation::new(
        TranscriptWriter::allocate_with_id(
            &side_chats_dir(&workspace.canonicalize().unwrap(), root.session_id()),
            &fork.origin.id.to_string(),
        )
        .unwrap(),
    );
    side.install_fork(&bound).unwrap();
    assert!(std::ptr::eq(
        side.items().get(3).unwrap(),
        root.items().get(2).unwrap()
    ));
    assert!(side.parent_prefix().is_none());
    side
}
fn send(side: &mut Conversation, text: &str) -> anyhow::Result<()> {
    side.commit_anchored(None, question(text), None)
}
fn question(text: &str) -> Vec<TranscriptItem> {
    let request = RequestMetadata::new(RequestBehavior::SideChat);
    vec![
        TranscriptItem::RequestPrompt {
            message: Message::user(text),
            request: request.clone(),
            references: None,
        },
        TranscriptItem::RequestDirective(Box::new(
            zevria_instructions::RequestDirective::boundary(request),
        )),
    ]
}

#[test]
fn side_chat_prepared_edit_checks_raw_target_and_reopens_only_the_new_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let mut parent = root(dir.path());
    let mut side = draft(dir.path(), &parent);
    let mut sibling = draft(dir.path(), &parent);
    send(&mut sibling, "unrelated").unwrap();
    assert!(side.side_prompt_position(0).is_none());
    for answer in ["keep", "drop", "discard"] {
        send(&mut side, "duplicate").unwrap();
        side.push_completed(TranscriptItem::Message(Message::assistant(answer)))
            .unwrap();
    }
    let before = fs::read_to_string(side.path()).unwrap();
    let old = side.items().to_vec();
    let first = side.side_prompt_position(0).unwrap();
    let middle = side.side_prompt_position(1).unwrap();
    assert_eq!(middle, first + 3);
    assert!(side.side_prompt_position(3).is_none());
    let seed = load_report(side.path()).unwrap().side_seed().unwrap();
    replace(&mut parent).unwrap();
    let unchanged = [parent.path(), sibling.path()].map(|p| fs::read(p).unwrap());
    for index in [0, 3, first - 1, first + 1, first + 2, old.len(), usize::MAX] {
        assert!(
            side.commit_anchored(Some(index), question("bad"), None)
                .is_err()
        );
    }
    for invalid in [
        vec![],
        question("missing boundary")[..1].to_vec(),
        vec![
            question("bad")[0].clone(),
            question("mismatched")[1].clone(),
        ],
        [question("twice"), question("again")].concat(),
    ] {
        assert!(side.commit_anchored(Some(middle), invalid, None).is_err());
    }
    archive::FAIL.set("side_edit");
    assert!(
        side.commit_anchored(Some(middle), question("failed"), None)
            .is_err()
    );
    assert_eq!(archive::FAIL.get(), "");
    assert_eq!(fs::read_to_string(side.path()).unwrap(), before);
    assert_eq!(side.items(), old);
    side.commit_anchored(Some(middle), question("edited"), None)
        .unwrap();
    let after = fs::read_to_string(side.path()).unwrap();
    assert_eq!(before.lines().next(), after.lines().next());
    assert!(!after.contains("secret"));
    assert_eq!(side.items().range(..middle), old[..middle].to_vec());
    assert_eq!(side.replay().unwrap().instructions.side_prompt_count(), 2);
    assert_eq!(side.items(), seed.reopen(side.path()).unwrap().items());
    assert_eq!(
        side.model_input(),
        model_input(load_report(side.path()).unwrap().items())
    );
    side.commit_anchored(Some(first), question("new first"), None)
        .unwrap();
    send(&mut side, "continue").unwrap();
    assert_eq!(side.items(), load(side.path()).unwrap());
    assert_eq!(
        unchanged,
        [parent.path(), sibling.path()].map(|p| fs::read(p).unwrap())
    );
}

fn replace(root: &mut Conversation) -> anyhow::Result<()> {
    root.commit_anchored(
        Some(2),
        vec![TranscriptItem::Message(Message::user("new parent"))],
        None,
    )
}
fn snapshot(root: &Conversation) -> std::path::PathBuf {
    let header = disk::read(root.path()).unwrap();
    archive::snapshot_path(
        &archive::side_directory(root.path()).unwrap(),
        header.generation.unwrap(),
    )
    .unwrap()
}

#[test]
fn equivalent_root_paths_share_family_gate_and_rewrite_archive() {
    let dir = tempfile::tempdir().unwrap();
    // On case-insensitive volumes even the canonical spelling of the
    // sessions directory can differ from the registered namespace.
    fs::create_dir_all(sessions_dir(dir.path()).with_file_name("Sessions")).unwrap();
    let parent = root(dir.path());
    let path = parent.path().to_owned();
    let old_generation = snapshot(&parent);
    let mut side = draft(dir.path(), &parent);
    send(&mut side, "local").unwrap();
    drop(parent);

    let extra = path.parent().unwrap().join("existing-dir");
    fs::create_dir(&extra).unwrap();
    let alias = extra.join("..").join(path.file_name().unwrap());
    assert!(std::sync::Arc::ptr_eq(
        &archive::gate(&path).unwrap(),
        &archive::gate(&alias).unwrap()
    ));
    let (_, children) = load_family(&alias).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].items(), side.items());

    TranscriptWriter::append_to(alias)
        .unwrap()
        .rewrite(&[TranscriptItem::Message(Message::user("new root"))])
        .unwrap();
    assert_eq!(load(&old_generation).unwrap().len(), 4);
    assert_eq!(load(side.path()).unwrap(), side.items());
    assert_eq!(load_family(&path).unwrap().1[0].items(), side.items());
}

#[test]
fn one_maximal_archive_for_distinct_cuts_and_no_discarded_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut parent = root(dir.path());
    let path = snapshot(&parent);
    let mut short = draft(dir.path(), &parent);
    send(&mut short, "short local").unwrap();
    extend(&mut parent);
    let mut long = draft(dir.path(), &parent);
    send(&mut long, "long local").unwrap();
    assert!(!path.exists());
    let (_, family) = load_family(parent.path()).unwrap();
    assert!(std::ptr::eq(
        family[0].items().get(3).unwrap(),
        family[1].items().get(3).unwrap()
    ));
    for (side, len) in [(&short, 4), (&long, 7)] {
        let data = fs::read_to_string(side.path()).unwrap();
        assert!(!data.contains("secret"));
        assert_eq!(data.lines().count(), 2);
        let header: serde_json::Value = serde_json::from_str(data.lines().next().unwrap()).unwrap();
        assert_eq!(header["base"]["prefix_len"], len);
    }
    parent
        .push_completed(TranscriptItem::Message(Message::assistant(
            "unreferenced tail",
        )))
        .unwrap();
    replace(&mut parent).unwrap();
    assert_eq!(load(&path).unwrap().len(), 7);
    assert!(
        !fs::read_to_string(&path)
            .unwrap()
            .contains("unreferenced tail")
    );
    replace(&mut parent).unwrap();
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    let (_, family) = load_family(parent.path()).unwrap();
    for side in [&short, &long] {
        let report = family.iter().find(|r| r.path() == side.path()).unwrap();
        assert_eq!(side.items(), report.items());
        assert_eq!(side.model_input(), model_input(report.items()));
        assert_eq!(
            report.replay().instructions,
            crate::validate_session_replay(report.items())
                .unwrap()
                .instructions
        );
    }
    let original = fs::read(&path).unwrap();
    let root_bytes = fs::read(parent.path()).unwrap();
    for damage in [
        None,
        Some(original[..original.len() - 3].to_vec()),
        Some(root_bytes.clone()),
    ] {
        if let Some(damage) = damage {
            fs::write(&path, damage).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        assert!(load_family(parent.path()).is_err());
        assert!(load(short.path()).is_err());
        assert!(replace(&mut parent).is_err());
        assert_eq!(fs::read(parent.path()).unwrap(), root_bytes);
    }
}

#[test]
fn old_draft_extends_a_short_snapshot_and_never_publishes_on_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let mut parent = root(dir.path());
    let path = snapshot(&parent);
    let mut short = draft(dir.path(), &parent);
    extend(&mut parent);
    let mut long = draft(dir.path(), &parent);
    replace(&mut parent).unwrap();
    assert!(!path.exists());
    send(&mut short, "first").unwrap();
    let prior = fs::read_to_string(&path).unwrap();
    assert_eq!(load(&path).unwrap().len(), 4);
    fs::write(&path, prior.replace("parent secret", "conflict")).unwrap();
    assert!(send(&mut long, "blocked").is_err());
    assert!(!long.path().exists());
    fs::write(&path, prior).unwrap();
    send(&mut long, "second").unwrap();
    assert_eq!(load(&path).unwrap().len(), 7);
    assert_eq!(load(short.path()).unwrap(), short.items());
    assert_eq!(load(long.path()).unwrap(), long.items());
}

#[test]
fn failed_archive_does_not_replace_root_and_retries_keep_generation() {
    let dir = tempfile::tempdir().unwrap();
    let mut parent = root(dir.path());
    let path = snapshot(&parent);
    let mut side = draft(dir.path(), &parent);
    send(&mut side, "first").unwrap();
    let old = fs::read(parent.path()).unwrap();
    fs::write(path.parent().unwrap(), b"obstruction").unwrap();
    assert!(replace(&mut parent).is_err());
    assert_eq!(fs::read(parent.path()).unwrap(), old);
    fs::remove_file(path.parent().unwrap()).unwrap();
    replace(&mut parent).unwrap();
    assert!(path.exists());
    assert_eq!(load(side.path()).unwrap(), side.items());
}

#[test]
fn first_publications_racing_root_rewrite_never_dangle() {
    let dir = tempfile::tempdir().unwrap();
    let mut parent = root(dir.path());
    let mut a = draft(dir.path(), &parent);
    extend(&mut parent);
    let mut b = draft(dir.path(), &parent);
    let barrier = std::sync::Barrier::new(3);
    std::thread::scope(|s| {
        s.spawn(|| {
            barrier.wait();
            send(&mut a, "first").unwrap();
        });
        s.spawn(|| {
            barrier.wait();
            send(&mut b, "second").unwrap();
        });
        barrier.wait();
        replace(&mut parent).unwrap();
    });
    assert_eq!(load(a.path()).unwrap(), a.items());
    assert_eq!(load(b.path()).unwrap(), b.items());
}

#[cfg(feature = "test-support")]
#[test]
fn fork_and_first_send_do_not_load_clone_or_revalidate_parent() {
    let dir = tempfile::tempdir().unwrap();
    let mut parent = root(dir.path());
    let (_, counts) = crate::replay_probe::measure_instruction_replay(|| {
        for _ in 0..10 {
            let mut side = draft(dir.path(), &parent);
            send(&mut side, "local").unwrap();
        }
    });
    assert_eq!(
        (
            counts.item_clones,
            counts.loads,
            counts.validations,
            counts.full_replays
        ),
        (0, 0, 0, 0)
    );
    replace(&mut parent).unwrap();
    let (_, counts) =
        crate::replay_probe::measure_instruction_replay(|| load_family(parent.path()).unwrap());
    assert_eq!(
        (counts.loads, counts.validations, counts.item_clones),
        (12, 2, 0)
    );
}

#[test]
fn recovery_at_publication_boundaries_never_needs_a_fallback_root() {
    for stage in [
        "stage",
        "sync",
        "publish",
        "snapshot_directory",
        "root",
        "root_directory",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut parent = root(dir.path());
        let mut side = draft(dir.path(), &parent);
        send(&mut side, "saved").unwrap();
        let before = fs::read(parent.path()).unwrap();
        let path = snapshot(&parent);
        archive::FAIL.set(stage);
        let result = replace(&mut parent);
        assert_eq!(archive::FAIL.get(), "", "unreached {stage}");
        let committed = stage == "root_directory";
        assert_eq!(result.is_ok(), committed, "stage {stage}");
        assert_eq!(fs::read(parent.path()).unwrap() != before, committed);
        let (restored, sides) = load_family(parent.path()).unwrap();
        assert_eq!(restored.items(), parent.items());
        assert_eq!(sides[0].items(), side.items());
        if !committed {
            replace(&mut parent).unwrap();
        }
        assert!(path.exists());
        assert_eq!(load(side.path()).unwrap(), side.items());
    }
}
#[test]
fn unpublished_late_fork_can_leave_only_a_reclaimable_orphan() {
    let dir = tempfile::tempdir().unwrap();
    let mut parent = root(dir.path());
    let mut side = draft(dir.path(), &parent);
    let path = snapshot(&parent);
    replace(&mut parent).unwrap();
    archive::FAIL.set("side");
    assert!(send(&mut side, "attempt").is_err());
    assert!(!side.path().exists() && path.exists());
    let root_path = parent.path().to_owned();
    drop((parent, side));
    let (loaded, children) = load_family(&root_path).unwrap();
    assert!(children.is_empty());
    let read_only = TranscriptWriter::read_only(root_path).unwrap();
    loaded.reclaim_orphans(&read_only).unwrap();
    assert!(path.exists());
    let writer = TranscriptWriter::append_loaded(&loaded).unwrap();
    loaded.reclaim_orphans(&writer).unwrap();
    assert!(!path.exists());
}
#[test]
fn invalid_headers_and_short_or_unsafe_prefixes_never_substitute_current_tail() {
    let dir = tempfile::tempdir().unwrap();
    let parent = root(dir.path());
    let mut side = draft(dir.path(), &parent);
    send(&mut side, "local").unwrap();
    let original = fs::read_to_string(side.path()).unwrap();
    let (first, rest) = original.split_once('\n').unwrap();
    for (key, value) in [
        ("generation", serde_json::json!("../other")),
        ("parent_session_id", serde_json::json!("other")),
        ("prefix_len", serde_json::json!(5)),
        ("prefix_len", serde_json::json!(2)),
        ("prefix_len", serde_json::json!(0)),
    ] {
        let mut header: serde_json::Value = serde_json::from_str(first).unwrap();
        header["base"][key] = value;
        let damaged = format!("{header}\n{rest}");
        fs::write(side.path(), &damaged).unwrap();
        assert!(load_family(parent.path()).is_err());
        assert_eq!(fs::read_to_string(side.path()).unwrap(), damaged);
    }
}
#[cfg(unix)]
#[test]
fn symlinked_snapshot_directory_is_never_followed() {
    let dir = tempfile::tempdir().unwrap();
    let mut parent = root(dir.path());
    let mut side = draft(dir.path(), &parent);
    send(&mut side, "local").unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), snapshot(&parent).parent().unwrap()).unwrap();
    assert!(replace(&mut parent).is_err());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[test]
fn failed_late_extension_is_trimmed_to_longest_published_cut_only_at_writable_startup() {
    for stage in ["stage", "sync", "publish", "snapshot_directory"] {
        let dir = tempfile::tempdir().unwrap();
        let mut parent = root(dir.path());
        let mut short = draft(dir.path(), &parent);
        send(&mut short, "saved").unwrap();
        let expected = short.items().to_vec();
        let path = snapshot(&parent);
        extend(&mut parent);
        let mut long = draft(dir.path(), &parent);
        replace(&mut parent).unwrap();
        let minimal = fs::read(&path).unwrap();
        archive::FAIL.set("side");
        assert!(send(&mut long, "private draft").is_err());
        assert!(!long.path().exists());
        let oversized = fs::read(&path).unwrap();
        assert!(oversized.len() > minimal.len());
        let root_path = parent.path().to_owned();
        drop((long, short, parent));
        let (report, sides) = load_family(&root_path).unwrap();
        assert_eq!(sides.len(), 1);
        assert_eq!(sides[0].items(), expected);
        let ro = TranscriptWriter::read_only(root_path.clone()).unwrap();
        report.reclaim_orphans(&ro).unwrap();
        assert_eq!(fs::read(&path).unwrap(), oversized);
        drop(ro);
        let writer = TranscriptWriter::append_loaded(&report).unwrap();
        archive::FAIL.set(stage);
        assert!(report.reclaim_orphans(&writer).is_err());
        assert_eq!(archive::FAIL.get(), "");
        assert_eq!(
            fs::read(&path).unwrap(),
            if stage == "snapshot_directory" {
                &minimal
            } else {
                &oversized
            }
            .as_slice()
        );
        drop(writer);
        let (report, sides) = load_family(&root_path).unwrap();
        assert_eq!(sides[0].items(), expected);
        let writer = TranscriptWriter::append_loaded(&report).unwrap();
        report.reclaim_orphans(&writer).unwrap();
        assert_eq!(fs::read(&path).unwrap(), minimal);
        assert_eq!(load(&path).unwrap().len(), 4);
        assert_eq!(load_family(&root_path).unwrap().1[0].items(), expected);
    }
}

#[cfg(feature = "test-support")]
#[test]
fn reopen_reuses_the_loaded_cut_but_reads_the_newest_local_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let mut parent = root(dir.path());
    let mut a = draft(dir.path(), &parent);
    let mut b = draft(dir.path(), &parent);
    send(&mut a, "a").unwrap();
    send(&mut b, "b").unwrap();
    let (root, loaded) = load_family(parent.path()).unwrap();
    let seeds = loaded
        .iter()
        .map(|r| (r.path().to_owned(), r.side_seed().unwrap()))
        .collect::<Vec<_>>();
    drop(loaded);
    send(&mut a, "new local").unwrap();
    for archived in [false, true] {
        if archived {
            replace(&mut parent).unwrap();
        }
        let (reopened, counts) = crate::replay_probe::measure_instruction_replay(|| {
            seeds
                .iter()
                .map(|(path, seed)| seed.reopen(path).unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            (
                counts.loads,
                counts.validations,
                counts.full_replays,
                counts.item_clones
            ),
            (2, 0, 0, 0)
        );
        for report in reopened {
            assert!(std::ptr::eq(
                report.items().get(3).unwrap(),
                root.items().get(2).unwrap()
            ));
            let live = if report.path() == a.path() { &a } else { &b };
            assert_eq!(report.items(), live.items());
        }
    }
    assert!(seeds[0].1.reopen(&seeds[1].0).is_err());
    fs::remove_file(&seeds[0].0).unwrap();
    assert!(seeds[0].1.reopen(&seeds[0].0).is_err());
}

#[test]
fn segmented_and_full_load_preserve_error_domain_and_exact_source() {
    use crate::{PlanId, PlanRecord, SessionReplayError};
    for kind in ["plan", "skill", "both", "ensemble", "directive"] {
        let dir = tempfile::tempdir().unwrap();
        let parent = root(dir.path());
        let mut side = draft(dir.path(), &parent);
        send(&mut side, "local").unwrap();
        let mut bad = vec![TranscriptItem::Error {
            error: "first".into(),
        }];
        if matches!(kind, "skill" | "both") {
            bad.push(TranscriptItem::SkillInvocation(Box::new(
                crate::skill::SkillInvocation::new(
                    "absent".parse().unwrap(),
                    "",
                    crate::skill::SkillApplication::Reapply("absent".parse().unwrap()),
                ),
            )));
        }
        if matches!(kind, "plan" | "both") {
            for _ in 0..2 {
                bad.push(TranscriptItem::Plan(Box::new(PlanRecord::Started {
                    id: PlanId::new(),
                })));
            }
        }
        if kind == "ensemble" {
            bad.push(TranscriptItem::Ensemble(Box::new(
                crate::EnsembleRecord::ReviewStarted {
                    run_id: crate::EnsembleRunId::new(),
                    version: 1,
                },
            )));
        }
        if kind == "directive" {
            bad.push(TranscriptItem::RequestDirective(Box::new(
                zevria_instructions::RequestDirective::correction(RequestMetadata::new(
                    RequestBehavior::Orchestrate,
                )),
            )));
        }
        let mut bytes = fs::read(parent.path()).unwrap();
        let line = bytes.iter().filter(|&&b| b == b'\n').count() + 1;
        bytes.extend(crate::fixture_commit(&bad).bytes());
        fs::write(parent.path(), bytes).unwrap();
        let direct = load_report(parent.path()).unwrap_err();
        let family = load_family(parent.path()).unwrap_err();
        let error = direct.downcast_ref::<SessionReplayError>().unwrap();
        assert!(matches!(
            (kind, error),
            ("plan", SessionReplayError::Plan(_))
                | ("skill", SessionReplayError::Skills(_))
                | ("both", SessionReplayError::Both { .. })
                | ("ensemble", SessionReplayError::Ensemble(_))
                | ("directive", SessionReplayError::Directives(_))
        ));
        assert_eq!(family.downcast_ref::<SessionReplayError>(), Some(error));
        for failure in [direct, family] {
            let at = failure.downcast_ref::<UnsupportedHistory>().unwrap();
            assert_eq!(at.path, parent.path());
            assert_eq!(at.line, Some(line));
            assert_eq!(at.event, Some(if kind == "plan" { 3 } else { 2 }));
        }
    }
}
