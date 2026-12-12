//! Binary-owned, body-only definitions. Only discovery catalogs compose them.

use std::{collections::BTreeSet, sync::OnceLock};

use anyhow::Context as _;

use super::{SKILL_CATALOG_DESCRIPTION_BYTES, SkillDefinition, SkillLayout, SkillSource, parser};

/// Embedded native sources keyed by their flat filename stem.
#[doc(hidden)]
pub const BUILTIN_SKILL_DOCUMENTS: &[(&str, &str)] = &[
    (
        "mcp-setup",
        include_str!("../../../../docs/builtin-skills/mcp-setup.md"),
    ),
    (
        "skill-creator",
        include_str!("../../../../docs/builtin-skills/skill-creator.md"),
    ),
];

pub(super) fn definitions() -> anyhow::Result<&'static [SkillDefinition]> {
    static REGISTRY: OnceLock<anyhow::Result<Vec<SkillDefinition>>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| parse_registry(BUILTIN_SKILL_DOCUMENTS))
        .as_deref()
        .map_err(|error| anyhow::anyhow!("{error:#}"))
}

fn parse_registry(documents: &[(&str, &str)]) -> anyhow::Result<Vec<SkillDefinition>> {
    let mut names = BTreeSet::new();
    let mut definitions = Vec::with_capacity(documents.len());
    for &(stem, source) in documents {
        let definition = parse_definition(stem, source)
            .with_context(|| format!("invalid built-in skill {stem:?}"))?;
        anyhow::ensure!(
            names.insert(definition.name().clone()),
            "duplicate built-in skill name {:?}",
            definition.name()
        );
        definitions.push(definition);
    }
    Ok(definitions)
}

fn parse_definition(stem: &str, source: &str) -> anyhow::Result<SkillDefinition> {
    let parsed = parser::parse_document(source, stem, SkillLayout::Flat)?;
    anyhow::ensure!(
        !parsed.invalid_policy && parsed.warnings.is_empty(),
        "{}",
        parsed.warnings.join("; ")
    );
    anyhow::ensure!(
        parsed.metadata.description.len() <= SKILL_CATALOG_DESCRIPTION_BYTES,
        "description exceeds the {SKILL_CATALOG_DESCRIPTION_BYTES}-byte catalog cap"
    );
    SkillDefinition::new(
        parsed.name,
        parsed.metadata.description.clone(),
        parsed.body,
        SkillSource::Builtin,
    )?
    .with_metadata(parsed.metadata, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skill::{MAX_SKILL_BYTES, SkillInvocationPolicy};

    #[test]
    fn embedded_documents_are_clean_valid_body_only_skills() {
        let registry = definitions().unwrap();
        assert_eq!(registry.len(), BUILTIN_SKILL_DOCUMENTS.len());
        assert_eq!(
            registry
                .iter()
                .map(|d| d.name().as_str())
                .collect::<Vec<_>>(),
            ["mcp-setup", "skill-creator"]
        );
        let mut names = BTreeSet::new();
        for &(stem, source) in BUILTIN_SKILL_DOCUMENTS {
            assert!(source.len() as u64 <= MAX_SKILL_BYTES);
            let parsed = parser::parse_document(source, stem, SkillLayout::Flat).unwrap();
            assert!(names.insert(parsed.name));
            assert!(!parsed.invalid_policy && parsed.warnings.is_empty());
            assert!(!parsed.body.is_empty());
            assert_eq!(
                parsed.metadata.invocation_policy,
                SkillInvocationPolicy::ModelAllowed
            );
            assert!(parsed.metadata.description.len() <= SKILL_CATALOG_DESCRIPTION_BYTES);
            let definition = registry.iter().find(|d| d.name().as_str() == stem).unwrap();
            assert_eq!(definition.metadata(), &parsed.metadata);
            assert_eq!(definition.body(), parsed.body);
            assert_eq!(definition.source(), &SkillSource::Builtin);
            assert!(definition.origin().is_none());
            let snapshot = definition.snapshot();
            snapshot.validate().unwrap();
            assert!(snapshot.provenance().is_none());
            assert_eq!(
                snapshot.body(),
                source.split_once("\n---\n").unwrap().1.trim()
            );
        }
        assert!(
            registry[0]
                .body()
                .starts_with("# Configure a Zevria MCP server")
        );
        assert!(registry[1].body().starts_with("# Author a Zevria skill"));
    }

    #[test]
    fn registry_rejects_duplicates_warnings_invalid_policy_and_oversize_sources() {
        let good = "---\nname: review\ndescription: Review changes\n---\nBody";
        assert!(
            parse_registry(&[("review", good), ("review", good)])
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
        for (declaration, diagnostic) in [
            ("permissions: true", "is inert"),
            (
                "policy:\n  allow_implicit_invocation: 'yes'",
                "invocation policy",
            ),
        ] {
            let source = good.replace("\n---\n", &format!("\n{declaration}\n---\n"));
            assert!(
                format!("{:#}", parse_registry(&[("review", &source)]).unwrap_err())
                    .contains(diagnostic)
            );
        }
        let too_large = format!("{good}{}", " ".repeat(MAX_SKILL_BYTES as usize));
        assert!(
            parse_definition("review", &too_large)
                .unwrap_err()
                .to_string()
                .contains("64 KiB")
        );
        let description = "é".repeat(SKILL_CATALOG_DESCRIPTION_BYTES / 2 + 1);
        let long_description = good.replace("Review changes", &description);
        assert!(
            parse_definition("review", &long_description)
                .unwrap_err()
                .to_string()
                .contains("catalog cap")
        );
    }
}
