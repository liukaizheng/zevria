use super::*;

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).into()).collect()
}

#[test]
fn resolves_default_and_overridden_brain_paths_without_needing_a_session_directory() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let home = temp.path().join("home");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&home).unwrap();
    let absolute_gemini = temp.path().join("gemini overrides");
    let absolute_app_data = temp.path().join("app-data overrides");
    let assert_root = |args: &[&str], home, expected: PathBuf| {
        let root = BrainRoot::resolve(&strings(args), home, &workspace).unwrap();
        assert_eq!(
            root.path,
            normalize_absolute(&expected.join("brain")).unwrap()
        );
        assert!(!root.path.exists());
        let session = root.session("agy-session-1").unwrap();
        assert_eq!(session.directory, root.path.join("agy-session-1"));
        let target = session
            .validate_target(&session.directory.join("implementation_plan.md"))
            .unwrap();
        assert!(target.markdown);
        assert!(target.file_version.is_none());
    };
    assert_root(&["acp"], Some(&home), home.join(".gemini/antigravity-cli"));
    assert_root(
        &["acp", "--gemini-dir", "custom", "--app_data_dir=worker"],
        Some(&home),
        home.join("custom/worker"),
    );
    assert_root(
        &[
            "acp",
            &format!("--gemini_dir={}", absolute_gemini.display()),
            "--app-data-dir",
            "worker home",
        ],
        None,
        absolute_gemini.join("worker home"),
    );
    assert_root(
        &["acp", "--app-data-dir", absolute_app_data.to_str().unwrap()],
        None,
        absolute_app_data.clone(),
    );
}

#[test]
fn rejects_missing_flag_values_workspace_roots_and_nonportable_session_ids() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join("Brain")).unwrap();
    for args in [
        vec!["acp", "--app-data-dir", ""],
        vec!["acp", "--gemini-dir="],
        vec!["acp", "--gemini_dir", "--app-data-dir=x"],
        vec!["acp", "--app_data_dir"],
        vec!["acp", "--gemini-dir=a", "--gemini_dir=b"],
    ] {
        assert!(
            BrainRoot::resolve(&strings(&args), Some(temp.path()), &workspace).is_err(),
            "{args:?}"
        );
    }
    for boundary in [workspace.clone(), workspace.join("brain")] {
        // For equal roots, open the directory even on a case-sensitive volume.
        std::fs::create_dir_all(&boundary).unwrap();
        let args = strings(&["acp", "--app-data-dir", workspace.to_str().unwrap()]);
        assert!(
            BrainRoot::resolve(&args, None, &boundary)
                .err()
                .unwrap()
                .contains("inside the ensemble workspace")
        );
    }
    #[cfg(windows)]
    {
        let args = strings(&["--app-data-dir", workspace.to_str().unwrap()]);
        let error = BrainRoot::resolve(&args, None, &workspace.join("BRAIN"))
            .err()
            .unwrap();
        assert!(error.contains("inside the ensemble workspace"), "{error}");
    }
    let root = BrainRoot::resolve(&[], Some(temp.path()), &workspace).unwrap();
    for id in [
        "",
        ".",
        "..",
        "../x",
        "nested/x",
        "nested\\x",
        "C:x",
        "NUL",
        "con.txt",
        "lpt²",
        "id ",
        "id.",
    ] {
        assert!(root.session(id).is_err(), "{id:?}");
    }
}

#[cfg(windows)]
#[test]
fn windows_target_aliases_resolve_to_one_checked_artifact_path() {
    use crate::supervisor::tests::windows_artifact_path_tests::short_path;

    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let data = temp.path().join("Antigravity Data Directory");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&data).unwrap();
    let mut data_spellings = vec![temp.path().join("ANTIGRAVITY DATA DIRECTORY")];
    data_spellings.extend(short_path(&data));
    let root = BrainRoot::resolve(
        &strings(&["--app-data-dir", data.to_str().unwrap()]),
        None,
        &workspace,
    )
    .unwrap();
    let session = root.session("session-with-a-long-id").unwrap();
    let name = "implementation proposal.md";
    let expected = session.directory.join(name);
    // Match the deepest existing ancestor by handle even before the session
    // directory has been created. Missing suffixes have no alias identity.
    for spelling in &data_spellings {
        let path = spelling
            .join("brain")
            .join("session-with-a-long-id")
            .join(name);
        let target = session.validate_target(&path).unwrap();
        assert_eq!(target.path, expected);
        assert!(target.file_version.is_none());
    }
    std::fs::create_dir_all(&session.directory).unwrap();
    std::fs::write(&expected, "# Plan").unwrap();
    let mut spellings: Vec<_> = data_spellings
        .iter()
        .map(|data| {
            data.join("BRAIN")
                .join("SESSION-WITH-A-LONG-ID")
                .join("IMPLEMENTATION PROPOSAL.MD")
        })
        .collect();
    // Exercise the file's short name too when the filesystem provides one.
    spellings.extend(short_path(&expected));
    for spelling in spellings {
        let target = session.validate_target(&spelling).unwrap();
        assert_eq!(target.path, expected);
        assert!(target.markdown && target.file_version.is_some());
    }

    let scratch = session.directory.join("scratch").join("Nested Folder");
    std::fs::create_dir_all(&scratch).unwrap();
    let note = scratch.join("note.txt");
    std::fs::write(&note, "scratch").unwrap();
    let alias = data_spellings[0]
        .join("BRAIN")
        .join("SESSION-WITH-A-LONG-ID")
        .join("SCRATCH")
        .join("NESTED FOLDER")
        .join("NOTE.TXT");
    let target = session.validate_target(&alias).unwrap();
    assert_eq!(target.path, session.validate_target(&note).unwrap().path);
    assert!(!target.markdown && target.file_version.is_some());

    let foreign_directory = root.path.join("another-session");
    std::fs::create_dir(&foreign_directory).unwrap();
    assert!(
        session
            .validate_target(&foreign_directory.join(name))
            .is_err()
    );
    assert!(
        session
            .validate_target(&session.directory.join("not-scratch").join("note.txt"))
            .is_err()
    );
}

#[cfg(windows)]
#[test]
fn windows_reported_targets_keep_strict_disk_path_rules() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let root = BrainRoot::resolve(&[], Some(temp.path()), &workspace).unwrap();
    let session = root.session("agy-session").unwrap();
    std::fs::create_dir_all(&session.directory).unwrap();
    let path = session.directory.join("plan.md");
    std::fs::write(&path, "# Plan").unwrap();

    let forward = path
        .to_str()
        .unwrap()
        .strip_prefix(r"\\?\")
        .unwrap()
        .replace('\\', "/");
    let reported = format!("/{forward}");
    let reported = Path::new(&reported);
    assert!(session.validate_target(reported).is_err());
    assert_eq!(
        session.validate_reported_target(reported).unwrap().path,
        session.validate_target(&path).unwrap().path
    );

    let (drive, rest) = forward.split_once(":/").unwrap();
    let (parent, name) = forward.rsplit_once('/').unwrap();
    for invalid in [
        format!("/{parent}/./{name}"),
        format!("/{parent}/../agy-session/{name}"),
        format!("{drive}:{rest}"),
        format!("/{drive}:{rest}"),
        format!(r"/{drive}:\{rest}"),
        format!(r"\{forward}"),
        format!("//{forward}"),
        String::from(r"\\server\share\plan.md"),
        String::from(r"\\.\C:\plan.md"),
        format!("file:///{forward}"),
    ] {
        assert!(
            session
                .validate_reported_target(Path::new(&invalid))
                .is_err(),
            "{invalid}"
        );
    }
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_config_roots_session_dirs_and_scratch_ancestors() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    symlink(&workspace, temp.path().join("alias")).unwrap();
    assert!(
        BrainRoot::resolve(
            &strings(&["--gemini-dir=alias"]),
            Some(temp.path()),
            &workspace
        )
        .is_err()
    );

    let root = BrainRoot::resolve(&[], Some(temp.path()), &workspace).unwrap();
    std::fs::create_dir_all(&root.path).unwrap();
    symlink(&workspace, root.path.join("escaped-session")).unwrap();
    assert!(root.session("escaped-session").is_err());
    let session = root.session("safe-session").unwrap();
    std::fs::create_dir(&session.directory).unwrap();
    symlink(&workspace, session.directory.join("scratch")).unwrap();
    assert!(
        session
            .validate_target(&session.directory.join("scratch/out.txt"))
            .is_err()
    );
}
