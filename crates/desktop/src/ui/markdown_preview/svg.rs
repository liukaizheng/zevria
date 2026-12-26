//! GPUI's default usvg resolver may open paths referenced inside an SVG.
//! Verify the XML before it crosses that boundary, including Mermaid output.
use super::diagram_rasters::Raster;
use crate::ui::style;
use gpui_kit::{DevicePixels, RenderImage, SharedString, SvgRenderer, SvgSize, size};
use std::sync::Arc;

pub(in crate::ui) const MAX_SVG_BYTES: usize = 2 * 1024 * 1024;
const NAMESPACE: &str = "http://www.w3.org/2000/svg";
const MAX_LABEL_CHARS: usize = 256;
const MAX_XML_NODES: u32 = 24_000;
const MAX_XML_DEPTH: usize = 64;

fn length(value: &str) -> Option<f32> {
    let value = value.trim();
    let (number, multiplier) = [
        ("px", 1.),
        ("in", 96.),
        ("cm", 96. / 2.54),
        ("mm", 96. / 25.4),
        ("pt", 96. / 72.),
        ("pc", 16.),
    ]
    .into_iter()
    .find_map(|(unit, multiplier)| Some((value.strip_suffix(unit)?, multiplier)))
    .unwrap_or((value, 1.));
    let n = number.parse::<f32>().ok()? * multiplier;
    (n.is_finite() && n > 0.).then_some(n)
}

fn checked_xml(svg: &[u8]) -> Option<roxmltree::Document<'_>> {
    // Plain XML only, no DTD, external entities or SVGZ. Block the two
    // elements whose href is resolved as a file/URL, even inside <defs>.
    let xml = roxmltree::Document::parse_with_options(
        std::str::from_utf8(svg).ok()?,
        roxmltree::ParsingOptions {
            nodes_limit: MAX_XML_NODES,
            ..Default::default()
        },
    )
    .ok()?;
    let root = xml.root_element();
    if !root.has_tag_name((NAMESPACE, "svg"))
        || root.descendants().filter(|n| n.is_element()).any(|node| {
            matches!(node.tag_name().name(), "image" | "feImage")
                || node.ancestors().nth(MAX_XML_DEPTH).is_some()
        })
    {
        return None;
    }
    Some(xml)
}

fn dimensions(root: roxmltree::Node<'_, '_>) -> (f32, f32) {
    let view_box = root.attribute("viewBox").and_then(|v| {
        let mut parts = v
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|p| !p.is_empty());
        parts.next()?;
        parts.next()?;
        Some((length(parts.next()?)?, length(parts.next()?)?))
    });
    let width = root.attribute("width").and_then(length);
    let height = root.attribute("height").and_then(length);
    match (width, height, view_box) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((vw, vh))) => (w, w * vh / vw),
        (None, Some(h), Some((vw, vh))) => (h * vw / vh, h),
        (None, None, Some(size)) => size,
        (w, h, None) => (w.unwrap_or(300.), h.unwrap_or(150.)),
    }
}

pub(super) fn render(
    svg: &[u8],
    renderer: SvgRenderer,
    scale: f32,
    shrink: bool,
) -> Option<Arc<RenderImage>> {
    let xml = checked_xml(svg)?;
    rasterize(svg, dimensions(xml.root_element()), renderer, scale, shrink)
}

fn extract_label(root: roxmltree::Node<'_, '_>, name: &str) -> Option<SharedString> {
    let node = root
        .children()
        .find(|node| node.has_tag_name((NAMESPACE, name)))?;
    let text: String = node
        .descendants()
        .filter(|child| child.is_text())
        .filter_map(|child| child.text())
        .flat_map(str::chars)
        .take(MAX_LABEL_CHARS)
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then(|| text.into())
}

pub(super) fn render_chat(svg: &str, renderer: SvgRenderer, scale: f32) -> Option<Raster> {
    if svg.len() > MAX_SVG_BYTES {
        return None;
    }
    let xml = checked_xml(svg.as_bytes())?;
    let root = xml.root_element();
    // Fragment references (including xlink:href) are useful for local defs.
    // Unlike a file preview, a chat diagram has no base URI to resolve against.
    if root.descendants().any(|node| {
        node.attributes()
            .any(|attr| attr.name() == "href" && !attr.value().trim().starts_with('#'))
    }) {
        return None;
    }
    let size = dimensions(root);
    // Rasterize at most a full reading column, independent of pane width so
    // resizing a window or moving between main and side chat reuses the bitmap.
    let fit = (style::COLUMN / size.0).min(1.);
    let image = rasterize(svg.as_bytes(), size, renderer, scale * fit, true)?;
    Some(Raster {
        image,
        intrinsic_size: size,
        title: extract_label(root, "title"),
        description: extract_label(root, "desc"),
    })
}

pub(super) fn render_document(svg: &str, renderer: SvgRenderer, scale: f32) -> Option<Raster> {
    if svg.len() > MAX_SVG_BYTES {
        return None;
    }
    let xml = checked_xml(svg.as_bytes())?;
    let root = xml.root_element();
    // Allow local fragment refs (`#id`) and inert `<a href>` hyperlinks (never
    // fetched by usvg), while blocking all other external resource hrefs.
    if root.descendants().any(|node| {
        node.tag_name().name() != "a"
            && node
                .attributes()
                .any(|attr| attr.name() == "href" && !attr.value().trim().starts_with('#'))
    }) {
        return None;
    }
    let size = dimensions(root);
    let image = rasterize(svg.as_bytes(), size, renderer, scale, true)?;
    Some(Raster {
        image,
        intrinsic_size: size,
        title: extract_label(root, "title"),
        description: extract_label(root, "desc"),
    })
}

fn rasterize(
    svg: &[u8],
    (w, h): (f32, f32),
    renderer: SvgRenderer,
    scale: f32,
    shrink: bool,
) -> Option<Arc<RenderImage>> {
    let scale = f64::from(scale);
    let (w, h) = (f64::from(w) * scale, f64::from(h) * scale);
    if !w.is_finite() || !h.is_finite() || w <= 0. || h <= 0. {
        return None;
    }
    let max_side = f64::from(super::MAX_RASTER_SIDE);
    let max_pixels = super::MAX_RASTER_PIXELS as f64;
    let fits = |w, h| w <= max_side && h <= max_side && w * h <= max_pixels;
    let (mut width, mut height) = (w.round().max(1.), h.round().max(1.));
    if shrink && !fits(width, height) {
        let ratio = (max_side / w)
            .min(max_side / h)
            .min((max_pixels / (w * h)).sqrt())
            .min(1.);
        // Nearest rounding at this boundary could push the bitmap back over
        // budget (e.g. 2540 × 1575 instead of 2540 × 1574).
        width = (w * ratio).floor().max(1.);
        height = (h * ratio).floor().max(1.);
    }
    if !fits(width, height) {
        return None;
    }
    // ExactSize lets us budget the actual bitmap. GPUI's scale-factor API
    // silently supersamples by 2x and may derive different implicit dimensions.
    let parsed = renderer.parse_svg(svg).ok()?;
    renderer
        .render_parsed(
            &parsed,
            SvgSize::ExactSize(size(
                DevicePixels(width as i32),
                DevicePixels(height as i32),
            )),
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[test]
    fn svg_must_be_self_contained_and_have_bounded_xml() {
        let svg = |body: &str| {
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 16">{body}</svg>"#)
        };
        assert_eq!(
            dimensions(
                checked_xml(svg("<path d='M 0 0 h 4'/>").as_bytes())
                    .unwrap()
                    .root_element()
            ),
            (32., 16.)
        );
        for body in [
            "<image href='secret.png'/>",
            "<filter id='a'><feImage href='//host/a'/></filter>",
            "<image href='data:image/svg+xml;base64,AAA'/>",
        ] {
            assert!(checked_xml(svg(body).as_bytes()).is_none());
        }
        assert!(checked_xml(b"<!DOCTYPE svg SYSTEM 'file:///secret'><svg/>").is_none());
        assert!(
            checked_xml(svg(&format!("{}{}", "<g>".repeat(64), "</g>".repeat(64))).as_bytes())
                .is_none()
        );
        assert!(checked_xml(svg(&"<g/>".repeat(24_000)).as_bytes()).is_none());
    }

    #[gpui_kit::test]
    fn chat_svg_rejects_bad_xml_external_references_and_oversize_input(cx: &mut TestAppContext) {
        let renderer = cx.update(|cx| cx.svg_renderer());
        let wrap = |body| format!(r#"<svg xmlns="{NAMESPACE}" viewBox="0 0 10 10">{body}</svg>"#);
        for svg in [
            wrap("<path>"),
            wrap("<image href='external.png'/>"),
            wrap("<filter id='f'><feImage href='https://example.invalid/i.png'/></filter>"),
            wrap("<use href='external.svg#part'/>"),
            format!("<!DOCTYPE svg>{}", wrap("")),
            format!("{}{}", wrap(""), " ".repeat(MAX_SVG_BYTES)),
        ] {
            assert!(render_chat(&svg, renderer.clone(), 1.).is_none());
        }
        let invalid_size = format!("<svg xmlns='{NAMESPACE}' width='0' height='20'/>");
        assert!(checked_xml(invalid_size.as_bytes()).is_some());
        assert!(renderer.parse_svg(invalid_size.as_bytes()).is_err());
        assert!(render_chat(&invalid_size, renderer, 1.).is_none());
    }

    #[gpui_kit::test]
    fn chat_svg_rounds_down_to_fit_the_pixel_budget_at_4x(cx: &mut TestAppContext) {
        let renderer = cx.update(|cx| cx.svg_renderer());
        let source = include_str!("../../../tests/fixtures/chat-funnel.svg");
        let raster = render_chat(source, renderer, 4.).expect("valid SVG remains a preview");
        let size = raster.image.size(0);
        let (width, height) = (i32::from(size.width), i32::from(size.height));
        assert_eq!((width, height), (2540, 1574));
        assert!(width * height <= 4_000_000);
    }

    #[gpui_kit::test]
    fn chat_svg_preserves_both_funnel_panels_and_fonts_at_device_scale(cx: &mut TestAppContext) {
        let renderer = cx.update(|cx| cx.svg_renderer());
        let source = include_str!("../../../tests/fixtures/chat-funnel.svg");
        let normal = render_chat(source, renderer.clone(), 1.).unwrap();
        let hidpi = render_chat(source, renderer.clone(), 3.).unwrap();
        let (w, h) = (
            i32::from(normal.image.size(0).width),
            i32::from(normal.image.size(0).height),
        );
        assert_eq!((w, h), (800, 496));
        assert_eq!(i32::from(hidpi.image.size(0).width), w * 3);
        assert_eq!(i32::from(hidpi.image.size(0).height), h * 3);
        let pixels = normal.image.as_bytes(0).unwrap();
        assert_eq!(pixels[3], 0, "SVG keeps its transparent margin");
        let no_corridor = source.replace(r##"<use href="#corridor"/>"##, "");
        let no_corridor = render_chat(&no_corridor, renderer.clone(), 1.).unwrap();
        assert_ne!(
            Some(pixels),
            no_corridor.image.as_bytes(0),
            "the local defs reference is painted"
        );
        let no_labels = source
            .replace("从 S 看门 4", "S 4")
            .replace("从 A 看向 T", "A T");
        let no_labels = render_chat(&no_labels, renderer, 1.).unwrap();
        assert_ne!(
            Some(pixels),
            no_labels.image.as_bytes(0),
            "the native font fallback paints Chinese text"
        );
    }

    #[gpui_kit::test]
    fn document_svg_preserves_intrinsic_size_and_allows_anchor_links_only(cx: &mut TestAppContext) {
        let renderer = cx.update(|cx| cx.svg_renderer());
        let source = include_str!("../../../tests/fixtures/chat-funnel.svg");
        let doc = render_document(source, renderer.clone(), 1.).unwrap();
        assert_eq!(doc.intrinsic_size, (1000., 620.));
        assert_eq!(
            (
                i32::from(doc.image.size(0).width),
                i32::from(doc.image.size(0).height)
            ),
            (1000, 620)
        );
        assert_eq!(doc.title.as_deref(), Some("漏斗算法示意图"));

        let linked = format!(
            r#"<svg xmlns="{NAMESPACE}" viewBox="0 0 24 12"><a href="https://example.test"><rect width="24" height="12"/></a></svg>"#
        );
        assert!(render_document(&linked, renderer.clone(), 1.).is_some());

        let external_use = format!(
            r#"<svg xmlns="{NAMESPACE}" viewBox="0 0 10 10"><use href="other.svg#a"/></svg>"#
        );
        assert!(render_document(&external_use, renderer.clone(), 1.).is_none());

        let external_image = format!(
            r#"<svg xmlns="{NAMESPACE}" viewBox="0 0 10 10"><image href="secret.png"/></svg>"#
        );
        assert!(render_document(&external_image, renderer, 1.).is_none());
    }
}
