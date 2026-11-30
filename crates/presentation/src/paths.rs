//! User-facing path formatting. Keep the original path for filesystem and session use.

use std::path::{MAIN_SEPARATOR, Path};

pub fn display_path(path: &Path, home: Option<&Path>) -> String {
    #[cfg(windows)]
    let (path, home) = (without_verbatim(path), home.map(without_verbatim));
    #[cfg(windows)]
    let (path, home) = (path.as_ref(), home.as_deref());

    if let Some(home) = home.filter(|home| home.is_absolute())
        && let Ok(relative) = path.strip_prefix(home)
    {
        if relative.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~{MAIN_SEPARATOR}{}", relative.display())
        }
    } else {
        path.display().to_string()
    }
}

// Normalize both sides before matching components: canonicalize returns a
// verbatim path, while the home directory normally has a regular drive or UNC prefix.
#[cfg(windows)]
fn without_verbatim(path: &Path) -> std::borrow::Cow<'_, Path> {
    use std::{
        borrow::Cow,
        ffi::OsString,
        os::windows::ffi::{OsStrExt, OsStringExt},
        path::{Component, PathBuf, Prefix},
    };

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Cow::Borrowed(path);
    };
    let (skip, leading): (_, &[u16]) = match prefix.kind() {
        Prefix::VerbatimUNC(..) => (r"\\?\UNC\".len(), &[b'\\' as u16; 2]),
        Prefix::VerbatimDisk(_) | Prefix::Verbatim(_) => (r"\\?\".len(), &[]),
        _ => return Cow::Borrowed(path),
    };
    let normalized: Vec<_> = leading
        .iter()
        .copied()
        .chain(path.as_os_str().encode_wide().skip(skip))
        .collect();
    Cow::Owned(PathBuf::from(OsString::from_wide(&normalized)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviates_only_an_absolute_home_component_prefix() {
        let root = Path::new(if cfg!(windows) { r"C:\" } else { "/" });
        let home = root.join("alex");
        let workspace = home.join("work");
        let neighbor = root.join("alexandra").join("work");
        assert_eq!(display_path(&home, Some(&home)), "~");
        assert_eq!(
            display_path(&workspace, Some(&home)),
            format!("~{MAIN_SEPARATOR}work")
        );
        assert_eq!(
            display_path(&neighbor, Some(&home)),
            neighbor.display().to_string()
        );
        assert_eq!(
            display_path(&workspace, Some(Path::new("alex"))),
            workspace.display().to_string()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_verbatim_prefix_is_display_only() {
        let drive = Path::new(r"\\?\C:\Users\alex\work");
        let unc = Path::new(r"\\?\UNC\server\share");
        assert_eq!(display_path(drive, None), r"C:\Users\alex\work");
        assert_eq!(
            display_path(drive, Some(Path::new(r"C:\Users\alex"))),
            r"~\work"
        );
        assert_eq!(display_path(unc, None), r"\\server\share");
        assert_eq!(
            display_path(&unc.join("work"), Some(Path::new(r"\\server\share"))),
            r"~\work"
        );
        assert_eq!(display_path(Path::new(r"\\server\share"), Some(unc)), "~");
        assert_eq!(drive, Path::new(r"\\?\C:\Users\alex\work"));
    }

    #[cfg(not(windows))]
    #[test]
    fn backslashes_in_unix_filenames_are_untouched() {
        let path = r"/work/\\?\C:\notes";
        assert_eq!(display_path(Path::new(path), None), path);
    }
}
