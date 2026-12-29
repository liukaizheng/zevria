//! Prompt quotations are immutable snapshots, never resolved on replay.
use anyhow::{Result, ensure};
use serde::{Deserialize, Deserializer, Serialize, de};
use std::{fmt, sync::Arc};

pub const MAX_FILE_SELECTIONS: usize = 8;
pub const MAX_SELECTION_BYTES: usize = 32 * 1024;
pub const MAX_SELECTION_TOTAL_BYTES: usize = 64 * 1024;
pub const MAX_SELECTION_PATH_BYTES: usize = 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSelectionReference {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_column: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_column: Option<usize>,
    pub excerpt: String,
}

impl fmt::Debug for FileSelectionReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileSelectionReference")
            .field("range", &self.label())
            .field("bytes", &self.excerpt.len())
            .finish()
    }
}

/// Validate a path before indexing or opening it on the local filesystem.
/// A saved Unix name must never be interpreted as a Windows drive or stream.
pub fn validate_selection_path(path: &str) -> Result<()> {
    validate_snapshot_path(path)?;
    ensure!(
        cfg!(unix) || !path.contains(':'),
        "This filename cannot be opened on this platform"
    );
    Ok(())
}

/// Portable transcript metadata. This check never authorizes filesystem I/O.
fn validate_snapshot_path(path: &str) -> Result<()> {
    ensure!(
        path.len() <= MAX_SELECTION_PATH_BYTES
            && !path.contains(['\\', '\0'])
            && !path.chars().any(char::is_control)
            && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
            && !matches!(path.as_bytes(), [drive, b':', b'/', ..] if drive.is_ascii_alphabetic()),
        "Use a workspace-relative UTF-8 file path of at most {MAX_SELECTION_PATH_BYTES} bytes"
    );
    Ok(())
}

impl FileSelectionReference {
    pub fn label(&self) -> String {
        Self::range_label(&self.path, self.start_line, self.end_line)
    }

    /// Also used for the live selection, without constructing a snapshot.
    pub fn range_label(path: &str, start: usize, end: usize) -> String {
        if start == end {
            format!("{path}:{start}")
        } else {
            format!("{path}:{start}–{end}")
        }
    }

    pub fn validate(&self) -> Result<()> {
        validate_snapshot_path(&self.path)?;
        validate_excerpt(&self.excerpt)?;
        // A final newline belongs to the preceding line. Count scalar positions,
        // including both bytes of CRLF as two scalars when both are selected.
        let mut lines = self.excerpt.split_inclusive('\n');
        let first = lines.next().expect("non-empty excerpt");
        let mut last = first;
        let mut count = 0;
        for line in lines {
            last = line;
            count += 1;
        }
        ensure!(
            self.start_line > 0 && self.start_line.checked_add(count) == Some(self.end_line),
            "Invalid file selection line range"
        );
        match (self.start_column, self.end_column) {
            (None, None) => (),
            (Some(start), Some(end)) if start > 0 && end > 0 => {
                let offset = if count == 0 { start - 1 } else { 0 };
                ensure!(
                    offset.checked_add(last.chars().count()) == Some(end),
                    "Invalid file selection columns"
                );
            }
            _ => anyhow::bail!("File selection columns must be paired and positive"),
        }
        Ok(())
    }
}

fn validate_excerpt(text: &str) -> Result<()> {
    ensure!(
        text.len() <= MAX_SELECTION_BYTES,
        "Select at most {MAX_SELECTION_BYTES} bytes per quote"
    );
    ensure!(
        !text.trim().is_empty() && !text.contains('\0'),
        "Select non-blank text, not binary data"
    );
    Ok(())
}

fn check_budget(count: usize, remaining: usize, bytes: usize) -> Result<()> {
    let remaining = remaining.min(MAX_SELECTION_BYTES);
    ensure!(
        count < MAX_FILE_SELECTIONS,
        "All {MAX_FILE_SELECTIONS} quote slots are full. Remove a quote first"
    );
    ensure!(
        bytes <= remaining,
        "Select less text: {remaining} bytes available for the next quote"
    );
    Ok(())
}

/// The selected span can cross turns and speakers. Never infer an author.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationSelection {
    pub excerpt: String,
}

impl fmt::Debug for ConversationSelection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConversationSelection")
            .field("bytes", &self.excerpt.len())
            .finish()
    }
}

impl ConversationSelection {
    pub fn label(&self) -> String {
        let first = self.excerpt.trim_start().lines().next().unwrap_or_default();
        let mut chars = first.chars();
        let preview = chars.by_ref().take(64).collect::<String>();
        format!(
            "Conversation · {preview}{}",
            if chars.next().is_some() { "…" } else { "" }
        )
    }
}

/// Keep the file-only wire representation intact. Both kinds share one budget
/// and a stable display/removal order (files, then conversation excerpts).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptSelections {
    files: FileSelections,
    conversations: Arc<Vec<ConversationSelection>>,
}

impl From<FileSelections> for PromptSelections {
    fn from(files: FileSelections) -> Self {
        Self {
            files,
            ..Self::default()
        }
    }
}

impl PromptSelections {
    pub fn files(&self) -> &FileSelections {
        &self.files
    }
    pub fn conversations(&self) -> &[ConversationSelection] {
        &self.conversations
    }
    pub fn len(&self) -> usize {
        self.files.len() + self.conversations.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn remaining_bytes(&self) -> usize {
        self.files.remaining_bytes()
            - self
                .conversations
                .iter()
                .map(|x| x.excerpt.len())
                .sum::<usize>()
    }
    pub fn push_file(&mut self, file: FileSelectionReference) -> Result<()> {
        check_budget(self.len(), self.remaining_bytes(), file.excerpt.len())?;
        self.files.push(file)
    }
    pub fn push_conversation(&mut self, item: ConversationSelection) -> Result<()> {
        validate_excerpt(&item.excerpt)?;
        check_budget(self.len(), self.remaining_bytes(), item.excerpt.len())?;
        ensure!(
            !self.conversations.contains(&item),
            "This selection is already quoted"
        );
        Arc::make_mut(&mut self.conversations).push(item);
        Ok(())
    }
    pub fn remove(&mut self, index: usize) {
        if index < self.files.len() {
            self.files.remove(index);
        } else if index < self.len() {
            Arc::make_mut(&mut self.conversations).remove(index - self.files.len());
        }
    }
    pub fn validate(&self) -> Result<()> {
        // Private storage and checked insertion (including disk decoding) enforce
        // aggregate limits and uniqueness. No caller can mutate saved excerpts.
        self.files.validate()?;
        self.conversations
            .iter()
            .try_for_each(|item| validate_excerpt(&item.excerpt))
    }
}

/// Copy-on-write: the queued, pending and visible copies can share their bytes.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct FileSelections(Arc<Vec<FileSelectionReference>>);

impl std::ops::Deref for FileSelections {
    type Target = [FileSelectionReference];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl FileSelections {
    pub fn remaining_bytes(&self) -> usize {
        MAX_SELECTION_TOTAL_BYTES - self.iter().map(|item| item.excerpt.len()).sum::<usize>()
    }
    pub fn push(&mut self, item: FileSelectionReference) -> Result<()> {
        check_budget(self.len(), self.remaining_bytes(), item.excerpt.len())?;
        item.validate()?;
        ensure!(!self.contains(&item), "This selection is already quoted");
        Arc::make_mut(&mut self.0).push(item);
        Ok(())
    }
    pub fn remove(&mut self, index: usize) {
        if index < self.len() {
            Arc::make_mut(&mut self.0).remove(index);
        }
    }
    pub fn validate(&self) -> Result<()> {
        // Count, aggregate and uniqueness are enforced by the only insertion path.
        self.iter().try_for_each(FileSelectionReference::validate)
    }
}

impl Serialize for FileSelections {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_slice().serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for FileSelections {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = FileSelections;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("up to eight file selections")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut result = FileSelections::default();
                while let Some(item) = seq.next_element()? {
                    result.push(item).map_err(de::Error::custom)?;
                }
                Ok(result)
            }
        }
        deserializer.deserialize_seq(Visitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(start: usize, bytes: usize) -> FileSelectionReference {
        FileSelectionReference {
            path: "src/代码 file.rs".into(),
            start_line: 1,
            end_line: 1,
            start_column: Some(start),
            end_column: Some(start + bytes - 1),
            excerpt: "x".repeat(bytes),
        }
    }
    #[test]
    fn mixed_quotes_have_one_atomic_byte_and_count_budget() {
        let quote = |excerpt: &str| ConversationSelection {
            excerpt: excerpt.into(),
        };
        let mut selections = PromptSelections::default();
        for bad in ["   \n", "\0binary", &"x".repeat(MAX_SELECTION_BYTES + 1)] {
            assert!(selections.push_conversation(quote(bad)).is_err());
        }
        let full = quote(&"字a".repeat(MAX_SELECTION_BYTES / 4));
        selections.push_conversation(full.clone()).unwrap();
        assert!(selections.push_conversation(full.clone()).is_err());
        selections.push_file(item(1, MAX_SELECTION_BYTES)).unwrap();
        assert_eq!(selections.remaining_bytes(), 0);
        let saved = selections.clone();
        assert!(selections.push_conversation(quote("a")).is_err());
        assert!(selections.push_file(item(1, 1)).is_err());
        assert_eq!(selections, saved);
        selections.remove(0);
        assert_eq!(selections.conversations(), &[full]);
        for n in 1..8 {
            selections.push_file(item(n, 1)).unwrap();
        }
        assert!(selections.push_conversation(quote("one more")).is_err());
        selections.remove(7);
        assert!(selections.conversations().is_empty());
        let text = "  私密\r\ntext \n";
        selections.push_conversation(quote(text)).unwrap();
        assert_eq!(selections.conversations()[0].excerpt, text);
        assert!(!format!("{selections:?}").contains("私密"));
    }

    #[test]
    fn budgets_and_identity_are_atomic() {
        let mut files = FileSelections::default();
        files.push(item(1, MAX_SELECTION_BYTES)).unwrap();
        assert!(files.push(item(1, MAX_SELECTION_BYTES)).is_err());
        assert!(files.push(item(2, MAX_SELECTION_BYTES + 1)).is_err());
        files.push(item(2, MAX_SELECTION_BYTES)).unwrap();
        assert_eq!(files.remaining_bytes(), 0);
        assert!(files.push(item(4, 1)).is_err());
        let mut small = FileSelections::default();
        for start in 1..=8 {
            small.push(item(start, 1)).unwrap();
        }
        assert!(small.push(item(9, 1)).is_err());
        let saved = small.clone();
        small.remove(0);
        assert_eq!(saved.len(), 8);
        assert_eq!(small[0].start_column, Some(2));
    }
    #[test]
    fn unix_snapshot_names_replay_independently_of_native_open_rules() {
        let encoded = r#"[{"path":"src/x:12","start_line":1,"end_line":1,"excerpt":"saved"}]"#;
        let saved: FileSelections = serde_json::from_str(encoded).unwrap();
        saved.validate().unwrap();
        assert_eq!(saved[0].path, "src/x:12");
        assert_eq!(saved[0].excerpt, "saved");
        assert_eq!(serde_json::to_string(&saved).unwrap(), encoded);
        for path in ["x:12", "src/x:12", "Z:foo", "a.txt:stream"] {
            assert!(validate_snapshot_path(path).is_ok());
            assert_eq!(validate_selection_path(path).is_ok(), cfg!(unix), "{path}");
        }
    }

    #[test]
    fn reject_malformed_snapshots() {
        for bad in [
            "",
            "..",
            "a/../b",
            "a/./b",
            "a//b",
            "a/",
            "/foo",
            "Z:/foo",
            "\\\\host",
            "\u{1b}foo",
            &"p".repeat(1025),
        ] {
            assert!(validate_snapshot_path(bad).is_err());
            assert!(validate_selection_path(bad).is_err());
        }
        let mut x = item(1, 2);
        x.start_column = None;
        assert!(x.validate().is_err());
        x.end_column = None;
        for bad in ["", "   ", "x\0", "x\ny"] {
            x.excerpt = bad.into();
            assert!(x.validate().is_err());
        }
    }
}
