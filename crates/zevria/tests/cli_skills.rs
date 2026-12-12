use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Output},
};

fn cli(home: &Path, workspace: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zevria"))
        .args(args)
        .env("HOME", home)
        .env_remove("ZEVRIA_CONFIG")
        .current_dir(workspace)
        .output()
        .unwrap()
}
fn install(root: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(
        root.join(format!("{name}.md")),
        format!("---\ndescription: {name} description\n---\n{body}"),
    )
    .unwrap();
}
fn view(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&output.stdout).unwrap().lines().count(),
        1
    );
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(view.get("next_cursor").is_none());
    view
}

fn entries(view: &Value) -> &[Value] {
    view["entries"].as_array().unwrap()
}
fn candidate<'a>(view: &'a Value, name: &str, scope: &str) -> &'a Value {
    entries(view)
        .iter()
        .find(|e| e["name"] == name && e["scope"] == scope)
        .unwrap()
}
fn completion_names(view: &Value) -> Vec<&str> {
    view["completions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect()
}
fn validate(run: impl Fn(&[&str]) -> Output, path: &str, name: &str, manifest: &str, policy: &str) {
    let report = view(&run(&["skills", "validate", path, "--json"]));
    assert_eq!(report["valid"], true);
    assert_eq!(report["diagnostics"], json!([]));
    assert_eq!(report["omitted_diagnostics"], 0);
    assert_eq!(entries(&report).len(), 1);
    let row = candidate(&report, name, "project");
    assert_eq!(row["manifest"], manifest);
    assert_eq!(row["metadata"]["invocation_policy"], policy);
}

#[test]
fn skills_offline_read_commands_need_no_config_providers_or_network() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    install(
        &home.path().join(".zevria/skills"),
        "review",
        "GLOBAL BODY SECRET",
    );
    install(
        &workspace.path().join(".zevria/skills"),
        "review",
        "PROJECT BODY SECRET",
    );
    let run = |args: &[&str]| cli(home.path(), workspace.path(), args);
    let output = run(&["skills", "list", "--json"]);
    let listed = view(&output);
    assert_eq!(entries(&listed).len(), 3);
    assert_eq!(
        listed["counts"],
        json!({"candidates":3,"enabled_names":2,"active":0,"diagnostics":0})
    );
    assert_eq!(completion_names(&listed), ["review", "skill-creator"]);
    assert!(!String::from_utf8_lossy(&output.stdout).contains("BODY SECRET"));
    assert!(!home.path().join(".zevria/config.toml").exists());
    assert!(
        entries(&listed)
            .iter()
            .all(|e| e.get("source_id").is_none())
    );
    assert_eq!(
        candidate(&listed, "skill-creator", "builtin")["status"],
        "selected"
    );
    let inspected = view(&run(&["skills", "inspect", "review", "--json"]));
    assert_eq!(entries(&inspected).len(), 2);
    assert_eq!(
        candidate(&inspected, "review", "project")["status"],
        "selected"
    );
    assert_eq!(
        candidate(&inspected, "review", "global")["status"],
        "shadowed"
    );
    validate(
        run,
        ".zevria/skills/review.md",
        "review",
        "review.md",
        "model_allowed",
    );
    assert!(!home.path().join(".zevria/config.toml").exists());
    assert!(
        !cli(
            home.path(),
            workspace.path(),
            &["skills", "enable", "review"]
        )
        .status
        .success()
    );
    assert!(!home.path().join(".zevria/config.toml").exists());
}

#[test]
fn skills_json_listing_returns_one_complete_view_beyond_old_page_limits() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().join(".zevria/skills");
    std::fs::create_dir_all(&root).unwrap();
    for i in 0..40 {
        std::fs::write(
            root.join(format!("demo-{i:02}.md")),
            format!(
                "---\ndescription: {}\n---\nPRIVATE BODY\n",
                "Matching metadata ".repeat(60)
            ),
        )
        .unwrap();
    }
    let output = cli(home.path(), workspace.path(), &["skills", "list", "--json"]);
    let listed = view(&output);
    assert_eq!(entries(&listed).len(), 41);
    assert_eq!(completion_names(&listed).len(), 41);
    assert_eq!(
        listed["counts"],
        json!({"candidates":41,"enabled_names":41,"active":0,"diagnostics":0})
    );
    assert_eq!(
        candidate(&listed, "skill-creator", "builtin")["status"],
        "selected"
    );
    assert!(
        output.stdout.len() > 32 * 1024,
        "management has no page-byte ceiling"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("PRIVATE BODY"));
}

#[test]
fn skills_config_path_does_not_change_roots_and_writes_preserve_unrelated_settings() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let custom = tempfile::tempdir().unwrap();
    install(
        &workspace.path().join(".zevria/skills"),
        "review",
        "WORKSPACE BODY",
    );
    install(
        &custom.path().join("skills"),
        "not-native",
        "DO NOT DISCOVER",
    );
    let path = custom.path().join("custom.toml");
    let before = "# Private settings\n[ensemble.agents.incomplete.env]\napi_key = 'SECRET' # untouched\n[skills]\nenabled = true # master capability\n";
    std::fs::write(&path, before).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_zevria"))
            .args(args)
            .env("HOME", home.path())
            .env("ZEVRIA_CONFIG", &path)
            .current_dir(workspace.path())
            .output()
            .unwrap()
    };
    let initial = view(&run(&["skills", "list", "--json"]));
    assert_eq!(entries(&initial).len(), 2);
    assert_eq!(completion_names(&initial), ["review", "skill-creator"]);
    assert_eq!(candidate(&initial, "review", "project")["enabled"], true);
    let disabled = run(&["skills", "disable", "review"]);
    assert!(
        disabled.status.success(),
        "{}",
        String::from_utf8_lossy(&disabled.stderr)
    );
    let updated = std::fs::read_to_string(&path).unwrap();
    assert!(updated.contains("api_key = 'SECRET' # untouched"));
    assert!(updated.contains("enabled = true # master capability"));
    let disabled = view(&run(&["skills", "inspect", "review", "--json"]));
    assert_eq!(entries(&disabled).len(), 1);
    assert_eq!(candidate(&disabled, "review", "project")["enabled"], false);
    assert_eq!(completion_names(&disabled), ["skill-creator"]);
    assert_ne!(disabled["revision"], initial["revision"]);
    assert!(run(&["skills", "enable", "review"]).status.success());
    let reenabled = view(&run(&["skills", "list", "--json"]));
    assert_eq!(entries(&reenabled).len(), 2);
    assert_eq!(candidate(&reenabled, "review", "project")["enabled"], true);
    assert_eq!(completion_names(&reenabled), ["review", "skill-creator"]);
    assert!(!home.path().join(".zevria/config.toml").exists());
}

#[test]
fn skills_cli_toggles_builtin_name_with_and_without_an_override() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| cli(home.path(), workspace.path(), args);
    let config = home.path().join(".zevria/config.toml");
    assert!(
        !run(&["skills", "disable", "skill-creator"])
            .status
            .success()
    );
    assert!(!config.parent().unwrap().exists());
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "# existing configuration\n").unwrap();
    for override_installed in [false, true] {
        let winner = if override_installed {
            install(
                &workspace.path().join(".zevria/skills"),
                "skill-creator",
                "OVERRIDE BODY",
            );
            "project"
        } else {
            "builtin"
        };
        for (command, enabled) in [("disable", false), ("enable", true)] {
            let output = run(&["skills", command, "skill-creator"]);
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let inspected = view(&run(&["skills", "inspect", "skill-creator", "--json"]));
            let count = if override_installed { 2 } else { 1 };
            assert_eq!(entries(&inspected).len(), count);
            assert_eq!(
                inspected["counts"],
                json!({"candidates":count,"enabled_names":usize::from(enabled),"active":0,"diagnostics":0})
            );
            assert_eq!(
                completion_names(&inspected),
                if enabled {
                    vec!["skill-creator"]
                } else {
                    vec![]
                }
            );
            assert_eq!(
                candidate(&inspected, "skill-creator", winner)["status"],
                "selected"
            );
            let builtin = candidate(&inspected, "skill-creator", "builtin");
            assert_eq!(builtin["manifest"], Value::Null);
            assert_eq!(
                builtin["status"],
                if override_installed {
                    "shadowed"
                } else {
                    "selected"
                }
            );
            assert!(entries(&inspected).iter().all(|e| e["enabled"] == enabled
                && e["resources"] == if enabled { "body_only" } else { "disabled" }));
            assert!(!inspected.to_string().contains("OVERRIDE BODY"));
        }
    }
}

#[test]
fn skills_validation_of_each_document_does_not_certify_installed_selection() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().join(".zevria/skills");
    let run = |args: &[&str]| cli(home.path(), workspace.path(), args);
    install(&root, "audit", "Flat audit body");
    std::fs::create_dir_all(root.join("audit")).unwrap();
    std::fs::write(
        root.join("audit/SKILL.md"),
        "---\nname: audit\ndescription: Package audit\n---\nPackage audit body",
    )
    .unwrap();
    for manifest in ["audit.md", "audit/SKILL.md"] {
        validate(
            run,
            &format!(".zevria/skills/{manifest}"),
            "audit",
            manifest,
            "model_allowed",
        );
    }
    let installed = view(&run(&["skills", "inspect", "audit", "--json"]));
    assert_eq!(entries(&installed).len(), 2);
    for manifest in ["audit.md", "audit/SKILL.md"] {
        assert!(entries(&installed).iter().any(|e| e["name"] == "audit"
            && e["scope"] == "project"
            && e["manifest"] == manifest
            && e["status"] == "ambiguous"));
    }
    assert_eq!(
        installed["counts"],
        json!({"candidates":3,"enabled_names":1,"active":0,"diagnostics":1})
    );
    assert_eq!(completion_names(&installed), ["skill-creator"]);
    assert!(
        installed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d.as_str().unwrap().contains("ambiguous"))
    );
}

#[test]
fn skills_validate_and_inspect_report_effective_policy_after_all_sidecars() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let package = workspace.path().join(".zevria/skills/migration");
    let run = |args: &[&str]| cli(home.path(), workspace.path(), args);
    std::fs::create_dir_all(package.join("agents")).unwrap();
    std::fs::write(package.join("SKILL.md"), "---\nname: migration\ndescription: Migrated skill\npolicy:\n  allow_implicit_invocation: false\n---\nMigrated workflow").unwrap();
    std::fs::write(
        package.join("agents/openai.yaml"),
        "policy:\n  allow_implicit_invocation: false\n",
    )
    .unwrap();
    for (latest, effective) in [(true, "model_allowed"), (false, "explicit_only")] {
        std::fs::write(
            package.join("agents/zevria.yaml"),
            format!("policy:\n  allow_implicit_invocation: {latest}\n"),
        )
        .unwrap();
        validate(
            run,
            ".zevria/skills/migration",
            "migration",
            "migration/SKILL.md",
            effective,
        );
        let installed = view(&run(&["skills", "inspect", "migration", "--json"]));
        assert_eq!(entries(&installed).len(), 1);
        assert_eq!(installed["diagnostics"], json!([]));
        let row = candidate(&installed, "migration", "project");
        assert_eq!(row["manifest"], "migration/SKILL.md");
        assert_eq!(row["status"], "selected");
        assert_eq!(row["enabled"], true);
        assert_eq!(row["metadata"]["invocation_policy"], effective);
    }
}

#[test]
fn skills_cli_points_stale_provider_tables_to_models_jsonc() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let path = home.path().join("work.toml");
    let source = "[providers.private]\napi_key = 'do-not-print'\n";
    std::fs::write(&path, source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zevria"))
        .args(["skills", "list"])
        .env("HOME", home.path())
        .env("ZEVRIA_CONFIG", &path)
        .current_dir(workspace.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("moved to models.jsonc next to this file"),
        "{error}"
    );
    assert!(!error.contains("do-not-print"));
    assert!(!home.path().join("models.jsonc").exists());
}

#[test]
fn skills_cli_accepts_incomplete_offline_mode_assignments_without_a_catalog() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let path = home.path().join("offline.toml");
    std::fs::write(&path, "[modes]\nplan = { model = 'not-configured-yet' }\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zevria"))
        .args(["skills", "list"])
        .env("HOME", home.path())
        .env("ZEVRIA_CONFIG", &path)
        .current_dir(workspace.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!home.path().join("models.jsonc").exists());
}

#[test]
fn skills_cli_rejects_root_overrides_mixed_modes_and_outside_validation() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let outside = workspace.path().join("outside.md");
    std::fs::write(&outside, "OUTSIDE PRIVATE CONTENT").unwrap();
    for args in [
        vec!["skills", "list", "--root", "/tmp"],
        vec!["skills", "list", "--acp"],
        vec!["skills", "list", "--continue"],
        vec!["--acp", "skills", "list"],
        vec!["--continue", "skills", "list"],
        vec!["skills", "enable", "review", "--json"],
    ] {
        assert!(
            !cli(home.path(), workspace.path(), &args).status.success(),
            "{args:?}"
        );
    }
    let invalid = cli(
        home.path(),
        workspace.path(),
        &["skills", "validate", "outside.md", "--json"],
    );
    assert!(!invalid.status.success());
    let report: serde_json::Value = serde_json::from_slice(&invalid.stdout).unwrap();
    assert_eq!(report["valid"], false);
    assert!(
        report["diagnostics"][0]
            .as_str()
            .unwrap()
            .contains("outside")
    );
    assert!(!String::from_utf8_lossy(&invalid.stdout).contains("OUTSIDE PRIVATE CONTENT"));
    std::fs::create_dir_all(home.path().join(".zevria")).unwrap();
    std::fs::write(
        home.path().join(".zevria/config.toml"),
        "[skills]\nroots=[]\n",
    )
    .unwrap();
    assert!(
        !cli(home.path(), workspace.path(), &["skills", "list", "--json"])
            .status
            .success()
    );
}

#[test]
fn skills_config_mutations_respect_the_cross_process_lock() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let dir = home.path().join(".zevria");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    std::fs::write(&path, "# untouched\n").unwrap();
    let lock = std::fs::File::create(dir.join("config.toml.skills.lock")).unwrap();
    lock.try_lock().unwrap();
    let output = cli(
        home.path(),
        workspace.path(),
        &["skills", "disable", "review"],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("busy"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "# untouched\n");
    drop(lock);
    assert!(
        cli(
            home.path(),
            workspace.path(),
            &["skills", "disable", "review"]
        )
        .status
        .success()
    );
}
