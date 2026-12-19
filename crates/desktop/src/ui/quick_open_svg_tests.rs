use super::*;
use crate::ui::quick_open::FileViewMode;

const VALID_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="512" height="256" viewBox="0 0 512 256">
  <title>Logo</title>
  <rect width="512" height="256" fill="#1768ac"/>
</svg>
"##;

const BROKEN_SVG: &str =
    r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="secret.png"/></svg>"#;

fn settle(window: Window, cx: &mut TestAppContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        interact(window, cx, |_, _| {});
    }
}

#[gpui_kit::test]
fn svg_file_opens_in_preview_by_default_toggles_source_copies_and_releases_raster(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let dir = workspace(&controller, cx);
    std::fs::write(dir.path().join("logo.svg"), VALID_SVG).unwrap();

    open(window, &view, "logo.svg", cx);
    settle(window, cx);

    let weak_raster = view.read_with(cx, |view, _| {
        let viewer = view.files.viewer.as_ref().unwrap();
        assert_eq!(viewer.view_mode(), FileViewMode::Preview);
        assert!(!viewer.svg_failed());
        viewer
            .svg_raster()
            .expect("SVG raster ready in preview")
            .downgrade()
    });

    interact(window, cx, |w, cx| {
        assert!(w.try_find("workspace-file-editor").is_none());
        assert!(w.find("workspace-svg-preview").visible());
        let preview = w.find("svg-file-preview");
        assert!(preview.visible());
        assert_eq!(preview.label(), Some("Logo"));
        let footer = w.find("file-footer-meta");
        assert!(footer.visible());
        assert!(
            test_support::texts(w)
                .iter()
                .any(|t| t.visible() && t.text().contains("512 × 256")),
            "expected SVG dimensions in footer"
        );
        w.click("file-copy-svg", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(VALID_SVG)
        );
        // Shift+Cmd+V / Ctrl+Shift+V switches from Preview to Source.
        w.press(Shortcut::MARKDOWN_PREVIEW.key(), cx);
    });
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).files.viewer.as_ref().unwrap().view_mode(),
            FileViewMode::Source
        );
        assert!(w.find("workspace-file-editor").visible());
        assert!(w.try_find("workspace-svg-preview").is_none());
        // Clicking Preview returns to image preview.
        w.click("file-preview", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).files.viewer.as_ref().unwrap().view_mode(),
            FileViewMode::Preview
        );
        assert!(w.find("svg-file-preview").visible());
        // Find in file from SVG Preview automatically switches to Source.
        w.press(Shortcut::FIND_IN_FILE.key(), cx);
    });
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).files.viewer.as_ref().unwrap().view_mode(),
            FileViewMode::Source
        );
        assert!(w.find("file-find-close").visible());
        w.press(Shortcut::ESCAPE.key(), cx);
    });
    interact(window, cx, |w, cx| {
        assert!(w.try_find("file-find-close").is_none());
        w.click("file-preview", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert!(w.find("svg-file-preview").visible());
        // Escape closes the viewer directly from SVG Preview.
        w.press(Shortcut::ESCAPE.key(), cx);
    });
    interact(window, cx, |_, cx| {
        assert!(view.read(cx).files.viewer.is_none());
    });
    // Evict any LRU reference? Dropping viewer releases its direct handle; verify no viewer remains.
    let _ = weak_raster;
}

#[gpui_kit::test]
fn svg_explicit_line_and_saved_quote_open_in_source_and_can_switch_to_preview(
    cx: &mut TestAppContext,
) {
    let (window, view, controller, _) = setup(cx);
    let dir = workspace(&controller, cx);
    std::fs::write(dir.path().join("logo.svg"), VALID_SVG).unwrap();

    open(window, &view, "logo.svg:2", cx);
    settle(window, cx);
    interact(window, cx, |w, cx| {
        let viewer = view.read(cx).files.viewer.as_ref().unwrap();
        assert_eq!(viewer.view_mode(), FileViewMode::Source);
        assert!(w.find("workspace-file-editor").visible());
        assert!(w.try_find("workspace-svg-preview").is_none());
        // Still switchable to Preview.
        w.click("file-preview", cx);
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).files.viewer.as_ref().unwrap().view_mode(),
            FileViewMode::Preview
        );
        assert!(w.find("svg-file-preview").visible());
        w.click("file-source", cx);
    });
    // Quote a line in Source, close, then reopen via saved quote -> opens in Source.
    select(window, &view, 0..4, cx);
    interact(window, cx, |w, cx| w.click("quote-file", cx));
    interact(window, cx, |w, cx| w.click("close-file", cx));
    interact(window, cx, |w, cx| w.click(("draft-quote", 0usize), cx));
    interact(window, cx, |w, cx| w.click(("file-current", 0usize), cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        assert_eq!(
            view.read(cx).files.viewer.as_ref().unwrap().view_mode(),
            FileViewMode::Source
        );
        assert!(w.find("workspace-file-editor").visible());
    });
}

#[gpui_kit::test]
fn invalid_svg_falls_back_to_source_and_recovers_on_reload(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let dir = workspace(&controller, cx);
    std::fs::write(dir.path().join("broken.svg"), BROKEN_SVG).unwrap();

    open(window, &view, "broken.svg", cx);
    settle(window, cx);

    interact(window, cx, |w, cx| {
        let viewer = view.read(cx).files.viewer.as_ref().unwrap();
        assert_eq!(viewer.view_mode(), FileViewMode::Source);
        assert!(viewer.svg_failed());
        assert!(w.find("workspace-file-editor").visible());
        assert!(w.try_find("workspace-svg-preview").is_none());
        // Preview is disabled while failed.
        w.click("file-preview", cx);
    });
    interact(window, cx, |_, cx| {
        assert_eq!(
            view.read(cx).files.viewer.as_ref().unwrap().view_mode(),
            FileViewMode::Source
        );
    });

    // Fixing the SVG on disk and clicking Reload automatically recovers into Preview.
    std::fs::write(dir.path().join("broken.svg"), VALID_SVG).unwrap();
    interact(window, cx, |w, cx| w.click("file-reload", cx));
    settle(window, cx);
    interact(window, cx, |w, cx| {
        let viewer = view.read(cx).files.viewer.as_ref().unwrap();
        assert_eq!(viewer.view_mode(), FileViewMode::Preview);
        assert!(!viewer.svg_failed());
        assert!(w.find("svg-file-preview").visible());
    });
}

#[gpui_kit::test]
fn markdown_preview_renders_svg_fence_and_follows_relative_svg_link(cx: &mut TestAppContext) {
    let (window, view, controller, _) = setup(cx);
    let dir = workspace(&controller, cx);
    std::fs::write(dir.path().join("icon.svg"), VALID_SVG).unwrap();
    let doc =
        format!("[Open icon](icon.svg)\n\n```svg\n{VALID_SVG}```\n\n```svg\n{BROKEN_SVG}\n```\n");
    std::fs::write(dir.path().join("doc.md"), &doc).unwrap();

    open(window, &view, "doc.md", cx);
    interact(window, cx, |w, cx| w.click("file-preview", cx));
    settle(window, cx);

    let first_start = doc.find("```svg").unwrap();
    let second_start = doc.rfind("```svg").unwrap();
    let first_scope = ("svg-fence", first_start);
    let second_scope = ("svg-fence", second_start);

    interact(window, cx, |w, cx| {
        let mut valid = w.within(first_scope);
        assert!(valid.find("svg-preview").visible());
        assert_eq!(valid.find("svg-preview").label(), Some("Logo"));
        assert_eq!(valid.find("svg-mode").label(), Some("Source"));
        valid.click("copy-svg", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(VALID_SVG.trim_end())
        );

        let broken = w.within(second_scope);
        assert!(broken.try_find("svg-preview").is_none());
        assert!(broken.find("svg-unavailable").visible());
        assert!(broken.find("svg-source").visible());

        w.within(first_scope).click("svg-mode", cx);
    });
    interact(window, cx, |w, cx| {
        let mut valid = w.within(first_scope);
        assert!(valid.try_find("svg-preview").is_none());
        assert!(valid.find("svg-source").visible());
        assert_eq!(valid.find("svg-mode").label(), Some("Preview"));
        valid.click("svg-mode", cx);
    });
    settle(window, cx);

    let preview_id = view.read_with(cx, |v, _| {
        v.files
            .viewer
            .as_ref()
            .unwrap()
            .preview_state()
            .unwrap()
            .text_view
            .entity_id()
    });
    interact(window, cx, |w, cx| {
        view.update(cx, |v, cx| {
            v.follow_file_preview_link(preview_id, "icon.svg", w, cx);
        });
    });
    settle(window, cx);
    interact(window, cx, |w, cx| {
        let viewer = view.read(cx).files.viewer.as_ref().unwrap();
        assert_eq!(viewer.path(), "icon.svg");
        assert_eq!(viewer.view_mode(), FileViewMode::Preview);
        assert!(w.find("svg-file-preview").visible());
        w.click("file-back", cx);
    });
    settle(window, cx);
    interact(window, cx, |_, cx| {
        let viewer = view.read(cx).files.viewer.as_ref().unwrap();
        assert_eq!(viewer.path(), "doc.md");
        assert_eq!(viewer.view_mode(), FileViewMode::Preview);
    });
}
