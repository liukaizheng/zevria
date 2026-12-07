//! Alias-aware native plan artifact confinement. Only protected opens supply
//! identity and ancestry evidence; a spelling is never authorization.
use std::{
    ffi::OsStr,
    fs::File,
    io,
    path::{Path, PathBuf},
};
use zevria_foundation::windows_io;

pub(super) struct Workspace {
    // Keep the boundary alive while comparing identities from the same walk that
    // opens the target. Independently reopening lexical ancestors is not evidence
    // about the ancestry of that target.
    _directory: File,
    identity: String,
}

impl Workspace {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let directory = windows_io::open_directory(path)?;
        let identity = windows_io::identity(&directory)?;
        Ok(Self {
            _directory: directory,
            identity,
        })
    }
}

pub(super) struct Directory {
    path: PathBuf,
    directory: File,
    identity: String,
    // A provider-owned directory may be absent. Retain the handle of its
    // deepest existing ancestor plus the still-missing suffix.
    missing: PathBuf,
    in_workspace: bool,
}

impl Directory {
    fn open(path: &Path, workspace: &Workspace) -> io::Result<Self> {
        let path = windows_io::normalize_disk_path(path)?;
        let mut components = path.components();
        let mut root = PathBuf::from(components.next().expect("normalized drive").as_os_str());
        root.push(components.next().expect("normalized root").as_os_str());
        let directory = windows_io::open_directory(&root)?;
        let identity = windows_io::identity(&directory)?;
        let mut location = Self {
            path: root,
            directory,
            in_workspace: identity == workspace.identity,
            identity,
            missing: PathBuf::new(),
        };
        location.walk(components.as_path(), workspace)?;
        location.path = path;
        Ok(location)
    }

    fn walk(&mut self, suffix: &Path, workspace: &Workspace) -> io::Result<()> {
        for component in suffix.components() {
            if !self.exists() {
                self.missing.push(component);
                continue;
            }
            match windows_io::open_relative(&self.directory, component.as_os_str(), true, false) {
                Ok(next) => {
                    self.identity = windows_io::identity(&next)?;
                    self.in_workspace |= self.identity == workspace.identity;
                    self.directory = next;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.missing.push(component)
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Prove the supplied root names the permitted external location, then
    /// walk its relative suffix from that same handle (not a fresh path open).
    pub(super) fn open_external_descendant(
        supplied: &Path,
        permitted: &Path,
        suffix: &Path,
        workspace: &Workspace,
    ) -> io::Result<Self> {
        let outside_scope =
            || io::Error::other("target is not inside the permitted external artifact directory");
        let mut expected = Self::open(permitted, workspace)?;
        let mut reported = Self::open(supplied, workspace)?;
        if !reported.same_location_during_creation(&mut expected, workspace)?
            || expected.in_workspace
        {
            return Err(outside_scope());
        }
        reported.walk(suffix, workspace)?;
        if reported.in_workspace {
            return Err(outside_scope());
        }
        reported.path.push(suffix);
        Ok(reported)
    }

    pub(super) fn existing_identity(&self) -> Option<&str> {
        self.exists().then_some(self.identity.as_str())
    }

    pub(super) fn open_file(&self, name: &OsStr) -> io::Result<Option<File>> {
        if !self.exists() {
            return Ok(None);
        }
        match windows_io::open_relative(&self.directory, name, false, false) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) fn normalized_path(&self) -> io::Result<PathBuf> {
        let mut path = windows_io::normalized_handle_path(&self.directory)?;
        if !self.exists() {
            path.push(&self.missing);
        }
        Ok(path)
    }

    fn exists(&self) -> bool {
        self.missing.as_os_str().is_empty()
    }

    fn same_location(&self, other: &Self) -> bool {
        self.identity == other.identity && self.missing == other.missing
    }

    fn same_workspace_location(
        &mut self,
        other: &mut Self,
        workspace: &Workspace,
    ) -> io::Result<bool> {
        if !self.in_workspace || !other.in_workspace {
            return Ok(false);
        }
        self.same_location_during_creation(other, workspace)
    }

    fn same_location_during_creation(
        &mut self,
        other: &mut Self,
        workspace: &Workspace,
    ) -> io::Result<bool> {
        // The provider may create a directory between two protected walks.
        // Resume the shallower walk from its pinned ancestor only as far as the
        // other walk already reached, then compare identities and missing suffixes.
        let missing = self.missing.components().count();
        let other_missing = other.missing.components().count();
        if missing > other_missing {
            self.advance_missing(missing - other_missing, workspace)?;
        } else if other_missing > missing {
            other.advance_missing(other_missing - missing, workspace)?;
        }
        Ok(self.same_location(other))
    }

    fn advance_missing(&mut self, count: usize, workspace: &Workspace) -> io::Result<()> {
        let mut missing = self.missing.components();
        for component in missing.by_ref().take(count) {
            let next =
                windows_io::open_relative(&self.directory, component.as_os_str(), true, false)?;
            self.identity = windows_io::identity(&next)?;
            self.in_workspace |= self.identity == workspace.identity;
            self.directory = next;
        }
        self.missing = missing.as_path().to_path_buf();
        Ok(())
    }
}

fn workspace_directory(
    directory: &Path,
    workspace_path: &Path,
    workspace: &Workspace,
) -> io::Result<Directory> {
    let mut expected = Directory::open(&workspace_path.join(".claude").join("plans"), workspace)?;
    let mut supplied = Directory::open(directory, workspace)?;
    if !supplied.same_workspace_location(&mut expected, workspace)? {
        return Err(io::Error::other(format!(
            "Claude workspace plan artifact directory {} is not <workspace>/.claude/plans",
            directory.display()
        )));
    }
    Ok(supplied)
}

pub(super) fn validate_workspace_directory(directory: &Path, workspace: &Path) -> io::Result<()> {
    let boundary = Workspace::open(workspace)?;
    workspace_directory(directory, workspace, &boundary)?;
    Ok(())
}

pub(super) fn artifact_directory(requested: &Path, workspace: &Path) -> io::Result<PathBuf> {
    let boundary = Workspace::open(workspace)?;
    let mut requested = Directory::open(requested, &boundary)?;
    if requested.in_workspace {
        let mut permitted = Directory::open(&workspace.join(".claude").join("plans"), &boundary)?;
        if requested.same_workspace_location(&mut permitted, &boundary)? {
            return Ok(permitted.path);
        }
        return Err(io::Error::other(format!(
            "Claude plan artifact directory {} is inside the ensemble workspace but is not the permitted workspace-local .claude/plans directory",
            requested.path.display()
        )));
    }
    if !requested.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "failed to resolve the Claude plan artifact directory at {}",
                requested.path.display()
            ),
        ));
    }
    Ok(requested.path)
}

pub(super) fn validate_artifact_path(
    path: &Path,
    artifact_directory: &Path,
    workspace_artifact_directory: &Path,
    workspace: &Path,
) -> io::Result<PathBuf> {
    let path = windows_io::normalize_disk_path(path)?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
        return Err(io::Error::other(
            "Claude plan artifact must be a Markdown file",
        ));
    }
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::other("Claude plan artifact path has no file name"))?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Claude plan artifact path has no parent directory"))?;
    let boundary = Workspace::open(workspace)?;
    let mut parent = Directory::open(parent, &boundary)?;
    let permitted = if parent.in_workspace {
        let mut permitted =
            workspace_directory(workspace_artifact_directory, workspace, &boundary)?;
        if !parent.same_workspace_location(&mut permitted, &boundary)? {
            return Err(io::Error::other(
                "Claude plan artifact workspace path must be a direct child of .claude/plans",
            ));
        }
        permitted
    } else {
        let permitted = Directory::open(artifact_directory, &boundary)?;
        // An alternate spelling must never turn another workspace directory into
        // an external artifact root, even when both spellings open the same file.
        if permitted.in_workspace || !permitted.exists() || !parent.same_location(&permitted) {
            return Err(io::Error::other(format!(
                "Claude Write target {} is not a direct child of either permitted plan artifact directory",
                path.display()
            )));
        }
        permitted
    };
    if parent.exists() {
        match windows_io::open_relative(&parent.directory, file_name, false, false) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(permitted.path.join(file_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_location_matches_across_local_artifact_directory_creation() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = windows_io::checked_directory_path(temp.path()).unwrap();
        let boundary = Workspace::open(&workspace).unwrap();
        let claude = workspace.join(".claude");
        let plans = claude.join("plans");
        let mut missing = Directory::open(&plans, &boundary).unwrap();
        let mut missing_until_ready = Directory::open(&plans, &boundary).unwrap();

        std::fs::create_dir(&claude).unwrap();
        let mut partial = Directory::open(&plans, &boundary).unwrap();
        assert!(
            missing
                .same_workspace_location(&mut partial, &boundary)
                .unwrap()
        );
        assert!(!missing.exists());

        std::fs::create_dir(&plans).unwrap();
        let mut ready = Directory::open(&plans, &boundary).unwrap();
        assert!(
            ready
                .same_workspace_location(&mut missing_until_ready, &boundary)
                .unwrap()
        );
        assert!(missing_until_ready.exists());
        assert!(
            partial
                .same_workspace_location(&mut ready, &boundary)
                .unwrap()
        );
        assert!(partial.exists());
    }
}
