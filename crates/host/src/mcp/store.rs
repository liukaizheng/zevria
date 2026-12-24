use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, ensure};
use sha2::{Digest as _, Sha256};
use zevria_foundation::{
    McpProjectView, McpServerName, McpServerOrigin,
    config::mcp_path_for,
    contained_read::{self, OpenedRoot, ReadError, RelativePath},
};
use zevria_mcp::{McpServerConfig, McpSettings};

use super::{McpConfig, McpConfigPersister, McpConfigSource, digest};
use crate::settings;

const LIMIT: usize = 1024 * 1024;
const PROJECT: &str = ".zevria/mcp.toml";

fn parse_main_settings(bytes: &[u8]) -> anyhow::Result<McpSettings> {
    let contents =
        std::str::from_utf8(bytes).map_err(|_| anyhow::anyhow!("invalid config.toml UTF-8"))?;
    let document = crate::config::partial_document(contents)?;
    crate::config::parse_mcp_settings(&document)
}

fn parse_servers(
    bytes: &[u8],
    path: &Path,
    project: bool,
) -> anyhow::Result<BTreeMap<McpServerName, McpServerConfig>> {
    // Never propagate TOML/serde errors: they contain excerpts of the input.
    let invalid = || anyhow::anyhow!("invalid mcp.toml syntax, field, or value");
    let document: toml::Table = toml::from_str(std::str::from_utf8(bytes).map_err(|_| invalid())?)
        .map_err(|_| invalid())?;
    let mut servers = BTreeMap::new();
    for (key, value) in document {
        if key == "mcp"
            && value.as_table().is_some_and(|table| {
                table.contains_key("servers")
                    || table.is_empty()
                    || table.keys().all(|k| {
                        matches!(
                            k.as_str(),
                            "enabled"
                                | "startup_timeout_seconds"
                                | "tool_timeout_seconds"
                                | "max_output_bytes"
                        )
                    })
            })
        {
            anyhow::bail!(
                "mcp.toml defines servers directly as [<name>] tables; put global [mcp] settings in config.toml"
            );
        }
        let name: McpServerName = key.parse().map_err(|_| invalid())?;
        let mut spec: McpServerConfig = value.try_into().map_err(|_| invalid())?;
        spec.validate().map_err(|_| invalid())?;
        spec.bind_config_directory(path.parent().unwrap());
        servers.insert(name, spec);
    }
    ensure!(
        !project || !servers.is_empty(),
        "no project MCP servers defined"
    );
    Ok(servers)
}

pub(crate) fn check_main_path(path: &Path) -> anyhow::Result<()> {
    ensure!(
        path.file_name()
            .is_some_and(|s| !s.eq_ignore_ascii_case("mcp.toml")),
        "main configuration and mcp.toml must be distinct files"
    );
    Ok(())
}

#[derive(Clone)]
pub struct LocalMcpConfigStore {
    main: PathBuf,
    global: PathBuf,
    workspace: PathBuf,
    home: Option<PathBuf>,
}

struct Document {
    bytes: Vec<u8>,
    digest: String,
    identity: String,
}

fn read(root: &Path, relative: &Path) -> anyhow::Result<Option<Document>> {
    let open = || -> Result<_, ReadError> {
        let root = OpenedRoot::open(root)?;
        root.open_file(&RelativePath::new(relative)?)
    };
    let file = match open() {
        Ok(file) => file,
        Err(ReadError::Io(error)) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let snapshot = contained_read::file_snapshot(&file)?;
    ensure!(
        snapshot.links == 1,
        "MCP configuration cannot be hard-linked"
    );
    let bytes = contained_read::read_regular(file, LIMIT)?;
    Ok(Some(Document {
        digest: digest(&bytes),
        bytes,
        identity: snapshot.identity,
    }))
}

fn version(document: &Option<Document>) -> String {
    document.as_ref().map_or_else(
        || "missing".into(),
        |d| format!("{}:{}", d.identity, d.digest),
    )
}

impl LocalMcpConfigStore {
    /// Capture paths once; never consult a shell's working directory on reload.
    pub fn new(main: &Path, workspace: &Path) -> anyhow::Result<Self> {
        check_main_path(main)?;
        let main = std::path::absolute(main)?;
        let workspace = workspace
            .canonicalize()
            .context("cannot resolve MCP workspace")?;
        let home = zevria_foundation::runtime_paths::home_dir()
            .ok()
            .and_then(|home| home.canonicalize().ok());
        Ok(Self {
            global: mcp_path_for(&main),
            main,
            workspace,
            home,
        })
    }

    fn check_paths(&self) -> anyhow::Result<bool> {
        let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let global = canonical(&self.global);
        let project = canonical(&self.workspace.join(PROJECT));
        let main = canonical(&self.main);
        ensure!(
            main != global && main != project,
            "main and MCP configurations must not alias each other"
        );
        // Only the default ~/.zevria/mcp.toml in the home workspace is global-only.
        let at_home = self.home.as_ref() == Some(&self.workspace)
            && canonical(self.global.parent().unwrap()) == self.workspace.join(".zevria");
        ensure!(
            at_home || global != project,
            "global and project mcp.toml paths must not alias each other"
        );
        Ok(!at_home)
    }

    fn read_main(&self) -> anyhow::Result<Option<Document>> {
        let parent = self
            .main
            .parent()
            .context("main configuration has no parent")?;
        let name = self
            .main
            .file_name()
            .context("main configuration has no filename")?;
        read(parent, Path::new(name)).context("cannot safely read config.toml")
    }

    fn read_global(&self) -> anyhow::Result<Option<Document>> {
        read(self.global.parent().unwrap(), Path::new("mcp.toml"))
            .context("cannot safely read global mcp.toml")
    }

    fn read_project(&self) -> anyhow::Result<Option<Document>> {
        read(&self.workspace, Path::new(PROJECT))
    }

    fn expected(&self, revision: &str) -> anyhow::Result<McpConfigSource> {
        let source = self.load()?;
        ensure!(
            source.revision == revision,
            "MCP configuration changed; reload before writing"
        );
        Ok(source)
    }
}

impl McpConfigPersister for LocalMcpConfigStore {
    fn load(&self) -> anyhow::Result<McpConfigSource> {
        let separate = self.check_paths()?;
        let settings = match self.read_main()? {
            Some(doc) => {
                parse_main_settings(&doc.bytes).context("invalid global [mcp] in config.toml")?
            }
            None => McpSettings::default(),
        };
        let global = self.read_global()?;
        let servers = match &global {
            Some(doc) => {
                parse_servers(&doc.bytes, &self.global, false).context("invalid global mcp.toml")?
            }
            None => BTreeMap::new(),
        };
        let mut config = McpConfig::from_settings(settings, servers);
        let mut revision = Sha256::new();
        for path in [&self.workspace, &self.global] {
            revision.update(path.as_os_str().as_encoded_bytes());
            revision.update([0]);
        }
        revision.update([u8::from(settings.enabled)]);
        revision.update(settings.startup_timeout_seconds.to_be_bytes());
        revision.update(settings.tool_timeout_seconds.to_be_bytes());
        revision.update((settings.max_output_bytes as u64).to_be_bytes());
        revision.update(version(&global));
        let mut project_servers = BTreeMap::new();
        let mut project = None;
        if separate {
            let path = self.workspace.join(PROJECT);
            let file = path.to_string_lossy().escape_debug().to_string();
            match self.read_project() {
                Ok(doc) => {
                    revision.update(version(&doc));
                    if let Some(doc) = doc {
                        let error = match parse_servers(&doc.bytes, &path, true) {
                            Ok(local) => {
                                for (name, spec) in local {
                                    // Replace the entire definition, including a disabled one.
                                    let replaced =
                                        config.servers.insert(name.clone(), spec).is_some();
                                    project_servers.insert(name, replaced);
                                }
                                None
                            }
                            Err(error) => Some(format!(
                                "Invalid project mcp.toml: {error}. No project servers loaded."
                            )),
                        };
                        project = Some(McpProjectView { file, error });
                    }
                }
                Err(_) => {
                    revision.update(b"unreadable");
                    project = Some(McpProjectView {
                        file,
                        error: Some("Cannot safely read project mcp.toml. Use a regular file up to 1 MiB without links.".into()),
                    });
                }
            }
        }
        Ok(McpConfigSource {
            config,
            revision: super::hex(&revision.finalize()),
            global_file: Some(self.global.to_string_lossy().escape_debug().to_string()),
            project,
            project_servers,
        })
    }

    fn set_enabled(
        &self,
        expected_revision: &str,
        server: &McpServerName,
        enabled: bool,
    ) -> anyhow::Result<McpConfigSource> {
        let source = self.expected(expected_revision)?;
        let spec = source
            .config
            .servers
            .get(server)
            .with_context(|| format!("unknown configured MCP server '{server}'"))?;
        if spec.enabled == enabled {
            return Ok(source);
        }
        let local = source.origin(server) == McpServerOrigin::Project;
        let path = if local {
            self.workspace.join(PROJECT)
        } else {
            self.global.clone()
        };
        let _lock = settings::lock_configuration(&path)?;
        settings::regular_writable(&path)?;
        let before = if local {
            self.read_project()?
        } else {
            self.read_global()?
        }
        .context("MCP configuration disappeared")?;
        self.expected(expected_revision)?;
        let mut expected = parse_servers(&before.bytes, &path, local)?;
        let entry = expected.get_mut(server).context("MCP server disappeared")?;
        ensure!(entry == spec, "MCP server changed");
        entry.enabled = enabled;
        let after = edit_enabled(std::str::from_utf8(&before.bytes)?, server, enabled)?;
        ensure!(
            after.len() <= LIMIT && parse_servers(after.as_bytes(), &path, local)? == expected,
            "MCP edit would change unrelated settings"
        );
        zevria_foundation::atomic_file::replace_checked(&path, after.as_bytes(), || {
            self.expected(expected_revision)?;
            settings::regular_writable(&path)?;
            let current = if local {
                self.read_project()?
            } else {
                self.read_global()?
            };
            ensure!(
                current.is_some_and(|d| d.identity == before.identity && d.bytes == before.bytes),
                "MCP file changed while editing"
            );
            Ok(())
        })
        .map_err(|_| {
            anyhow::anyhow!("MCP file changed or could not be safely replaced; reload and retry")
        })?;
        self.load()
    }
}

/// Patch existing booleans by their TOML span. A whole-document serialization
/// could otherwise change CRLFs or add a final newline to the original bytes.
fn edit_enabled(before: &str, server: &McpServerName, enabled: bool) -> anyhow::Result<String> {
    let document = toml_edit::Document::parse(before)
        .map_err(|_| anyhow::anyhow!("cannot edit MCP configuration"))?;
    let table = &document[server.as_str()];
    if let Some(item) = table.get("enabled") {
        let range = item.span().context("cannot locate MCP enabled value")?;
        let mut after = before.to_owned();
        after.replace_range(range, &enabled.to_string());
        return Ok(after);
    }
    let mut document = document.into_mut();
    document[server.as_str()]["enabled"] = toml_edit::value(enabled);
    let mut after = document.to_string();
    if !before.ends_with('\n') {
        after = after.trim_end_matches('\n').to_owned();
    }
    if before.contains("\r\n") {
        after = after.replace('\n', "\r\n");
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_boolean_or_missing_field_is_edited() {
        let server = "fixture".parse().unwrap();
        for before in [
            "[fixture]\r\ncommand='x'\r\nenabled=true # comment",
            "[fixture]\ncommand='x'\nenabled = true\n",
            "fixture = { command = 'x', enabled = true }",
        ] {
            assert_eq!(
                edit_enabled(before, &server, false).unwrap(),
                before.replace("true", "false")
            );
        }
        let before = "[fixture]\r\ncommand = 'x' # comment";
        assert_eq!(
            edit_enabled(before, &server, false).unwrap(),
            format!("{before}\r\nenabled = false")
        );
    }

    #[test]
    fn writes_check_both_files_and_reject_identical_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".zevria")).unwrap();
        let main = root.join("custom.toml");
        let global = mcp_path_for(&main);
        let original = "[global]\ncommand='fixture'";
        std::fs::write(&global, original).unwrap();
        let store = LocalMcpConfigStore::new(&main, root).unwrap();
        let revision = store.load().unwrap().revision;
        std::fs::write(root.join(PROJECT), "[project]\ncommand='no'").unwrap();
        let reject = |revision: &str| {
            assert!(
                store
                    .set_enabled(revision, &"global".parse().unwrap(), false)
                    .is_err()
            )
        };
        reject(&revision);
        let revision = store.load().unwrap().revision;
        std::fs::rename(&global, root.join("old")).unwrap();
        std::fs::write(&global, original).unwrap();
        reject(&revision);
        assert_eq!(std::fs::read_to_string(global).unwrap(), original);
    }

    #[test]
    fn main_mcp_settings_control_revision_while_unrelated_main_edits_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let main = root.join("config.toml");
        let global = mcp_path_for(&main);
        std::fs::write(&global, "[mcp]\ncommand='literal-mcp-server'\n").unwrap();
        let store = LocalMcpConfigStore::new(&main, root).unwrap();
        let initial = store.load().unwrap();
        assert!(initial.config.enabled);
        assert!(initial.config.servers.contains_key(&"mcp".parse().unwrap()));

        std::fs::write(&main, "[theme]\nname = 'ocean'\n").unwrap();
        assert_eq!(store.load().unwrap().revision, initial.revision);

        std::fs::write(
            &main,
            "[theme]\nname = 'ocean'\n[mcp]\nenabled = false\nstartup_timeout_seconds = 12\n",
        )
        .unwrap();
        let updated = store.load().unwrap();
        assert_ne!(updated.revision, initial.revision);
        assert!(!updated.config.enabled);
        assert_eq!(updated.config.startup_timeout_seconds, 12);
    }

    #[test]
    fn legacy_mcp_wrappers_in_mcp_toml_are_rejected_without_leaking_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.toml");
        for legacy in [
            "[mcp]\nenabled = false",
            "[mcp]\nenabled = 'private-secret'",
            "[mcp.servers.docs]\ncommand = 'private-secret'",
            "[mcp]",
        ] {
            let error = parse_servers(legacy.as_bytes(), &path, false)
                .unwrap_err()
                .to_string();
            assert!(error.contains("config.toml"), "{error}");
            assert!(!error.contains("private-secret"), "{error}");
        }
    }
}
