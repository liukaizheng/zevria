//! One cold filesystem sample per cell, separate from Criterion's warmed
//! in-memory operations. Counts and summed times are per whole family.
use super::*;
use std::{fs, time::Instant};
use zevria_foundation::{
    ModelRole, ReasoningLevel, RequestBehavior, RequestMetadata, SideChatId, SideChatOrigin,
};
use zevria_transcript::SideChatFork;

pub fn run(filter: Option<&str>) {
    let mut matched = false;
    for (kind, len, size) in [
        (Workload::Plain, 10, 128),
        (Workload::Replay, 1000, 8192),
        (Workload::Images, 100, 128),
        (Workload::Mixed, 100, 8192),
    ] {
        for (count, distinct) in [(0, false), (1, false), (10, false), (10, true)] {
            let name = format!("{}/{len}/{count}/{distinct}", kind.name());
            if filter.is_some_and(|filter| filter != name) {
                continue;
            }
            matched = true;
            let f = fixture(kind, len, size);
            let dir = tempfile::tempdir().unwrap();
            let sessions = transcript::sessions_dir(dir.path());
            let mut root =
                Conversation::new(TranscriptWriter::allocate_with_id(&sessions, "bench").unwrap());
            let items = f.items;
            drop((f.lines, f.jsonl));
            root.commit_anchored(None, items, None).unwrap();
            let mut sides = Vec::new();
            let mut fork_us = 0;
            let mut first_us = 0;
            let mut side_bytes = 0;
            for i in 0..count {
                if distinct && i != 0 {
                    root.commit_anchored(
                        None,
                        vec![TranscriptItem::Message(Message::user("next"))],
                        None,
                    )
                    .unwrap();
                }
                let id = SideChatId::random();
                let fork = SideChatFork {
                    origin: SideChatOrigin {
                        version: 1,
                        id,
                        parent_session_id: "bench".into(),
                        title: "benchmark".into(),
                        forked_mode: SessionMode::Build,
                        forked_model_role: ModelRole::Build,
                        forked_profile: zevria_core::transcript_bench::profile(),
                        forked_reasoning: ReasoningLevel::Medium,
                        forked_service_tier: None,
                        inherited_turn_count: root.replay().unwrap().instructions.fork_cursor().1,
                        quoted_excerpt: None,
                    },
                    instructions: "fixed".into(),
                    initial_tools: Default::default(),
                    skills_enabled: false,
                };
                let start = Instant::now();
                let cut =
                    std::sync::Arc::new(root.parent_prefix().unwrap().bind(&fork, None).unwrap());
                fork_us += start.elapsed().as_micros();
                let start = Instant::now();
                let mut side = Conversation::new(
                    TranscriptWriter::allocate_with_id(
                        &transcript::side_chats_dir(dir.path(), "bench"),
                        &id.to_string(),
                    )
                    .unwrap(),
                );
                side.install_fork(&cut).unwrap();
                let request = RequestMetadata::new(RequestBehavior::SideChat);
                side.commit_anchored(
                    None,
                    vec![
                        TranscriptItem::RequestPrompt {
                            message: Message::user("query"),
                            request: request.clone(),
                            references: None,
                        },
                        TranscriptItem::RequestDirective(Box::new(
                            zevria_instructions::RequestDirective::boundary(request),
                        )),
                    ],
                    None,
                )
                .unwrap();
                first_us += start.elapsed().as_micros();
                side_bytes += fs::metadata(side.path()).unwrap().len();
                // Keep the conversations resident until after the rewrite.
                sides.push((side, cut));
            }
            let start = Instant::now();
            for (side, cut) in &sides {
                black_box(cut.reopen(side.path()).unwrap());
            }
            let open_us = start.elapsed().as_micros();
            let start = Instant::now();
            black_box(transcript::load_family(root.path()).unwrap());
            let resume_us = start.elapsed().as_micros();
            let start = Instant::now();
            root.commit_anchored(
                Some(2),
                vec![TranscriptItem::Message(Message::user("edit"))],
                None,
            )
            .unwrap();
            println!(
                "side_matrix {name}: fork_us={fork_us} first_us={first_us} open_us={open_us} resume_us={resume_us} edit_us={} side_bytes={side_bytes}",
                start.elapsed().as_micros()
            );
        }
    }
    assert!(matched, "unknown Side Chat benchmark cell");
}
