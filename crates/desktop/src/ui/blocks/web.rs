//! Expanded hosted actions and source links on the desktop timeline.
use super::{BlockView, style};
use crate::{
    timeline::web::{WebRow, extra_queries, label, live_phrase, quoted},
    ui::theme::palette,
};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    link::Link,
    menu::DropdownMenu as _,
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};
use zevria_content::{CitedSource, citations};
use zevria_presentation::{blocks::WebActionPresentation, status_icon::StatusIcon};
const VISIBLE_DOMAINS: usize = 8;

#[derive(Debug, PartialEq, Eq)]
struct SourceDomain {
    host: String,
    pages: Vec<CitedSource>,
}

fn domains(sources: &[CitedSource]) -> Vec<SourceDomain> {
    let mut domains: Vec<SourceDomain> = Vec::new();
    for source in sources {
        let Some(url) = citations::safe_http_url(&source.url) else {
            continue;
        };
        let Some(display) = citations::url_display(&url) else {
            continue;
        };
        let page = CitedSource {
            url,
            title: source.title.clone(),
        };
        if let Some(domain) = domains
            .iter_mut()
            .find(|domain| domain.host == display.host)
        {
            if !domain.pages.iter().any(|prior| prior.url == page.url) {
                domain.pages.push(page);
            }
        } else {
            domains.push(SourceDomain {
                host: display.host,
                pages: vec![page],
            });
        }
    }
    domains
}

fn summary_text(text: impl Into<SharedString>, ink: Hsla, expanded: bool) -> Div {
    style::SECONDARY
        .apply(div())
        .font_family(style::UI_FONT)
        .text_color(ink)
        .min_w_0()
        .when(!expanded, |text| text.truncate())
        .child(text.into())
}

fn address(action: &WebActionPresentation, expanded: bool, cx: &App) -> Option<Div> {
    let raw = action.url.as_ref()?;
    let muted = palette(cx).text.muted;
    let mut row = div()
        .flex()
        .items_start()
        .gap(px(4.))
        .min_w_0()
        .max_w_full();
    if let Some((url, display)) = action
        .safe_url()
        .and_then(|url| Some((url.to_owned(), citations::url_display(url)?)))
    {
        let host_bytes = display.host.len();
        let text = display.host + &display.rest;
        let len = text.len();
        let hover_url = url.clone();
        let open_tooltip = format!("Open page in browser\n{url}");
        row = row
            .child(
                div()
                    .id(format!("web-url-{}", action.output_index))
                    .test_support()
                    .min_w_0()
                    .tooltip(move |w, cx| Tooltip::new(hover_url.clone()).build(w, cx))
                    .child(
                        style::CODE
                            .apply(Link::new("page-address"))
                            .href(url.clone())
                            .font_family(style::MONO_FONT)
                            .min_w_0()
                            .when(!expanded, |link| link.truncate())
                            .child(StyledText::new(text).with_highlights([(
                                host_bytes..len,
                                HighlightStyle {
                                    color: Some(muted),
                                    ..Default::default()
                                },
                            )])),
                    ),
            )
            .child(
                div()
                    .id(format!("web-open-{}", action.output_index))
                    .test_support()
                    .flex_shrink_0()
                    .child(
                        style::icon_button("open", IconName::ExternalLink, "Open page in browser")
                            .text_color(muted)
                            .tooltip(open_tooltip)
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
            );
    } else {
        row = row.child(
            style::mono()
                .min_w_0()
                .text_color(muted)
                .when(!expanded, |text| text.truncate())
                .child(raw.replace(['\n', '\t'], " ")),
        );
    }
    Some(row)
}

fn action_summary(action: &WebActionPresentation, expanded: bool, cx: &App) -> impl IntoElement {
    let t = palette(cx);
    let mut summary = div()
        .id("web-detail")
        .test_support()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col();
    let mut line = div().min_w_0().flex().items_start().gap(px(6.));
    if let Some(first) = action.queries.first() {
        line = line.child(summary_text(quoted(first), t.text.primary, expanded));
        if !expanded {
            line = line.when_some(extra_queries(action), |line, more| {
                line.child(
                    style::meta()
                        .flex_shrink_0()
                        .pt(px(3.))
                        .text_color(t.text.muted)
                        .child(more),
                )
            });
        }
    }
    if let Some(pattern) = &action.pattern {
        line = line.child(summary_text(quoted(pattern), t.text.primary, expanded));
    }
    let has_words = !action.queries.is_empty() || action.pattern.is_some();
    if let Some(address) = address(action, expanded, cx) {
        if expanded && has_words {
            summary = summary.child(line).child(address);
        } else {
            summary = summary.child(line.child(address));
        }
    } else if has_words {
        summary = summary.child(line);
    } else if let Some(phrase) = live_phrase(std::slice::from_ref(action)) {
        summary = summary.child(summary_text(
            format!("{phrase}…"),
            t.text.secondary,
            expanded,
        ));
    }
    if expanded {
        for query in action.queries.iter().skip(1) {
            summary = summary.child(summary_text(quoted(query), t.text.primary, true));
        }
    }
    summary
}

fn action_label(text: &'static str, cx: &App) -> Div {
    style::label()
        .text_color(palette(cx).text.secondary)
        .child(text)
}

fn status_words(statuses: impl IntoIterator<Item = StatusIcon>, cx: &App) -> Div {
    let (mut interrupted, mut unconfirmed) = (false, false);
    for status in statuses {
        interrupted |= status == StatusIcon::Interrupted;
        unconfirmed |= matches!(status, StatusIcon::Updated | StatusIcon::Unknown);
    }
    let t = palette(cx);
    div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .items_center()
        .gap(px(6.))
        .when(interrupted, |row| {
            row.child(
                style::meta()
                    .id("web-interrupted")
                    .test_support()
                    .text_color(t.feedback.warning)
                    .child("interrupted"),
            )
        })
        .when(unconfirmed, |row| {
            row.child(
                style::meta()
                    .id("web-unconfirmed")
                    .test_support()
                    .text_color(t.text.muted)
                    .tooltip(|w, cx| {
                        Tooltip::new("The response ended before the provider confirmed this action")
                            .build(w, cx)
                    })
                    .child("unconfirmed"),
            )
        })
}

#[cfg(test)]
fn outcome_counts(actions: &[WebActionPresentation]) -> Vec<(StatusIcon, usize)> {
    use StatusIcon::*;
    [
        Done,
        Failed,
        Denied,
        Interrupted,
        Updated,
        Unknown,
        Dismissed,
    ]
    .into_iter()
    .map(|status| {
        (
            status,
            actions
                .iter()
                .filter(|action| action.status == status)
                .count(),
        )
    })
    .filter(|(_, count)| *count > 0)
    .collect()
}

fn list_item(action: &WebActionPresentation, ink: Hsla, cx: &App) -> impl IntoElement {
    div()
        .id(format!("web-action-{}", action.output_index))
        .test_support()
        .flex()
        .items_start()
        .gap(px(6.))
        .child(
            div()
                .w(px(16.))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .pt(px(2.))
                .child(style::step_status(action.status, ink, cx)),
        )
        .child(
            action_label(label(action.kind), cx)
                .w(px(76.))
                .flex_shrink_0()
                .pt(px(2.)),
        )
        .child(action_summary(action, true, cx))
        .child(status_words([action.status], cx).pt(px(3.)))
}

pub(super) fn details(row: &WebRow, cx: &App) -> impl IntoElement {
    action_details(&row.actions, cx)
}

pub(super) fn action_details(actions: &[WebActionPresentation], cx: &App) -> impl IntoElement {
    let ink = palette(cx).text.muted;
    div()
        .id("web-action-list")
        .test_support()
        .flex()
        .flex_col()
        .gap(px(4.))
        .children(actions.iter().map(|action| list_item(action, ink, cx)))
}

fn page_tooltip(page: &CitedSource) -> String {
    page.title.as_ref().map_or_else(
        || page.url.clone(),
        |title| format!("{title}\n{}", page.url),
    )
}

fn chip(domain: SourceDomain, cx: &App) -> impl IntoElement {
    let SourceDomain { host, pages } = domain;
    let count = pages.len();
    let label = if count == 1 {
        host.clone()
    } else {
        format!("{host} {count}")
    };
    let tooltip = page_tooltip(&pages[0]);
    let ink = cx.theme().link;
    let chip = style::LABEL
        .apply(Button::new(host.clone()))
        .label(label)
        .font_weight(FontWeight::MEDIUM)
        .xsmall()
        .ghost()
        .px(px(6.))
        .h(px(22.))
        .rounded(px(style::RADIUS_S))
        .bg(palette(cx).surfaces.panel)
        .text_color(ink)
        .max_w_full();
    let control = if count == 1 {
        let url = pages
            .into_iter()
            .next()
            .expect("a cited domain is nonempty")
            .url;
        chip.accessibility_label(format!("Open source from {host}"))
            .tooltip(tooltip)
            .on_click(move |_, _, cx| cx.open_url(&url))
            .into_any_element()
    } else {
        chip.accessibility_label(format!("Show {count} sources from {host}"))
            .tooltip(format!("{count} pages · First cited\n{tooltip}"))
            .dropdown_menu(move |menu, _, _| {
                pages.iter().fold(
                    menu.max_w(px(480.)).max_h(px(320.)).scrollable(true),
                    |menu, page| {
                        menu.link(
                            page.title.as_deref().unwrap_or(&page.url).to_owned(),
                            page.url.clone(),
                        )
                    },
                )
            })
            .into_any_element()
    };
    div()
        .id(format!("source-domain-{host}"))
        .test_support()
        .min_w_0()
        .max_w_full()
        .child(control)
}

pub(super) fn sources_footer(
    view: &BlockView,
    cx: &mut Context<BlockView>,
) -> Option<impl IntoElement> {
    source_chips(&view.data.sources, view.show_all_sources, cx)
}

pub(super) fn source_chips(
    sources: &[CitedSource],
    show_all: bool,
    cx: &mut Context<BlockView>,
) -> Option<impl IntoElement> {
    let domains = domains(sources);
    let count = domains.len();
    if count == 0 {
        return None;
    }
    let shown = if show_all { count } else { VISIBLE_DOMAINS };
    let footer = div()
        .id("answer-sources")
        .test_support()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .child(
            style::label()
                .text_color(palette(cx).text.muted)
                .child("Sources"),
        )
        .children(
            domains
                .into_iter()
                .take(shown)
                .map(|domain| chip(domain, cx)),
        )
        .when(count > VISIBLE_DOMAINS, |footer| {
            let label = if show_all {
                "Show fewer sources".to_owned()
            } else {
                format!("Show all {count} sources")
            };
            footer.child(
                Button::new("show-all-sources")
                    .xsmall()
                    .ghost()
                    .label(label.clone())
                    .accessibility_label(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_all_sources = !this.show_all_sources;
                        cx.notify();
                    })),
            )
        });
    Some(footer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use zevria_content::{
        HostedActivity, HostedActivityKind, HostedActivityStatus, ResponseAttempt,
    };
    use zevria_foundation::ModelProfileRef;
    use zevria_presentation::blocks::{WebActivityPresentation, aggregate_web_status};

    fn row(actions: impl IntoIterator<Item = (Value, HostedActivityStatus)>) -> WebRow {
        let attempt = ResponseAttempt::new(ModelProfileRef::new("fixture", "fixture"));
        let actions = actions
            .into_iter()
            .enumerate()
            .map(|(index, (action, status))| HostedActivity {
                kind: HostedActivityKind::WebSearch,
                item_id: None,
                output_index: index as u64,
                status,
                action: Some(action),
            })
            .collect::<Vec<_>>();
        let refs = actions.iter().collect::<Vec<_>>();
        let activity = WebActivityPresentation::from_actions(&attempt, &refs);
        WebRow::new(&activity, activity.copy_text())
    }

    #[::core::prelude::v1::test]
    fn summaries_keep_query_pattern_and_address_distinct() {
        use HostedActivityStatus::*;
        let row_search = row([(
            json!({"type":"search","queries":["gpui text view links", "buttons", "hover"]}),
            Searching,
        )]);
        assert_eq!(row_search.label(), "Web search");
        assert_eq!(row_search.live_phrase(), Some("Searching the web"));
        assert_eq!(
            row_search.preview(),
            "Web search  “gpui text view links” +2 more"
        );
        let page = row([(
            json!({"type":"open_page","url":"https://WWW.Example.org/?page=1#topic"}),
            InProgress,
        )]);
        assert_eq!(page.preview(), "Open page  example.org?page=1#topic");
        assert_eq!(page.live_phrase(), Some("Opening a page"));
        let find = row([(
            json!({"type":"find_in_page", "pattern":"aria_label\nname", "url":"https://example.org/docs"}),
            InProgress,
        )]);
        assert_eq!(
            find.preview(),
            "Find in page  “aria_label name” example.org/docs"
        );
        assert_eq!(find.live_phrase(), Some("Finding in page"));
        let opening = row([(json!({"type":"open_page"}), InProgress)]);
        assert_eq!(opening.preview(), "Open page  Opening a page…");
        let unsafe_page = row([(
            json!({"type":"open_page","url":"https://example.org/\u{7}docs"}),
            Completed,
        )]);
        assert_eq!(unsafe_page.single().unwrap().safe_url(), None);
        assert_eq!(unsafe_page.preview(), "Open page  https://example.org/docs");
    }

    #[::core::prelude::v1::test]
    fn groups_pluralize_each_kind_and_status_uses_precedence() {
        use HostedActivityStatus::*;
        let row = row([
            (json!({"type":"search"}), InProgress),
            (json!({"type":"search"}), Completed),
            (json!({"type":"open_page"}), Failed),
            (json!({"type":"open_page"}), Interrupted),
            (json!({"type":"find_in_page"}), Completed),
            (json!({"type":"future"}), Completed),
        ]);
        assert!(row.single().is_none());
        assert_eq!(row.status(), StatusIcon::Running);
        assert_eq!(
            row.live_phrase(),
            None,
            "only the newest action speaks for the call"
        );
        assert_eq!(
            row.preview(),
            "Web activity  2 searches · 2 pages · 1 find · 1 action"
        );
        assert_eq!(
            outcome_counts(&row.actions),
            [
                (StatusIcon::Done, 3),
                (StatusIcon::Failed, 1),
                (StatusIcon::Interrupted, 1)
            ]
        );
        let statuses = [
            StatusIcon::Pending,
            StatusIcon::Denied,
            StatusIcon::Interrupted,
            StatusIcon::Unknown,
            StatusIcon::Done,
        ];
        for (index, expected) in statuses.iter().enumerate() {
            assert_eq!(
                aggregate_web_status(statuses[index..].iter().copied().rev()),
                *expected
            );
        }
    }

    #[::core::prelude::v1::test]
    fn cited_domains_and_pages_follow_first_citation_order() {
        let page = |url: &str, title: &str| CitedSource {
            url: url.into(),
            title: Some(title.into()),
        };
        let grouped = domains(&[
            page("https://WWW.Bücher.de/first", " First "),
            page("https://docs.rs/gpui", "GPUI"),
            page("https://xn--bcher-kva.de/second", "Second"),
            page("https://xn--bcher-kva.de/first", "Alternate URL"),
            page("https://xn--bcher-kva.de/first", "Ignored title"),
            page("https://name@example.org/", "Unsafe"),
        ]);
        assert_eq!(
            grouped
                .iter()
                .map(|domain| domain.host.as_str())
                .collect::<Vec<_>>(),
            ["xn--bcher-kva.de", "docs.rs"]
        );
        assert_eq!(
            grouped[0]
                .pages
                .iter()
                .map(|page| page.title.as_deref().unwrap())
                .collect::<Vec<_>>(),
            [" First ", "Second", "Alternate URL"]
        );
        assert_eq!(grouped[1].pages.len(), 1);
    }
}
