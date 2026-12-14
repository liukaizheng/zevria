use super::{
    MATH_EM_RATIO, MAX_INLINE_WIDTH, MathRasters, ceil_device_px, closed_display, extensions,
    formula_element, typeset,
};
use crate::ui::style;
use gpui_kit::{
    AvailableSpace, Bounds, Context, Entity, IntoElement, Render, TestAppContext, Window,
    WindowBounds, WindowHandle, WindowOptions, canvas, div, prelude::*, px, size,
};
use gpui_kit::{
    base::{
        input::{Copy, SelectAll},
        text::{SelectionFormat, TextView, TextViewState},
    },
    test::TestWindowExt as _,
};

pub(super) const PROOF: &str = include_str!("../../../tests/fixtures/holder-proof.md");
const INLINE_SAMPLE: &str =
    r"Use \(D\) and \([A,B]=A_xB_y-A_yB_x\) to evaluate \([P,Q]\) at \(10^9\) and \(10^{18}\).";
const INLINE_SAMPLE_TEX: [&str; 5] = ["D", "[A,B]=A_xB_y-A_yB_x", "[P,Q]", "10^9", "10^{18}"];
const DPI_SCALES: [f32; 7] = [2., 1., 1.25, 1.5, 1.75, 2.25, 2.5];

/// Fixture-only extraction, not a second Markdown parser. The parser's own
/// contract tests separately pin all 26 nodes, spans, and streaming boundaries.
pub(super) fn fixture_formulas() -> Vec<(String, bool, String)> {
    let bytes = PROOF.as_bytes();
    let mut cursor = 0;
    let mut found = Vec::new();
    while cursor + 1 < bytes.len() {
        if bytes[cursor] != b'\\' || !matches!(bytes[cursor + 1], b'(' | b'[') {
            cursor += 1;
            continue;
        }
        let start = cursor;
        let display = bytes[cursor + 1] == b'[';
        let close = if display { b']' } else { b')' };
        cursor += 2;
        let content = cursor;
        while cursor + 1 < bytes.len() {
            if bytes[cursor] == b'\\' {
                if bytes[cursor + 1] == close {
                    break;
                }
                cursor += 2;
            } else {
                cursor += 1;
            }
        }
        let tex = PROOF[content..cursor].trim().to_owned();
        cursor += 2;
        found.push((tex, display, PROOF[start..cursor].to_owned()));
    }
    assert_eq!(found.iter().filter(|f| f.1).count(), 11);
    assert_eq!(found.len(), 26);
    found
}
struct MathView {
    state: Entity<TextViewState>,
    format: SelectionFormat,
    typography: Option<style::Type>,
}
impl Render for MathView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p(px(20.))
            .text_size(px(16.))
            .line_height(px(27.))
            .child(
                TextView::new(&self.state)
                    .size_full()
                    .markdown_extensions(extensions())
                    .selection_format(self.format)
                    .style(style::markdown(cx, false))
                    .when_some(self.typography, |view, typography| typography.apply(view)),
            )
    }
}
type TestWindow = WindowHandle<gpui_kit::base::Root>;
fn setup(
    source: &str,
    format: SelectionFormat,
    typography: Option<style::Type>,
    cx: &mut TestAppContext,
) -> (TestWindow, Entity<TextViewState>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::ui::theme::apply(zevria_theme::ZEVRIA_GRAPHITE, cx);
        let state = cx.new(|cx| TextViewState::markdown(source, cx));
        let (window, _) = gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Default::default(),
                    size: size(px(900.), px(3200.)),
                })),
                ..Default::default()
            },
            cx,
            |_, cx| {
                cx.new(|_| MathView {
                    state: state.clone(),
                    format,
                    typography,
                })
            },
        )
        .unwrap();
        (window.downcast().unwrap(), state)
    })
}
fn frame(window: TestWindow, cx: &mut TestAppContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
}
fn copy(window: TestWindow, state: &Entity<TextViewState>, cx: &mut TestAppContext) -> String {
    cx.update_window(window.into(), |_, window, cx| {
        let focus = state.read(cx).focus_handle().clone();
        focus.focus(window, cx);
        focus.dispatch_action(&SelectAll, window, cx);
        focus.dispatch_action(&Copy, window, cx);
        cx.read_from_clipboard()
            .and_then(|i| i.text())
            .expect("native copy")
    })
    .unwrap()
}

fn assert_inline_sample_paints(typography: style::Type, cx: &mut TestAppContext) {
    let (window, _) = setup(INLINE_SAMPLE, SelectionFormat::Plain, Some(typography), cx);
    let em = typography.size * MATH_EM_RATIO;
    let mut missing = Vec::new();
    // Opening the window already paints at 200%. Check it first and visit
    // each other scale once so an earlier paint cannot satisfy the check.
    for scale in DPI_SCALES {
        if scale != 2. {
            cx.simulate_window_scale_factor_change(window.into(), scale);
        }
        frame(window, cx);
        cx.update_window(window.into(), |_, window, cx| {
            assert_eq!(window.scale_factor(), scale);
            let rasters = cx.try_global::<MathRasters>();
            for tex in INLINE_SAMPLE_TEX {
                if !rasters.is_some_and(|rasters| rasters.contains_inline(tex, em, scale)) {
                    missing.push((scale, tex));
                }
            }
        })
        .unwrap();
    }
    assert!(
        missing.is_empty(),
        "missing inline rasters at {}px (scale, TeX): {missing:?}",
        typography.size,
    );
}

#[gpui_kit::test]
fn fractional_dpi_inline_math_paints_in_reading_text(cx: &mut TestAppContext) {
    assert_inline_sample_paints(style::READING, cx);
}

#[gpui_kit::test]
fn fractional_dpi_inline_math_paints_in_document_text(cx: &mut TestAppContext) {
    assert_inline_sample_paints(style::DOCUMENT, cx);
}

#[gpui_kit::test]
fn fractional_dpi_inline_math_plain_copy_keeps_power_delimiters(cx: &mut TestAppContext) {
    let (window, state) = setup(
        INLINE_SAMPLE,
        SelectionFormat::Plain,
        Some(style::READING),
        cx,
    );
    cx.simulate_window_scale_factor_change(window.into(), 1.25);
    frame(window, cx);
    let copied = copy(window, &state, cx);
    assert!(copied.contains(r"\(10^9\)"));
    assert!(copied.contains(r"\(10^{18}\)"));
}

#[gpui_kit::test]
fn fixture_plain_copy_keeps_every_delimiter_and_paint_populates_cache(cx: &mut TestAppContext) {
    let (window, state) = setup(PROOF, SelectionFormat::Plain, None, cx);
    frame(window, cx);
    let copied = copy(window, &state, cx);
    for (_, _, source) in fixture_formulas() {
        assert!(copied.contains(&source), "raw formula source preserved");
    }
    // This viewport holds the entire fixture. In particular, zero-depth AB
    // and square must paint, not spuriously fail GPUI's rounded baseline check.
    cx.update(|cx| assert_eq!(cx.global::<MathRasters>().len(), 26));
}

fn assert_outward_height(raw_height: f32, baseline: f32, scale: f32) {
    let logical = ceil_device_px(raw_height, scale);
    // GPUI rounds positive lengths to the nearest device pixel, ties down.
    let measured = (logical * scale - 0.5).ceil() / scale;
    assert!(
        measured.is_finite() && measured > 0. && measured >= raw_height && measured >= baseline,
        "measured height {measured} must cover raw height {raw_height} and baseline {baseline} at {scale}x",
    );
}

#[test]
fn inline_height_covers_powers_and_depth_after_layout_rounding() {
    for (tex, has_depth) in [("10^9", false), ("10^{18}", false), (r"\frac{x}{y}", true)] {
        let formula = typeset(tex, false).unwrap();
        assert_eq!(formula.depth > 0., has_depth, "{tex}");
        for typography in [style::READING, style::DOCUMENT] {
            let em = typography.size * MATH_EM_RATIO;
            let baseline = formula.height as f32 * em;
            let raw_height = (formula.height + formula.depth) as f32 * em;
            for scale in DPI_SCALES.into_iter().chain([1.1, 1.3]) {
                assert_outward_height(raw_height, baseline, scale);
            }
            if typography == style::READING && !has_depth {
                assert_eq!(ceil_device_px(raw_height, 1.25), 14.4);
            }
        }
    }
}

#[test]
fn inline_height_covers_exact_and_near_device_pixel_boundaries() {
    for scale in DPI_SCALES.into_iter().chain([1.1, 1.3]) {
        let boundary = 16. / scale;
        assert_eq!(ceil_device_px(0., scale), 1. / scale);
        assert_eq!(ceil_device_px(boundary, scale), boundary);
        for raw_height in [0., boundary.next_down(), boundary, boundary.next_up()] {
            assert_outward_height(raw_height, raw_height, scale);
        }
    }
}

#[test]
fn inline_height_adds_a_pixel_if_the_device_product_rounded_down() {
    let scale = 1.25;
    let raw_height = (18.0_f32 / scale).next_up();
    assert_eq!(raw_height * scale, 18.);
    assert_eq!(ceil_device_px(raw_height, scale), 19. / scale);
    assert_outward_height(raw_height, raw_height, scale);
}

#[test]
fn invalid_scales_keep_the_logical_ceiling() {
    for scale in [0., -1., f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        assert_eq!(ceil_device_px(13.79, scale), 14.);
    }
}

#[gpui_kit::test]
fn measurement_does_not_rasterize(cx: &mut TestAppContext) {
    struct Measure(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Render for Measure {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let checked = self.0.clone();
            canvas(
                move |_, window, cx| {
                    let scale = window.scale_factor();
                    if scale != 1.25 {
                        return; // Skip the initial 200% draw.
                    }
                    assert!(!cx.has_global::<MathRasters>());
                    let mut measure = |formula, em, source: &str| {
                        formula_element(formula, em, scale, window.text_style(), source.into())
                            .into_any_element()
                            .layout_as_root(
                                size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                                window,
                                cx,
                            )
                    };
                    let fraction = typeset(r"\frac{x}{y}", false).unwrap();
                    let measured = measure(fraction, 20., r"\(\frac{x}{y}\)");
                    assert!(measured.width > px(0.) && measured.height > px(0.));

                    let em = style::READING.size * MATH_EM_RATIO;
                    let rule = typeset(r"\rule{28.5em}{0.5em}", false).unwrap();
                    let capped_em = em * (MAX_INLINE_WIDTH / (rule.width as f32 * em)).min(1.);
                    let inline = measure(rule, capped_em, r"\(\rule{28.5em}{0.5em}\)");
                    assert_eq!(inline.width, px(480.));

                    let rule = typeset(r"\rule{1em}{0.81em}", true).unwrap();
                    let display = measure(rule, em, r"\[\rule{1em}{0.81em}\]");
                    // The old logical ceiling of 14px measures as 17 device
                    // pixels here, unlike the new 18-device-pixel inline box.
                    assert_eq!(display.height, px(13.6));

                    assert!(!cx.has_global::<MathRasters>());
                    checked.store(true, std::sync::atomic::Ordering::Relaxed);
                },
                |_, _, _, _| (),
            )
            .w(px(500.))
            .h(px(500.))
        }
    }
    let checked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let window = cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
            cx.new(|_| Measure(checked.clone()))
        })
        .unwrap()
        .0
    });
    cx.simulate_window_scale_factor_change(window, 1.25);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.scale_factor(), 1.25);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(checked.load(std::sync::atomic::Ordering::Relaxed));
}

#[gpui_kit::test]
fn currency_and_invalid_math_have_native_copy_fallbacks(cx: &mut TestAppContext) {
    let source = "Costs $5-$10 and $5 and $10. Bad \\(\\undefinedcommand\\).\n\n\\[\n\\undefinedcommand\n\\]\n\n\\[\nunclosed";
    let (window, state) = setup(source, SelectionFormat::Plain, None, cx);
    frame(window, cx);
    let copied = copy(window, &state, cx);
    assert!(copied.contains("Costs $5-$10 and $5 and $10."));
    assert!(copied.contains(r"\(\undefinedcommand\)"));
    assert!(copied.contains("unclosed"));
    assert_eq!(copied.matches(r"\undefinedcommand").count(), 2);
    // Only the invalid inline is claimed; neither code fallback allocates images.
    cx.update(|cx| assert!(!cx.has_global::<MathRasters>()));
}

#[gpui_kit::test]
fn streaming_copy_matches_full_parse(cx: &mut TestAppContext) {
    let (window, state) = setup("", SelectionFormat::Source, None, cx);
    frame(window, cx);
    let chars: Vec<_> = PROOF.chars().collect();
    for chunk in chars.chunks(7) {
        state.update(cx, |state, cx| {
            state.push_str(&chunk.iter().collect::<String>(), cx)
        });
        cx.run_until_parked();
    }
    frame(window, cx);
    assert_eq!(copy(window, &state, cx), PROOF.trim());
}

#[test]
fn displays_require_a_real_closer() {
    for source in [r"\[x\]", "\\[\nx\\]", "$$x$$", "$$\nx\n$$", "$$$\nx\n$$$"] {
        assert!(closed_display(source));
    }
    for source in ["\\[\nx", "$$\nx", "$$", "$$\nx$$", "\\[\nx\\\\]"] {
        assert!(!closed_display(source));
    }
}
