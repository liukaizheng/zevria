//! Mode assignment transactions. The shared lock and atomic TOML replacement
//! preserve unrelated settings; the sibling provider catalog is read-only.
use crate::{config::Config, settings};
use anyhow::Context as _;
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};
use toml_edit::{Item, Value};
use zevria_foundation::{ModelRole, ServiceTier, config::models_path_for};
use zevria_model::models::{ModelSelection, ModelSettingsService};
use zevria_provider::validate_service_tier;

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;

pub fn load(config_path: &Path) -> anyhow::Result<Config> {
    Config::load_existing(config_path, &models_path_for(config_path))
}

pub fn revision(config: &Config) -> anyhow::Result<String> {
    let bytes =
        serde_json::to_vec(&(&config.providers, &config.modes, &config.session.compaction))?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub(crate) struct LocalModelSettings {
    pub config_path: PathBuf,
    pub models_path: PathBuf,
}

impl LocalModelSettings {
    fn transaction(
        &self,
        expected_revision: &str,
        prepare: impl FnOnce(&Config, &str, &str) -> anyhow::Result<(String, String)>,
    ) -> anyhow::Result<String> {
        settings::transaction(&self.config_path, |before| {
            let catalog = settings::read_regular(&self.models_path)?;
            let current = Config::parse_at(before, &catalog, &self.models_path)?;
            anyhow::ensure!(
                revision(&current)? == expected_revision,
                "model configuration changed externally; reopen this session before writing"
            );
            let result = prepare(&current, before, &catalog)?;
            anyhow::ensure!(
                settings::read_regular(&self.models_path)? == catalog,
                "model catalog changed while preparing the update; nothing was written"
            );
            // The outer transaction rechecks TOML immediately before publishing.
            Ok(result)
        })
    }
}

impl ModelSettingsService for LocalModelSettings {
    fn validate(&self, expected_revision: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            revision(&load(&self.config_path)?)? == expected_revision,
            "model configuration changed externally; reopen this session to adopt the new catalog/assignments"
        );
        Ok(())
    }

    fn save(
        &self,
        expected_revision: &str,
        role: ModelRole,
        target: &ModelSelection,
    ) -> anyhow::Result<String> {
        anyhow::ensure!(
            matches!(role, ModelRole::Build | ModelRole::Plan),
            "only Build or Plan may be changed"
        );
        self.transaction(expected_revision, |current, before, catalog| {
            let candidate = current
                .routing()
                .catalog()
                .find(|entry| entry.profile == target.profile)
                .context("selected model is no longer configured")?;
            anyhow::ensure!(
                candidate.reasoning_levels.contains(&target.reasoning_level),
                "reasoning level {} is not configured for {}",
                target.reasoning_level,
                target.profile
            );
            validate_service_tier(
                &target.profile,
                &candidate.service_tiers,
                target.service_tier,
                &format!("modes.{}", role.name()),
            )?;
            current
                .compaction_policy()
                .with_role(role, candidate.context_policy())?;
            let (after, next_revision) = if current.modes.for_role(role).selection() == *target {
                (before.to_string(), expected_revision.to_string())
            } else {
                let mut document = before.parse::<toml_edit::DocumentMut>()?;
                let assignment = document
                    .get_mut("modes")
                    .and_then(Item::as_table_like_mut)
                    .and_then(|modes| modes.get_mut(role.name()))
                    .context("cannot locate existing mode assignment")?;
                let table = assignment
                    .as_table_like_mut()
                    .context("cannot edit existing mode assignment")?;
                for (key, text) in [
                    ("provider", target.profile.provider.clone()),
                    ("model", target.profile.model.clone()),
                    ("reasoning_level", target.reasoning_level.to_string()),
                ] {
                    let value = table
                        .get_mut(key)
                        .and_then(Item::as_value_mut)
                        .context("cannot locate existing mode assignment field")?;
                    // Do not reformat unchanged values (including literal/quoted strings).
                    if value.as_str() != Some(&text) {
                        let decor = value.decor().clone();
                        *value = toml_edit::Value::from(text);
                        *value.decor_mut() = decor;
                    }
                }
                edit_service_tier(assignment, target.service_tier)?;
                let after = document.to_string();
                let prepared = Config::parse_at(&after, catalog, &self.models_path)?;
                anyhow::ensure!(
                    prepared.modes.for_role(role).selection() == *target,
                    "prepared assignment differs from selection"
                );
                let revision = revision(&prepared)?;
                (after, revision)
            };
            Ok((after, next_revision))
        })
    }
}

fn edit_service_tier(assignment: &mut Item, tier: Option<ServiceTier>) -> anyhow::Result<()> {
    const KEY: &str = "service_tier";
    if let Some(tier) = tier
        && let Some(Value::String(value)) = assignment.get_mut(KEY).and_then(Item::as_value_mut)
    {
        if value.value() != tier.as_str() {
            let repr = value.display_repr();
            let quote = ["'''", "\"\"\"", "'", "\""]
                .into_iter()
                .find(|quote| repr.starts_with(quote))
                .unwrap_or("\"");
            let mut replacement: Value = format!("{quote}{tier}{quote}").parse()?;
            *replacement.decor_mut() = value.decor().clone();
            let Value::String(replacement) = replacement else {
                unreachable!("quoted tier")
            };
            *value = replacement;
        }
        return Ok(());
    }

    if let Some(table) = assignment.as_inline_table_mut() {
        // Without a trailing comma, toml_edit stores the trivia before `}` on
        // the last value. Move it when a different value becomes the tail.
        let has_trailing_comma = table.trailing_comma();
        match tier {
            Some(tier) => {
                let mut value = Value::from(tier.as_str());
                if !has_trailing_comma
                    && let Some((_, tail)) = table.iter_mut().last()
                    && let Some(suffix) = tail.decor().suffix().cloned()
                {
                    tail.decor_mut().set_suffix("");
                    value.decor_mut().set_suffix(suffix);
                }
                table.insert(KEY, value);
            }
            None => {
                let was_tail = table.iter().last().is_some_and(|(key, _)| key == KEY);
                let removed = table.remove(KEY);
                if was_tail
                    && !has_trailing_comma
                    && let Some(suffix) = removed.as_ref().and_then(|value| value.decor().suffix())
                    && let Some((_, tail)) = table.iter_mut().last()
                {
                    if let Some(prior) = tail.decor().suffix().and_then(|raw| raw.as_str())
                        && prior.contains('#')
                    {
                        let merged = format!("{prior}{}", suffix.as_str().unwrap_or_default());
                        tail.decor_mut().set_suffix(merged);
                    } else {
                        tail.decor_mut().set_suffix(suffix.clone());
                    }
                }
            }
        }
    } else if let Some(table) = assignment.as_table_mut() {
        match tier {
            Some(tier) => {
                table.insert(KEY, toml_edit::value(tier.as_str()));
            }
            None => {
                table.remove(KEY);
            }
        }
    }
    Ok(())
}
