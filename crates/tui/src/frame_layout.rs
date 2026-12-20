//! Measure once in character cells; painting never reallocates a surface.

use ratatui::layout::Rect;
use zevria_tui_widgets::chrome::{PROMPT_PREFIX_WIDTH, TRANSCRIPT_GUTTER};

const MAX_INPUT_ROWS: u16 = 6;

const CONVERSATION_MIN_ROWS: u16 = 5;
const HEADER_MIN_ROWS: u16 = 6;
const SPACIOUS_MIN_ROWS: u16 = 21;
const HINTS_MIN_ROWS: u16 = 17;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LowerSurface {
    None,
    Composer { input_rows: u16 },
    Plan { requested_height: u16 },
}

#[derive(Clone, Copy, Default)]
pub(crate) struct TranscriptInsets {
    pub(crate) banner: u16,
    pub(crate) notices: u16,
}

#[derive(Clone, Copy, Default)]
struct ComposerRows {
    top_rule: u16,
    input: u16,
    bottom_rule: u16,
    gap: u16,
}

impl ComposerRows {
    fn measure(main: Rect, budget: u16, input_rows: u16, insets: TranscriptInsets) -> Self {
        // Keep the caret and at least one transcript row ahead of the top rule.
        let top_rule = u16::from(budget >= 3 && main.width >= 8);
        let available = budget.saturating_sub(CONVERSATION_MIN_ROWS + top_rule);
        let input = input_rows
            .clamp(1, MAX_INPUT_ROWS)
            .min(available.max(1))
            .min(budget);
        let spare = available
            .saturating_sub(input)
            .saturating_sub(insets.banner)
            .saturating_sub(insets.notices);
        let bottom_rule = u16::from(top_rule > 0 && spare >= 1);
        Self {
            top_rule,
            input,
            bottom_rule,
            // On tall screens separate transcript from composer and hints from status.
            gap: u16::from(top_rule > 0 && main.height >= SPACIOUS_MIN_ROWS && spare >= 3),
        }
    }

    fn height(self) -> u16 {
        self.gap + self.top_rule + self.input + self.bottom_rule
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct EditorLayout {
    pub(crate) prefix: Rect,
    pub(crate) text: Rect,
    pub(crate) scrollbar: Rect,
}

impl EditorLayout {
    fn new(area: Rect) -> Self {
        let has_prefix = u16::from(area.width >= 6);
        let prefix = Rect::new(
            area.x,
            area.y,
            has_prefix * PROMPT_PREFIX_WIDTH,
            area.height.min(1),
        );
        let track = u16::from(area.width >= 4);
        let scrollbar = Rect::new(area.right() - track, area.y, track, area.height);
        let text = Rect::new(
            prefix.right(),
            area.y,
            scrollbar.x - prefix.right(),
            area.height,
        );
        Self {
            prefix,
            text,
            scrollbar,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FrameLayout {
    pub(crate) header: Rect,
    pub(crate) header_rule: Rect,
    pub(crate) banner: Rect,
    pub(crate) notices: Rect,
    pub(crate) conversation: Rect,
    pub(crate) conversation_content: Rect,
    pub(crate) conversation_scrollbar: Rect,
    /// Entire lower surface, including the gap above the top rule. Popups end here.
    pub(crate) prompt: Rect,
    pub(crate) message_header: Rect,
    pub(crate) editor: EditorLayout,
    pub(crate) message_footer: Rect,
    pub(crate) hints: Rect,
    pub(crate) status: Rect,
    pub(crate) modal_body: Rect,
}

impl FrameLayout {
    pub(crate) fn measure(
        frame: Rect,
        inspect: bool,
        lower: LowerSurface,
        header_required: bool,
        insets: TranscriptInsets,
    ) -> Self {
        let main = horizontal_body(frame);
        let header_height = u16::from(header_required && main.height >= HEADER_MIN_ROWS);
        let rule_height = u16::from(header_required && main.height >= SPACIOUS_MIN_ROWS);
        let status_height = u16::from(main.height >= if inspect { 4 } else { 5 });
        let hints_height =
            u16::from(main.height >= HINTS_MIN_ROWS && !matches!(lower, LowerSurface::Plan { .. }));
        let budget = main.height - header_height - rule_height - status_height - hints_height;
        let mut composer = ComposerRows::default();
        let lower_height = match lower {
            LowerSurface::None => 0,
            LowerSurface::Composer { input_rows } => {
                composer = ComposerRows::measure(main, budget, input_rows, insets);
                composer.height()
            }
            LowerSurface::Plan { requested_height } => {
                let available = budget.saturating_sub(u16::from(budget > 1));
                requested_height
                    .min(available)
                    .min(budget.saturating_sub(CONVERSATION_MIN_ROWS).max(3))
            }
        };
        let header = rows(main, main.y, header_height);
        let header_rule = rows(main, header.bottom(), rule_height);
        let transcript_height = budget - lower_height - composer.gap;
        let transcript = rows(main, header_rule.bottom(), transcript_height);
        let prompt = rows(main, transcript.bottom(), lower_height);
        let message_header = rows(main, prompt.y + composer.gap, composer.top_rule);
        let editor = EditorLayout::new(rows(main, message_header.bottom(), composer.input));
        let message_footer = rows(main, editor.text.bottom(), composer.bottom_rule);
        let hints = rows(main, prompt.bottom(), hints_height);
        let status = rows(main, hints.bottom() + composer.gap, status_height);

        // Reserve one transcript row before fitting auxiliary lines. Put errors
        // and the side excerpt first; quote/pending-model notices sit by Message.
        let inset_budget = transcript_height.saturating_sub(1);
        let banner_height = insets.banner.min(inset_budget);
        let notice_height = insets.notices.min(inset_budget - banner_height);
        let banner = transcript_columns(rows(main, transcript.y, banner_height));
        let conversation = rows(
            main,
            banner.bottom(),
            transcript_height - banner_height - notice_height,
        );
        let conversation_content = transcript_columns(conversation);
        let notices = transcript_columns(rows(main, conversation.bottom(), notice_height));
        let scrollbar = frame.width > main.width;
        let conversation_scrollbar = Rect::new(
            frame.right().saturating_sub(u16::from(scrollbar)),
            conversation.y,
            u16::from(scrollbar),
            conversation.height,
        );
        // On tiny screens a modal may borrow lower rows, but never the footer.
        let modal_body = if transcript.height >= 3 {
            transcript
        } else {
            rows(main, transcript.y, budget)
        };
        Self {
            header,
            header_rule,
            banner,
            notices,
            conversation,
            conversation_content,
            conversation_scrollbar,
            prompt,
            message_header,
            editor,
            message_footer,
            hints,
            status,
            modal_body,
        }
    }

    pub(crate) fn conversation_width(frame: Rect) -> u16 {
        transcript_columns(horizontal_body(frame)).width
    }

    pub(crate) fn composer_width(frame: Rect) -> u16 {
        EditorLayout::new(horizontal_body(frame)).text.width
    }

    #[cfg(test)]
    pub(crate) fn compute(frame: Rect, inspect: bool, lower: LowerSurface, header: bool) -> Self {
        Self::measure(frame, inspect, lower, header, Default::default())
    }
}

fn horizontal_body(frame: Rect) -> Rect {
    let inset = match frame.width {
        0..=5 => 0,
        6..=19 => 1,
        _ if frame.height < SPACIOUS_MIN_ROWS => 1,
        _ => 2,
    };
    Rect::new(
        frame.x + inset,
        frame.y,
        frame.width - 2 * inset,
        frame.height,
    )
}

fn transcript_columns(area: Rect) -> Rect {
    let gutter = TRANSCRIPT_GUTTER.min(area.width.saturating_sub(1));
    Rect::new(area.x + gutter, area.y, area.width - gutter, area.height)
}

fn rows(area: Rect, y: u16, height: u16) -> Rect {
    Rect::new(area.x, y, area.width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_partition_is_contiguous_and_clamped_in_every_lower_mode() {
        for width in [0, 1, 2, 5, 6, 19, 20, 60, 80, 120, 160] {
            for height in 0..=52 {
                for lower in [
                    LowerSurface::None,
                    LowerSurface::Composer { input_rows: 8 },
                    LowerSurface::Plan {
                        requested_height: 4,
                    },
                ] {
                    let frame = Rect::new(4, 7, width, height);
                    let layout = FrameLayout::measure(
                        frame,
                        lower == LowerSurface::None,
                        lower,
                        true,
                        TranscriptInsets {
                            banner: 3,
                            notices: 4,
                        },
                    );
                    for area in [
                        layout.header,
                        layout.header_rule,
                        layout.banner,
                        layout.conversation,
                        layout.conversation_content,
                        layout.conversation_scrollbar,
                        layout.notices,
                        layout.prompt,
                        layout.message_header,
                        layout.editor.prefix,
                        layout.editor.text,
                        layout.editor.scrollbar,
                        layout.message_footer,
                        layout.hints,
                        layout.status,
                        layout.modal_body,
                    ] {
                        assert!(area.x >= frame.x && area.y >= frame.y);
                        assert!(area.right() <= frame.right() && area.bottom() <= frame.bottom());
                    }
                    assert_eq!(layout.header.bottom(), layout.header_rule.y);
                    assert_eq!(layout.header_rule.bottom(), layout.banner.y);
                    assert_eq!(layout.header_rule.height, u16::from(height >= 21));
                    assert_eq!(layout.modal_body.y, layout.header_rule.bottom());
                    assert_eq!(layout.banner.bottom(), layout.conversation.y);
                    assert_eq!(layout.conversation.bottom(), layout.notices.y);
                    assert_eq!(layout.notices.bottom(), layout.prompt.y);
                    assert_eq!(layout.prompt.bottom(), layout.hints.y);
                    let gap = layout.message_header.y - layout.prompt.y;
                    assert!(gap <= 1);
                    assert_eq!(layout.hints.bottom() + gap, layout.status.y);
                    assert_eq!(layout.status.bottom(), frame.bottom());
                    assert!(layout.modal_body.bottom() <= layout.status.y);
                    if lower == LowerSurface::None {
                        assert_eq!(layout.prompt.height, 0);
                    }
                    if matches!(lower, LowerSurface::Composer { .. }) && frame.height > 0 {
                        let editor = layout.editor;
                        assert!((1..=6).contains(&editor.text.height));
                        assert_eq!(editor.text.width, FrameLayout::composer_width(frame));
                        assert_eq!(editor.prefix.right(), editor.text.x);
                        assert_eq!(editor.text.right(), editor.scrollbar.x);
                        assert_eq!(editor.text.y, layout.message_header.bottom());
                        assert_eq!(layout.message_footer.y, editor.text.bottom());
                        assert_eq!(layout.message_footer.bottom(), layout.prompt.bottom());
                    }
                }
            }
        }
    }

    #[test]
    fn spacious_composer_separates_each_row_below_the_transcript() {
        let layout = FrameLayout::compute(
            Rect::new(0, 0, 120, 36),
            false,
            LowerSurface::Composer { input_rows: 1 },
            true,
        );
        assert_eq!(layout.header, Rect::new(2, 0, 116, 1));
        assert_eq!(layout.header_rule, Rect::new(2, 1, 116, 1));
        assert_eq!(layout.conversation_content, Rect::new(4, 2, 114, 27));
        assert_eq!(layout.prompt, Rect::new(2, 29, 116, 4));
        assert_eq!(layout.message_header, Rect::new(2, 30, 116, 1));
        assert_eq!(layout.editor.prefix, Rect::new(2, 31, 2, 1));
        assert_eq!(layout.editor.text, Rect::new(4, 31, 113, 1));
        assert_eq!(layout.message_footer, Rect::new(2, 32, 116, 1));
        assert_eq!(layout.hints.y, 33);
        assert_eq!(layout.status.y, 35);
        assert_eq!(layout.modal_body, layout.conversation);
    }
}
