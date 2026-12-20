//! Role transitions, timing labels, and transcript-level reference rows.
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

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

pub(crate) fn render_compaction_divider(lines: &mut Vec<Line<'static>>) {
    lines.push(Line::styled(
        "── Context compacted ──".to_string(),
        Style::default().fg(theme().text.muted),
    ));
}

pub(super) fn append_native_header(header: &mut Line<'static>, identity: Option<NativeHeader>) {
    if let Some(identity) = identity {
        header.spans.push(Span::styled(
            format!(" · {identity}"),
            Style::default().fg(theme().text.muted),
        ));
    }
}

pub(crate) fn native_assistant_header(
    identity: NativeHeader,
    elapsed_seconds: Option<u64>,
    width: u16,
) -> Line<'static> {
    let mut header = role_header("Assistant", theme().roles.assistant);
    append_native_header(&mut header, Some(identity));
    if let Some(seconds) = elapsed_seconds {
        header.spans.push(Span::styled(
            format!(
                " · {}",
                format_elapsed(std::time::Duration::from_secs(seconds))
            ),
            Style::default().fg(theme().text.muted),
        ));
    }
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
    for file in preview.file_selections.iter() {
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
