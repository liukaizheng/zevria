//! The only desktop color boundary: shared tokens plus once-computed OKLab tones.
use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::component::{Colorize, Theme, ThemeMode};
use gpui_kit::{
    App, Context, Div, Hsla, IntoElement, Render, Stateful, Styled, Window, WindowAppearance, div,
    px, rgb,
};
use zevria_theme::{Rgb, ZevriaTheme};

#[derive(Clone, Copy, Debug)]
pub struct Interaction {
    pub hover: Hsla,
    pub active: Hsla,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyntaxPalette {
    pub keyword: Hsla,
    pub preproc: Hsla,
    pub tag: Hsla,
    pub function: Hsla,
    pub type_: Hsla,
    pub string: Hsla,
    pub string_escape: Hsla,
    pub constant: Hsla,
    pub attribute: Hsla,
    pub property: Hsla,
    pub variable_special: Hsla,
    pub operator: Hsla,
    pub comment: Hsla,
    pub punctuation: Hsla,
    pub title: Hsla,
    pub emphasis_strong: Hsla,
    pub link: Hsla,
}
impl SyntaxPalette {
    fn new(t: ZevriaTheme<Hsla>) -> Self {
        let surfaces = [t.surfaces.canvas, t.surfaces.panel, t.surfaces.overlay];
        let dark = luminance(t.surfaces.canvas) <= luminance(t.text.primary);
        let preproc = vivid_syntax_ink(t.feedback.error, surfaces, dark, -12.0);
        let type_ = vivid_syntax_ink(t.syntax.r#type, surfaces, dark, 8.0);
        let comment = quantize_srgb(seek(t.syntax.comment, t.text.secondary, |ink| {
            surfaces.iter().all(|bg| contrast(ink, *bg) >= 4.5)
        }));
        let punctuation = quantize_srgb(seek(
            t.text.secondary.mix_oklab(t.text.muted, 0.45),
            t.text.secondary,
            |ink| surfaces.iter().all(|bg| contrast(ink, *bg) >= 4.5),
        ));
        Self {
            keyword: vivid_syntax_ink(t.syntax.keyword, surfaces, dark, 0.0),
            preproc,
            tag: preproc,
            function: vivid_syntax_ink(t.syntax.function, surfaces, dark, -8.0),
            type_,
            string: vivid_syntax_ink(t.syntax.string, surfaces, dark, 0.0),
            string_escape: preproc,
            constant: vivid_syntax_ink(t.syntax.constant, surfaces, dark, -16.0),
            attribute: vivid_syntax_ink(t.workflow.review, surfaces, dark, 10.0),
            property: vivid_syntax_ink(t.workflow.build, surfaces, dark, 12.0),
            variable_special: vivid_syntax_ink(t.feedback.error, surfaces, dark, 8.0),
            operator: vivid_syntax_ink(t.roles.tools, surfaces, dark, -10.0),
            comment,
            punctuation,
            title: vivid_syntax_ink(t.content.heading, surfaces, dark, 0.0),
            emphasis_strong: type_,
            link: vivid_syntax_ink(t.content.link, surfaces, dark, 0.0),
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Tones {
    pub pencil: Hsla,
    pub thread: Hsla,
    pub focus: Hsla,
    pub hairline: Hsla,
    pub hover: Hsla,
    pub pressed: Hsla,
    pub build_tint: Hsla,
    pub plan_tint: Hsla,
    pub list_active: Hsla,
    pub list_selected: Hsla,
    pub stderr: Hsla,
    pub selection: Hsla,
    pub scrim: Hsla,
    pub drop_target: Hsla,
    pub build: Interaction,
    pub plan: Interaction,
    pub danger: Interaction,
    pub success: Interaction,
    pub warning: Interaction,
    pub info: Interaction,
    pub link_hover: Hsla,
    pub graph_lanes: [Hsla; 8],
    pub syntax: SyntaxPalette,
}
impl Tones {
    fn new(t: ZevriaTheme<Hsla>) -> Self {
        let syntax = SyntaxPalette::new(t);
        let interaction = |ink: Hsla| Interaction {
            hover: seek(ink.mix_oklab(t.text.primary, 0.85), ink, |bg| {
                contrast(t.surfaces.canvas, bg) >= 4.5
            }),
            active: seek(ink.mix_oklab(t.surfaces.canvas, 0.88), ink, |bg| {
                contrast(t.surfaces.canvas, bg) >= 4.5
            }),
        };
        let pencil = seek(t.text.secondary, t.text.primary, |ink| {
            apca(ink, t.surfaces.canvas).abs() >= 75.
        });
        // Role/syntax inks are validated on shared surfaces, not arbitrary
        // derived hover washes. Retreat toward the panel when a wash would
        // weaken any transcript ink (notably roles.you in Zevria Dark).
        let transcript_surface = |surface| {
            seek(surface, t.surfaces.panel, |background| {
                [
                    pencil,
                    t.text.primary,
                    t.text.secondary,
                    t.text.muted,
                    t.roles.you,
                    t.roles.assistant,
                    t.roles.system,
                    t.roles.tools,
                    t.syntax.function,
                    t.syntax.keyword,
                    t.syntax.string,
                    t.syntax.constant,
                    t.syntax.comment,
                    syntax.function,
                    syntax.keyword,
                    syntax.string,
                    syntax.constant,
                    syntax.comment,
                    t.content.heading,
                    t.feedback.success,
                    t.feedback.info,
                ]
                .into_iter()
                .all(|ink| contrast(ink, background) >= 4.5)
            })
        };
        let mode_tint = |ink: Hsla| {
            seek(
                t.surfaces.panel.mix_oklab(ink, 0.86),
                t.surfaces.panel,
                |bg| {
                    [ink, t.text.primary, t.text.secondary]
                        .into_iter()
                        .all(|fg| contrast(fg, bg) >= 4.5)
                },
            )
        };
        // Inspectors distinguish selection from focus: the fill is neutral,
        // and the blue ring belongs exclusively to keyboard navigation.
        let list_selected = seek(
            t.surfaces.overlay.mix_oklab(t.text.primary, 0.93),
            t.surfaces.overlay,
            |bg| {
                [
                    t.text.muted,
                    t.syntax.function,
                    t.syntax.constant,
                    syntax.function,
                    syntax.constant,
                    syntax.string,
                    syntax.keyword,
                    syntax.comment,
                    t.workflow.build,
                    t.workflow.explore,
                    t.feedback.success,
                    t.feedback.error,
                ]
                .into_iter()
                .all(|ink| contrast(ink, bg) >= 4.5)
            },
        );
        let stderr = seek(t.feedback.warning, t.text.primary, |ink| {
            [t.surfaces.canvas, t.surfaces.panel]
                .into_iter()
                .all(|bg| contrast(ink, bg) >= 4.5)
        });
        let graph_lane = |seed: Hsla| {
            seek(seed, t.text.primary, |ink| {
                [t.surfaces.canvas, t.surfaces.panel, list_selected]
                    .into_iter()
                    .all(|bg| contrast(ink, bg) >= 3.)
            })
        };
        let graph_lanes = [
            graph_lane(t.workflow.build),
            graph_lane(t.workflow.plan),
            graph_lane(t.workflow.review),
            graph_lane(t.roles.assistant),
            graph_lane(t.roles.tools),
            graph_lane(t.workflow.explore),
            graph_lane(t.feedback.success),
            graph_lane(t.syntax.keyword),
        ];
        Self {
            pencil,
            thread: seek(t.surfaces.border, t.surfaces.border_strong, |ink| {
                contrast(ink, t.surfaces.canvas) >= 3.
            }),
            focus: seek(t.surfaces.selection_background, t.text.primary, |ink| {
                [
                    t.surfaces.canvas,
                    t.surfaces.panel,
                    t.surfaces.overlay,
                    list_selected,
                ]
                .into_iter()
                .all(|bg| contrast(ink, bg) >= 3.)
            }),
            hairline: t.surfaces.border.mix_oklab(t.surfaces.canvas, 0.55),
            hover: transcript_surface(t.surfaces.overlay.mix_oklab(t.surfaces.border, 0.65)),
            pressed: transcript_surface(t.surfaces.overlay.mix_oklab(t.surfaces.border, 0.45)),
            build_tint: mode_tint(t.workflow.build),
            plan_tint: mode_tint(t.workflow.plan),
            list_active: t.surfaces.selection_background.alpha(0.14),
            list_selected,
            stderr,
            selection: t.surfaces.selection_background.alpha(0.40),
            scrim: t.surfaces.canvas.alpha(0.72),
            drop_target: t.workflow.plan.alpha(0.12),
            build: interaction(t.workflow.build),
            plan: interaction(t.workflow.plan),
            danger: interaction(t.feedback.error),
            success: interaction(t.feedback.success),
            warning: interaction(t.feedback.warning),
            info: interaction(t.feedback.info),
            link_hover: t.content.link.mix_oklab(t.text.primary, 0.8),
            graph_lanes,
            syntax,
        }
    }
}
#[derive(Clone, Copy)]
pub struct Palette {
    pub tokens: ZevriaTheme<Hsla>,
    pub tones: Tones,
}
impl gpui_kit::Global for Palette {}
pub fn color(Rgb(r, g, b): Rgb) -> Hsla {
    rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)).into()
}
#[derive(Clone, Copy, Default)]
pub enum Selection {
    #[default]
    System,
    Named(ZevriaTheme),
}
impl gpui_kit::Global for Selection {}
impl Selection {
    pub fn tokens(self, appearance: WindowAppearance) -> ZevriaTheme {
        match self {
            Self::Named(tokens) => tokens,
            Self::System => match appearance {
                WindowAppearance::Light | WindowAppearance::VibrantLight => {
                    zevria_theme::ZEVRIA_GRAPHITE_LIGHT
                }
                WindowAppearance::Dark | WindowAppearance::VibrantDark => {
                    zevria_theme::ZEVRIA_GRAPHITE
                }
            },
        }
    }
}
pub fn select(selection: Selection, cx: &mut App) {
    cx.set_global(selection);
    // The first native window resolves the actual appearance before rendering.
    apply(selection.tokens(WindowAppearance::Dark), cx);
}
pub fn follow_appearance(window: &mut Window, cx: &mut App) {
    apply_appearance(window.appearance(), cx);
}
pub fn apply_appearance(appearance: WindowAppearance, cx: &mut App) {
    if cx.has_global::<Selection>() {
        let tokens = cx.global::<Selection>().tokens(appearance);
        if !cx.has_global::<Palette>() || cx.global::<Palette>().tokens != tokens.map(color) {
            apply(tokens, cx);
            cx.refresh_windows();
        }
    }
}
pub fn prepare(config: &zevria_host::Config) -> anyhow::Result<Selection> {
    if let Some(selector) = config.theme() {
        let definition = zevria_host::theme_store::ThemeStore::global()?.load(&selector.name)?;
        zevria_theme::install_theme(&definition)?;
        return Ok(Selection::Named(*zevria_theme::theme()));
    }
    Ok(Selection::System)
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}
fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}
fn quantize_srgb(ink: Hsla) -> Hsla {
    let c = ink.to_rgb();
    color(Rgb(
        (c.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    ))
}
fn rgb_to_oklab(ink: Hsla) -> (f32, f32, f32) {
    let c = ink.to_rgb();
    let (r, g, b) = (
        srgb_to_linear(c.r),
        srgb_to_linear(c.g),
        srgb_to_linear(c.b),
    );
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    (
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    )
}
fn rgb_to_oklch(ink: Hsla) -> (f32, f32, f32) {
    let (l, a, b) = rgb_to_oklab(ink);
    (l, a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.0))
}
fn oklch_to_linear_rgb(lightness: f32, chroma: f32, hue_deg: f32) -> (f32, f32, f32) {
    let rad = hue_deg.to_radians();
    let (a, b) = (chroma * rad.cos(), chroma * rad.sin());
    let l_ = lightness + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = lightness - 0.105_561_35 * a - 0.063_854_17 * b;
    let s_ = lightness - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    (
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    )
}
fn gamut_clamp_oklch(lightness: f32, chroma: f32, hue_deg: f32) -> Hsla {
    let in_gamut = |(r, g, b): (f32, f32, f32)| {
        (0.0..=1.0).contains(&r) && (0.0..=1.0).contains(&g) && (0.0..=1.0).contains(&b)
    };
    let mut lin = oklch_to_linear_rgb(lightness, chroma, hue_deg);
    if !in_gamut(lin) {
        let (mut lo, mut hi) = (0.0f32, chroma);
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if in_gamut(oklch_to_linear_rgb(lightness, mid, hue_deg)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lin = oklch_to_linear_rgb(lightness, lo, hue_deg);
    }
    color(Rgb(
        (linear_to_srgb(lin.0) * 255.0).round() as u8,
        (linear_to_srgb(lin.1) * 255.0).round() as u8,
        (linear_to_srgb(lin.2) * 255.0).round() as u8,
    ))
}
fn vivid_syntax_ink(seed: Hsla, surfaces: [Hsla; 3], dark: bool, hue_shift_deg: f32) -> Hsla {
    let (_, chroma, hue) = rgb_to_oklch(seed);
    let hue = (hue + hue_shift_deg).rem_euclid(360.0);
    let target_chroma = chroma.max(if dark { 0.155 } else { 0.165 });
    let start_l = if dark { 0.74 } else { 0.49 };
    let step_l = if dark { 0.01 } else { -0.01 };
    for step in 0..60 {
        let lightness = (start_l + step as f32 * step_l).clamp(0.18, 0.95);
        let candidate = gamut_clamp_oklch(lightness, target_chroma, hue);
        if surfaces.iter().all(|bg| contrast(candidate, *bg) >= 4.55) {
            return candidate;
        }
    }
    for step in 0..=100 {
        let frac = step as f32 / 100.0;
        let lightness = if dark {
            (0.95 + 0.05 * frac).min(1.0)
        } else {
            (0.18 * (1.0 - frac)).max(0.0)
        };
        let candidate = gamut_clamp_oklch(lightness, target_chroma * (1.0 - frac), hue);
        if surfaces.iter().all(|bg| contrast(candidate, *bg) >= 4.5) {
            return candidate;
        }
    }
    if dark {
        color(Rgb(0xff, 0xff, 0xff))
    } else {
        color(Rgb(0x00, 0x00, 0x00))
    }
}
fn luminance(color: Hsla) -> f32 {
    let c = color.to_rgb();
    0.2126 * srgb_to_linear(c.r) + 0.7152 * srgb_to_linear(c.g) + 0.0722 * srgb_to_linear(c.b)
}
pub fn mode(tokens: ZevriaTheme) -> ThemeMode {
    if luminance(color(tokens.surfaces.canvas)) > luminance(color(tokens.text.primary)) {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    }
}
// Kit mounts menus and tooltips as siblings of DesktopWindow. Set their font
// defaults on the shared surface, not on each individual overlay.
struct OverlayFont;

impl Render for OverlayFont {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl RootPlugin for OverlayFont {
    fn style(&self, surface: &mut Stateful<Div>, _: &mut Window, _: &mut App) {
        surface.style().text.font_fallbacks = super::style::ui_font().fallbacks;
    }
}

pub fn apply(tokens: ZevriaTheme, cx: &mut App) {
    if !cx.has_global::<Palette>() {
        Root::register_plugin(cx, |_, _| OverlayFont);
    }
    let t = tokens.map(color);
    let tones = Tones::new(t);
    let diff_layers = diff_layers(t);
    Theme::change(mode(tokens), None, cx);
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.background = t.surfaces.canvas;
        c.foreground = t.text.primary;
        c.border = tones.hairline;
        c.button = t.surfaces.panel;
        c.button_foreground = t.text.primary;
        c.button_hover = tones.hover;
        c.button_active = tones.pressed;
        c.input = t.surfaces.border;
        c.primary = t.workflow.build;
        c.primary_foreground = t.surfaces.canvas;
        c.accent = tones.hover;
        c.accent_foreground = t.text.primary;
        c.secondary = t.surfaces.panel;
        c.secondary_foreground = t.text.primary;
        c.muted = t.surfaces.panel;
        c.muted_foreground = seek(t.text.muted, t.text.secondary, |ink| {
            diff_layers
                .iter()
                .all(|(row, _)| contrast(ink, *row) >= 4.6)
        });
        c.popover = t.surfaces.overlay;
        c.popover_foreground = t.text.primary;
        c.danger = t.feedback.error;
        c.danger_foreground = t.surfaces.canvas;
        c.success = t.feedback.success;
        c.warning = t.feedback.warning;
        c.info = t.feedback.info;
        c.link = t.content.link;
        c.ring = tones.focus;
        c.selection = tones.selection;
        c.sidebar = t.surfaces.panel;
        c.sidebar_foreground = t.text.primary;
        c.scrollbar = t.surfaces.canvas;
        c.scrollbar_thumb = t.surfaces.border;
        c.scrollbar_thumb_hover = t.surfaces.border_strong;
        // Assign every Kit surface/interaction slot. Theme::change alone leaves
        // neutral defaults (including saturated accent chips) behind.
        macro_rules! slots {
            ($value:expr; $($slot:ident),+ $(,)?) => { $(c.$slot = $value;)+ };
        }
        slots!(t.surfaces.canvas; list, table, list_even, table_even, status_bar, tab_active);
        slots!(t.surfaces.panel; tab, tab_bar, tab_bar_segmented, list_head, table_head,
            table_foot, description_list_label, accordion, group_box, skeleton, title_bar,
            button_secondary);
        slots!(t.text.primary; sidebar_accent_foreground, group_box_foreground,
            tab_active_foreground, caret, button_secondary_foreground);
        slots!(t.text.secondary; tab_foreground, table_head_foreground, table_foot_foreground,
            description_list_label_foreground);
        slots!(tones.hairline; sidebar_border, title_bar_border, status_bar_border,
            window_border, table_row_border, chart_grid);
        slots!(t.surfaces.selection_background; list_active_border, table_active_border);
        slots!(tones.hover; list_hover, table_hover, sidebar_accent, secondary_hover,
            button_secondary_hover);
        slots!(tones.pressed; secondary_active, button_secondary_active);
        slots!(tones.list_active; list_active, table_active);
        c.drag_border = t.workflow.plan;
        c.drop_target = tones.drop_target;
        c.overlay = tones.scrim;
        slots!(t.workflow.build; button_primary, sidebar_primary, progress_bar, slider_bar);
        slots!(tones.build.hover; primary_hover, button_primary_hover);
        slots!(tones.build.active; primary_active, button_primary_active);
        slots!(t.surfaces.canvas; button_primary_foreground, sidebar_primary_foreground,
            button_danger_foreground, success_foreground, button_success_foreground,
            warning_foreground, button_warning_foreground, info_foreground, button_info_foreground);
        c.switch = t.surfaces.border;
        slots!(t.text.primary; switch_thumb, slider_thumb);
        c.link_hover = tones.link_hover;
        c.link_active = t.content.link;
        c.button_danger = t.feedback.error;
        slots!(tones.danger.hover; danger_hover, button_danger_hover);
        slots!(tones.danger.active; danger_active, button_danger_active);
        c.button_success = t.feedback.success;
        slots!(tones.success.hover; success_hover, button_success_hover);
        slots!(tones.success.active; success_active, button_success_active);
        c.button_warning = t.feedback.warning;
        slots!(tones.warning.hover; warning_hover, button_warning_hover);
        slots!(tones.warning.active; warning_active, button_warning_active);
        c.button_info = t.feedback.info;
        slots!(tones.info.hover; info_hover, button_info_hover);
        slots!(tones.info.active; info_active, button_info_active);
        slots!(t.feedback.error; red, red_light, chart_bearish);
        slots!(t.feedback.success; green, green_light, chart_bullish);
        slots!(t.workflow.plan; blue, blue_light);
        slots!(t.workflow.review; yellow, yellow_light);
        slots!(t.roles.assistant; magenta, magenta_light);
        slots!(t.roles.tools; cyan, cyan_light);
        c.chart_1 = t.workflow.build;
        c.chart_2 = t.workflow.plan;
        c.chart_3 = t.workflow.review;
        c.chart_4 = t.workflow.explore;
        c.chart_5 = t.roles.tools;
        theme.font_family = super::style::UI_FONT.into();
        // Kit Root uses this as the window's rem base, not the reading size.
        theme.font_size = px(super::style::CHROME.size);
        theme.mono_font_family = super::style::MONO_FONT.into();
        theme.mono_font_size = px(super::style::CODE.size);
        theme.radius = px(super::style::RADIUS_M);
        theme.radius_lg = px(super::style::RADIUS_L);
        theme.shadow = true;
        theme.focus_ring = true;
        let highlight = std::sync::Arc::make_mut(&mut theme.highlight_theme);
        highlight.name = "Zevria".into();
        highlight.style.editor_background = Some(t.surfaces.panel);
        highlight.style.editor_foreground = Some(t.text.primary);
        highlight.style.editor_line_number = Some(t.text.muted);
        highlight.style.editor_gutter_background = Some(t.surfaces.panel);
        highlight.style.editor_active_line = Some(tones.hover);
        highlight.style.editor_active_line_number = Some(t.text.secondary);
        // Kit 0.9's syntect-only StatusColors is an empty compatibility stub.
        // Keep the portable mapping ready for implementations that support it;
        // Diff actually consumes colors.success/danger, assigned above. Do not
        // enable tree-sitter (and its production dependencies) just for this.
        let mut status = serde_json::Map::new();
        for (name, ink) in [
            ("error", t.feedback.error),
            ("warning", t.feedback.warning),
            ("info", t.feedback.info),
            ("success", t.feedback.success),
            ("hint", t.text.muted),
        ] {
            status.insert(name.into(), serde_json::json!(ink));
            status.insert(format!("{name}.border"), serde_json::json!(ink));
            status.insert(
                format!("{name}.background"),
                serde_json::json!(t.surfaces.canvas.blend(ink.alpha(0.12))),
            );
        }
        status.insert("created".into(), serde_json::json!(t.feedback.success));
        status.insert("deleted".into(), serde_json::json!(t.feedback.error));
        status.insert("modified".into(), serde_json::json!(t.feedback.warning));
        highlight.style.status =
            serde_json::from_value(status.into()).expect("mapped highlight status");
        let syntax = &mut highlight.style.syntax;
        let s = tones.syntax;
        let plain = |ink| syntax_theme_style(ink, None, None);
        let italic = |ink| syntax_theme_style(ink, Some("italic"), None);
        let semibold = |ink| syntax_theme_style(ink, None, Some(600));
        let bold = |ink| syntax_theme_style(ink, None, Some(700));
        syntax.keyword = Some(semibold(s.keyword));
        syntax.preproc = Some(semibold(s.preproc));
        syntax.operator = Some(plain(s.operator));
        syntax.tag = Some(plain(s.tag));
        syntax.tag_doctype = Some(plain(s.tag));
        syntax.function = Some(plain(s.function));
        syntax.constructor = Some(plain(s.function));
        syntax.type_ = Some(plain(s.type_));
        syntax.string = Some(plain(s.string));
        syntax.string_regex = Some(plain(s.string));
        syntax.string_escape = Some(plain(s.string_escape));
        syntax.string_special = Some(plain(s.string_escape));
        syntax.string_special_symbol = Some(plain(s.string_escape));
        syntax.text_code_span = Some(plain(s.string));
        syntax.text_literal = Some(plain(s.string));
        syntax.constant = Some(plain(s.constant));
        syntax.number = Some(plain(s.constant));
        syntax.boolean = Some(plain(s.constant));
        syntax.enum_ = Some(plain(s.constant));
        syntax.variant = Some(plain(s.constant));
        syntax.attribute = Some(plain(s.attribute));
        syntax.label = Some(plain(s.attribute));
        syntax.property = Some(plain(s.property));
        syntax.variable_special = Some(plain(s.variable_special));
        syntax.comment = Some(italic(s.comment));
        syntax.comment_doc = Some(italic(s.comment));
        syntax.hint = Some(italic(s.comment));
        syntax.predictive = Some(italic(s.comment));
        syntax.punctuation = Some(plain(s.punctuation));
        syntax.punctuation_bracket = Some(plain(s.punctuation));
        syntax.punctuation_delimiter = Some(plain(s.punctuation));
        syntax.punctuation_list_marker = Some(plain(s.punctuation));
        syntax.punctuation_special = Some(plain(s.punctuation));
        syntax.title = Some(semibold(s.title));
        syntax.emphasis = Some(italic(t.text.primary));
        syntax.emphasis_strong = Some(bold(s.emphasis_strong));
        syntax.link_text = Some(plain(s.link));
        syntax.link_uri = Some(italic(s.link));
        syntax.primary = Some(plain(t.text.primary));
        syntax.variable = Some(plain(t.text.primary));
        syntax.embedded = Some(plain(t.text.primary));
    });
    cx.set_global(Palette { tokens: t, tones });
}
pub fn palette(cx: &App) -> ZevriaTheme<Hsla> {
    cx.global::<Palette>().tokens
}
pub fn tones(cx: &App) -> Tones {
    cx.global::<Palette>().tones
}
pub fn mode_is_dark(cx: &App) -> bool {
    Theme::global(cx).mode == ThemeMode::Dark
}
pub fn install(config: &zevria_host::Config, cx: &mut App) -> anyhow::Result<()> {
    select(prepare(config)?, cx);
    Ok(())
}

fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
/// APCA-W3 0.0.98G-4g base equation, used only as a tone-selection constraint.
/// Constants/equation: Myndex apca-w3, docs/APCA-W3-LaTeX.html (W3 license).
fn apca(text: Hsla, background: Hsla) -> f32 {
    let y = |color: Hsla| {
        let c = color.to_rgb();
        let y = 0.2126729 * c.r.powf(2.4) + 0.7151522 * c.g.powf(2.4) + 0.0721750 * c.b.powf(2.4);
        if y < 0.022 {
            y + (0.022 - y).powf(1.414)
        } else {
            y
        }
    };
    let (text, background) = (y(text), y(background));
    if (text - background).abs() < 0.0005 {
        return 0.;
    }
    let raw = if background > text {
        background.powf(0.56) - text.powf(0.57)
    } else {
        background.powf(0.65) - text.powf(0.62)
    } * 1.14;
    if raw.abs() < 0.1 {
        0.
    } else {
        (raw - raw.signum() * 0.027) * 100.
    }
}
fn seek(from: Hsla, to: Hsla, passes: impl Fn(Hsla) -> bool) -> Hsla {
    (0..=100)
        .map(|step| from.mix_oklab(to, 1. - step as f32 / 100.))
        .find(|ink| passes(*ink))
        .unwrap_or(to)
}

// GPUI Diff blends the change color into its well, then blends the inline
// change highlight into the row. Check both paints, not just unlayered tokens.
fn diff_layers(t: ZevriaTheme<Hsla>) -> [(Hsla, Hsla); 2] {
    [t.feedback.success, t.feedback.error].map(|ink| {
        let row = t.surfaces.panel.blend(ink.alpha(0.12));
        (row, row.blend(ink.alpha(0.30)))
    })
}

pub(super) fn syntax_theme_style(
    color: Hsla,
    font_style: Option<&'static str>,
    font_weight: Option<u16>,
) -> gpui_kit::component::highlighter::ThemeStyle {
    // Kit exposes the portable theme document as the construction boundary.
    let mut obj = serde_json::Map::new();
    obj.insert("color".into(), serde_json::json!(color));
    if let Some(style) = font_style {
        obj.insert("font_style".into(), serde_json::json!(style));
    }
    if let Some(weight) = font_weight {
        obj.insert("font_weight".into(), serde_json::json!(weight));
    }
    serde_json::from_value(obj.into()).expect("opaque mapped sRGB is a valid syntax style")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui_kit::test]
    fn visible_kit_slots_have_no_default_leaks(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply(zevria_theme::ZEVRIA_GRAPHITE, cx);
            let t = palette(cx);
            let s = tones(cx);
            let theme = Theme::global(cx);
            let c = theme.colors;
            for (actual, expected) in [
                (c.button_primary, t.workflow.build),
                (c.button_primary_hover, s.build.hover),
                (c.list_hover, s.hover),
                (c.list_active, s.list_active),
                (c.sidebar_accent, s.hover),
                (c.title_bar, t.surfaces.panel),
                (c.switch, t.surfaces.border),
                (c.overlay, s.scrim),
                (c.table_head, t.surfaces.panel),
                (c.accent, s.hover),
                (c.selection, s.selection),
                // The native Diff renderer uses these, not the syntect stub.
                (c.success, t.feedback.success),
                (c.danger, t.feedback.error),
                (c.warning, t.feedback.warning),
            ] {
                assert_eq!(actual, expected);
            }
            assert_eq!(theme.font_size, px(14.));
            // GPUI's fake test text system only offers .SystemUIFont; Kit
            // legitimately resolves the platform's mono family to that fallback in unit tests.
            assert_eq!(theme.mono_font_size, px(12.));
            assert_eq!(theme.mode, ThemeMode::Dark);
        });
    }
    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    #[test]
    fn text_tiers_meet_aa_on_derived_tones() {
        let t = zevria_theme::ZEVRIA_GRAPHITE.map(color);
        let s = Tones::new(t);
        for background in [
            t.surfaces.canvas,
            t.surfaces.panel,
            t.surfaces.overlay,
            s.hover,
            s.pressed,
            s.build_tint,
            s.plan_tint,
        ] {
            assert!(contrast(t.text.primary, background) >= 4.5);
            assert!(contrast(t.text.secondary, background) >= 4.5);
        }
        assert!(contrast(t.text.muted, s.hover) >= 4.5);
        // Active rows on Lift deliberately promote metadata to secondary.
        for surface in [t.surfaces.canvas, t.surfaces.panel, t.surfaces.overlay] {
            assert!(contrast(t.text.secondary, surface.blend(s.list_active)) >= 4.5);
        }
        for ink in [t.workflow.build, t.workflow.plan, t.feedback.error] {
            assert!(contrast(t.surfaces.canvas, ink) >= 4.5);
        }
    }
    #[gpui_kit::test]
    fn handoff_inks_meet_contrast_after_compositing(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            for tokens in [
                zevria_theme::ZEVRIA_GRAPHITE,
                zevria_theme::ZEVRIA_GRAPHITE_LIGHT,
            ] {
                apply(tokens, cx);
                let t = palette(cx);
                let tones = tones(cx);
                let kit = Theme::global(cx);
                let native = &kit.highlight_theme.style.syntax;
                for bg in [t.surfaces.panel, t.surfaces.overlay, tones.list_selected] {
                    for ink in [t.text.primary, t.text.secondary, t.text.muted] {
                        assert!(contrast(ink, bg) >= 4.5);
                    }
                    for ink in [
                        tones.focus,
                        t.workflow.build,
                        t.feedback.success,
                        t.feedback.error,
                    ] {
                        assert!(contrast(ink, bg) >= 3.);
                    }
                }
                assert!(contrast(tones.stderr, t.surfaces.panel) >= 4.5);
                assert!(contrast(tones.thread, t.surfaces.canvas) >= 3.);
                for lane in tones.graph_lanes {
                    for bg in [t.surfaces.canvas, t.surfaces.panel, tones.list_selected] {
                        assert!(contrast(lane, bg) >= 3.);
                    }
                }
                for ((row, inline), mark) in diff_layers(t)
                    .into_iter()
                    .zip([kit.colors.success, kit.colors.danger])
                {
                    assert!(contrast(kit.colors.muted_foreground, row) >= 4.5);
                    assert!(contrast(mark, row) >= 4.5);
                    assert!(contrast(t.text.primary, row) >= 4.5);
                    assert!(contrast(t.text.primary, inline) >= 4.5);
                }
                for style in [
                    &native.keyword,
                    &native.preproc,
                    &native.tag,
                    &native.operator,
                    &native.function,
                    &native.constructor,
                    &native.type_,
                    &native.string,
                    &native.string_escape,
                    &native.constant,
                    &native.number,
                    &native.boolean,
                    &native.attribute,
                    &native.label,
                    &native.property,
                    &native.variable_special,
                    &native.comment,
                    &native.comment_doc,
                    &native.punctuation,
                    &native.title,
                    &native.emphasis,
                    &native.emphasis_strong,
                    &native.link_text,
                    &native.link_uri,
                ] {
                    let ink = style.as_ref().unwrap().color.unwrap();
                    for bg in [t.surfaces.canvas, t.surfaces.panel, t.surfaces.overlay] {
                        assert!(contrast(ink, bg) >= 4.5);
                    }
                }
            }
        });
    }

    #[gpui_kit::test]
    fn vivid_syntax_palette_preserves_chroma_separation_and_typography(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{FontStyle, FontWeight};
        let oklab_distance = |a: Hsla, b: Hsla| {
            let (la, aa, ba) = rgb_to_oklab(a);
            let (lb, ab, bb) = rgb_to_oklab(b);
            ((la - lb).powi(2) + (aa - ab).powi(2) + (ba - bb).powi(2)).sqrt()
        };
        let generated = ["#1E1E2E", "#F5EEDF"].map(|seed| {
            zevria_theme::generate_theme(seed.parse().unwrap())
                .unwrap()
                .palette
                .tokens()
        });
        let built_ins = [
            zevria_theme::ZEVRIA_GRAPHITE,
            zevria_theme::ZEVRIA_GRAPHITE_LIGHT,
            zevria_theme::ZEVRIA_DARK,
        ];
        cx.update(|cx| {
            gpui_kit::init(cx);
            for tokens in built_ins.into_iter().chain(generated) {
                apply(tokens, cx);
                let t = palette(cx);
                let s = tones(cx).syntax;
                let native = &Theme::global(cx).highlight_theme.style.syntax;

                for (name, ink) in [
                    ("keyword", s.keyword),
                    ("preproc", s.preproc),
                    ("function", s.function),
                    ("type", s.type_),
                    ("string", s.string),
                    ("constant", s.constant),
                    ("attribute", s.attribute),
                    ("property", s.property),
                    ("variable_special", s.variable_special),
                    ("operator", s.operator),
                    ("title", s.title),
                    ("link", s.link),
                ] {
                    let (_, chroma, _) = rgb_to_oklch(ink);
                    assert_ne!(ink, t.text.primary, "{name} collapsed to primary text");
                    assert!(
                        chroma >= 0.08,
                        "{name} chroma too low ({chroma:.3}); syntax highlighting would look washed out"
                    );
                    for bg in [t.surfaces.canvas, t.surfaces.panel, t.surfaces.overlay] {
                        assert!(contrast(ink, bg) >= 4.5, "{name} failed AA contrast");
                    }
                }
                for (name, ink) in [
                    ("keyword", s.keyword),
                    ("function", s.function),
                    ("type", s.type_),
                    ("string", s.string),
                    ("constant", s.constant),
                    ("variable_special", s.variable_special),
                    ("property", s.property),
                ] {
                    let dist = oklab_distance(ink, t.text.primary);
                    assert!(
                        dist >= 0.20,
                        "{name} is too close to primary text in OKLab ({dist:.3})"
                    );
                }
                assert_ne!(s.punctuation, t.text.primary);
                assert_ne!(s.comment, t.text.primary);

                for name in ["keyword", "preproc", "title"] {
                    assert_eq!(
                        native.style(name).unwrap().font_weight,
                        Some(FontWeight::SEMIBOLD),
                        "{name} should use Semibold weight"
                    );
                }
                assert_eq!(
                    native.style("emphasis.strong").unwrap().font_weight,
                    Some(FontWeight::BOLD)
                );
                for name in ["comment", "comment.doc", "emphasis", "link_uri"] {
                    assert_eq!(
                        native.style(name).unwrap().font_style,
                        Some(FontStyle::Italic),
                        "{name} should be italic"
                    );
                }
            }
        });
    }

    #[test]
    fn derived_reading_thread_and_focus_tones_meet_their_constraints() {
        let generated = ["#1E1E2E", "#F5EEDF"].map(|seed| {
            zevria_theme::generate_theme(seed.parse().unwrap())
                .unwrap()
                .palette
                .tokens()
        });
        let built_ins = [
            zevria_theme::ZEVRIA_GRAPHITE,
            zevria_theme::ZEVRIA_GRAPHITE_LIGHT,
            zevria_theme::ZEVRIA_DARK,
        ];
        for tokens in built_ins.into_iter().chain(generated) {
            let t = tokens.map(color);
            let tones = Tones::new(t);
            // Model sheet and status: verify copy on both neutral and staged surfaces.
            for background in [
                t.surfaces.overlay,
                t.surfaces.panel,
                t.surfaces.overlay.blend(tones.list_active),
                tones.build_tint,
                tones.plan_tint,
            ] {
                assert!(contrast(t.text.primary, background) >= 4.5);
                assert!(contrast(t.text.secondary, background) >= 4.5);
            }
            assert!(contrast(t.feedback.error, t.surfaces.overlay) >= 4.5);
            assert!(contrast(t.feedback.warning, t.surfaces.panel) >= 4.5);
            assert!(contrast(t.text.secondary, t.surfaces.canvas) >= 4.5);
            assert!(contrast(tones.focus, t.surfaces.overlay) >= 3.);
            assert!(apca(tones.pencil, t.surfaces.canvas).abs() >= 75.);
            if built_ins.contains(&tokens) {
                assert!(
                    contrast(tones.pencil, t.surfaces.canvas)
                        < contrast(t.text.primary, t.surfaces.canvas)
                );
            }
            assert!(contrast(tones.thread, t.surfaces.canvas) >= 3.);
            assert!(contrast(t.workflow.build, tones.build_tint) >= 4.5);
            assert!(contrast(t.workflow.plan, tones.plan_tint) >= 4.5);
            assert!(contrast(t.surfaces.canvas, t.workflow.build) >= 4.5);
            assert!(contrast(t.surfaces.canvas, t.workflow.plan) >= 4.5);
            for interaction in [
                tones.build,
                tones.plan,
                tones.danger,
                tones.warning,
                tones.success,
                tones.info,
            ] {
                assert!(contrast(t.surfaces.canvas, interaction.hover) >= 4.5);
                assert!(contrast(t.surfaces.canvas, interaction.active) >= 4.5);
            }
            for background in [t.surfaces.canvas, t.surfaces.panel, tones.hover] {
                for (name, ink) in [
                    ("pencil", tones.pencil),
                    ("you", t.roles.you),
                    ("assistant", t.roles.assistant),
                    ("system", t.roles.system),
                    ("tools", t.roles.tools),
                    ("function", t.syntax.function),
                    ("keyword", t.syntax.keyword),
                    ("string", t.syntax.string),
                    ("constant", t.syntax.constant),
                    ("comment", t.syntax.comment),
                    ("heading", t.content.heading),
                    ("success", t.feedback.success),
                    ("info", t.feedback.info),
                ] {
                    assert!(
                        contrast(ink, background) >= 4.5,
                        "{name} on {background:?}: {}",
                        contrast(ink, background)
                    );
                }
            }
            for surface in [t.surfaces.canvas, t.surfaces.panel, t.surfaces.overlay] {
                assert!(contrast(tones.pencil, surface) >= 4.5);
                assert!(contrast(t.feedback.success, surface) >= 4.5);
                assert!(contrast(tones.focus, surface) >= 3.);
                for text in [t.text.primary, t.text.secondary] {
                    assert!(contrast(text, surface) >= 4.5);
                }
            }
        }
        let white = color(zevria_theme::Rgb(255, 255, 255));
        let black = color(zevria_theme::Rgb(0, 0, 0));
        assert!((apca(black, white) - 106.04).abs() < 0.02);
        assert!((apca(white, black) + 107.88).abs() < 0.02);
        assert_eq!(apca(white, white), 0.);
    }
    #[test]
    fn system_selection_follows_appearance_but_named_palette_is_pinned() {
        assert_eq!(
            Selection::System.tokens(WindowAppearance::Dark),
            zevria_theme::ZEVRIA_GRAPHITE
        );
        assert_eq!(
            Selection::System.tokens(WindowAppearance::Light),
            zevria_theme::ZEVRIA_GRAPHITE_LIGHT
        );
        let named = Selection::Named(zevria_theme::ZEVRIA_DARK);
        assert_eq!(
            named.tokens(WindowAppearance::Light),
            named.tokens(WindowAppearance::Dark)
        );
    }
    #[test]
    fn generated_light_palette_selects_light_mode() {
        let definition = zevria_theme::generate_theme("#F5EEDF".parse().unwrap()).unwrap();
        assert_eq!(mode(definition.palette.tokens()), ThemeMode::Light);
        assert_eq!(mode(zevria_theme::ZEVRIA_GRAPHITE), ThemeMode::Dark);
    }
}
