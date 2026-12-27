//! One function-tool renderer for top-level and inline declarations.
use serde_json::{Value, json};
use zevria_model::ToolDeclaration;

#[derive(Debug, Clone, Copy)]
pub struct ToolRendererOptions {
    pub strict_tools: bool,
}
impl Default for ToolRendererOptions {
    fn default() -> Self {
        Self { strict_tools: true }
    }
}

pub fn render(
    tools: &[ToolDeclaration],
    options: ToolRendererOptions,
) -> anyhow::Result<Vec<serde_json::Value>> {
    tools
        .iter()
        .map(|tool| {
            tool.validate()?;
            let strict = tool.strict.unwrap_or(true);
            let mut parameters = tool.parameters.clone();
            if options.strict_tools && strict {
                tighten(&mut parameters);
            }
            // The order is part of the cacheable prefix, including the
            // position of strict before description.
            let mut value = json!({"type":"function","name":tool.name,"parameters":parameters});
            if options.strict_tools {
                value["strict"] = strict.into();
            }
            if !tool.description.is_empty() {
                value["description"] = tool.description.clone().into();
            }
            Ok(value)
        })
        .collect()
}

// Only walk schema positions: examples and defaults are data.
fn tighten(schema: &mut Value) {
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    // A reference is a leaf in the strict Responses dialect.
    if object.contains_key("$ref") {
        object.retain(|key, _| key == "$ref");
        return;
    }
    if object.contains_key("properties")
        || object.get("type").and_then(Value::as_str) == Some("object")
    {
        object.entry("properties").or_insert_with(|| json!({}));
        object
            .entry("additionalProperties")
            .or_insert(Value::Bool(false));
        if let Some(fields) = object["properties"].as_object() {
            let required = fields.keys().cloned().map(Value::String).collect();
            object.insert("required".into(), Value::Array(required));
        }
    }
    // Preserve an existing anyOf's key position and alternatives. A new
    // anyOf follows the object constraints, regardless of oneOf's position.
    if let Some(options) = object.shift_remove("oneOf") {
        if let Some(Value::Array(alternatives)) = object.get_mut("anyOf") {
            if let Value::Array(more) = options {
                alternatives.extend(more);
            }
        } else {
            object.insert("anyOf".into(), options);
        }
    }
    for (key, child) in object {
        match key.as_str() {
            "$defs" | "properties" => {
                if let Some(children) = child.as_object_mut() {
                    children.values_mut().for_each(tighten);
                }
            }
            "items" => tighten(child),
            "anyOf" | "allOf" => {
                if let Some(children) = child.as_array_mut() {
                    children.iter_mut().for_each(tighten);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ordered_nested_schema() {
        let parameters = json!({"type":"object","properties":{"z":{"type":"string","default":""},"a":{"type":"array","items":{"type":"object","properties":{"x":{"$ref":"#/$defs/U"}}}},"map":{"type":"object","additionalProperties":true},"b":{"anyOf":[{"type":"object","properties":{"i":{"type":"integer"}}},{"type":"null"}]}},"required":["a"],"$defs":{"U":{"type":"object","properties":{"q":{"type":"boolean"}}}}});
        let native = ToolDeclaration {
            name: "native".into(),
            description: "test".into(),
            parameters,
            strict: None,
        };
        let external = ToolDeclaration {
            name: "mcp__test__tool".into(),
            strict: Some(false),
            ..native.clone()
        };
        for strict_tools in [true, false] {
            let wire = serde_json::to_string(
                &render(
                    &[native.clone(), external.clone()],
                    ToolRendererOptions { strict_tools },
                )
                .unwrap(),
            )
            .unwrap();
            assert_eq!(
                wire,
                include_str!("schema.jsonl")
                    .lines()
                    .nth(usize::from(!strict_tools))
                    .unwrap()
            );
        }
    }

    #[test]
    fn strict_ref_leaves_and_unions_preserve_wire_order() {
        let parameters = json!({
            "oneOf": [{"$ref":"#/$defs/Options", "description":"ignored"}],
            "type": "object",
            "properties": {
                "x": {
                    "oneOf": [{"type":"object"}, {"type":"null"}],
                    "title": "Choice",
                    "anyOf": [{"description":"ignored", "$ref":"#/$defs/Options", "type":"object"}],
                    "default": null
                }
            },
            "$defs": {"Options":{"type":"string"}}
        });
        let mut strict = parameters.clone();
        tighten(&mut strict);
        assert_eq!(
            serde_json::to_string(&strict).unwrap(),
            concat!(
                r##"{"type":"object","properties":{"x":{"title":"Choice","anyOf":[{"$ref":"#/$defs/Options"},"##,
                r#"{"type":"object","properties":{},"additionalProperties":false,"required":[]},{"type":"null"}],"default":null}},"#,
                r##""$defs":{"Options":{"type":"string"}},"additionalProperties":false,"required":["x"],"anyOf":[{"$ref":"#/$defs/Options"}]}"##
            )
        );
        for (strict_tools, strict) in [(false, None), (true, Some(false))] {
            let tool = ToolDeclaration {
                name: "external".into(),
                description: String::new(),
                parameters: parameters.clone(),
                strict,
            };
            let wire = render(&[tool], ToolRendererOptions { strict_tools }).unwrap();
            assert_eq!(wire[0]["parameters"].to_string(), parameters.to_string());
        }
    }

    #[test]
    fn mcp_opt_out_keeps_optional_and_map_schemas_untouched() {
        let parameters = json!({"type":"object","properties":{"opts":{"type":"object","additionalProperties":true},"tag":{"type":"string"}},"required":["tag"]});
        let mcp = ToolDeclaration {
            name: "mcp__fixture__search".into(),
            description: "fixture".into(),
            parameters: parameters.clone(),
            strict: Some(false),
        };
        let built_in = ToolDeclaration {
            name: "native".into(),
            strict: None,
            ..mcp.clone()
        };
        let rendered = render(&[built_in, mcp.clone()], ToolRendererOptions::default()).unwrap();
        assert_eq!(rendered[0]["strict"], true);
        assert_eq!(rendered[1]["strict"], false);
        assert_eq!(rendered[1]["parameters"], parameters);
        let compatibility = render(
            &[mcp],
            ToolRendererOptions {
                strict_tools: false,
            },
        )
        .unwrap();
        assert!(compatibility[0].get("strict").is_none());
        assert_eq!(compatibility[0]["parameters"], parameters);
    }
}
