//! Context boundaries are disclosures, not messages or assistant work steps.
use super::*;
use zevria_presentation::compaction::{COMPACTED, CompactionEntry, CompactionIssue, EXPLANATION};

fn details(cx: &App) -> Div {
    style::LABEL
        .apply(div())
        .flex()
        .flex_col()
        .min_w_0()
        .ml(px(28.))
        .pl(px(15.))
        .py(px(6.))
        .gap(px(6.))
        .border_l_1()
        .border_color(tones(cx).hairline)
        .text_color(palette(cx).text.secondary)
}

impl BlockView {
    pub(super) fn compaction(
        &self,
        checkpoint: CompactionEntry,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = palette(cx).text.muted;
        let rule = || div().h(px(1.)).bg(tones(cx).hairline);
        let contents = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .child(rule().w(px(12.)))
            .child(style::step_icon(Lucide::FoldHorizontal, muted).flex_shrink_0())
            .child(
                style::SECONDARY
                    .apply(div())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(muted)
                    .min_w_0()
                    .truncate()
                    .child(style::observed_text(COMPACTED)),
            )
            .child(rule().flex_1().min_w_0())
            .child(
                style::label()
                    .text_color(muted)
                    .child(style::observed_text(checkpoint.label())),
            );
        let label = format!(
            "{COMPACTED}. {}. {}.",
            checkpoint.reason(),
            checkpoint.method()
        );
        div()
            .id("context-boundary")
            .test_support()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .child(self.disclosure(label, contents, window, cx)),
            )
            .when(self.row.expanded, |row| {
                row.child(
                    details(cx)
                        .id("context-details")
                        .test_support()
                        .children(
                            [
                                ("Trigger", checkpoint.reason()),
                                ("Method", checkpoint.method()),
                            ]
                            .into_iter()
                            .map(|(name, value)| {
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .w(px(72.))
                                            .flex_shrink_0()
                                            .text_color(muted)
                                            .child(name),
                                    )
                                    .child(
                                        div().flex_1().min_w_0().child(style::observed_text(value)),
                                    )
                            }),
                        )
                        .child(
                            div()
                                .mt(px(2.))
                                .text_color(muted)
                                .child(style::observed_text(EXPLANATION)),
                        ),
                )
            })
    }

    pub(super) fn compaction_issue(
        &self,
        issue: &CompactionIssue,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = palette(cx);
        let cancelled = matches!(issue, CompactionIssue::Cancelled);
        let ink = if cancelled {
            t.text.muted
        } else {
            t.feedback.error
        };
        let header = style::SECONDARY
            .apply(div())
            .flex()
            .flex_1()
            .items_center()
            .min_w_0()
            .gap(px(8.))
            .text_color(ink)
            .child(
                style::step_icon(
                    if cancelled {
                        Lucide::CircleMinus
                    } else {
                        Lucide::CircleX
                    },
                    ink,
                )
                .flex_shrink_0(),
            )
            .child(div().truncate().child(style::observed_text(issue.title())));
        if cancelled {
            return header.min_h(px(style::ROW_HEADER));
        }
        div()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .child(self.disclosure(issue.title().into(), header, window, cx)),
            )
            .when_some(issue.explanation(), |row, hint| {
                row.child(
                    style::LABEL
                        .apply(div())
                        .ml(px(28.))
                        .text_color(t.text.secondary)
                        .child(style::observed_text(hint)),
                )
            })
            .when(self.row.expanded, |row| {
                row.child(details(cx).child(style::observed_text(issue.detail().to_owned())))
            })
    }
}
