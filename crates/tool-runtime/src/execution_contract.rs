use super::*;
use serde_json::{Value, json};
use zevria_foundation::ToolResultDetail;

struct Probe;
#[derive(serde::Deserialize)]
struct Args {
    value: Option<String>,
}
impl Tool for Probe {
    const NAME: &'static str = "probe";
    type Args = Args;
    type Error = std::io::Error;
    type Output = String;
    fn description(&self) -> String {
        "probe".into()
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    fn map_error(&self, e: Self::Error) -> ToolExecutionError {
        ToolExecutionError::invalid_args(e.to_string())
    }
    async fn call(&self, ctx: &mut ToolContext, args: Args) -> Result<String, Self::Error> {
        if args.value.as_deref() == Some("fail") {
            ctx.effects.detail = Some(ToolResultDetail::FileChanges(vec![]));
            Err(std::io::Error::other("failed after mutation"))
        } else {
            Ok(args.value.unwrap_or_default())
        }
    }
}

#[tokio::test]
async fn execution_contract() {
    let tools = RegistryBuilder::new().tool(Probe).build();
    for (raw, expected, invalid) in [
        (r#"{"value":"ok"}"#, "ok", false),
        (
            "  ",
            "failed to parse tool arguments: EOF while parsing a value at line 1 column 2",
            true,
        ),
        ("null", "", false),
        (
            r#""{\"value\":\"ok\"}""#,
            r#"failed to parse tool arguments: invalid type: string "{\"value\":\"ok\"}", expected struct Args at line 1 column 20"#,
            true,
        ),
        (
            "42",
            "failed to parse tool arguments: invalid type: integer `42`, expected struct Args at line 1 column 2",
            true,
        ),
        (
            "[]",
            "failed to parse tool arguments: invalid length 0, expected struct Args with 1 element at line 1 column 2",
            true,
        ),
        (
            r#"{"value":"ok""#,
            "failed to parse tool arguments: EOF while parsing an object at line 1 column 13",
            true,
        ),
        (r#"["fail"]"#, "tool arguments must be an object", true),
        (r#"{"value":"fail"}"#, "failed after mutation", true),
        ("{}", "", false),
    ] {
        let context = ToolContext::default();
        let result = tools.execute("probe", raw.to_owned(), context).await;
        assert_eq!(result.output().render(), expected, "{raw}");
        assert_eq!(result.is_error_kind(ToolErrorKind::InvalidArgs), invalid);
        assert_eq!(result.is_success(), !invalid);
        assert_eq!(
            result.effects.detail,
            (expected == "failed after mutation").then(|| ToolResultDetail::FileChanges(vec![]))
        );
    }
}
