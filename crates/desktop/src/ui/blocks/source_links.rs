//! Only the display copy gets synthetic links. Use the original offsets, not
//! decoded text (escapes, entities and code spans can change byte length).
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use zevria_presentation::markdown_doc::{MarkdownLinkTarget, resolve_chat_link};

fn standalone(token: &str) -> bool {
    if !token.contains(['#', ':'])
        || !token.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '%' | '#' | ':' | '+')
        })
    {
        return false;
    }
    let MarkdownLinkTarget::WorkspaceFile {
        path,
        lines: Some(_),
        anchor: None,
    } = resolve_chat_link(token)
    else {
        return false;
    };
    // Don't turn clocks, localhost:port, IPs, or extensionless prose into
    // links. A path component is sufficient for extensionless files.
    path.contains('/')
        || path.rsplit_once('.').is_some_and(|(_, ext)| {
            ext.chars().any(char::is_alphabetic)
                && (!token.contains(':')
                    || !["com", "org", "net", "io", "dev", "local"]
                        .iter()
                        .any(|tld| ext.eq_ignore_ascii_case(tld)))
        })
}

fn delimiter(c: char) -> bool {
    c.is_whitespace() || "，。；：！？、（）【】《》“”‘’()[]{}\"',;!?".contains(c)
}

pub(super) fn display(markdown: &str) -> String {
    if !markdown.contains(['#', ':']) {
        return markdown.into();
    }
    let mut out = String::with_capacity(markdown.len());
    let mut copied = 0;
    let mut excluded = 0;
    let options = Options::ENABLE_TABLES | Options::ENABLE_MATH | Options::ENABLE_STRIKETHROUGH;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        // Kit's inline link handler can receive an empty URL for a reference
        // definition. Keep the authored label (including nested formatting)
        // and use the parser's already resolved destination for display.
        if excluded == 0
            && let Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) = &event
            && matches!(
                link_type,
                LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut
            )
            && matches!(
                resolve_chat_link(dest_url),
                MarkdownLinkTarget::WorkspaceFile { .. }
            )
            && !dest_url.contains(['<', '>', '\\'])
        {
            let raw = &markdown[range.clone()];
            let end = if *link_type == LinkType::Shortcut {
                Some(raw.len())
            } else {
                raw.rfind("][").map(|i| i + 1)
            };
            if let Some(end) = end {
                out.push_str(&markdown[copied..range.start + end]);
                out.push_str("(<");
                out.push_str(&dest_url.replace('&', "&amp;"));
                out.push_str(">)");
                copied = range.end;
            }
        }
        let mut link = |start: usize, label: &str, target: &str| {
            if !standalone(target) {
                return;
            }
            // A parser event may be only the tail of an escaped/invalid path.
            let boundary = |c| delimiter(c) || matches!(c, '*' | '~');
            if markdown[..start]
                .chars()
                .next_back()
                .is_some_and(|c| !boundary(c))
                && !label.starts_with('`')
            {
                return;
            }
            out.push_str(&markdown[copied..start]);
            out.push('[');
            out.push_str(label);
            out.push_str("](");
            out.push_str(target);
            out.push(')');
            copied = start + label.len();
        };
        match event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_)) => excluded += 1,
            Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => excluded -= 1,
            Event::Code(value) if excluded == 0 => link(range.start, &markdown[range], &value),
            Event::Text(value) if excluded == 0 && value.as_ref() == &markdown[range.clone()] => {
                let mut at = range.start;
                // Never start a second candidate inside a URL's query,
                // parenthesized path or fragment, even at punctuation.
                let mut in_url = false;
                for piece in markdown[range].split_inclusive(delimiter) {
                    in_url |= piece.contains("://") || piece.starts_with("//");
                    if !in_url {
                        let token = piece.trim_end_matches(delimiter).trim_end_matches('.');
                        link(at, token, token);
                    }
                    at += piece.len();
                    if piece.ends_with(char::is_whitespace)
                        || piece.ends_with(['，', '。', '；', '）'])
                    {
                        in_url = false;
                    }
                }
            }
            _ => {}
        }
    }
    out.push_str(&markdown[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_isolated_prose_and_inline_code_are_wrapped() {
        assert_eq!(
            display("见（src/a.ts#L44-L122），`src/b.rs:4` 和 a.ts#L1."),
            "见（[src/a.ts#L44-L122](src/a.ts#L44-L122)），[`src/b.rs:4`](src/b.rs:4) 和 [a.ts#L1](a.ts#L1)."
        );
        let url = "https://example.com/?src/a.rs:3 https://example.com/(src/a.ts#L4)";
        assert_eq!(display(url), url);
        let unchanged = "[src/a.ts#L2](src/a.ts#L3) ![a.rs:7](x) [`a.rs:1`][ref]\n\n[ref]: src/a.ts:7\n\n`a.ts` $a.ts:7$ 12:30 localhost:9000 127.0.0.1:42 https://host/a.ts#L3 /a.ts:7 ../a.ts:4 file:src/a.ts:4 src/a.ts#L0 C:\\src\\a.ts:3\n\n```\na.ts:4\n```\n";
        assert_eq!(
            display(unchanged),
            unchanged.replace("[`a.rs:1`][ref]", "[`a.rs:1`](<src/a.ts:7>)")
        );
    }
}
