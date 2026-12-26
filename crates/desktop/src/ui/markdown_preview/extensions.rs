use super::{mermaid, svg_block};
use crate::ui::{math, style, theme::palette};
use gpui_kit::{
    assets::IconName as Lucide,
    base::text::{
        MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast,
    },
    component::{Icon, Sizable},
    prelude::*,
    *,
};
use serde_json::Value;
use std::sync::{Arc, LazyLock};

pub(super) fn preview_extensions() -> MarkdownExtensions {
    static EXTENSIONS: LazyLock<MarkdownExtensions> = LazyLock::new(|| {
        let mut extensions = math::extensions()
            .frontmatter()
            .plugin(FencedMath)
            .plugin(YamlFrontmatter)
            .plugin(Mermaid)
            .plugin(SvgFence);
        for (slug, title, icon) in [
            ("note", "Note", Lucide::Info),
            ("tip", "Tip", Lucide::Lightbulb),
            ("important", "Important", Lucide::MessageSquareWarning),
            ("warning", "Warning", Lucide::TriangleAlert),
            ("caution", "Caution", Lucide::OctagonAlert),
        ] {
            extensions = extensions.block_surface(slug, move |_, cx| {
                let p = palette(cx);
                let color = match slug {
                    "note" => p.feedback.info,
                    "tip" => p.feedback.success,
                    "important" => p.workflow.plan,
                    "warning" => p.feedback.warning,
                    _ => p.feedback.error,
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(style::SPACE_S))
                    .rounded(px(style::RADIUS_M))
                    .border_l(px(3.))
                    .border_color(color)
                    .bg(p.surfaces.overlay)
                    .p(px(10.))
                    .child(
                        style::label()
                            .flex()
                            .items_center()
                            .gap(px(style::SPACE_S))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(Icon::new(icon).small())
                            .child(title),
                    )
            });
        }
        extensions
    });
    EXTENSIONS.clone()
}

struct FencedMath;
impl MarkdownPlugin for FencedMath {
    fn name(&self) -> &str {
        "zevria-fenced-math"
    }
    fn is_block(&self) -> bool {
        true
    }
    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let code = code_lang(node, "math")?;
        let formula = math::typeset_display(&code.value)?;
        let source = cx.node_source(node)?.to_owned();
        Some(
            MarkdownNode::new(self.name().to_owned(), formula)
                .text(source.clone())
                .markdown(source)
                .accessibility_label(code.value.clone()),
        )
    }
    fn render(&self, node: &MarkdownNode, window: &mut Window, _: &mut App) -> impl IntoElement {
        math::render_display_formula(
            node.data::<Arc<math::Formula>>().unwrap().clone(),
            node.as_text().to_owned(),
            node.source_range().map(|r| r.start),
            window,
        )
    }
}

struct YamlFrontmatter;
impl MarkdownPlugin for YamlFrontmatter {
    fn name(&self) -> &str {
        "zevria-frontmatter"
    }
    fn is_block(&self) -> bool {
        true
    }
    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Yaml(yaml) = node else {
            return None;
        };
        let source = cx.node_source(node)?.to_owned();
        let rows = metadata(&yaml.value);
        const SUMMARY_CHARS: usize = 512;
        let summary = summarize(&yaml.value, SUMMARY_CHARS);
        Some(
            MarkdownNode::new(self.name().to_owned(), (rows, summary))
                .text(source.clone())
                .markdown(source)
                .accessibility_label("YAML frontmatter"),
        )
    }
    fn render(&self, node: &MarkdownNode, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = palette(cx);
        let (rows, summary) = node.data::<(Vec<(String, String)>, String)>().unwrap();
        div()
            .w_full()
            .rounded(px(style::RADIUS_M))
            .border_1()
            .border_color(p.surfaces.border)
            .bg(p.surfaces.overlay)
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .py(px(4.))
                    .gap(px(8.))
                    .child(Icon::new(Lucide::List).small().text_color(p.text.secondary))
                    .child(
                        style::label()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Metadata"),
                    )
                    .child(style::KeyedCopyButton::new(
                        "copy-frontmatter",
                        node.as_text().to_owned(),
                        "Copy YAML",
                        "Copied YAML",
                    )),
            )
            .when_else(
                rows.is_empty(),
                |d| {
                    d.child(
                        style::mono()
                            .px(px(10.))
                            .pb(px(8.))
                            .text_color(p.text.secondary)
                            .child(summary.clone()),
                    )
                },
                |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .px(px(10.))
                            .pb(px(8.))
                            .children(rows.iter().map(|(key, value)| {
                                div()
                                    .flex()
                                    .gap(px(10.))
                                    .items_baseline()
                                    .child(
                                        style::meta()
                                            .w(px(88.))
                                            .flex_shrink_0()
                                            .truncate()
                                            .text_color(p.text.secondary)
                                            .child(key.clone()),
                                    )
                                    .child(
                                        style::label()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .child(value.clone()),
                                    )
                            })),
                    )
                },
            )
    }
}

type Metadata = Vec<(String, String)>;
fn metadata(input: &str) -> Metadata {
    // Bound parser work separately from what fits in the metadata table.
    const MAX_YAML_BYTES: usize = 16 * 1024;
    const MAX_ROWS: usize = 16;
    const MAX_ARRAY_ITEMS: usize = 8;
    const KEY_CHARS: usize = 48;
    const VALUE_CHARS: usize = 160;
    if input.len() > MAX_YAML_BYTES {
        return Vec::new();
    }
    let mut options = serde_saphyr::Options::default();
    let mut budget = serde_saphyr::Budget::default();
    budget.max_events = 1024;
    budget.max_aliases = 0;
    budget.max_anchors = 0;
    budget.flow_nesting_limit = 12;
    options.budget = Some(budget);
    options.emit_comments = false;
    let Ok(Value::Object(values)) = serde_saphyr::from_str_with_options::<Value>(input, options)
    else {
        return Vec::new();
    };
    fn scalar(value: &Value) -> Option<String> {
        Some(match value {
            Value::String(text) => summarize(text, VALUE_CHARS),
            Value::Null | Value::Bool(_) | Value::Number(_) => value.to_string(),
            _ => return None,
        })
    }
    values
        .into_iter()
        .filter_map(|(key, value)| {
            let value = match &value {
                Value::Array(items) if items.len() <= MAX_ARRAY_ITEMS => items
                    .iter()
                    .map(scalar)
                    .collect::<Option<Vec<_>>>()?
                    .join(", "),
                _ => scalar(&value)?,
            };
            Some((summarize(&key, KEY_CHARS), value))
        })
        .take(MAX_ROWS)
        .collect()
}

fn summarize(input: &str, chars: usize) -> String {
    let mut text: String = input
        .chars()
        .take(chars)
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect();
    if text.len() < input.len() {
        text.push('…');
    }
    text
}

struct Mermaid;
impl MarkdownPlugin for Mermaid {
    fn name(&self) -> &str {
        "zevria-mermaid"
    }
    fn is_block(&self) -> bool {
        true
    }
    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let code = code_lang(node, "mermaid")?;
        let source = cx.node_source(node)?.to_owned();
        Some(
            MarkdownNode::new(
                self.name().to_owned(),
                Arc::<str>::from(code.value.as_str()),
            )
            .text(source.clone())
            .markdown(source)
            .accessibility_label("Mermaid diagram"),
        )
    }
    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        mermaid::render(
            node.data::<Arc<str>>().unwrap().clone(),
            node.source_range().map_or(0, |r| r.start),
            window,
            cx,
        )
    }
}

struct SvgFence;
impl MarkdownPlugin for SvgFence {
    fn name(&self) -> &str {
        "zevria-preview-svg"
    }
    fn is_block(&self) -> bool {
        true
    }
    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let code = code_lang(node, "svg")?;
        let source = cx.node_source(node)?.to_owned();
        Some(
            MarkdownNode::new(
                self.name().to_owned(),
                Arc::<str>::from(code.value.as_str()),
            )
            .text(source.clone())
            .markdown(source)
            .accessibility_label("SVG diagram"),
        )
    }
    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        svg_block::render(
            node.data::<Arc<str>>().unwrap().clone(),
            node.source_range().map_or(0, |r| r.start),
            window,
            cx,
        )
    }
}

fn code_lang<'a>(node: &'a markdown_ast::Node, lang: &str) -> Option<&'a markdown_ast::Code> {
    let markdown_ast::Node::Code(code) = node else {
        return None;
    };
    code.lang
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(lang))
        .then_some(code)
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn metadata_is_bounded_and_ignores_nested_mappings() {
    assert_eq!(
        metadata("title: Zevria\ntags: [markdown, native]\nnested: {a: b}\n"),
        [
            ("title".into(), "Zevria".into()),
            ("tags".into(), "markdown, native".into())
        ]
    );
    assert!(metadata("a: &recursive [*recursive]").is_empty());
    assert!(metadata(&"x: y\n".repeat(4000)).is_empty());
    assert_eq!(
        metadata(
            &(1..=20)
                .map(|n| format!("key{n}: {n}\n"))
                .collect::<String>()
        )
        .len(),
        16
    );
}
