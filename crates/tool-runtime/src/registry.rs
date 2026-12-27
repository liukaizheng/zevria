use super::{Execution, Registration, Tool, ToolContext, ToolExecutionError};
use std::{
    collections::HashSet,
    sync::{Arc, RwLock},
};
use zevria_model::{ToolDeclaration, ToolDeclarations};

#[derive(Default)]
pub struct RegistryBuilder(Vec<Registration>);
impl RegistryBuilder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn tool(mut self, tool: impl Tool) -> Self {
        self.0.push(Registration::builtin(tool));
        self
    }
    pub fn build(self) -> Registry {
        let registry = Registry::default();
        registry
            .publish(None, self.0)
            .expect("invalid built-in tool registry");
        registry
    }
}

/// A token identifies one publication, not a tool name or a catalog source.
/// Arc identity prevents reuse even across independent registries.
#[derive(Clone, Debug)]
pub struct Ownership(Arc<()>);
#[derive(Default, Clone)]
pub struct Registry(Arc<RwLock<Snapshot>>);
#[derive(Default, Clone)]
pub struct Snapshot(Arc<[(Ownership, Registration)]>);
impl Registry {
    pub fn snapshot(&self) -> Snapshot {
        self.0.read().unwrap().clone()
    }
    /// Replace one entire group, preserving its position. Validate before
    /// publishing; a stale token cannot remove or overwrite a newer group.
    pub fn publish(
        &self,
        previous: Option<&Ownership>,
        entries: Vec<Registration>,
    ) -> anyhow::Result<Option<Ownership>> {
        let mut names = HashSet::new();
        for entry in &entries {
            entry.declaration.validate()?;
            anyhow::ensure!(
                names.insert(&entry.declaration.name),
                "duplicate tool {}",
                entry.declaration.name
            );
        }
        let mut current = self.0.write().unwrap();
        let mut retained = Vec::with_capacity(current.0.len() + entries.len());
        let mut index = None;
        for (owner, entry) in current.0.iter() {
            if previous.is_some_and(|token| Arc::ptr_eq(&token.0, &owner.0)) {
                index.get_or_insert(retained.len());
            } else {
                anyhow::ensure!(
                    !names.contains(&entry.declaration.name),
                    "tool {} owned by another group",
                    entry.declaration.name
                );
                retained.push((owner.clone(), entry.clone()));
            }
        }
        anyhow::ensure!(
            previous.is_none() || index.is_some(),
            "obsolete tool ownership"
        );
        let at = index.unwrap_or(retained.len());
        let owner = Ownership(Arc::new(()));
        let published = !entries.is_empty();
        retained.splice(
            at..at,
            entries.into_iter().map(|entry| (owner.clone(), entry)),
        );
        *current = Snapshot(retained.into());
        Ok(published.then_some(owner))
    }
    pub async fn execute(&self, name: &str, arguments: String, context: ToolContext) -> Execution {
        let entry = self.snapshot().get(name).cloned();
        match entry {
            Some(entry) => entry.execute(arguments, context).await,
            None => Execution::finish(Err(ToolExecutionError::missing(name)), Default::default()),
        }
    }
}
impl Snapshot {
    pub fn get(&self, name: &str) -> Option<&Registration> {
        self.0
            .iter()
            .map(|(_, r)| r)
            .find(|r| r.declaration.name == name && r.available())
    }
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
    pub fn declarations(&self, filter: impl Fn(&ToolDeclaration) -> bool) -> ToolDeclarations {
        ToolDeclarations::new(self.definitions().filter(|d| filter(d)).cloned().collect())
            .expect("validated publication")
    }
    pub fn definitions(&self) -> impl Iterator<Item = &ToolDeclaration> {
        self.0
            .iter()
            .filter(|(_, r)| r.available())
            .map(|(_, r)| r.declaration.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToolName, ToolOutput};
    use tokio::sync::Barrier;
    fn echo(name: &str, value: &'static str, gate: Option<Arc<Barrier>>) -> Registration {
        Registration::dynamic(
            ToolName::new(name).unwrap(),
            "echo",
            serde_json::json!({}),
            move |_, _| {
                let gate = gate.clone();
                Box::pin(async move {
                    if let Some(gate) = gate {
                        gate.wait().await;
                        gate.wait().await;
                    }
                    Ok(ToolOutput::text(value))
                })
            },
        )
    }
    #[tokio::test]
    async fn replacement_and_revocation_do_not_retarget_an_inflight_call() {
        let tools = Registry::default();
        let gate = Arc::new(Barrier::new(2));
        let name = "mcp__fixtures__echo";
        let token = tools
            .publish(None, vec![echo(name, "first", Some(gate.clone()))])
            .unwrap()
            .unwrap();
        let old = tools.snapshot();
        assert_eq!(old.definitions().next().unwrap().strict, Some(false));
        let invoke = |tools: Registry| async move {
            tools
                .execute(name, "{}".into(), ToolContext::default())
                .await
                .output()
                .render()
        };
        let pending = tokio::spawn(invoke(tools.clone()));
        gate.wait().await;
        tools
            .publish(None, vec![echo("tail", "tail", None)])
            .unwrap();
        assert!(
            tools
                .publish(None, vec![echo(name, "collision", None)])
                .is_err()
        );
        let next = tools
            .publish(Some(&token), vec![echo(name, "next", None)])
            .unwrap()
            .unwrap();
        assert!(tools.publish(Some(&token), vec![]).is_err());
        assert!(
            tools
                .publish(Some(&token), vec![echo(name, "stale", None)])
                .is_err()
        );
        assert!(
            tools
                .publish(
                    Some(&next),
                    vec![echo(name, "one", None), echo(name, "two", None)]
                )
                .is_err()
        );
        assert_eq!(
            tools
                .snapshot()
                .definitions()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            [name, "tail"]
        );
        assert_eq!(invoke(tools.clone()).await, "next");
        tools.publish(Some(&next), vec![]).unwrap();
        assert!(!tools.snapshot().contains(name));
        assert!(old.contains(name));
        gate.wait().await;
        assert_eq!(pending.await.unwrap(), "first");
    }
}
