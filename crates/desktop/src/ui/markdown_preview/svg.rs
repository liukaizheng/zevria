//! GPUI's default usvg resolver may open paths referenced inside an SVG.
//! Verify the XML before it crosses that boundary, including Mermaid output.
use gpui_kit::{DevicePixels, RenderImage, SvgRenderer, SvgSize, size};
use std::sync::Arc;

const MAX_SIDE: f32 = 4096.;
const MAX_PIXELS: f32 = 4_000_000.;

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

fn dimensions(svg: &[u8]) -> Option<(f32, f32)> {
    // Plain XML only, no DTD, external entities or SVGZ. Block the two
    // elements whose href is resolved as a file/URL, even inside <defs>.
    let xml = roxmltree::Document::parse_with_options(
        std::str::from_utf8(svg).ok()?,
        roxmltree::ParsingOptions {
            nodes_limit: 24_000,
            ..Default::default()
        },
    )
    .ok()?;
    let root = xml.root_element();
    if !root.has_tag_name(("http://www.w3.org/2000/svg", "svg"))
        || root.descendants().filter(|n| n.is_element()).any(|node| {
            matches!(node.tag_name().name(), "image" | "feImage")
                || node.ancestors().nth(64).is_some()
        })
    {
        return None;
    }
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
    Some(match (width, height, view_box) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((vw, vh))) => (w, w * vh / vw),
        (None, Some(h), Some((vw, vh))) => (h * vw / vh, h),
        (None, None, Some(size)) => size,
        (w, h, None) => (w.unwrap_or(300.), h.unwrap_or(150.)),
    })
}

pub(super) fn render(
    svg: &[u8],
    renderer: SvgRenderer,
    scale: f32,
    shrink: bool,
) -> Option<Arc<RenderImage>> {
    let (w, h) = dimensions(svg)?;
    let (mut w, mut h) = (w * scale, h * scale);
    if !w.is_finite() || !h.is_finite() || w <= 0. || h <= 0. {
        return None;
    }
    if shrink {
        let ratio = (MAX_SIDE / w)
            .min(MAX_SIDE / h)
            .min((MAX_PIXELS / (w * h)).sqrt())
            .min(1.);
        w *= ratio;
        h *= ratio;
    }
    let (w, h) = (w.round().max(1.), h.round().max(1.));
    if w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
        return None;
    }
    // ExactSize lets us budget the actual bitmap. GPUI's scale-factor API
    // silently supersamples by 2x and may derive different implicit dimensions.
    let parsed = renderer.parse_svg(svg).ok()?;
    renderer
        .render_parsed(
            &parsed,
            SvgSize::ExactSize(size(DevicePixels(w as i32), DevicePixels(h as i32))),
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn svg_must_be_self_contained_and_have_bounded_xml() {
        let svg = |body: &str| {
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 16">{body}</svg>"#)
        };
        assert_eq!(
            dimensions(svg("<path d='M 0 0 h 4'/>").as_bytes()),
            Some((32., 16.))
        );
        for body in [
            "<image href='secret.png'/>",
            "<filter id='a'><feImage href='//host/a'/></filter>",
            "<image href='data:image/svg+xml;base64,AAA'/>",
        ] {
            assert_eq!(dimensions(svg(body).as_bytes()), None);
        }
        assert_eq!(
            dimensions(b"<!DOCTYPE svg SYSTEM 'file:///secret'><svg/>"),
            None
        );
    }
}
