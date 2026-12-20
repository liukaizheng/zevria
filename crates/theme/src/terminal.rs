//! The unconfigured terminal frontend's palette. This is not a saved theme
//! preset: Desktop, headless, and theme generation keep their own defaults.

use crate::{HexRgb as Rgb, ReferencePalette, ThemeSource, ZevriaTheme, theme_source};

// Copper Signal unified around Ghostty's `#282C34` canvas in OKLCH.
// Surfaces and neutrals share `#282C34`'s cool-slate hue axis (~264°);
// accents and syntax stay in one balanced lightness/chroma family.
const CANVAS: Rgb = Rgb(0x28, 0x2c, 0x34);
const OVERLAY: Rgb = Rgb(0x2d, 0x32, 0x3a);
const PANEL: Rgb = Rgb(0x30, 0x34, 0x3d);
const FOCUSED_ROW: Rgb = Rgb(0x33, 0x37, 0x41);
const SELECTED_BODY: Rgb = Rgb(0x35, 0x3a, 0x44);
const RULE: Rgb = Rgb(0x3e, 0x43, 0x4e);
const BORDER: Rgb = Rgb(0x7e, 0x86, 0x95);
const SILVER: Rgb = Rgb(0xb2, 0xb9, 0xc6);
const INK: Rgb = Rgb(0xe6, 0xec, 0xf5);
const SECONDARY: Rgb = Rgb(0xbd, 0xc5, 0xd2);
const MUTED: Rgb = Rgb(0x9c, 0xa5, 0xb3);
const AZURE: Rgb = Rgb(0x59, 0xbf, 0xf8);
const PLAN: Rgb = Rgb(0x86, 0xb2, 0xfa);
const APRICOT: Rgb = Rgb(0xf6, 0xb6, 0x74);
const REVIEW_GOLD: Rgb = Rgb(0xe5, 0xb7, 0x6e);
const VIOLET: Rgb = Rgb(0xc6, 0x9e, 0xf7);
const EXPLORE: Rgb = Rgb(0xd9, 0xcb, 0xfe);
const GREEN: Rgb = Rgb(0x7c, 0xd7, 0x91);
const AMBER: Rgb = Rgb(0xf0, 0xc2, 0x5f);
// Keep error text readable on the lighter selected transcript (4.56:1).
const CORAL: Rgb = Rgb(0xfc, 0x7d, 0x82);

pub const TUI_DEFAULT: ZevriaTheme = {
    let mut theme = ReferencePalette {
        canvas: CANVAS,
        panel: PANEL,
        overlay: OVERLAY,
        border: RULE,
        border_strong: BORDER,
        selection: SILVER,
        text_primary: INK,
        text_secondary: SECONDARY,
        text_muted: MUTED,
        build: AZURE,
        plan: PLAN,
        review: REVIEW_GOLD,
        explore: EXPLORE,
        you: AZURE,
        assistant: APRICOT,
        system: REVIEW_GOLD,
        tools: VIOLET,
        success: GREEN,
        warning: AMBER,
        error: CORAL,
        info: AZURE,
        // 12% diff tints flattened onto the `#282C34` sRGB canvas.
        diff_addition_background: Rgb(0x32, 0x41, 0x3f),
        diff_deletion_background: Rgb(0x41, 0x36, 0x3d),
        syntax_keyword: Rgb(0xc8, 0xa7, 0xf3),
        syntax_function: Rgb(0x75, 0xcb, 0xeb),
        syntax_string: Rgb(0x93, 0xd1, 0x9c),
        syntax_constant: REVIEW_GOLD,
    }
    .tokens();
    // Comments and invalid tokens also appear on the lighter diff fills.
    // Keep them at 4.5:1 without changing muted text or errors on the canvas.
    theme.content.diff_deletion = Rgb(0xff, 0x87, 0x8f);
    theme.syntax.invalid = theme.content.diff_deletion;
    theme.syntax.comment = Rgb(0xa1, 0xaa, 0xb7);
    theme.content.diff_hunk = MUTED;
    theme.content.strong = INK;
    theme
};

/// TUI-only roles that aren't part of the editable theme file schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalChrome<C = Rgb> {
    pub selection_fill: C,
    pub list_focus_fill: C,
    pub list_focus_marker: C,
    pub rule: C,
    pub task_done: C,
    pub task_active: C,
    pub task_pending: C,
    pub running_summary: C,
    pub footer: FooterTokens<C>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FooterTokens<C = Rgb> {
    pub model: C,
    pub metadata: C,
    pub tier: C,
    pub activity: C,
    pub hint: C,
}

impl<C> TerminalChrome<C> {
    pub fn map<D>(self, mut f: impl FnMut(C) -> D) -> TerminalChrome<D> {
        TerminalChrome {
            selection_fill: f(self.selection_fill),
            list_focus_fill: f(self.list_focus_fill),
            list_focus_marker: f(self.list_focus_marker),
            rule: f(self.rule),
            task_done: f(self.task_done),
            task_active: f(self.task_active),
            task_pending: f(self.task_pending),
            running_summary: f(self.running_summary),
            footer: FooterTokens {
                model: f(self.footer.model),
                metadata: f(self.footer.metadata),
                tier: f(self.footer.tier),
                activity: f(self.footer.activity),
                hint: f(self.footer.hint),
            },
        }
    }
}

const DEFAULT_CHROME: TerminalChrome = TerminalChrome {
    selection_fill: SELECTED_BODY,
    list_focus_fill: FOCUSED_ROW,
    list_focus_marker: AZURE,
    rule: RULE,
    task_done: MUTED,
    task_active: AMBER,
    task_pending: INK,
    running_summary: AMBER,
    footer: FooterTokens {
        model: INK,
        metadata: MUTED,
        tier: GREEN,
        activity: AMBER,
        hint: MUTED,
    },
};

fn named_chrome(theme: &ZevriaTheme) -> TerminalChrome {
    TerminalChrome {
        // A validated surface keeps every semantic foreground readable. Do
        // not reuse the inverse text-selection pair for full transcript rows.
        selection_fill: theme.surfaces.panel,
        list_focus_fill: theme.surfaces.panel,
        list_focus_marker: theme.feedback.info,
        rule: theme.surfaces.border,
        task_done: theme.text.muted,
        task_active: theme.feedback.warning,
        task_pending: theme.text.primary,
        running_summary: theme.feedback.warning,
        footer: FooterTokens {
            model: theme.text.primary,
            metadata: theme.text.secondary,
            tier: theme.roles.you,
            activity: theme.workflow.build,
            hint: theme.text.muted,
        },
    }
}

pub fn palette() -> (&'static ZevriaTheme, TerminalChrome) {
    match theme_source() {
        ThemeSource::Default => (&TUI_DEFAULT, DEFAULT_CHROME),
        ThemeSource::Named(theme) => (theme, named_chrome(theme)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validation::contrast;

    #[test]
    fn terminal_surfaces_keep_text_feedback_and_markers_readable() {
        for (theme, roles) in [
            (TUI_DEFAULT, DEFAULT_CHROME),
            (crate::ZEVRIA_DARK, named_chrome(&crate::ZEVRIA_DARK)),
            (
                crate::ZEVRIA_GRAPHITE_LIGHT,
                named_chrome(&crate::ZEVRIA_GRAPHITE_LIGHT),
            ),
        ] {
            for surface in [
                theme.surfaces.canvas,
                theme.surfaces.panel,
                theme.surfaces.overlay,
                roles.selection_fill,
                roles.list_focus_fill,
            ] {
                for ink in [
                    theme.text.primary,
                    theme.text.secondary,
                    theme.text.muted,
                    theme.roles.you,
                    theme.roles.assistant,
                    theme.roles.tools,
                    theme.feedback.success,
                    theme.feedback.warning,
                    theme.feedback.error,
                    roles.task_done,
                    roles.task_active,
                    roles.task_pending,
                ] {
                    assert!(contrast(ink, surface) >= 4.5, "{ink:?} on {surface:?}");
                }
            }
            for ink in [
                roles.footer.model,
                roles.footer.metadata,
                roles.footer.tier,
                roles.footer.activity,
                roles.footer.hint,
                roles.running_summary,
            ] {
                assert!(
                    contrast(ink, theme.surfaces.canvas) >= 4.5,
                    "terminal chrome {ink:?}"
                );
            }
            for (marker, surface) in [
                (roles.list_focus_marker, roles.list_focus_fill),
                (theme.surfaces.border_strong, theme.surfaces.panel),
            ] {
                assert!(contrast(marker, surface) >= 3.0);
            }
            for (ink, background) in [
                (
                    theme.content.diff_addition,
                    theme.content.diff_addition_background,
                ),
                (
                    theme.content.diff_deletion,
                    theme.content.diff_deletion_background,
                ),
            ] {
                assert!(contrast(ink, background) >= 4.5);
                assert!(contrast(ink, roles.selection_fill) >= 4.5);
            }
            for background in [
                theme.content.diff_addition_background,
                theme.content.diff_deletion_background,
                roles.selection_fill,
            ] {
                for ink in [
                    theme.text.primary,
                    theme.syntax.keyword,
                    theme.syntax.function,
                    theme.syntax.r#type,
                    theme.syntax.string,
                    theme.syntax.constant,
                    theme.syntax.comment,
                    theme.syntax.invalid,
                ] {
                    assert!(
                        contrast(ink, background) >= 4.5,
                        "{ink:?} on {background:?}"
                    );
                }
            }
        }
    }
}
