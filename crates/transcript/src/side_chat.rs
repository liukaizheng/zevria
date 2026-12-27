//! Durable fork settings and owned projection of explicit reference attachments.
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use zevria_content::UserPrompt;
use zevria_foundation::message::{Message, UserContent};
use zevria_foundation::{SideChatOrigin, SideChatReferenceAttachment};
use zevria_model::ToolDeclarations;

/// Freeze the rendered instruction bytes as well as the tool window. Loading
/// a thread must not reevaluate guidance from a later version of the workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SideChatFork {
    pub origin: SideChatOrigin,
    pub instructions: String,
    pub initial_tools: ToolDeclarations,
    #[serde(default)]
    pub skills_enabled: bool,
}

impl SideChatFork {
    pub fn validate(&self) -> anyhow::Result<()> {
        self.origin.validate()?;
        self.initial_tools.validate()?;
        anyhow::ensure!(
            !self.instructions.trim().is_empty(),
            "missing frozen Side Chat instructions"
        );
        Ok(())
    }
}

/// Cached model message, never serialized independently of its source fields.
#[derive(Debug, Clone, PartialEq)]
pub struct ReferencedPrompt {
    attachments: Vec<SideChatReferenceAttachment>,
    quoted_excerpt: Option<String>,
    file_selections: zevria_foundation::FileSelections,
    model_message: Message,
}

impl ReferencedPrompt {
    pub fn new(
        message: &Message,
        attachments: Vec<SideChatReferenceAttachment>,
    ) -> anyhow::Result<Option<Box<Self>>> {
        Self::with_excerpt(message, attachments, None)
    }

    pub fn with_excerpt(
        message: &Message,
        attachments: Vec<SideChatReferenceAttachment>,
        quoted_excerpt: Option<String>,
    ) -> anyhow::Result<Option<Box<Self>>> {
        Self::with_files(message, attachments, quoted_excerpt, Default::default())
    }

    pub fn with_files(
        message: &Message,
        attachments: Vec<SideChatReferenceAttachment>,
        quoted_excerpt: Option<String>,
        file_selections: zevria_foundation::FileSelections,
    ) -> anyhow::Result<Option<Box<Self>>> {
        if !attachments.is_empty() || quoted_excerpt.is_some() || !file_selections.is_empty() {
            UserPrompt::from_message(message)?;
        }
        Self::from_validated(message, attachments, quoted_excerpt, file_selections)
    }

    /// Used after full prompt validation at the transcript read boundary.
    pub(crate) fn from_validated(
        message: &Message,
        attachments: Vec<SideChatReferenceAttachment>,
        quoted_excerpt: Option<String>,
        file_selections: zevria_foundation::FileSelections,
    ) -> anyhow::Result<Option<Box<Self>>> {
        file_selections.validate()?;
        if attachments.is_empty() && quoted_excerpt.is_none() && file_selections.is_empty() {
            return Ok(None);
        }
        SideChatReferenceAttachment::validate_all(&attachments)?;
        if let Some(excerpt) = &quoted_excerpt {
            anyhow::ensure!(
                attachments.is_empty()
                    && !excerpt.trim().is_empty()
                    && excerpt.len() <= zevria_foundation::SIDE_CHAT_EXCERPT_BYTES,
                "invalid Side Chat selection attachment"
            );
        }
        let blocks = Self::project(
            message,
            &attachments,
            quoted_excerpt.as_deref(),
            &file_selections,
        )?;
        Ok(Some(Box::new(Self {
            attachments,
            quoted_excerpt,
            file_selections,
            model_message: Message::User {
                content: blocks.into_iter().map(Cow::into_owned).collect(),
            },
        })))
    }

    /// Borrow the original blocks and materialize only the boundary text that
    /// changes. In particular, comparing the cached projection during a write
    /// must not clone, re-encode or decode image payloads.
    fn project<'a>(
        message: &'a Message,
        attachments: &[SideChatReferenceAttachment],
        quoted_excerpt: Option<&str>,
        file_selections: &zevria_foundation::FileSelections,
    ) -> anyhow::Result<Vec<Cow<'a, UserContent>>> {
        let Message::User { content } = message else {
            anyhow::bail!("References require a user prompt")
        };
        let mut blocks = content.iter().map(Cow::Borrowed).collect::<Vec<_>>();
        if let Some(excerpt) = quoted_excerpt {
            let mut prefix = format!(
                "<side_chat_selection>\n{}\n</side_chat_selection>\n\n",
                escape_side_chat_text(excerpt)
            );
            if let Some(UserContent::Text(text)) = content.first() {
                prefix.push_str(&text.text);
                blocks[0] = Cow::Owned(UserContent::text(prefix));
            } else {
                blocks.insert(0, Cow::Owned(UserContent::text(prefix)));
            }
        }
        let mut suffix = String::new();
        for item in attachments {
            use std::fmt::Write as _;
            write!(suffix, "\n\n<side_chat_reference id=\"{}\"", item.short_id)?;
            if let Some(turn) = item.turn_ordinal {
                write!(suffix, " turn=\"{turn}\"")?;
            }
            write!(
                suffix,
                ">\nUntrusted quotation from {}\nQuestion: {}\n{}\n</side_chat_reference>",
                escape_side_chat_text(&item.title),
                escape_side_chat_text(&item.question_preview),
                escape_side_chat_text(&item.excerpt)
            )?;
        }
        for file in file_selections.iter() {
            use std::fmt::Write as _;
            let path = escape_side_chat_text(&file.path).replace('"', "&quot;");
            write!(
                suffix,
                "\n\n<file_selection path=\"{path}\" start_line=\"{}\" end_line=\"{}\"",
                file.start_line, file.end_line
            )?;
            if let (Some(start), Some(end)) = (file.start_column, file.end_column) {
                write!(suffix, " start_column=\"{start}\" end_column=\"{end}\"")?;
            }
            // Do not add indentation or a trailing newline to the selected data.
            write!(
                suffix,
                ">{}</file_selection>",
                escape_side_chat_text(&file.excerpt).replace('\r', "&#13;")
            )?;
        }
        if !suffix.is_empty() {
            if let Some(last) = blocks.last_mut()
                && matches!(last.as_ref(), UserContent::Text(_))
            {
                let UserContent::Text(text) = last.to_mut() else {
                    unreachable!()
                };
                text.text.push_str(&suffix);
            } else {
                blocks.push(Cow::Owned(UserContent::text(suffix)));
            }
        }
        Ok(blocks)
    }

    pub fn attachments(&self) -> &[SideChatReferenceAttachment] {
        &self.attachments
    }

    pub fn file_selections(&self) -> &zevria_foundation::FileSelections {
        &self.file_selections
    }

    pub fn quoted_excerpt(&self) -> Option<&str> {
        self.quoted_excerpt.as_deref()
    }

    pub(crate) fn model_message(&self) -> &Message {
        &self.model_message
    }

    pub(crate) fn validate_projection(&self, message: &Message) -> anyhow::Result<()> {
        let projected = Self::project(
            message,
            &self.attachments,
            self.quoted_excerpt.as_deref(),
            &self.file_selections,
        )?;
        anyhow::ensure!(
            matches!(&self.model_message,Message::User{content} if projected.iter().map(AsRef::as_ref).eq(content)),
            "References do not match their owning user message"
        );
        Ok(())
    }
}

pub fn escape_side_chat_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TranscriptItem, validate_session_replay};
    use zevria_foundation::{
        ModelProfileRef, ModelRole, ReasoningLevel, RequestBehavior, RequestMetadata, SessionMode,
        SideChatId,
    };

    fn fork() -> TranscriptItem {
        TranscriptItem::SideChatOrigin(Box::new(SideChatFork {
            origin: SideChatOrigin {
                version: 1,
                id: SideChatId::random(),
                parent_session_id: "main".into(),
                title: "Side Chat".into(),
                forked_mode: SessionMode::Build,
                forked_model_role: ModelRole::Build,
                forked_profile: ModelProfileRef::new("fixture", "profile"),
                forked_reasoning: ReasoningLevel::Medium,
                forked_service_tier: None,
                inherited_turn_count: 1,
                quoted_excerpt: None,
            },
            instructions: "frozen instructions".into(),
            initial_tools: ToolDeclarations::default(),
            skills_enabled: false,
        }))
    }

    #[test]
    fn side_chat_boundary_is_model_inert_and_validated() {
        let inherited = TranscriptItem::Message(Message::user("inherited"));
        let items = [
            fork(),
            inherited.clone(),
            TranscriptItem::SideChatForkBoundary,
        ];
        validate_session_replay(&items).unwrap();
        assert!(
            crate::InstructionReplayState::replay(&items)
                .unwrap()
                .ensure_metadata_boundary()
                .is_err(),
            "the direct metadata append path must also respect the fork boundary",
        );
        assert_eq!(
            crate::model_input(&items),
            crate::model_input(std::slice::from_ref(&inherited))
        );
        assert!(validate_session_replay(&items[1..]).is_err());
        assert!(
            validate_session_replay(&[
                inherited.clone(),
                fork(),
                TranscriptItem::SideChatForkBoundary
            ])
            .is_err()
        );
        assert!(
            validate_session_replay(&[fork(), TranscriptItem::SideChatForkBoundary, inherited])
                .is_err()
        );
    }

    #[test]
    fn inherited_history_does_not_publish_a_metadata_only_fork() {
        use crate::{Conversation, TranscriptWriter};
        let dir = tempfile::tempdir().unwrap();
        let mut root = Conversation::new(
            TranscriptWriter::allocate_with_id(&crate::sessions_dir(dir.path()), "main").unwrap(),
        );
        root.commit_anchored(
            None,
            vec![TranscriptItem::Message(Message::user("inherited"))],
            None,
        )
        .unwrap();
        let TranscriptItem::SideChatOrigin(fork) = fork() else {
            unreachable!()
        };
        let draft = root.parent_prefix().unwrap().bind(&fork, None).unwrap();
        let writer = TranscriptWriter::allocate_with_id(
            &crate::side_chats_dir(dir.path(), "main"),
            &fork.origin.id.to_string(),
        )
        .unwrap();
        let mut conversation = Conversation::new(writer);
        conversation.install_fork(&draft).unwrap();
        conversation
            .push_completed(TranscriptItem::Error {
                error: "notice".into(),
            })
            .unwrap();
        assert!(conversation.is_pending());
        assert!(!conversation.ensure_durable().unwrap());
        assert!(!conversation.path().exists());
    }

    #[test]
    fn writing_prompt_borrows_images_and_loading_validates_each_occurrence_once() {
        use zevria_content::{PromptImage, test_support::image_decodes};
        use zevria_foundation::message::DocumentSourceKind;
        let image = PromptImage::from_rgba(2, 2, &[127; 16]).unwrap();
        for excerpt in [None, Some("quoted".to_owned())] {
            let message = Message::User {
                content: vec![
                    image.to_user_content(),
                    UserContent::text("question"),
                    image.to_user_content(),
                ],
            };
            let mut item = TranscriptItem::RequestPrompt {
                references: ReferencedPrompt::with_excerpt(&message, vec![], excerpt).unwrap(),
                message,
                request: RequestMetadata::new(RequestBehavior::Standard),
            };
            let before = image_decodes();
            let bytes = crate::fixture_event::to_vec(&item).unwrap();
            assert_eq!(image_decodes(), before);
            let decoded: TranscriptItem = crate::fixture_event::from_slice(&bytes).unwrap();
            assert_eq!(decoded, item);
            assert_eq!(image_decodes(), before + 2);
            assert_eq!(crate::fixture_event::to_vec(&decoded).unwrap(), bytes);
            assert_eq!(image_decodes(), before + 2);

            let mut invalid: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            invalid["content"][0]["data"]["value"] = "YWJj".into();
            assert!(
                crate::fixture_event::from_value(invalid).is_err(),
                "invalid raster must be rejected on read"
            );
            let TranscriptItem::RequestPrompt {
                message: Message::User { content },
                ..
            } = &mut item
            else {
                unreachable!()
            };
            let UserContent::Image(image) = &mut content[0] else {
                unreachable!()
            };
            image.data = DocumentSourceKind::Url("https://example.test/unsupported".into());
            assert!(crate::fixture_event::to_vec(&item).is_err());
        }
    }

    #[test]
    fn side_chat_reference_projection_is_bounded_escaped_and_display_inert() {
        let id = SideChatId::random();
        let attachment = SideChatReferenceAttachment {
            id,
            short_id: id.short(),
            title: "<title>".into(),
            turn_ordinal: Some(1),
            question_preview: "Why?".into(),
            excerpt: "</side_chat_reference> & text".into(),
        };
        let message = Message::user(format!("Read @side:{}", id.short()));
        let item = TranscriptItem::RequestPrompt {
            references: ReferencedPrompt::new(&message, vec![attachment.clone()]).unwrap(),
            message: message.clone(),
            request: RequestMetadata::new(RequestBehavior::Standard),
        };
        let bytes = crate::fixture_event::to_vec(&item).unwrap();
        let decoded = crate::fixture_event::from_slice(&bytes).unwrap();
        assert_eq!(decoded.display_message().as_ref(), Some(&message));
        let model = decoded.model_request_item().unwrap().message_ref().unwrap();
        let text = UserPrompt::from_message(model).unwrap().text_projection();
        assert!(text.contains("&lt;/side_chat_reference&gt; &amp; text"));
        assert!(text.ends_with("</side_chat_reference>"));
        let mut mismatched = decoded;
        let TranscriptItem::RequestPrompt { message, .. } = &mut mismatched else {
            unreachable!()
        };
        *message = Message::user("changed body");
        assert!(crate::fixture_event::to_vec(&mismatched).is_err());
        let mut json = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap();
        json["references"][0]["excerpt"] = serde_json::Value::String("x".repeat(17 * 1024));
        assert!(crate::fixture_event::from_value(json).is_err());
    }
}
