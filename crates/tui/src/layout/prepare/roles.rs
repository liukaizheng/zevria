//! Role transitions, timing labels, and transcript-level reference rows.
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

use crate::app::NativeTitle;
use crate::presentation::{NativeHeader, PresentationRole};
use crate::text::format_elapsed;
use crate::theme::theme;

use super::content::render_presentation_block;

pub(in crate::layout) fn side_reference_lines(
    references: &[zevria_foundation::SideChatReferenceAttachment],
    width: u16,
) -> impl Iterator<Item = Line<'static>> + '_ {
    references.iter().map(move |reference| {
        let turn = reference
            .turn_ordinal
            .map_or_else(String::new, |turn| format!("#{turn}"));
        let label = format!(
            "  ↳ @side:{}{turn}  {}",
            reference.short_id,
            reference.title.lines().next().unwrap_or_default()
        );
        Line::styled(
            crate::text::truncate_display_width(&label, usize::from(width)),
            Style::new().fg(theme().text.muted),
        )
    })
}

pub(crate) fn role_header(label: &str, color: Color) -> Line<'static> {
    Line::from(Span::styled(
        format!("{} {label}", if label == "You" { "›" } else { "●" }),
        Style::default().fg(color).add_modifier(Modifier::BOLD),
    ))
}

/// A checkpoint is a single, non-selectable row even in a narrow split pane.
pub(crate) fn render_compaction_divider(
    checkpoint: zevria_presentation::compaction::CompactionEntry,
    width: u16,
) -> Line<'static> {
    use crate::text::{display_width, truncate_display_width};
    use zevria_presentation::compaction::COMPACTED;
    let width = usize::from(width);
    let muted = Style::new().fg(theme().text.muted);
    let rule = Style::new().fg(theme().surfaces.border);
    let prefix = "──┤├─ ";
    let fixed = display_width(prefix) + display_width(COMPACTED) + 2;
    let available = width.saturating_sub(fixed);
    let label = if available
        >= display_width(checkpoint.reason()) + display_width(checkpoint.method()) + 14
    {
        format!("{}  {}", checkpoint.method(), checkpoint.reason())
    } else if available >= display_width(checkpoint.label()) + 2 {
        checkpoint.label().to_owned()
    } else {
        let text = if width >= display_width(COMPACTED) + 3 {
            format!("┤├ {COMPACTED}")
        } else if width >= display_width(COMPACTED) {
            COMPACTED.to_owned()
        } else {
            truncate_display_width("Compacted", width)
        };
        return Line::styled(text, muted);
    };
    Line::from(vec![
        Span::styled(prefix, muted),
        Span::styled(COMPACTED, Style::new().fg(theme().text.secondary)),
        Span::styled(
            format!(" {} ", "─".repeat(available - display_width(&label))),
            rule,
        ),
        Span::styled(label, muted),
    ])
}

pub(super) fn append_native_header(
    header: &mut Line<'static>,
    title: Option<NativeTitle>,
    width: u16,
) {
    let Some(title) = title else { return };
    let muted = Style::default().fg(theme().text.muted);
    header
        .spans
        .push(Span::styled(format!(" · {}", title.identity), muted));
    let elapsed = title.elapsed_seconds.map(|seconds| {
        let label = format_elapsed(std::time::Duration::from_secs(seconds));
        Span::styled(format!(" · {label}"), muted)
    });
    // Preserve the original number and duration. Never wrap or clip a partial HH:MM.
    if let Some(start) = title.start {
        let clock = Span::styled(format!(" · {start}"), muted);
        if header.width() + clock.width() + elapsed.as_ref().map_or(0, Span::width)
            <= usize::from(width)
        {
            header.spans.push(clock);
        }
    }
    header.spans.extend(elapsed);
}

pub(in crate::layout) fn native_role_header(title: NativeTitle, width: u16) -> Line<'static> {
    let role = match title.identity {
        NativeHeader::Prompt(_) => PresentationRole::User,
        NativeHeader::Assistant { .. } => PresentationRole::Assistant,
    };
    let (label, color) = presentation_role(role);
    let mut header = role_header(label, color);
    append_native_header(&mut header, Some(title), width);
    fit_role_header(header, width)
}

/// Keep the title on one row; the painter aligns it with the workspace header.
pub(super) fn fit_role_header(mut header: Line<'static>, width: u16) -> Line<'static> {
    crate::text::truncate_line(&mut header, usize::from(width));
    header
}

pub(crate) fn presentation_role(role: PresentationRole) -> (&'static str, Color) {
    match role {
        PresentationRole::User => ("You", theme().roles.you),
        PresentationRole::Assistant => ("Assistant", theme().roles.assistant),
        PresentationRole::System => ("System", theme().roles.system),
    }
}

pub(in crate::layout) fn render_pending_prompt(
    preview: &zevria_presentation::PromptPreview,
    width: u16,
) -> Vec<Line<'static>> {
    let (label, color) = presentation_role(PresentationRole::User);
    let mut header = role_header(label, color);
    header.spans.push(Span::styled(
        format!(" · {}", zevria_presentation::PREPARING_PROMPT),
        Style::default().fg(theme().text.muted),
    ));
    let mut lines = vec![fit_role_header(header, width)];
    for block in preview.blocks() {
        render_presentation_block(block, &mut lines, width, false);
    }
    for file in preview.selections.files().iter() {
        lines.push(Line::styled(
            crate::text::truncate_display_width(
                &format!("  ↳ {}", file.label()),
                usize::from(width),
            ),
            Style::new().fg(theme().text.muted),
        ));
    }
    lines
}
