//! Shared standalone SVG preview primitives for the file viewer and Git diff/graph surfaces.
use super::{
    markdown_preview::diagram_rasters::Raster,
    style,
    theme::{color, tones},
};
use gpui_kit::{accesskit::Role, prelude::*, *};

#[derive(Clone)]
pub(in crate::ui) enum SvgRasterStatus {
    Loading,
    Ready(Entity<Raster>),
    Failed,
}

impl SvgRasterStatus {
    pub(in crate::ui) fn ready(&self) -> Option<&Entity<Raster>> {
        match self {
            Self::Ready(raster) => Some(raster),
            _ => None,
        }
    }

    pub(in crate::ui) fn is_failed(&self) -> bool {
        matches!(self, Self::Failed)
    }
}

pub(in crate::ui) fn svg_accessibility(
    raster: &Raster,
    fallback: &str,
) -> (SharedString, Option<SharedString>) {
    match (&raster.title, &raster.description) {
        (Some(title), description) => (title.clone(), description.clone()),
        (None, Some(description)) => (description.clone(), None),
        (None, None) => (fallback.to_owned().into(), None),
    }
}

fn format_axis(value: f32) -> String {
    let rounded = (value * 10.).round() / 10.;
    if (rounded - rounded.round()).abs() < 0.05 {
        format!("{}", rounded.round() as i64)
    } else {
        format!("{rounded:.1}")
    }
}

pub(in crate::ui) fn format_svg_dimensions((w, h): (f32, f32)) -> String {
    format!("{} × {}", format_axis(w), format_axis(h))
}

pub(in crate::ui) fn format_byte_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024. * 1024.))
    }
}

/// Compute centered `(matte_bounds, image_bounds)` fitting `intrinsic` inside `bounds`
/// without upscaling past 100% intrinsic size.
pub(in crate::ui) fn fit_svg_bounds(
    bounds: Bounds<Pixels>,
    (iw, ih): (f32, f32),
) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let avail_w = f32::from(bounds.size.width).max(1.);
    let avail_h = f32::from(bounds.size.height).max(1.);
    let iw = if iw.is_finite() && iw > 0. { iw } else { 1. };
    let ih = if ih.is_finite() && ih > 0. { ih } else { 1. };
    let pad = 8.0_f32.min((avail_w * 0.08).min(avail_h * 0.08)).max(0.);
    let inner_w = (avail_w - pad * 2.).max(1.);
    let inner_h = (avail_h - pad * 2.).max(1.);
    let fit = (inner_w / iw).min(inner_h / ih).min(1.);
    let w = (iw * fit).max(1.);
    let h = (ih * fit).max(1.);
    let img_origin = point(
        bounds.origin.x + px(((avail_w - w) * 0.5).floor()),
        bounds.origin.y + px(((avail_h - h) * 0.5).floor()),
    );
    let img_bounds = Bounds::new(img_origin, size(px(w), px(h)));
    let matte_bounds = Bounds::new(
        point(img_bounds.origin.x - px(pad), img_bounds.origin.y - px(pad)),
        size(
            img_bounds.size.width + px(pad * 2.),
            img_bounds.size.height + px(pad * 2.),
        ),
    );
    (matte_bounds, img_bounds)
}

pub(in crate::ui) fn render_svg_stage(
    id: impl Into<ElementId>,
    raster: &Raster,
    fallback_label: &str,
    cx: &App,
) -> AnyElement {
    let (label, description) = svg_accessibility(raster, fallback_label);
    let image = raster.image.clone();
    let intrinsic = raster.intrinsic_size;
    let matte = color(zevria_theme::ZEVRIA_GRAPHITE_LIGHT.surfaces.canvas);
    let hairline = tones(cx).hairline;
    let paint = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                return;
            }
            let (matte_bounds, img_bounds) = fit_svg_bounds(bounds, intrinsic);
            window.paint_quad(quad(
                matte_bounds,
                Corners::all(px(style::RADIUS_M)),
                matte,
                Edges::all(px(1.)),
                hairline,
                BorderStyle::Solid,
            ));
            let _ = window.paint_image(
                img_bounds,
                img_bounds,
                Corners::all(px(0.)),
                image.clone(),
                0,
                false,
            );
        },
    )
    .size_full();
    div()
        .id(id)
        .test_support()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .size_full()
        .p(px(16.))
        .role(Role::Image)
        .aria_label(label)
        .when_some(description, |el, desc| el.aria_description(desc))
        .child(paint)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn formatters_render_clean_dimensions_and_byte_sizes() {
        assert_eq!(format_svg_dimensions((512., 512.)), "512 × 512");
        assert_eq!(format_svg_dimensions((120.49, 80.0)), "120.5 × 80");
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(2048), "2.0 KiB");
        assert_eq!(format_byte_size(1_572_864), "1.5 MiB");
    }

    #[::core::prelude::v1::test]
    fn fit_svg_bounds_never_upscales_and_stays_within_stage() {
        let stage = Bounds::new(point(px(10.), px(20.)), size(px(400.), px(300.)));

        // Small icon keeps natural size.
        let (matte, img) = fit_svg_bounds(stage, (24., 24.));
        assert_eq!(img.size, size(px(24.), px(24.)));
        assert!(matte.left() >= stage.left() && matte.right() <= stage.right());
        assert!(matte.top() >= stage.top() && matte.bottom() <= stage.bottom());

        // Large wide SVG scales down proportionally inside the padded matte.
        let (matte, img) = fit_svg_bounds(stage, (1000., 500.));
        assert!((f32::from(img.size.width) - 384.).abs() < 0.01);
        assert!((f32::from(img.size.height) - 192.).abs() < 0.01);
        assert!(matte.left() >= stage.left() && matte.right() <= stage.right());
        assert!(matte.top() >= stage.top() && matte.bottom() <= stage.bottom());

        // Tall SVG fits height cleanly.
        let (matte, img) = fit_svg_bounds(stage, (400., 1200.));
        assert!((f32::from(img.size.height) - 284.).abs() < 0.01);
        assert!((f32::from(img.size.width) - 284. / 3.).abs() < 0.05);
        assert!(matte.left() >= stage.left() && matte.right() <= stage.right());
        assert!(matte.top() >= stage.top() && matte.bottom() <= stage.bottom());
    }
}
