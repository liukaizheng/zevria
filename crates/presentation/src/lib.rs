//! Frontend-neutral transcript projection, interaction grammar and session reduction.
//! No renderer, provider, tools or engine ownership lives here.
#[path = "agent_transcript.rs"]
pub mod agents;
pub mod blocks;
pub mod command;
pub mod compaction;
pub mod completion;
pub mod conversation;
pub mod draft;
pub mod edit;
pub mod fold;
pub mod jobs;
pub mod markdown_doc;
pub mod mcp;
pub mod models;
pub mod outbox;
pub mod paths;
pub mod projection;
mod prompt_preview;
pub mod session;
pub mod session_model;
#[cfg(test)]
mod session_model_tests;
pub mod shell;
pub mod skills;
pub mod status;
pub mod status_icon;
pub mod subtasks;
pub mod workflow;
pub use blocks::{TURN_CANCELLED, incomplete_response_outcome};
pub use prompt_preview::{PREPARING_PROMPT, PromptPaint, PromptPreview};
pub use session_model::{
    ConversationTail, PaneScope, Reduction, RestorationInput, SessionModel, Settlement,
};
// Stable internal aliases retained while moving the existing projection code.
#[cfg(test)]
use agents as agent_transcript;
use blocks as presentation;

#[cfg(test)]
mod notice_tests {
    use super::*;
    use blocks::PresentationBlockKind;
    use zevria_content::ResponseAttemptOutcome;

    #[test]
    fn incomplete_notices_round_trip_without_matching_ordinary_text() {
        for outcome in [
            ResponseAttemptOutcome::Failed,
            ResponseAttemptOutcome::Interrupted,
        ] {
            let marker = blocks::incomplete_response_marker(outcome).unwrap();
            assert_eq!(
                incomplete_response_outcome(&PresentationBlockKind::Placeholder(marker.into())),
                Some(outcome)
            );
        }
        assert!(
            incomplete_response_outcome(&PresentationBlockKind::Placeholder("ordinary".into()))
                .is_none()
        );
        assert!(blocks::incomplete_response_marker(ResponseAttemptOutcome::Completed).is_none());
        assert_eq!(TURN_CANCELLED, "Turn cancelled");
    }
}

pub mod question;
pub mod queue;
pub mod side_chats;
pub mod workspace;

pub mod file_tree;
pub mod file_view;
pub mod git_diff;
pub mod git_graph;
mod git_process;
pub mod workspace_files;
