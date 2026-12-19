//! Checked, bounded reads for explicit workspace viewers. Never used during replay.
use anyhow::{Context as _, Result, ensure};
use std::{ops::Range, path::Path};
use zevria_foundation::{
    FileSelectionReference, MAX_SELECTION_BYTES,
    contained_read::{OpenedRoot, RelativePath, read_regular},
    validate_selection_path,
};

pub const MAX_VIEW_BYTES: usize = 2 * 1024 * 1024;

/// A local action only when the entire authored text is the command. Leave
/// multi-line questions and leading-space literal messages untouched.
pub fn open_command(input: &str) -> Option<Option<&str>> {
    let tail = input.strip_prefix("/open")?;
    if tail.contains(['\r', '\n']) || (!tail.is_empty() && !tail.starts_with(char::is_whitespace)) {
        return None;
    }
    let path = tail.trim_start();
    Some((!path.is_empty()).then_some(path))
}

/// Callers check for an exact filename before interpreting a line suffix.
pub fn split_line(input: &str) -> Result<(&str, Option<usize>)> {
    let Some((path, suffix)) = input.rsplit_once(':') else {
        return Ok((input, None));
    };
    if !suffix
        .trim_start_matches('-')
        .bytes()
        .all(|c| c.is_ascii_digit())
    {
        return Ok((input, None));
    }
    let line = suffix
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .context("Use a positive line number, for example src/main.rs:12")?;
    Ok((path, Some(line)))
}

pub fn is_svg_path(path: &str) -> bool {
    let Some(name) = path.rsplit(['/', '\\']).next() else {
        return false;
    };
    name.rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("svg"))
}

#[derive(Debug)]
pub struct FileView {
    pub path: String,
    text: String,
    // Built once on the loader thread. A 2 MiB document fits u32 offsets.
    line_starts: Vec<u32>,
    /// Preserve the requested line across reloads, even when preceding text changes length.
    pub initial_line: usize,
    pub initial_offset: usize,
    /// True when the caller or query explicitly requested a `:line` jump.
    pub explicit_line: bool,
}

impl FileView {
    /// None means a direct path, where `:line` may be part of the name. A
    /// picker passes the chosen literal name and its jump independently.
    pub fn load(root: &Path, input: &str, jump: Option<usize>) -> Result<Self> {
        ensure!(root.is_absolute(), "Workspace location is unavailable");
        let root = root.canonicalize().context("Cannot open the workspace")?;
        let handle = OpenedRoot::open_absolute(&root)?;
        #[cfg(windows)]
        let normalized = input.replace('\\', "/");
        #[cfg(windows)]
        let input = normalized.as_str();
        let input = input.strip_prefix("./").unwrap_or(input);
        // A raw `x:12` must not reach Path::join on Windows (drive-relative),
        // or be rejected as a drive before we parse the navigation suffix.
        // Only probe a literal name when it is itself a valid relative path.
        let literal = jump.is_some()
            || (cfg!(unix)
                && input.contains(':')
                && validate_selection_path(input).is_ok()
                && root.join(input).try_exists()?);
        let (name, line) = if literal {
            (input, jump)
        } else {
            split_line(input)?
        };
        validate_selection_path(name)?;
        let target = root
            .join(name)
            .canonicalize()
            .context("File missing or unreadable. Choose another file or retry")?;
        let relative = target
            .strip_prefix(&root)
            .context("File is outside this workspace")?;
        let path = relative
            .to_str()
            .context("File path is not UTF-8")?
            .to_owned();
        #[cfg(windows)]
        let path = path.replace('\\', "/");
        validate_selection_path(&path)?;
        let file = handle.open_file(&RelativePath::new(relative)?)?;
        let bytes = read_regular(file, MAX_VIEW_BYTES).map_err(|e| match e {
            zevria_foundation::contained_read::ReadError::Oversized { .. } => {
                anyhow::anyhow!("This file exceeds the 2 MiB viewer limit")
            }
            _ => e.into(),
        })?;
        ensure!(!bytes.contains(&0), "Cannot quote a binary file");
        let text =
            String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("The file is not UTF-8 text"))?;
        Self::indexed(path, text, line.unwrap_or(1), line.is_some())
    }

    fn indexed(path: String, text: String, line: usize, explicit_line: bool) -> Result<Self> {
        let mut line_starts = vec![0];
        line_starts.extend(
            text.match_indices('\n')
                .map(|(offset, _)| (offset + 1) as u32),
        );
        let initial_offset = line
            .checked_sub(1)
            .and_then(|i| line_starts.get(i))
            .context("That line is outside the file. Choose an earlier line")?;
        Ok(Self {
            path,
            text,
            initial_line: line,
            initial_offset: *initial_offset as usize,
            explicit_line,
            line_starts,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// The UTF-8 byte offset of a 1-based line, including a final empty line.
    pub fn line_start(&self, line: usize) -> Option<usize> {
        self.line_starts
            .get(line.checked_sub(1)?)
            .map(|&n| n as usize)
    }

    /// The whole line including its terminator, if present.
    pub fn line_range(&self, line: usize) -> Option<Range<usize>> {
        Some(self.line_start(line)?..self.line_start(line + 1).unwrap_or(self.text.len()))
    }

    pub fn line_for_offset(&self, offset: usize) -> usize {
        self.line_starts
            .partition_point(|&start| start as usize <= offset)
    }

    /// Half-open byte range and inclusive line numbers. No column scans,
    /// snapshot allocation, or text validation on the render path.
    fn range_lines(&self, range: Range<usize>) -> Result<(Range<usize>, usize, usize)> {
        let start = range.start.min(range.end);
        let end = range.end.max(range.start);
        ensure!(
            end - start <= MAX_SELECTION_BYTES,
            "Select at most {MAX_SELECTION_BYTES} bytes per quote"
        );
        ensure!(start < end, "Select text to quote");
        ensure!(
            self.text.is_char_boundary(start) && self.text.is_char_boundary(end),
            "Selection is not on a UTF-8 boundary"
        );
        let first = self.line_starts.partition_point(|&p| p as usize <= start);
        let last = self.line_starts.partition_point(|&p| (p as usize) < end);
        Ok((start..end, first, last))
    }

    pub fn selection_label(&self, range: Range<usize>) -> Result<String> {
        let (_, first, last) = self.range_lines(range)?;
        Ok(FileSelectionReference::range_label(&self.path, first, last))
    }

    pub fn selection(&self, range: Range<usize>) -> Result<FileSelectionReference> {
        let (range, start_line, end_line) = self.range_lines(range)?;
        let start_column = self.text[self.line_starts[start_line - 1] as usize..range.start]
            .chars()
            .count()
            + 1;
        let end_column = self.text[self.line_starts[end_line - 1] as usize..range.end]
            .chars()
            .count();
        let item = FileSelectionReference {
            path: self.path.clone(),
            start_line,
            end_line,
            start_column: Some(start_column),
            end_column: Some(end_column),
            excerpt: self.text[range].to_owned(),
        };
        item.validate()?;
        Ok(item)
    }

    /// Only the saved coordinates can match. Do not search for moved text.
    pub fn matching_range(&self, item: &FileSelectionReference) -> Option<Range<usize>> {
        if self.path != item.path {
            return None;
        }
        let offset = *self.line_starts.get(item.start_line.checked_sub(1)?)? as usize;
        let col = item.start_column?.checked_sub(1)?;
        let start = offset
            + self.text[offset..]
                .split_inclusive('\n')
                .next()?
                .char_indices()
                .nth(col)?
                .0;
        let range = start..start.checked_add(item.excerpt.len())?;
        item.validate().ok()?;
        (self.text.get(range.clone())? == item.excerpt).then_some(range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn exact_ranges_in_both_directions() {
        let view =
            FileView::indexed("test".into(), "\t中😀e\u{301}\r\nlast".into(), 1, false).unwrap();
        for (range, excerpt, coords) in [
            (1..4, "中", (1, 2, 1, 2)),
            (4..8, "😀", (1, 3, 1, 3)),
            (8..14, "e\u{301}\r\nl", (1, 4, 2, 1)),
            (4..13, "😀e\u{301}\r\n", (1, 3, 1, 7)),
            (13..17, "last", (2, 1, 2, 4)),
        ] {
            let x = view.selection(range.clone()).unwrap();
            assert_eq!(x.excerpt, excerpt);
            assert_eq!(
                view.selection_label(range.end..range.start).unwrap(),
                x.label()
            );
            assert_eq!(
                (
                    x.start_line,
                    x.start_column.unwrap(),
                    x.end_line,
                    x.end_column.unwrap()
                ),
                coords
            );
            assert_eq!(x, view.selection(range.end..range.start).unwrap());
            assert_eq!(view.matching_range(&x), Some(range));
        }
        for r in [0..0, 1..2, 2..8, 8..18, 11..13] {
            assert!(view.selection(r).is_err());
        }
        let saved = view.selection(1..4).unwrap();
        let view = FileView::indexed("test".into(), "中\n中".into(), 1, false).unwrap();
        assert!(view.matching_range(&saved).is_none());
    }
    #[test]
    fn line_index_preserves_crlf_and_final_empty_line() {
        let view = FileView::indexed("test.md".into(), "中\r\n\nend\n".into(), 1, false).unwrap();
        assert_eq!(view.line_count(), 4);
        assert_eq!(view.line_start(0), None);
        assert_eq!(view.line_range(1), Some(0..5));
        assert_eq!(view.line_range(2), Some(5..6));
        assert_eq!(view.line_range(4), Some(10..10));
        assert_eq!(view.line_range(5), None);
        assert_eq!(view.line_for_offset(4), 1);
        assert_eq!(view.line_for_offset(5), 2);
        assert_eq!(view.line_for_offset(10), 4);
    }

    #[test]
    fn direct_jumps_disambiguate_short_names_and_reject_drive_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        for path in ["x", "src/x"] {
            fs::write(root.join(path), "line\n".repeat(12)).unwrap();
            let file = FileView::load(root, &format!("{path}:12"), None).unwrap();
            assert_eq!(file.path, path);
            assert_eq!(file.initial_offset, 55);
            assert_eq!(file.selection_label(55..60).unwrap(), format!("{path}:12"));
        }
        for path in [
            "x:0",
            "src/x:14",
            "C:/x:12",
            "C:relative:12",
            "src/../x:2",
            "//host/x:2",
        ] {
            assert!(FileView::load(root, path, None).is_err(), "{path}");
        }
        #[cfg(unix)]
        {
            fs::write(root.join("src/file:3"), "literal").unwrap();
            let file = FileView::load(root, "src/file:3", None).unwrap();
            assert_eq!(file.path, "src/file:3");
            assert_eq!(file.initial_offset, 0);
        }
    }
    #[cfg(unix)]
    #[test]
    fn short_literal_colon_paths_win_over_line_jumps_and_round_trip() {
        use crate::workspace_files::Index;
        use zevria_foundation::FileSelections;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        for base in ["x", "src/x"] {
            fs::write(root.join(base), "base\n".repeat(12)).unwrap();
            fs::write(root.join(format!("{base}:12")), "literal\nsecond").unwrap();
        }
        let index = Index::scan_for_viewer(root, &|| false).unwrap();
        for name in ["x:12", "src/x:12"] {
            let results = index.search(name, &|| false).unwrap();
            assert_eq!(results[0], name);
            for jump in [None, Some(1)] {
                let file = FileView::load(root, name, jump).unwrap();
                assert_eq!(file.path, name);
                assert_eq!(file.initial_offset, 0);
                assert_eq!(file.text(), "literal\nsecond");
                let mut files = FileSelections::default();
                files.push(file.selection(0..7).unwrap()).unwrap();
                let bytes = serde_json::to_vec(&files).unwrap();
                assert_eq!(
                    serde_json::from_slice::<FileSelections>(&bytes).unwrap(),
                    files
                );
            }
            let nested = FileView::load(root, &format!("{name}:2"), None).unwrap();
            assert_eq!(nested.path, name);
            assert_eq!(nested.initial_offset, 8);
        }
    }

    #[test]
    fn bounded_workspace_reads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let load = |s| FileView::load(root, s, None);
        fs::write(root.join("a b"), "x\r\ny").unwrap();
        assert_eq!(load("a b:2").unwrap().initial_offset, 3);
        for bad in ["missing", "../a b", "a b:3", "a b:0", "a b:-1", "/tmp", "."] {
            assert!(load(bad).is_err());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            fs::write(root.join("a b:2"), "literal").unwrap();
            assert_eq!(load("a b:2").unwrap().text, "literal");
            symlink("a b", root.join("alias")).unwrap();
            assert_eq!(load("alias").unwrap().path, "a b");
            let other = tempfile::NamedTempFile::new().unwrap();
            symlink(other.path(), root.join("escape")).unwrap();
            assert!(load("escape").is_err());
        }
        for bytes in [vec![0], vec![255], vec![65; MAX_VIEW_BYTES + 1]] {
            fs::write(root.join("bad"), bytes).unwrap();
            assert!(load("bad").is_err());
        }
        fs::write(root.join("limit"), vec![65; MAX_VIEW_BYTES]).unwrap();
        assert!(load("limit").is_ok());
    }

    #[test]
    fn svg_path_detection_and_explicit_line_tracking() {
        for yes in [
            "icon.svg",
            "assets/Logo.SVG",
            "a\\b\\chart.Svg",
            "my.v1.svg",
        ] {
            assert!(is_svg_path(yes), "{yes}");
        }
        for no in [
            "",
            ".svg",
            "dir/.svg",
            "dir.svg/readme.txt",
            "icon.svgz",
            "icon.png",
            "svg",
        ] {
            assert!(!is_svg_path(no), "{no}");
        }

        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("icon.svg"), "<svg/>\n<g/>\n").unwrap();
        let plain = FileView::load(dir.path(), "icon.svg", None).unwrap();
        assert!(!plain.explicit_line);
        let jumped = FileView::load(dir.path(), "icon.svg:2", None).unwrap();
        assert!(jumped.explicit_line);
        assert_eq!(jumped.initial_line, 2);
    }
}
