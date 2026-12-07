//! Containment for Antigravity's provider-owned brain directory.

use std::path::{Component, Path, PathBuf};

use crate::config::EnsembleAgentConfig;
#[cfg(not(windows))]
use zevria_foundation::contained_read::RelativePath;
use zevria_foundation::contained_read::{FileSnapshot, OpenedRoot, ReadError, file_snapshot};

use super::super::{artifact_snapshot::require_single_link, platform_home_directory};

pub(super) struct BrainRoot {
    path: PathBuf,
    workspace: PathBuf,
}

#[derive(Clone)]
pub(super) struct SessionArtifacts {
    directory: PathBuf,
    workspace: PathBuf,
}

pub(super) struct ArtifactTarget {
    pub(super) path: PathBuf,
    pub(super) markdown: bool,
    pub(super) directory_identity: Option<String>,
    pub(super) file_version: Option<FileSnapshot>,
}

impl BrainRoot {
    pub(super) fn new(agent: &EnsembleAgentConfig, workspace: &Path) -> Result<Self, String> {
        Self::resolve(&agent.args, platform_home_directory().as_deref(), workspace)
    }

    pub(super) fn resolve(
        args: &[String],
        home: Option<&Path>,
        workspace: &Path,
    ) -> Result<Self, String> {
        let (gemini, app_data) = directory_args(args)?;
        let gemini = Path::new(gemini.unwrap_or(".gemini"));
        let app_data = Path::new(app_data.unwrap_or("antigravity-cli"));
        let base = if app_data.is_absolute() {
            app_data.to_path_buf()
        } else if gemini.is_absolute() {
            gemini.join(app_data)
        } else {
            home.ok_or("cannot resolve the Antigravity home directory")?
                .join(gemini)
                .join(app_data)
        };
        let path = normalize_absolute(&base.join("brain"))?;
        let workspace = normalize_absolute(workspace)?;
        outside_workspace(&path, &workspace)?;
        Ok(Self { path, workspace })
    }

    pub(super) fn session(&self, session_id: &str) -> Result<SessionArtifacts, String> {
        validate_session_id(session_id)?;
        let directory = self.path.join(session_id);
        outside_workspace(&directory, &self.workspace)?;
        Ok(SessionArtifacts {
            directory,
            workspace: self.workspace.clone(),
        })
    }
}

impl SessionArtifacts {
    pub(super) fn validate_reported_target(&self, path: &Path) -> Result<ArtifactTarget, String> {
        // agy can prepend a slash to a Windows drive-absolute path in ACP.
        // Remove only that slash; the result still needs strict validation.
        #[cfg(windows)]
        if let Some(reported) = path.to_str()
            && let [b'/', drive, b':', b'/', ..] = reported.as_bytes()
            && drive.is_ascii_alphabetic()
        {
            return self.validate_target(Path::new(&reported[1..]));
        }
        self.validate_target(path)
    }

    #[cfg(not(windows))]
    pub(super) fn validate_target(&self, path: &Path) -> Result<ArtifactTarget, String> {
        let path = normalize_absolute(path)?;
        let relative = path
            .strip_prefix(&self.directory)
            .map_err(|_| outside_session(&path))?;
        let mut components = relative.components();
        let first = components
            .next()
            .ok_or("missing Antigravity artifact filename")?;
        let markdown = components.as_path().as_os_str().is_empty()
            && path.extension().is_some_and(|extension| extension == "md");
        let scratch = first.as_os_str() == "scratch" && components.next().is_some();
        if !markdown && !scratch {
            return Err(format!(
                "Antigravity mutation target {} is not a direct Markdown artifact or inside session scratch",
                path.display()
            ));
        }
        let parent = path.parent().ok_or("missing Antigravity artifact parent")?;
        let name = Path::new(
            path.file_name()
                .ok_or("missing Antigravity artifact filename")?,
        );
        let relative = RelativePath::new(name).map_err(|error| error.to_string())?;
        let mut directory_identity = None;
        let mut file_version = None;
        if let Some(root) = outside_workspace(parent, &self.workspace)? {
            directory_identity = Some(root.identity().map_err(|error| error.to_string())?);
            match root.open_file(&relative) {
                Ok(file) => {
                    let snapshot = file_snapshot(&file).map_err(|error| error.to_string())?;
                    require_single_link(&snapshot)?;
                    file_version = Some(snapshot);
                }
                Err(error) if missing(&error) => {}
                Err(error) => {
                    return Err(format!(
                        "unsafe Antigravity artifact {}: {error}",
                        path.display()
                    ));
                }
            }
        }
        Ok(ArtifactTarget {
            path,
            markdown,
            directory_identity,
            file_version,
        })
    }

    #[cfg(windows)]
    pub(super) fn validate_target(&self, path: &Path) -> Result<ArtifactTarget, String> {
        use super::super::windows_artifact_path::{Directory, Workspace};
        use zevria_foundation::windows_io;

        let path = normalize_absolute(path)?;
        if path.starts_with(&self.workspace) {
            return Err(outside_session(&path));
        }
        let parent = path.parent().ok_or("missing Antigravity artifact parent")?;
        let name = path
            .file_name()
            .ok_or("missing Antigravity artifact filename")?;
        // Casing and 8.3 aliases keep the same component depth. Select the
        // possible root at that depth; the paired protected walks prove it.
        let depth = parent
            .components()
            .count()
            .checked_sub(self.directory.components().count())
            .ok_or_else(|| outside_session(&path))?;
        let markdown = depth == 0;
        let permitted = if markdown {
            self.directory.clone()
        } else {
            self.directory.join("scratch")
        };
        let supplied = parent
            .ancestors()
            .nth(depth.saturating_sub(1))
            .expect("checked ancestor depth");
        let suffix = parent
            .strip_prefix(supplied)
            .expect("ancestor is a lexical prefix");
        let workspace = Workspace::open(&self.workspace).map_err(|error| {
            format!("cannot verify the Antigravity workspace boundary: {error}")
        })?;
        let target_dir =
            Directory::open_external_descendant(supplied, &permitted, suffix, &workspace)
                .map_err(|error| format!("{} or unsafe: {error}", outside_session(&path)))?;
        let unsafe_target = |error: std::io::Error| {
            format!("unsafe Antigravity artifact {}: {error}", path.display())
        };
        let (name, file_version) = match target_dir.open_file(name).map_err(unsafe_target)? {
            Some(file) => {
                let snapshot = file_snapshot(&file).map_err(|error| error.to_string())?;
                require_single_link(&snapshot)?;
                // Use the stored basename so mixed-case and short aliases
                // agree on the same report/known-plan key. Do not follow a
                // path to obtain that spelling: the file is already open.
                let spelling = windows_io::normalized_handle_path(&file).map_err(unsafe_target)?;
                let name = spelling
                    .file_name()
                    .ok_or("missing Antigravity artifact filename")?
                    .to_owned();
                (name, Some(snapshot))
            }
            None => (name.to_owned(), None),
        };
        let stable_path = if markdown {
            permitted
        } else {
            target_dir.normalized_path().map_err(unsafe_target)?
        }
        .join(name);
        if markdown
            && !stable_path
                .extension()
                .is_some_and(|extension| extension == "md")
        {
            return Err(format!(
                "Antigravity mutation target {} is not a direct Markdown artifact",
                path.display()
            ));
        }
        Ok(ArtifactTarget {
            path: stable_path,
            markdown,
            directory_identity: target_dir.existing_identity().map(str::to_owned),
            file_version,
        })
    }
}

fn outside_session(path: &Path) -> String {
    format!(
        "Antigravity mutation target {} is outside its session artifact directory",
        path.display()
    )
}

fn directory_args(args: &[String]) -> Result<(Option<&str>, Option<&str>), String> {
    let (mut gemini, mut app_data) = (None, None);
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(flag, value)| (flag, Some(value)));
        let slot = match flag {
            "--gemini-dir" | "--gemini_dir" => &mut gemini,
            "--app-data-dir" | "--app_data_dir" => &mut app_data,
            _ => continue,
        };
        let value = inline
            .or_else(|| args.next().filter(|next| !next.starts_with("--")))
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| format!("Antigravity {flag} must have a nonempty directory value"))?;
        if slot.replace(value).is_some() {
            return Err(format!("Antigravity {flag} was configured more than once"));
        }
    }
    Ok((gemini, app_data))
}

fn validate_session_id(id: &str) -> Result<(), String> {
    // Use one portable storage component even when the host is Unix. In
    // particular, its interpretation must not change on Windows.
    let base = id
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    if id.is_empty()
        || id.ends_with(['.', ' '])
        || device
        || id
            .chars()
            .any(|c| c.is_control() || ":/\\<>\"|?*".contains(c))
    {
        return Err(format!(
            "invalid Antigravity ACP session ID for artifact storage: {id:?}"
        ));
    }
    Ok(())
}

fn normalize_absolute(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(format!(
            "Antigravity artifact path must be absolute without traversal: {}",
            path.display()
        ));
    }
    #[cfg(windows)]
    return zevria_foundation::windows_io::normalize_disk_path(path)
        .map_err(|error| error.to_string());
    #[cfg(not(windows))]
    {
        // The filesystem APIs and agy can report different spellings for these
        // macOS system aliases. No other symlink is normalized out of the path.
        #[cfg(target_os = "macos")]
        for (alias, physical) in [("/var", "/private/var"), ("/tmp", "/private/tmp")] {
            if let Ok(suffix) = path.strip_prefix(alias)
                && std::fs::canonicalize(alias).is_ok_and(|actual| actual == Path::new(physical))
            {
                return Ok(Path::new(physical).join(suffix).components().collect());
            }
        }
        Ok(path.components().collect())
    }
}

/// Compare directory identity as well as lexical paths (e.g. Windows casing
/// and short-name aliases). An absent suffix is fine, but every existing
/// ancestor must open without following symlinks or reparse points.
fn outside_workspace(directory: &Path, workspace: &Path) -> Result<Option<OpenedRoot>, String> {
    let workspace_error = || {
        format!(
            "Antigravity artifact directory {} is inside the ensemble workspace",
            directory.display()
        )
    };
    if directory.starts_with(workspace) {
        return Err(workspace_error());
    }
    let boundary_error =
        |error| format!("cannot verify the Antigravity workspace boundary: {error}");
    // Keep the workspace handle alive throughout the ancestry checks. The
    // stored identity must continue to refer to an owned directory.
    let workspace_root = open_directory(workspace).map_err(boundary_error)?;
    let workspace_identity = workspace_root.identity().map_err(boundary_error)?;
    let mut opened = None;
    for ancestor in directory
        .ancestors()
        .take_while(|ancestor| ancestor.is_absolute())
    {
        match open_directory(ancestor) {
            Ok(root) => {
                if root.identity().map_err(|error| error.to_string())? == workspace_identity {
                    return Err(workspace_error());
                }
                if ancestor == directory {
                    opened = Some(root);
                }
            }
            Err(error) if missing(&error) => {}
            Err(error) => {
                return Err(format!(
                    "unsafe Antigravity artifact directory {}: {error}",
                    ancestor.display()
                ));
            }
        }
    }
    Ok(opened)
}

fn open_directory(path: &Path) -> Result<OpenedRoot, ReadError> {
    #[cfg(unix)]
    if path == Path::new("/") {
        return OpenedRoot::open(path);
    }
    OpenedRoot::open_absolute(path)
}

fn missing(error: &ReadError) -> bool {
    matches!(error, ReadError::Io(error) if error.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(test)]
#[path = "antigravity_path_tests.rs"]
mod tests;
