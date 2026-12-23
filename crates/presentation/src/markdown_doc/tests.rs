use super::*;

#[test]
fn markdown_extensions_are_case_insensitive() {
    for path in ["docs/a.MD", "a.MarkDown", "a.mkd", "a.MDOWN"] {
        assert!(is_markdown_path(path));
    }
    for path in ["docs/md", "a.md.txt", "a.md/next", "a.", ""] {
        assert!(!is_markdown_path(path));
    }
}

#[test]
fn headings_preserve_source_coordinates_and_skip_non_prose() {
    let src = "---\r\ntitle: not a heading\r\n# ignored\r\n---\r\n# Hello **World**! ###\n\nA `code_name` [link](docs.md)\n---\n\n~~~rust\n## fenced\n~~~\n```\n## also fenced\n```\n$$\n# math\n$$\n\\[\n# math again\n\\]\n    # indented\n\n> ### 中文目录\n## 中文目录\n## 中文目录\n## 中文目录-1\n\nSetext\n===\n";
    let headings = extract_headings(src);
    let values: Vec<_> = headings
        .iter()
        .map(|h| (h.level, h.text.as_str(), h.slug.as_str()))
        .collect();
    assert_eq!(
        values,
        [
            (1, "Hello World!", "hello-world"),
            (2, "A code_name link", "a-code_name-link"),
            (3, "中文目录", "中文目录"),
            (2, "中文目录", "中文目录-1"),
            (2, "中文目录", "中文目录-2"),
            (2, "中文目录-1", "中文目录-1-1"),
            (1, "Setext", "setext"),
        ]
    );
    assert_eq!(headings[0].line, 5);
    assert_eq!(
        &src[headings[1].source_range.clone()],
        "A `code_name` [link](docs.md)\n---\n"
    );
    assert_eq!(
        find_heading_by_anchor(&headings, "%E4%B8%AD%E6%96%87%E7%9B%AE%E5%BD%95-2"),
        Some(&headings[4])
    );
    assert_eq!(
        find_heading_by_anchor(&headings, "#中文目录"),
        Some(&headings[2])
    );
}

#[test]
fn links_only_target_workspace_anchors_contained_paths_or_safe_external_urls() {
    use MarkdownLinkTarget::*;
    let link = |s| resolve_markdown_link("guide/start.md", s);
    assert_eq!(link("#%E4%B8%AD"), Anchor("中".into()));
    assert_eq!(link("#"), Anchor(String::new()));
    assert_eq!(
        link("./next%20page.md:12#%E4%B8%AD"),
        WorkspaceFile {
            path: "guide/next page.md".into(),
            lines: Some(SourceLines::single(12)),
            anchor: Some("中".into()),
        }
    );
    assert_eq!(
        link("../src/main.rs:4"),
        WorkspaceFile {
            path: "src/main.rs".into(),
            lines: Some(SourceLines::single(4)),
            anchor: None
        }
    );
    assert_eq!(
        link("https://example.com/a"),
        External("https://example.com/a".into())
    );
    assert_eq!(
        link("mailto:a@example.com"),
        External("mailto:a@example.com".into())
    );
    for bad in [
        "../../outside.md",
        "../%2e%2e/x",
        "javascript:1",
        "vbscript:msgbox()",
        "file:///a",
        "data:foo",
        "//example.com",
        "/a",
        "C:/a",
        "C:12",
        "C%3a/a",
        "%2fa",
        "%5c%5cserver/a",
        "a%00.md",
        "a.md:0",
        "https:example.com",
        "http:///a",
        "https://a\n",
        "mailto:x?subject=foo%0abar",
    ] {
        assert_eq!(link(bad), Blocked, "{bad}");
    }
}

#[test]
fn chat_and_document_links_have_distinct_bases_and_exact_line_coordinates() {
    use MarkdownLinkTarget::*;
    for suffix in [":44", "#L44", "#L44-L44"] {
        assert_eq!(
            resolve_chat_link(&format!("./src/a%20b.ts{suffix}")).tooltip(),
            "src/a b.ts#L44"
        );
    }
    assert_eq!(
        resolve_chat_link("src/a.ts#L44-L122"),
        WorkspaceFile {
            path: "src/a.ts".into(),
            lines: Some(SourceLines {
                start: 44,
                end: 122
            }),
            anchor: None
        }
    );
    let doc = |s| resolve_markdown_link("docs/start.md", s);
    assert_eq!(doc("src/a.ts#L3").tooltip(), "docs/src/a.ts#L3");
    assert_eq!(doc("#L8-L9").tooltip(), "docs/start.md#L8-L9");
    assert_eq!(doc("#Layout"), Anchor("Layout".into()));
    assert!(matches!(
        resolve_chat_link("https://example.org/src/a.ts#L2"),
        External(_)
    ));
    for bad in [
        "src/a.ts#L0",
        "a.ts#L1-L0",
        "a.ts#L2-L1",
        "a.ts#L1-4",
        "a.ts#L-1",
        "a.ts:3#L2",
        "a.ts#L4#L6",
        "a.ts#L18446744073709551616",
        "../x#L3",
        "%2e%2e%2fx#L1",
        "file:foo#L2",
        "ssh:123",
        "//x/a.ts:1",
        "C:/a.ts#L1",
        "C%3A/x#L1",
        "a.ts%00#L1",
    ] {
        assert_eq!(resolve_chat_link(bad), Blocked, "{bad}");
    }
}

#[test]
fn image_urls_and_references_are_bounded_and_classified() {
    use MarkdownImageRef::*;
    let image = |s| classify_image_url("guide/start.md", s);
    assert_eq!(
        image("../images/logo%20mark.SVG?v=1#icon"),
        WorkspaceRelative("images/logo mark.SVG".into())
    );
    assert_eq!(image("data:image/png;base64,xyz"), DataUri);
    for remote in ["http://x/a.png", "HTTPS://x", "//example.com/a.png"] {
        assert_eq!(image(remote), BlockedRemote);
    }
    for bad in [
        "%2Foutside.png",
        "../%2e%2e/b.png",
        "file:///a.png",
        "C:\\a.png",
        "C%3a/a.png",
        "\\\\host\\a.png",
    ] {
        assert_eq!(image(bad), Unsupported, "{bad}");
    }
    let src = r#"![inline](<a b.png> 'title') ![nested [label]](a(b).png) ![logo][My Logo] ![logo][my logo]
`![not an image](ignored.png)` \![escaped](ignored.png)
<img width="24" SRC='a.svg' alt="words > words">
![inline](<a b.png>)
[my   logo]: assets/logo.png
[unused]: ignored.png
![simple][]
[simple]: a.gif
"#;
    assert_eq!(
        extract_image_urls(src),
        ["a b.png", "a(b).png", "assets/logo.png", "a.svg", "a.gif"]
    );
    let many: String = (0..80).map(|i| format!("![]({i}.png)\n")).collect();
    assert_eq!(extract_image_urls(&many).len(), MAX_PREVIEW_IMAGES_PER_DOC);
}

#[test]
fn local_image_reads_only_supported_regular_files_within_root() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("img")).unwrap();
    fs::write(root.join("img/test.PNG"), b"\x89PNG\r\n\x1a\n").unwrap();
    fs::write(root.join("img/test.svg"), b"<svg/>").unwrap();
    let png = load_workspace_image(root, "img/test.PNG").unwrap();
    assert_eq!(png.kind, LocalImageKind::Png);
    assert_eq!(png.bytes, b"\x89PNG\r\n\x1a\n");
    assert_eq!(
        load_workspace_image(root, "img/test.svg").unwrap().kind,
        LocalImageKind::Svg
    );
    fs::create_dir(root.join("dir.svg")).unwrap();
    fs::File::create(root.join("large.png"))
        .unwrap()
        .set_len((MAX_PREVIEW_IMAGE_BYTES + 1) as u64)
        .unwrap();
    for path in [
        "large.png",
        "dir.svg",
        "img/no.png",
        "img/../../test.png",
        "img/test.exe",
    ] {
        assert!(load_workspace_image(root, path).is_err(), "{path}");
    }
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("outside.svg"), "<svg/>").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path().join("outside.svg"), root.join("escape.svg"))
        .unwrap();
    #[cfg(windows)]
    {
        // Directory junctions/symlinks are also refused by the opened-root walk.
        // Windows developer mode/admin may be required to create the symlink.
        if std::os::windows::fs::symlink_file(
            outside.path().join("outside.svg"),
            root.join("escape.svg"),
        )
        .is_err()
        {
            return;
        }
    }
    assert!(load_workspace_image(root, "escape.svg").is_err());
}
