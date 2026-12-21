//! User-facing path formatting. Keep the original path for filesystem and session use.

use std::path::{MAIN_SEPARATOR, Path};

pub const APP_TITLE: &str = "Zevria";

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

/// User-facing workspace leaf name for chrome and OS/terminal window titles.
/// Falls back to the normalized root path (such as `/` or `C:\`) when no leaf
/// component exists, and sanitizes control characters so the result is safe in
/// both single-line UI chrome and terminal OSC title sequences.
pub fn workspace_name(path: &Path) -> Option<String> {
    #[cfg(windows)]
    let path = without_verbatim(path);
    #[cfg(windows)]
    let path = path.as_ref();

    let raw = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let sanitized = sanitize_title_component(&raw);
    (!sanitized.is_empty()).then_some(sanitized)
}

/// Format the Desktop OS window title for an optional workspace.
pub fn window_title(workspace: Option<&Path>) -> String {
    match workspace.and_then(workspace_name) {
        Some(name) => format!("{APP_TITLE} — {name}"),
        None => APP_TITLE.to_owned(),
    }
}

/// Format the compact TUI terminal window/tab title (`Z:<workspace>`) for a workspace.
pub fn terminal_title(workspace: &Path) -> String {
    match workspace_name(workspace) {
        Some(name) => format!("Z:{name}"),
        None => APP_TITLE.to_owned(),
    }
}

fn sanitize_title_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\n' | '\r' | '\t' | '\u{000b}' | '\u{000c}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        ) {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out.trim().to_owned()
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

    #[test]
    fn window_title_formats_workspace_leaf_and_fallbacks() {
        let root = Path::new(if cfg!(windows) { r"C:\" } else { "/" });
        let workspace = root.join("codes").join("My workspace 雪");
        assert_eq!(
            workspace_name(&workspace).as_deref(),
            Some("My workspace 雪")
        );
        assert_eq!(window_title(Some(&workspace)), "Zevria — My workspace 雪");
        assert_eq!(
            window_title(Some(Path::new("/codes/rust/zevria/"))),
            "Zevria — zevria"
        );
        assert_eq!(
            window_title(Some(root)),
            format!("Zevria — {}", root.display())
        );
        assert_eq!(window_title(None), "Zevria");
        assert_eq!(window_title(Some(Path::new(""))), "Zevria");
    }

    #[test]
    fn window_title_sanitizes_control_characters() {
        assert_eq!(
            window_title(Some(Path::new("/work/bad\x1b]0;pwn\x07dir"))),
            "Zevria — bad]0;pwndir"
        );
        assert_eq!(
            window_title(Some(Path::new("/work/line1\nline2\t\r"))),
            "Zevria — line1 line2"
        );
        assert_eq!(
            window_title(Some(Path::new("/work/\x1b\x07  \n"))),
            "Zevria"
        );
    }

    #[test]
    fn terminal_title_formats_compact_workspace_leaf_and_fallbacks() {
        let root = Path::new(if cfg!(windows) { r"C:\" } else { "/" });
        let workspace = root.join("codes").join("My workspace 雪");
        assert_eq!(terminal_title(&workspace), "Z:My workspace 雪");
        assert_eq!(terminal_title(Path::new("/codes/rust/zevria/")), "Z:zevria");
        assert_eq!(terminal_title(root), format!("Z:{}", root.display()));
        assert_eq!(terminal_title(Path::new("")), "Zevria");
    }

    #[test]
    fn terminal_title_sanitizes_control_characters() {
        assert_eq!(
            terminal_title(Path::new("/work/bad\x1b]0;pwn\x07dir")),
            "Z:bad]0;pwndir"
        );
        assert_eq!(
            terminal_title(Path::new("/work/line1\nline2\t\r")),
            "Z:line1 line2"
        );
        assert_eq!(terminal_title(Path::new("/work/\x1b\x07  \n")), "Zevria");
    }

    #[cfg(windows)]
    #[test]
    fn windows_verbatim_paths_produce_clean_window_titles() {
        assert_eq!(
            window_title(Some(Path::new(r"\\?\D:\codes\rust\zevria"))),
            "Zevria — zevria"
        );
        assert_eq!(window_title(Some(Path::new(r"\\?\C:\"))), r"Zevria — C:\");
        assert_eq!(
            window_title(Some(Path::new(r"\\?\UNC\server\share\repo"))),
            "Zevria — repo"
        );
        assert_eq!(
            window_title(Some(Path::new(r"\\?\UNC\server\share"))),
            r"Zevria — \\server\share"
        );
        assert_eq!(
            terminal_title(Path::new(r"\\?\D:\codes\rust\zevria")),
            "Z:zevria"
        );
        assert_eq!(terminal_title(Path::new(r"\\?\C:\")), r"Z:C:\");
        assert_eq!(
            terminal_title(Path::new(r"\\?\UNC\server\share\repo")),
            "Z:repo"
        );
        assert_eq!(
            terminal_title(Path::new(r"\\?\UNC\server\share")),
            r"Z:\\server\share"
        );
    }
}
