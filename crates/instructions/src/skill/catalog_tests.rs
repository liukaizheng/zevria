use super::*;
use std::{path::Path, sync::Arc};

const MCP_SETUP: &str = "mcp-setup";
const CREATOR: &str = "skill-creator";
const FLAT: &str = "skill-creator.md";
const PACKAGE: &str = "skill-creator/SKILL.md";

fn install(root: &Path, manifest: &str, description: &str, implicit: bool) {
    let path = root.join(manifest);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        format!("---\nname: {CREATOR}\ndescription: {description}\npolicy:\n  allow_implicit_invocation: {implicit}\n---\nLocal creator instructions: {description}"),
    )
    .unwrap();
}

fn catalog(roots: &FixedSkillRoots) -> SkillCatalog {
    SkillCatalog::from_discovery(discover_skills(roots), SkillsConfig::default()).unwrap()
}

fn context(catalog: SkillCatalog) -> SkillContext {
    SkillContext {
        catalog: Arc::new(catalog),
        pins: ActiveSkills::default(),
        mode_enabled: true,
    }
}

fn rows(catalog: &SkillCatalog) -> Vec<(SkillEntryScope, Option<&str>, SkillSelectionStatus)> {
    catalog
        .entries
        .iter()
        .filter(|e| e.name.as_str() == CREATOR)
        .map(|e| {
            (
                e.scope.unwrap(),
                e.manifest.as_ref().map(SkillRelativePath::as_str),
                e.selection,
            )
        })
        .collect()
}

#[test]
fn only_discovery_catalogs_install_builtin_definitions_and_workflow_can_hide_them() {
    let dir = tempfile::tempdir().unwrap();
    let roots = FixedSkillRoots::fixture(Some(&dir.path().join("home")), &dir.path().join("work"));
    let discovery = discover_skills(&roots);
    assert!(discovery.definitions.is_empty() && discovery.selected.is_empty());
    assert_eq!(SkillCatalog::new([]).unwrap(), SkillCatalog::default());
    for c in [SkillCatalog::default(), SkillCatalog::new([]).unwrap()] {
        assert!(c.entries.is_empty() && c.is_empty());
        assert!(context(c).completions().is_empty());
    }
    let ctx = context(SkillCatalog::from_discovery(discovery, SkillsConfig::default()).unwrap());
    let expected_names = [MCP_SETUP, CREATOR];
    assert_eq!(
        ctx.catalog
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        expected_names
    );
    assert!(
        ctx.catalog
            .entries
            .iter()
            .all(|e| e.scope == Some(SkillEntryScope::Builtin)
                && e.manifest.is_none()
                && e.selection == SkillSelectionStatus::Selected
                && e.enabled)
    );
    let prompt = ctx.prompt_catalog();
    prompt.validate().unwrap();
    assert!(prompt.enabled);
    assert!(
        prompt
            .entries
            .iter()
            .map(|e| (&e.name, &e.description))
            .eq(ctx.completions().iter().map(|e| (&e.name, &e.description)))
    );
    assert_eq!(
        prompt
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        expected_names
    );
    assert!(ctx.pins.is_empty());
    let restricted = SkillContext {
        catalog: Arc::clone(&ctx.catalog),
        pins: ActiveSkills::default(),
        mode_enabled: false,
    };
    assert!(!restricted.prompt_catalog().enabled);
    assert!(restricted.prompt_catalog().entries.is_empty() && restricted.completions().is_empty());
    for meta in prompt.entries {
        let definition = ctx.catalog.get(meta.name.as_str()).unwrap();
        assert_eq!(meta.description, definition.description());
        for origin in [
            SkillInvocationOrigin::Model,
            SkillInvocationOrigin::Explicit,
        ] {
            assert_eq!(
                ctx.resolve(&meta.name, origin).unwrap(),
                definition.snapshot()
            );
            assert!(restricted.resolve(&meta.name, origin).is_err());
        }
    }
    assert!(!roots.global().unwrap().exists() && !roots.project().exists());
}

#[test]
fn filesystem_winners_shadow_builtin_regardless_of_policy_and_enablement() {
    use SkillEntryScope::{Builtin, Global, Project};
    use SkillSelectionStatus::{Selected, Shadowed};
    let dir = tempfile::tempdir().unwrap();
    let roots = FixedSkillRoots::fixture(Some(&dir.path().join("home")), &dir.path().join("work"));
    let global = roots.global().unwrap();
    install(global, FLAT, "Global creator", true);
    let global_catalog = catalog(&roots);
    assert_eq!(
        rows(&global_catalog),
        [(Builtin, None, Shadowed), (Global, Some(FLAT), Selected)]
    );
    assert_eq!(
        global_catalog.get(CREATOR).unwrap().description(),
        "Global creator"
    );
    install(
        roots.project(),
        FLAT,
        "Explicit-only project creator",
        false,
    );
    let selected = catalog(&roots);
    assert_eq!(
        rows(&selected),
        [
            (Builtin, None, Shadowed),
            (Global, Some(FLAT), Shadowed),
            (Project, Some(FLAT), Selected)
        ]
    );
    assert_eq!(selected.revision(), catalog(&roots).revision());
    assert_ne!(selected.revision(), global_catalog.revision());
    let ctx = context(selected.clone());
    let name = CREATOR.parse().unwrap();
    assert_eq!(
        ctx.prompt_catalog()
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        [MCP_SETUP]
    );
    assert_eq!(
        ctx.completions()
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        [MCP_SETUP, CREATOR]
    );
    assert!(
        ctx.resolve(&name, SkillInvocationOrigin::Model)
            .unwrap_err()
            .to_string()
            .contains("explicit")
    );
    let winner = ctx.resolve(&name, SkillInvocationOrigin::Explicit).unwrap();
    assert_eq!(winner.description(), "Explicit-only project creator");
    assert_eq!(
        winner.metadata().invocation_policy,
        SkillInvocationPolicy::ExplicitOnly
    );
    for config in [
        SkillsConfig {
            enabled: true,
            rules: vec![SkillEnableRule {
                name: name.clone(),
                enabled: false,
            }],
        },
        SkillsConfig {
            enabled: false,
            rules: vec![SkillEnableRule {
                name: name.clone(),
                enabled: true,
            }],
        },
    ] {
        let disabled = context(selected.clone().with_config(config).unwrap());
        assert_eq!(rows(&disabled.catalog), rows(&selected));
        assert!(
            disabled
                .catalog
                .entries
                .iter()
                .filter(|e| e.name == name)
                .all(|e| !e.enabled)
        );
        assert_eq!(
            disabled
                .completions()
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            if disabled.catalog.config().enabled {
                &[MCP_SETUP][..]
            } else {
                &[]
            }
        );
        assert!(
            disabled
                .prompt_catalog()
                .entries
                .iter()
                .all(|e| e.name != name)
        );
        assert!(
            disabled
                .resolve(&name, SkillInvocationOrigin::Explicit)
                .is_err()
        );
        let reenabled = context(
            (*disabled.catalog)
                .clone()
                .with_config(SkillsConfig::default())
                .unwrap(),
        );
        assert_eq!(
            reenabled
                .resolve(&name, SkillInvocationOrigin::Explicit)
                .unwrap(),
            winner
        );
        assert_eq!(reenabled.catalog.revision(), selected.revision());
    }

    // A changed shadowed candidate affects the revision, not the rendered catalog.
    install(global, FLAT, "Updated shadowed global creator", true);
    let changed = context(catalog(&roots));
    assert_ne!(ctx.catalog.revision(), changed.catalog.revision());
    assert_eq!(ctx.prompt_catalog(), changed.prompt_catalog());
}

#[test]
fn builtin_is_fallback_when_no_filesystem_scope_can_select_the_name() {
    use SkillEntryScope::{Builtin, Global, Project};
    use SkillSelectionStatus::{Ambiguous, Selected, Shadowed, Unavailable};
    let dir = tempfile::tempdir().unwrap();
    let roots = FixedSkillRoots::fixture(Some(&dir.path().join("home")), &dir.path().join("work"));
    let global = roots.global().unwrap();
    let project = roots.project();
    std::fs::create_dir_all(project).unwrap();
    std::fs::write(project.join(FLAT), "not a skill").unwrap();
    let malformed = catalog(&roots);
    assert_eq!(rows(&malformed), [(Builtin, None, Selected)]);
    assert_eq!(malformed.invalid_candidates.len(), 1);
    assert_eq!(
        malformed.invalid_candidates[0].scope,
        FixedSkillScope::Project
    );

    install(project, FLAT, "Project flat creator", true);
    install(project, PACKAGE, "Project package creator", true);
    assert_eq!(
        rows(&catalog(&roots)),
        [
            (Builtin, None, Selected),
            (Project, Some(FLAT), Ambiguous),
            (Project, Some(PACKAGE), Ambiguous)
        ]
    );
    install(global, FLAT, "Global creator", true);
    assert_eq!(
        rows(&catalog(&roots)),
        [
            (Builtin, None, Shadowed),
            (Global, Some(FLAT), Selected),
            (Project, Some(FLAT), Ambiguous),
            (Project, Some(PACKAGE), Ambiguous)
        ]
    );

    // The scanner sees valid project candidates before reaching a depth error.
    std::fs::create_dir_all(project.join("too/deep/a/b/c/d/e")).unwrap();
    let discovery = discover_skills(&roots);
    assert_eq!(discovery.incomplete_scopes, [FixedSkillScope::Project]);
    let non_strict = SkillCatalog::from_discovery(discovery, SkillsConfig::default()).unwrap();
    assert_eq!(
        rows(&non_strict),
        [
            (Builtin, None, Shadowed),
            (Global, Some(FLAT), Selected),
            (Project, Some(FLAT), Unavailable),
            (Project, Some(PACKAGE), Unavailable)
        ]
    );
    std::fs::remove_file(global.join(FLAT)).unwrap();
    assert_eq!(
        rows(&catalog(&roots)),
        [
            (Builtin, None, Selected),
            (Project, Some(FLAT), Unavailable),
            (Project, Some(PACKAGE), Unavailable)
        ]
    );
}

#[test]
fn a_pinned_builtin_does_not_inherit_resources_from_a_winning_package() {
    let dir = tempfile::tempdir().unwrap();
    let roots = FixedSkillRoots::fixture(Some(&dir.path().join("home")), dir.path());
    let mut existing = context(catalog(&roots));
    let name = CREATOR.parse().unwrap();
    let pin = existing
        .resolve(&name, SkillInvocationOrigin::Model)
        .unwrap();
    existing.pins = ActiveSkills::from_snapshots([pin.clone()]).unwrap();
    let request = SkillReadRequest {
        skill: name.clone(),
        resource: "checklist.md".into(),
        cursor: None,
    };
    assert!(
        existing
            .read_resource(&request)
            .unwrap_err()
            .to_string()
            .contains("body-only")
    );
    install(roots.project(), PACKAGE, "Packaged creator", true);
    std::fs::write(
        roots.project().join("skill-creator/checklist.md"),
        "Package text",
    )
    .unwrap();
    existing.catalog = Arc::new(catalog(&roots));
    assert_eq!(
        existing
            .resolve(&name, SkillInvocationOrigin::Explicit)
            .unwrap(),
        pin
    );
    assert_eq!(
        existing
            .prompt_catalog()
            .entries
            .iter()
            .find(|e| e.name == name)
            .unwrap()
            .description,
        "Packaged creator"
    );
    assert!(
        existing
            .read_resource(&request)
            .unwrap_err()
            .to_string()
            .contains("body-only")
    );

    let mut fresh = SkillContext {
        pins: ActiveSkills::default(),
        ..existing
    };
    let winner = fresh
        .resolve(&name, SkillInvocationOrigin::Explicit)
        .unwrap();
    assert_ne!(winner.digest(), pin.digest());
    fresh.pins = ActiveSkills::from_snapshots([winner]).unwrap();
    assert_eq!(
        fresh.read_resource(&request).unwrap().contents,
        "Package text"
    );
}
