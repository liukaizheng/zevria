use super::images::PreviewImageStore;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::{ImageSource, SharedUri, TestAppContext};
use image::{DynamicImage, ImageFormat};
use std::{fs, io::Cursor};

#[gpui_kit::test]
fn workspace_and_data_images_are_native_and_remote_sources_fail_closed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("doc")).unwrap();
    let mut png = Cursor::new(Vec::new());
    DynamicImage::new_rgba8(2, 3)
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    fs::write(dir.path().join("photo.png"), &png).unwrap();
    fs::write(dir.path().join("icon.svg"), r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8"><path d="M0 0h12v8H0z"/></svg>"#).unwrap();
    fs::write(
        dir.path().join("rejected.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="photo.png"/></svg>"#,
    )
    .unwrap();
    let data = format!("data:image/png;base64,{}", STANDARD.encode(png));
    let source = format!(
        "![png](../photo.png)\n![svg](../icon.svg)\n![nested](../rejected.svg)\n![embedded]({data})"
    );
    let store = PreviewImageStore::default();
    cx.update(|cx| store.load(dir.path(), "doc/readme.md", &source, cx.svg_renderer(), 1.));
    for (url, expected) in [
        ("../photo.png", (2, 3)),
        ("../icon.svg", (12, 8)),
        (data.as_str(), (2, 3)),
    ] {
        let ImageSource::Render(image) =
            store.resolve("doc/readme.md", &SharedUri::from(url.to_owned()))
        else {
            panic!("not decoded: {url}");
        };
        let size = image.size(0);
        assert_eq!((i32::from(size.width), i32::from(size.height)), expected);
    }
    for url in [
        "https://example.com/a.png",
        "//example.com/a.png",
        "file:///a.png",
        "../../a.png",
        "../rejected.svg",
        "data:image/png;base64,broken",
    ] {
        assert!(
            matches!(
                store.resolve("doc/readme.md", &SharedUri::from(url.to_owned())),
                ImageSource::Custom(_)
            ),
            "{url}"
        );
    }
}

#[test]
fn split_spans_match_surface_code_yaml_and_display_math_rows() {
    let spans = super::sync::blocks(
        "---\ntitle: Book\n---\n\n# Heading\n\n> [!NOTE]\n> text\n\n\\[\na + b\n\\]\n\n```rs\nx\n```\n",
    );
    assert_eq!(
        spans
            .iter()
            .map(|s| s.start_line..=s.end_line)
            .collect::<Vec<_>>(),
        [1..=3, 5..=5, 7..=8, 10..=12, 14..=16]
    );
}
