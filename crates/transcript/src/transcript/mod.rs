//! JSONL persistence for conversation transcripts.
//!
//! Every conversation owns a session id; its items are appended live to
//! `{workspace}/.zevria/sessions/{id}.jsonl`, one JSON object per line.
//! The ZT3 session header is followed by nonempty, nonrecursive commits.

mod archive;
#[cfg(test)]
mod archive_tests;
mod conversation;
pub use archive::remove_abandoned_root;
mod disk;
#[cfg(any(test, feature = "test-support"))]
pub use disk::v3::fixture_event;
mod fork;
pub use fork::{ParentPrefix, ValidatedFork};
mod header;
mod history;
pub use history::{Items, SourceLocation};
mod item;
mod load;
mod projection;
mod results;
pub use results::{ToolResultEntry, ToolResults};
mod sessions;
mod writer;
pub use conversation::{AttemptCheckpointWriter, Conversation};
pub(crate) use header::SessionMetadataState;
pub use header::{install_session_mode, is_leading_metadata, session_mode};
pub use item::{
    MAX_ROOT_RECORD_BYTES, ReplayBackedMessage, ToolDeclarationPlacement, ToolDeclarationRecord,
    ToolWindow, TranscriptItem, replay_active_skills, tool_window,
};
pub use load::{
    HistoryFailure, TranscriptDamage, TranscriptDiagnostic, TranscriptLoadOutcome,
    UnsupportedHistory, load, load_family, load_prefix_items, load_report,
};
pub use projection::{
    is_compaction_prompt_item, is_conversation_item, is_prompt_item,
    latest_successful_task_snapshot, model_history, model_input, model_input_from_records,
    model_input_with_checkpoint, retained_user_candidates,
};
pub use sessions::{
    SessionSummary, find_session_file, implementation_session_dir, implementations_dir,
    is_abandoned_root, latest_session_file, list_sessions, pick_session_id, plans_dir,
    sessions_dir, side_chat_files, side_chats_dir, subsession_files, subsessions_dir,
};
pub use writer::{TranscriptWriter, commit_fits};

#[cfg(test)]
mod metadata_tests;
#[cfg(test)]
mod test_prelude;
#[cfg(test)]
mod test_support;

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn fixture_header(sid: &str) -> String {
    let mut header = disk::Header::new(std::path::Path::new(""), sid);
    header.generation = Some(uuid::uuid!("f7ce341d-9399-4cab-b9c7-4c734246a316"));
    serde_json::to_string(&header).unwrap()
}
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn fixture_commit(items: &[TranscriptItem]) -> String {
    serde_json::to_string(&disk::v3::Commit(items)).unwrap()
}
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn decode_fixture_commit(line: &[u8]) -> Vec<TranscriptItem> {
    serde_json::from_slice::<disk::v3::Decoded>(line).unwrap().0
}
