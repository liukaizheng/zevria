//! Ordered, provider-independent conversation blocks. Provider response ledgers
//! live above this layer; a block's annotations are never an authoritative replay.
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeMap};
use serde_json::{Map, Value};
use std::{borrow::Cow, fmt, ops::Deref};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ToolName(String);
impl ToolName {
    pub fn new(name: impl Into<String>) -> Result<Self, anyhow::Error> {
        Self::try_from(name.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for ToolName {
    type Error = anyhow::Error;
    fn try_from(name: String) -> Result<Self, Self::Error> {
        if name.is_empty() {
            Err(anyhow::anyhow!("empty tool name"))
        } else {
            Ok(Self(name))
        }
    }
}
impl Deref for ToolName {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}
impl fmt::Display for ToolName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
impl PartialEq<&str> for ToolName {
    fn eq(&self, s: &&str) -> bool {
        self.as_str() == *s
    }
}
impl PartialEq<ToolName> for String {
    fn eq(&self, s: &ToolName) -> bool {
        self == s.as_str()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ProviderCallId(String);
impl ProviderCallId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for ProviderCallId {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() {
            Err("empty provider call ID")
        } else {
            Ok(Self(value))
        }
    }
}

/// Never use a Responses output item ID as a call correlator. If no call ID
/// arrived, allocate a local identity once and keep it through persistence.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallId {
    Local(uuid::Uuid),
    Provider(ProviderCallId),
}
impl CallId {
    pub fn from_wire(value: impl Into<String>) -> Self {
        ProviderCallId::try_from(value.into())
            .map(Self::Provider)
            .unwrap_or_else(|_| Self::Local(uuid::Uuid::new_v4()))
    }
    pub fn provider(&self) -> Option<&ProviderCallId> {
        if let Self::Provider(id) = self {
            Some(id)
        } else {
            None
        }
    }
    pub fn wire(&self) -> Cow<'_, str> {
        match self {
            Self::Provider(id) => Cow::Borrowed(id.as_str()),
            Self::Local(id) => Cow::Owned(id.to_string()),
        }
    }
}
impl fmt::Display for CallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.wire())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolFunction {
    pub name: ToolName,
    pub arguments: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invalid_arguments: Option<String>,
}
impl ToolFunction {
    pub fn new(name: ToolName, value: Value) -> Self {
        match value {
            Value::Object(arguments) => Self {
                name,
                arguments,
                invalid_arguments: None,
            },
            Value::Null => Self {
                name,
                arguments: Map::new(),
                invalid_arguments: None,
            },
            Value::String(s) => Self::parse(name, &s),
            other => Self::invalid(name, &other.to_string()),
        }
    }
    fn invalid(name: ToolName, text: &str) -> Self {
        Self {
            name,
            arguments: Map::new(),
            invalid_arguments: Some(text.into()),
        }
    }
    pub fn parse(name: ToolName, raw: &str) -> Self {
        if raw.trim().is_empty() {
            return Self::new(name, Value::Null);
        }
        // Accept a single layer of double encoding. Never recover members from
        // an incomplete JSON object: doing so could authorize a partial edit.
        let value = match serde_json::from_str::<Value>(raw) {
            Ok(Value::String(inner)) => serde_json::from_str(&inner),
            other => other,
        };
        match value {
            Ok(v @ (Value::Object(_) | Value::Null)) => Self::new(name, v),
            _ => Self::invalid(name, raw),
        }
    }
    pub fn arguments_value(&self) -> Value {
        Value::Object(self.arguments.clone())
    }
    pub fn arguments_json(&self) -> String {
        serde_json::to_string(&self.arguments).expect("JSON object")
    }
    pub fn raw_arguments(&self) -> String {
        self.invalid_arguments
            .clone()
            .unwrap_or_else(|| self.arguments_json())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Native {
    pub item: Value,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    pub id: CallId,
    pub function: ToolFunction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<Native>,
}
impl ToolCall {
    pub fn new(id: CallId, function: ToolFunction) -> Self {
        Self {
            id,
            function,
            native: None,
        }
    }
    pub fn from_wire(id: impl Into<String>, function: ToolFunction) -> Self {
        Self::new(CallId::from_wire(id), function)
    }
    pub fn result(&self, content: Vec<ToolResultContent>) -> ToolResult {
        ToolResult {
            call: self.id.clone(),
            name: self.function.name.clone(),
            content,
            is_error: false,
        }
    }
    /// Original whitespace is useful for display and evidence, but only as long
    /// as *all* canonical fields still agree with the source.
    pub fn source_arguments(&self) -> Option<&str> {
        let item = &self.native.as_ref()?.item;
        let raw = item.get("arguments")?.as_str()?;
        if item.get("name")?.as_str()? != self.function.name.as_str()
            || item.get("call_id")?.as_str()? != self.id.wire()
        {
            return None;
        }
        let function = ToolFunction::parse(self.function.name.clone(), raw);
        (function.invalid_arguments == self.function.invalid_arguments
            && function.arguments_json() == self.function.arguments_json())
        .then_some(raw)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none", rename = "annotations")]
    pub native: Option<Native>,
}
impl Text {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            native: None,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reasoning {
    pub text: String,
    pub redacted: bool,
    #[serde(rename = "parts", skip_serializing_if = "Option::is_none")]
    pub native: Option<Native>,
}
impl Reasoning {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            redacted: false,
            native: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum DocumentSourceKind {
    Base64(String),
    Url(String),
    FileId(String),
    Raw(Vec<u8>),
}
impl Default for DocumentSourceKind {
    fn default() -> Self {
        Self::Base64(String::new())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentData {
    Text(String),
    File(DocumentSourceKind),
}
impl Default for DocumentData {
    fn default() -> Self {
        Self::Text(String::new())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentMediaType {
    PDF,
}
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_params: Option<Value>,
    pub data: DocumentData,
    pub media_type: Option<DocumentMediaType>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageMediaType {
    PNG,
    JPEG,
    GIF,
    WEBP,
    SVG,
}
pub trait MimeType {
    fn to_mime_type(&self) -> &'static str;
}
impl MimeType for DocumentMediaType {
    fn to_mime_type(&self) -> &'static str {
        "application/pdf"
    }
}
impl MimeType for ImageMediaType {
    fn to_mime_type(&self) -> &'static str {
        match self {
            Self::PNG => "image/png",
            Self::JPEG => "image/jpeg",
            Self::GIF => "image/gif",
            Self::WEBP => "image/webp",
            Self::SVG => "image/svg+xml",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageDetail {
    #[default]
    Auto,
    High,
    Low,
    Original,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<Native>,
    pub data: DocumentSourceKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<ImageMediaType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<ImageDetail>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResult {
    pub call: CallId,
    pub name: ToolName,
    pub content: Vec<ToolResultContent>,
    pub is_error: bool,
}

impl ToolResult {
    /// Use the same model status for live dispatch and durable replay.
    pub fn for_outcome(
        call: CallId,
        name: ToolName,
        content: Vec<ToolResultContent>,
        outcome: crate::ToolCallOutcome,
    ) -> Self {
        Self {
            call,
            name,
            content,
            is_error: !outcome.is_success(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolResultContent {
    Text(Text),
    Image(Image),
    Json { value: Value },
}
impl ToolResultContent {
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(t) => Some(&t.text),
            _ => None,
        }
    }
    pub fn json(value: Value) -> Self {
        Self::Json { value }
    }
    pub fn image_raw(
        data: Vec<u8>,
        media_type: Option<ImageMediaType>,
        detail: Option<ImageDetail>,
    ) -> Self {
        Self::Image(Image {
            native: None,
            data: DocumentSourceKind::Raw(data),
            media_type,
            detail,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum UserContent {
    Text(Text),
    Image(Image),
    Document(Document),
    ToolResult(std::sync::Arc<ToolResult>),
    Audio(Value),
    Video(Value),
}
impl UserContent {
    pub fn tool_result(call: CallId, name: ToolName, content: Vec<ToolResultContent>) -> Self {
        Self::ToolResult(
            ToolResult {
                call,
                name,
                content,
                is_error: false,
            }
            .into(),
        )
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssistantContent {
    Text(Text),
    Reasoning(Reasoning),
    ToolCall(ToolCall),
    Image(Image),
}
impl AssistantContent {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(Text::new(text))
    }
    pub fn with_native(mut self, item: Value) -> Self {
        let data = Some(Native { item });
        match &mut self {
            Self::Text(t) => t.native = data,
            Self::Reasoning(r) => r.native = data,
            Self::ToolCall(c) => c.native = data,
            Self::Image(_) => {}
        }
        self
    }
}
macro_rules! input_blocks {
    ($ty:ty) => {
        impl $ty {
            pub fn text(text: impl Into<String>) -> Self {
                Self::Text(Text::new(text))
            }
            pub fn image_base64(
                data: impl Into<String>,
                media_type: Option<ImageMediaType>,
                detail: Option<ImageDetail>,
            ) -> Self {
                Self::Image(Image {
                    native: None,
                    data: DocumentSourceKind::Base64(data.into()),
                    media_type,
                    detail,
                })
            }
            pub fn image_url(
                url: impl Into<String>,
                media_type: Option<ImageMediaType>,
                detail: Option<ImageDetail>,
            ) -> Self {
                Self::Image(Image {
                    native: None,
                    data: DocumentSourceKind::Url(url.into()),
                    media_type,
                    detail,
                })
            }
        }
    };
}
input_blocks!(UserContent);
input_blocks!(ToolResultContent);

#[derive(Clone, Debug, PartialEq)]
pub struct AssistantMessage {
    pub content: Vec<AssistantContent>,
}
impl AssistantMessage {
    pub fn new(content: Vec<AssistantContent>) -> Self {
        Self { content }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    System { content: String },
    User { content: Vec<UserContent> },
    Assistant(AssistantMessage),
}
impl From<Vec<AssistantContent>> for Message {
    fn from(content: Vec<AssistantContent>) -> Self {
        Self::Assistant(AssistantMessage::new(content))
    }
}
impl Message {
    pub fn system(text: impl Into<String>) -> Self {
        Self::System {
            content: text.into(),
        }
    }
    pub fn user(text: impl Into<String>) -> Self {
        Self::User {
            content: vec![UserContent::text(text)],
        }
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self::from(vec![AssistantContent::text(text)])
    }
    pub fn tool_result(call: CallId, name: ToolName, text: impl Into<String>) -> Self {
        Self::tool_result_with_outcome(call, name, text, crate::ToolCallOutcome::Success)
    }
    pub fn tool_result_with_outcome(
        call: CallId,
        name: ToolName,
        text: impl Into<String>,
        outcome: crate::ToolCallOutcome,
    ) -> Self {
        ToolResult::for_outcome(call, name, vec![ToolResultContent::text(text)], outcome).into()
    }
    pub fn tool_results(results: Vec<ToolResult>) -> Self {
        Self::User {
            content: results
                .into_iter()
                .map(|result| UserContent::ToolResult(result.into()))
                .collect(),
        }
    }

    /// Shared with the transcript codec so top-level messages can be streamed
    /// directly after the record tag without an intermediate JSON object.
    pub fn write_fields<M: SerializeMap>(&self, map: &mut M) -> Result<(), M::Error> {
        match self {
            Self::User { content } => {
                map.serialize_entry("role", "user")?;
                map.serialize_entry("content", content)
            }
            Self::Assistant(message) => {
                map.serialize_entry("role", "assistant")?;
                map.serialize_entry("content", &message.content)
            }
            Self::System { content } => {
                map.serialize_entry("role", "system")?;
                map.serialize_entry("content", content)
            }
        }
    }
}
impl Serialize for Message {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(2))?;
        self.write_fields(&mut map)?;
        map.end()
    }
}
impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(
            tag = "role",
            content = "content",
            rename_all = "snake_case",
            deny_unknown_fields
        )]
        enum Payload {
            User(Vec<UserContent>),
            Assistant(Vec<AssistantContent>),
            System(String),
        }
        Ok(match Payload::deserialize(d)? {
            Payload::User(content) => Self::User { content },
            Payload::Assistant(content) => content.into(),
            Payload::System(content) => Self::System { content },
        })
    }
}

impl From<ToolName> for String {
    fn from(value: ToolName) -> String {
        value.0
    }
}
impl PartialEq<String> for ToolName {
    fn eq(&self, value: &String) -> bool {
        self.as_str() == value
    }
}
impl From<ToolResult> for Message {
    fn from(result: ToolResult) -> Self {
        Self::tool_results(vec![result])
    }
}
impl Message {
    pub fn images(&self) -> impl Iterator<Item = &Image> {
        let user = if let Self::User { content } = self {
            &content[..]
        } else {
            &[]
        };
        let assistant = if let Self::Assistant(a) = self {
            &a.content[..]
        } else {
            &[]
        };
        user.iter()
            .flat_map(|part| {
                let single = if let UserContent::Image(i) = part {
                    Some(i)
                } else {
                    None
                };
                let output = if let UserContent::ToolResult(result) = part {
                    &result.content[..]
                } else {
                    &[]
                };
                single.into_iter().chain(output.iter().filter_map(|part| {
                    if let ToolResultContent::Image(i) = part {
                        Some(i)
                    } else {
                        None
                    }
                }))
            })
            .chain(assistant.iter().filter_map(|part| {
                if let AssistantContent::Image(i) = part {
                    Some(i)
                } else {
                    None
                }
            }))
    }
}

impl From<Vec<UserContent>> for Message {
    fn from(content: Vec<UserContent>) -> Self {
        Self::User { content }
    }
}
