//! Priority-based, whole-binding hints; the catalogue also powers full help.
use crate::{
    action::Action,
    keymap::{Binding, KeyContext, bindings},
};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use zevria_tui_widgets::{
    chrome::{hint_description_style, hint_key_style},
    text::display_width,
    theme::chrome_colors,
};

const PANE_GAP: &str = "   ";

#[derive(Clone, Debug, Default)]
pub struct Eligibility {
    pub disabled: Vec<Action>,
    pub labels: Vec<(Action, &'static str)>,
    /// Context-specific ranks for bindings that deserve a footer hint here.
    pub promoted: Vec<(Action, u8)>,
}
impl Eligibility {
    pub fn allows(&self, action: Action) -> bool {
        !self.disabled.contains(&action)
    }
    pub fn label(&self, binding: &Binding) -> &'static str {
        self.labels
            .iter()
            .find(|(action, _)| *action == binding.action)
            .map_or(binding.label, |(_, label)| *label)
    }
    fn rank(&self, binding: &Binding) -> u8 {
        self.promoted
            .iter()
            .find(|(action, _)| *action == binding.action)
            .map_or(binding.primary, |(_, rank)| *rank)
    }
}

// Both the modal separator and the pane gap occupy three cells. Fit the
// same whole actions before choosing how to draw them.
fn fitted_bindings(
    context: KeyContext,
    eligibility: &Eligibility,
    width: usize,
) -> (Vec<&'static Binding>, Option<&'static Binding>) {
    let mut candidates: Vec<_> = bindings(context)
        .filter(|b| {
            eligibility.rank(b) > 0 && b.action != Action::Help && eligibility.allows(b.action)
        })
        .collect();
    candidates.sort_by_key(|binding| eligibility.rank(binding));
    let binding_width = |binding: &Binding| {
        display_width(&binding.hint_key_label()) + 1 + display_width(eligibility.label(binding))
    };
    let help = bindings(context).find(|binding| {
        binding.action == Action::Help
            && eligibility.allows(binding.action)
            && binding_width(binding) <= width
    });
    let mut used = help.map_or(0, binding_width);
    let mut chosen: Vec<&Binding> = Vec::new();
    for binding in candidates {
        if chosen.iter().any(|b| b.action == binding.action) {
            continue;
        }
        if chosen.len() >= if help.is_some() { 4 } else { 5 } {
            break;
        }
        let extra = binding_width(binding) + if used > 0 { PANE_GAP.len() } else { 0 };
        if used + extra <= width {
            chosen.push(binding);
            used += extra;
        }
    }
    (chosen, help)
}

/// The pane has no border: separate shortcuts with space and pin help to the
/// right inset only in contexts where it is actually bound.
pub fn pane_hint_line(
    context: KeyContext,
    eligibility: &Eligibility,
    width: usize,
) -> Line<'static> {
    let (chosen, help) = fitted_bindings(context, eligibility, width);
    let mut text = String::new();
    for binding in chosen {
        if !text.is_empty() {
            text.push_str(PANE_GAP);
        }
        text.push_str(&binding.hint_key_label());
        text.push(' ');
        text.push_str(eligibility.label(binding));
    }
    if let Some(help) = help {
        let label = format!("{} {}", help.hint_key_label(), eligibility.label(help));
        let gap = width.saturating_sub(display_width(&text) + display_width(&label));
        text.extend(std::iter::repeat_n(' ', gap));
        text.push_str(&label);
    }
    Line::styled(text, Style::new().fg(chrome_colors().footer.hint))
}

pub fn hint_line(context: KeyContext, eligibility: &Eligibility, width: usize) -> Line<'static> {
    let (chosen, help) = fitted_bindings(context, eligibility, width);
    let mut spans = Vec::new();
    for binding in chosen.into_iter().chain(help) {
        append_hint(
            &mut spans,
            binding.hint_key_label(),
            eligibility.label(binding),
        );
    }
    Line::from(spans)
}

fn append_hint(spans: &mut Vec<Span<'static>>, key: String, description: &str) {
    if !spans.is_empty() {
        spans.push(Span::styled(" · ", hint_description_style()));
    }
    spans.push(Span::styled(key, hint_key_style()));
    spans.push(Span::styled(
        format!(" {description}"),
        hint_description_style(),
    ));
}

pub fn help_lines(context: KeyContext, eligibility: &Eligibility) -> Vec<Line<'static>> {
    let mut groups: Vec<(&str, Vec<&Binding>)> = Vec::new();
    for binding in bindings(context).filter(|b| eligibility.allows(b.action)) {
        if let Some((_, entries)) = groups.iter_mut().find(|(name, _)| *name == binding.group) {
            entries.push(binding);
        } else {
            groups.push((binding.group, vec![binding]));
        }
    }
    let mut lines = Vec::new();
    for (group, entries) in groups {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.push(Line::styled(group.to_string(), hint_key_style()));
        for binding in entries {
            let mut spans = Vec::new();
            append_hint(&mut spans, binding.key_label(), eligibility.label(binding));
            lines.push(Line::from(spans));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hints_fit_without_partial_bindings_or_ellipsis() {
        for width in 0..150 {
            let line = hint_line(KeyContext::OverlayList, &Eligibility::default(), width);
            assert!(line.width() <= width);
            let text = line.to_string();
            assert!(!text.contains('…'));
            if width >= 6 {
                assert!(text.ends_with("? help"));
            }
        }
        assert_eq!(
            hint_line(KeyContext::OverlayList, &Eligibility::default(), 6).to_string(),
            "? help"
        );
        assert_eq!(
            hint_line(KeyContext::OverlayList, &Eligibility::default(), 22).to_string(),
            "Enter confirm · ? help"
        );
    }
    #[test]
    fn pane_hints_fit_the_same_actions_as_modals_but_pin_help_to_the_right() {
        let eligibility = Eligibility::default();
        for context in [KeyContext::OverlayList, KeyContext::Composer] {
            for width in 0..150 {
                let pane = pane_hint_line(context, &eligibility, width);
                let modal = hint_line(context, &eligibility, width).to_string();
                assert!(pane.width() <= width);
                if modal.ends_with("? help") {
                    assert_eq!(pane.width(), width);
                    assert!(pane.to_string().ends_with("? help"));
                }
                let pane = pane.to_string();
                assert!(!pane.contains('·'));
                assert!(
                    pane.split_whitespace()
                        .eq(modal.split_whitespace().filter(|s| *s != "·"))
                );
            }
        }
    }

    #[test]
    fn text_fields_do_not_advertise_help_and_disabled_actions_are_absent() {
        let eligibility = Eligibility {
            disabled: vec![Action::Submit],
            ..Eligibility::default()
        };
        let text = hint_line(KeyContext::Composer, &eligibility, 200).to_string();
        assert!(!text.contains("send"));
        assert!(!text.contains("? help"));
    }
}
