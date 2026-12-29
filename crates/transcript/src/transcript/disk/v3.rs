//! One bounded physical line. Only typed event visitors ever see a payload:
//! in particular native items never pass through an intermediate Value map.
use super::super::{ToolDeclarationRecord, ToolResultEntry, ToolResults, TranscriptItem as Item};
use crate::{
    ProviderReplay, compaction::CompactionCheckpoint, ensemble::EnsembleRecord,
    models::SessionModels,
};
use RecordType as Tag;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error as _, MapAccess, Visitor, value::MapAccessDeserializer},
    ser::{Error as _, SerializeMap, SerializeSeq},
};
use zevria_foundation::{
    FileMutationScope, RequestBehavior, RequestMetadata,
    message::{Message, UserContent},
};
use zevria_instructions::{ImplementationReviewKind, RequestDirective, RequestDirectiveKind};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::transcript) enum RecordType {
    Commit,
    #[serde(rename = "request.boundary")]
    Boundary,
    #[serde(rename = "request.correction")]
    Correction,
    #[serde(rename = "session.models")]
    SessionModels,
    #[serde(rename = "session.mode")]
    SessionMode,
    #[serde(rename = "assistant.plain")]
    Message,
    #[serde(rename = "prompt.user")]
    RequestPrompt,
    #[serde(rename = "assistant.native")]
    ProviderMessage,
    #[serde(rename = "tool.results")]
    ToolResults,
    #[serde(rename = "prompt.skill")]
    SkillInvocation,
    #[serde(rename = "instruction.update")]
    Directive,
    #[serde(rename = "tools.declarations")]
    ToolDeclarations,
    #[serde(rename = "job.notice")]
    CommandJobNotice,
    #[serde(rename = "plan.record")]
    Plan,
    #[serde(rename = "ensemble.record")]
    Ensemble,
    #[serde(rename = "context.checkpoint")]
    Compaction,
    #[serde(rename = "compaction.error")]
    CompactionError,
    #[serde(rename = "attempt.incomplete")]
    IncompleteResponse,
    #[serde(rename = "turn.error")]
    Error,
}

pub(in crate::transcript) fn read_record_type<'de, A: MapAccess<'de>>(
    map: &mut A,
) -> Result<RecordType, A::Error> {
    #[derive(Deserialize)]
    #[serde(field_identifier, rename_all = "snake_case")]
    enum Key {
        Type,
    }
    map.next_key::<Key>()?
        .ok_or_else(|| A::Error::missing_field("type"))?;
    map.next_value()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contract {
    id: String,
    behavior: RequestBehavior,
    template: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_mutation_scope: Option<FileMutationScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    implementation_review: Option<ImplementationReviewKind>,
}
impl Contract {
    fn directive(self) -> anyhow::Result<RequestDirective> {
        let d = RequestDirective {
            version: self.template,
            kind: RequestDirectiveKind::Boundary,
            request: RequestMetadata {
                version: 1,
                id: self.id,
                behavior: self.behavior,
            },
            file_mutation_scope: self.file_mutation_scope,
            implementation_review: self.implementation_review,
        };
        d.validate()?;
        Ok(d)
    }
}
impl From<&RequestDirective> for Contract {
    fn from(d: &RequestDirective) -> Self {
        Self {
            id: d.request.id.clone(),
            behavior: d.request.behavior,
            template: d.version,
            file_mutation_scope: d.file_mutation_scope,
            implementation_review: d.implementation_review,
        }
    }
}

/// The only serializer for a physical transaction. A boundary is paired in
/// this commit, never inferred from the previous line or from prompt text.
pub(in crate::transcript) struct Commit<'a>(pub &'a [Item]);
struct Events<'a>(&'a [Item]);
struct Event<'a>(&'a Item, Option<&'a RequestDirective>);
impl Serialize for Commit<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.0.is_empty() {
            return Err(S::Error::custom("empty commit"));
        }
        let mut map = s.serialize_map(Some(2))?;
        map.serialize_entry("type", &Tag::Commit)?;
        map.serialize_entry("events", &Events(self.0))?;
        map.end()
    }
}
impl Serialize for Events<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut events = s.serialize_seq(Some(self.0.len()))?;
        let mut pending = false;
        for (index, item) in self.0.iter().enumerate() {
            let mut contract = None;
            if crate::request_replay::is_request_owner(item) {
                if let Some(Item::RequestDirective(d)) = self.0[index + 1..]
                    .iter()
                    .find(|i| !matches!(i, Item::ToolDeclarations(_)))
                    && d.kind == RequestDirectiveKind::Boundary
                {
                    d.validate().map_err(S::Error::custom)?;
                    contract = Some(d.as_ref());
                    pending = true;
                }
                if let Item::RequestPrompt { request, .. } = item
                    && contract.map(|d| &d.request) != Some(request)
                {
                    return Err(S::Error::custom("missing or mismatched request boundary"));
                }
            } else if let Item::RequestDirective(d) = item
                && d.kind == RequestDirectiveKind::Boundary
                && !std::mem::take(&mut pending)
            {
                return Err(S::Error::custom("unowned request boundary"));
            }
            events.serialize_element(&Event(item, contract))?;
        }
        events.end()
    }
}
impl Serialize for Event<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(None)?;
        match self.0 {
            Item::SideChatOrigin(_) | Item::SideChatForkBoundary => {
                return Err(S::Error::custom("fork metadata belongs to the header"));
            }
            Item::SessionModels(models) => {
                map.serialize_entry("type", &Tag::SessionModels)?;
                map.serialize_entry("models", models)?;
            }
            Item::SessionMode(mode) => {
                map.serialize_entry("type", &Tag::SessionMode)?;
                map.serialize_entry("selected", mode)?;
            }
            Item::Message(message @ Message::Assistant(_)) => {
                map.serialize_entry("type", &Tag::Message)?;
                message.write_fields(&mut map)?;
            }
            Item::ProviderMessage(_) => {
                map.serialize_entry("type", &Tag::ProviderMessage)?;
                map.serialize_entry("replay", self.0.provider_replay().expect("native message"))?;
            }
            Item::ToolResults(results) => {
                results.validate().map_err(S::Error::custom)?;
                map.serialize_entry("type", &Tag::ToolResults)?;
                map.serialize_entry("results", &ResultEntries(results))?;
            }
            Item::Directive(directive) => {
                directive.validate().map_err(S::Error::custom)?;
                #[derive(Serialize)]
                struct DirectiveRef<'a> {
                    version: u32,
                    payload: &'a crate::DirectivePayload,
                }
                map.serialize_entry("type", &Tag::Directive)?;
                map.serialize_entry(
                    "directive",
                    &DirectiveRef {
                        version: directive.version,
                        payload: &directive.payload,
                    },
                )?;
            }
            Item::ToolDeclarations(record) => {
                record.validate().map_err(S::Error::custom)?;
                map.serialize_entry("type", &Tag::ToolDeclarations)?;
                map.serialize_entry("declarations", record)?;
            }
            Item::Compaction(checkpoint) => {
                map.serialize_entry("type", &Tag::Compaction)?;
                map.serialize_entry("checkpoint", checkpoint)?;
            }
            Item::IncompleteResponse(attempt) => {
                attempt.validate().map_err(S::Error::custom)?;
                map.serialize_entry("type", &Tag::IncompleteResponse)?;
                map.serialize_entry("attempt", attempt)?;
            }
            Item::CompactionError { error } => {
                map.serialize_entry("type", &Tag::CompactionError)?;
                map.serialize_entry("error", error)?;
            }
            Item::Error { error } => {
                map.serialize_entry("type", &Tag::Error)?;
                map.serialize_entry("error", error)?;
            }
            Item::RequestPrompt { message, .. } | Item::Message(message) => {
                let Message::User { content } = message else {
                    return Err(S::Error::custom("expected user prompt"));
                };
                crate::UserPrompt::validate_message_structure(message).map_err(S::Error::custom)?;
                map.serialize_entry("type", &Tag::RequestPrompt)?;
                map.serialize_entry("content", content)?;
                if let Item::RequestPrompt {
                    references: Some(r),
                    ..
                } = self.0
                {
                    r.validate_projection(message).map_err(S::Error::custom)?;
                    if !r.attachments().is_empty() {
                        map.serialize_entry("references", r.attachments())?;
                    }
                    if !r.selections().files().is_empty() {
                        map.serialize_entry("file_selections", r.selections().files())?;
                    }
                    if !r.selections().conversations().is_empty() {
                        map.serialize_entry(
                            "conversation_selections",
                            r.selections().conversations(),
                        )?;
                    }
                    if let Some(excerpt) = r.quoted_excerpt() {
                        map.serialize_entry("quoted_excerpt", excerpt)?;
                    }
                }
            }
            Item::RequestDirective(d) => {
                d.validate().map_err(S::Error::custom)?;
                match d.kind {
                    RequestDirectiveKind::Boundary => {
                        map.serialize_entry("type", &Tag::Boundary)?
                    }
                    RequestDirectiveKind::Correction => {
                        map.serialize_entry("type", &Tag::Correction)?;
                        map.serialize_entry("id", &d.request.id)?;
                    }
                }
            }
            Item::SkillInvocation(v) => {
                map.serialize_entry("type", &Tag::SkillInvocation)?;
                map.serialize_entry("invocation", v)?;
            }
            Item::CommandJobNotice(v) => {
                map.serialize_entry("type", &Tag::CommandJobNotice)?;
                map.serialize_entry("notice", v)?;
            }
            Item::Plan(v) => {
                map.serialize_entry("type", &Tag::Plan)?;
                map.serialize_entry("plan", v)?;
            }
            Item::Ensemble(v) => {
                map.serialize_entry("type", &Tag::Ensemble)?;
                map.serialize_entry("ensemble", v)?;
            }
        }
        if let Some(d) = self.1 {
            map.serialize_entry("contract", &Contract::from(d))?;
        }
        map.end()
    }
}

pub(in crate::transcript) struct Decoded(pub Vec<Item>);
enum Fact {
    Item(Item, Option<RequestDirective>),
    Boundary,
}
impl<'de> Deserialize<'de> for Decoded {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Line;
        impl<'de> Visitor<'de> for Line {
            type Value = Decoded;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("ZT3 commit")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Decoded, A::Error> {
                if !matches!(read_record_type(&mut map)?, Tag::Commit) {
                    return Err(A::Error::custom("expected commit"));
                }
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Body {
                    #[serde(deserialize_with = "read_events")]
                    events: Vec<Item>,
                }
                Ok(Decoded(
                    Body::deserialize(MapAccessDeserializer::new(map))?.events,
                ))
            }
        }
        d.deserialize_map(Line)
    }
}

// Validate completed fields immediately: a missing outer delimiter cannot
// disguise a bad child, empty array or already misplaced boundary as EOF.
fn read_events<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Item>, D::Error> {
    struct Sequence;
    impl<'de> Visitor<'de> for Sequence {
        type Value = Vec<Item>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("nonempty ZT3 events")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Vec<Item>, A::Error> {
            let mut items = Vec::new();
            let mut pending = None;
            while let Some(event) = seq.next_element::<Fact>()? {
                match event {
                    Fact::Boundary => items.push(Item::RequestDirective(Box::new(
                        pending
                            .take()
                            .ok_or_else(|| A::Error::custom("unowned boundary"))?,
                    ))),
                    Fact::Item(item, contract) => {
                        if pending.is_some() && !matches!(item, Item::ToolDeclarations(_)) {
                            return Err(A::Error::custom("misplaced boundary"));
                        }
                        if let Some(d) = contract {
                            if !crate::request_replay::is_request_owner(&item) {
                                return Err(A::Error::custom("invalid contract owner"));
                            }
                            pending = Some(d);
                        }
                        items.push(item);
                    }
                }
            }
            if items.is_empty() {
                return Err(A::Error::custom("empty commit"));
            }
            if pending.is_some() {
                return Err(A::Error::custom("missing request boundary"));
            }
            Ok(items)
        }
    }
    d.deserialize_seq(Sequence)
}
impl<'de> Deserialize<'de> for Fact {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct EventVisitor;
        impl<'de> Visitor<'de> for EventVisitor {
            type Value = Fact;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("typed ZT3 event")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fact, A::Error> {
                let tag = read_record_type(&mut map)?;
                macro_rules! owner {
                    ($key:ident: $ty:ty, $variant:ident $(, $read:literal)?) => {{
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Fields {
                            $(#[serde(deserialize_with = $read)])?
                            $key: $ty,
                            #[serde(default, deserialize_with = "contract")]
                            contract: Option<RequestDirective>,
                        }
                        let fields = Fields::deserialize(MapAccessDeserializer::new(map))?;
                        Fact::Item(Item::$variant(fields.$key), fields.contract)
                    }};
                }
                macro_rules! field {
                    ($key:ident: $ty:ty $(, $decode:literal)?) => {{
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Fields {
                            $(#[serde(deserialize_with = $decode)])?
                            $key: $ty,
                        }
                        Fields::deserialize(MapAccessDeserializer::new(map))?.$key
                    }};
                }
                Ok(match tag {
                    Tag::Boundary => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Empty {}
                        Empty::deserialize(MapAccessDeserializer::new(map))?;
                        Fact::Boundary
                    }
                    Tag::Correction => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Correction {
                            id: String,
                        }
                        let id = Correction::deserialize(MapAccessDeserializer::new(map))?.id;
                        let d = RequestDirective::correction(RequestMetadata {
                            version: 1,
                            id,
                            behavior: RequestBehavior::Orchestrate,
                        });
                        d.validate().map_err(A::Error::custom)?;
                        Fact::Item(Item::RequestDirective(Box::new(d)), None)
                    }
                    Tag::RequestPrompt => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Prompt {
                            content: Vec<UserContent>,
                            #[serde(default, deserialize_with = "contract")]
                            contract: Option<RequestDirective>,
                            #[serde(default)]
                            references: Vec<zevria_foundation::SideChatReferenceAttachment>,
                            #[serde(default)]
                            file_selections: zevria_foundation::FileSelections,
                            #[serde(default)]
                            conversation_selections: Vec<zevria_foundation::ConversationSelection>,
                            quoted_excerpt: Option<String>,
                        }
                        let p = Prompt::deserialize(MapAccessDeserializer::new(map))?;
                        let message = Message::User { content: p.content };
                        crate::UserPrompt::from_message(&message).map_err(A::Error::custom)?;
                        let mut selections =
                            zevria_foundation::PromptSelections::from(p.file_selections);
                        for item in p.conversation_selections {
                            selections
                                .push_conversation(item)
                                .map_err(A::Error::custom)?;
                        }
                        let references = crate::ReferencedPrompt::from_validated(
                            &message,
                            p.references,
                            p.quoted_excerpt,
                            selections,
                        )
                        .map_err(A::Error::custom)?;
                        if let Some(d) = p.contract {
                            Fact::Item(
                                Item::RequestPrompt {
                                    message,
                                    request: d.request.clone(),
                                    references,
                                },
                                Some(d),
                            )
                        } else {
                            if references.is_some() {
                                return Err(A::Error::custom("unowned prompt references"));
                            }
                            Fact::Item(Item::Message(message), None)
                        }
                    }
                    Tag::SkillInvocation => {
                        owner!(invocation:Box<crate::skill::SkillInvocation>,SkillInvocation)
                    }
                    Tag::CommandJobNotice => {
                        owner!(notice:Box<zevria_foundation::CommandJobNotice>,CommandJobNotice)
                    }
                    Tag::Plan => owner!(plan:Box<crate::PlanRecord>,Plan),
                    Tag::Ensemble => {
                        owner!(ensemble:Box<crate::EnsembleRecord>,Ensemble,"read_ensemble")
                    }
                    Tag::Commit => return Err(A::Error::custom("nested commit")),
                    Tag::SessionModels => {
                        Fact::Item(Item::SessionModels(field!(models:Box<SessionModels>)), None)
                    }
                    Tag::SessionMode => {
                        Fact::Item(Item::SessionMode(field!(selected:crate::SessionMode)), None)
                    }
                    Tag::Message => {
                        let message = Message::deserialize(MapAccessDeserializer::new(map))?;
                        if !matches!(message, Message::Assistant(_)) {
                            return Err(A::Error::custom("expected assistant message"));
                        }
                        Fact::Item(Item::Message(message), None)
                    }
                    Tag::ProviderMessage => Fact::Item(field!(replay:Item,"read_replay"), None),
                    Tag::ToolResults => {
                        let results = ToolResults::new(
                            field!(results:Vec<ResultEntry>)
                                .into_iter()
                                .map(ResultEntry::into_entry)
                                .collect::<Result<_, _>>()
                                .map_err(A::Error::custom)?,
                        );
                        results.validate().map_err(A::Error::custom)?;
                        Fact::Item(Item::ToolResults(results), None)
                    }
                    Tag::Directive => Fact::Item(
                        Item::Directive(
                            field!(directive:Box<crate::DirectiveContent>,"read_directive"),
                        ),
                        None,
                    ),
                    Tag::ToolDeclarations => Fact::Item(
                        Item::ToolDeclarations(field!(declarations:Box<ToolDeclarationRecord>)),
                        None,
                    ),
                    Tag::Compaction => Fact::Item(
                        Item::Compaction(field!(checkpoint:Box<CompactionCheckpoint>)),
                        None,
                    ),
                    Tag::IncompleteResponse => Fact::Item(
                        Item::IncompleteResponse(
                            field!(attempt:Box<crate::IncompleteResponse>,"read_incomplete_response"),
                        ),
                        None,
                    ),
                    Tag::CompactionError => Fact::Item(
                        Item::CompactionError {
                            error: field!(error:String),
                        },
                        None,
                    ),
                    Tag::Error => Fact::Item(
                        Item::Error {
                            error: field!(error:String),
                        },
                        None,
                    ),
                })
            }
        }
        d.deserialize_map(EventVisitor)
    }
}
fn contract<'de, D: Deserializer<'de>>(d: D) -> Result<Option<RequestDirective>, D::Error> {
    Contract::deserialize(d)?
        .directive()
        .map(Some)
        .map_err(D::Error::custom)
}

fn read_replay<'de, D: Deserializer<'de>>(d: D) -> Result<Item, D::Error> {
    Item::provider_message(ProviderReplay::deserialize(d)?).map_err(D::Error::custom)
}
fn read_directive<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Box<crate::DirectiveContent>, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DirectiveRecord {
        version: u32,
        payload: crate::DirectivePayload,
    }
    let DirectiveRecord { version, payload } = DirectiveRecord::deserialize(deserializer)?;
    if version != zevria_instructions::directive::INSTRUCTION_VERSION {
        return Err(D::Error::custom(
            "unsupported directive version; start a fresh session",
        ));
    }
    crate::DirectiveContent::new(payload)
        .map(Box::new)
        .map_err(D::Error::custom)
}

pub(super) fn read_ensemble<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Box<EnsembleRecord>, D::Error> {
    let record = Box::<EnsembleRecord>::deserialize(deserializer)?;
    if matches!(record.as_ref(), EnsembleRecord::ReviewStarted { version, .. } if *version != zevria_workflow::ENSEMBLE_REVIEW_VERSION)
    {
        return Err(D::Error::custom(
            "unsupported ensemble review version; expected v1",
        ));
    }
    Ok(record)
}

fn read_incomplete_response<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Box<crate::IncompleteResponse>, D::Error> {
    let record = Box::<crate::IncompleteResponse>::deserialize(deserializer)?;
    record.validate().map_err(D::Error::custom)?;
    Ok(record)
}

use zevria_foundation::{
    ToolCallOutcome, ToolResultDetail, ToolResultMetadata,
    message::{CallId, ToolName, ToolResult, ToolResultContent},
};
use zevria_instructions::{SkillApplication, SkillToolApplication};

struct ResultEntries<'a>(&'a ToolResults);
impl Serialize for ResultEntries<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Entry<'a> {
            call: &'a CallId,
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            unaliased: bool,
            name: &'a ToolName,
            content: &'a [ToolResultContent],
            outcome: ToolCallOutcome,
            #[serde(skip_serializing_if = "Option::is_none")]
            diagnostic: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            detail: Option<&'a ToolResultDetail>,
            #[serde(skip_serializing_if = "Option::is_none")]
            skill: Option<&'a SkillApplication>,
        }
        s.collect_seq(self.0.entries().iter().map(|e| Entry {
            call: &e.result.call,
            unaliased: e.result.call.provider().is_some() && e.metadata.call_id.is_none(),
            name: &e.result.name,
            content: &e.result.content,
            outcome: e.metadata.outcome,
            diagnostic: e.metadata.diagnostic.as_deref(),
            detail: e.metadata.detail.as_ref(),
            skill: e.skill.as_ref().map(|s| &s.application),
        }))
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultEntry {
    call: CallId,
    #[serde(default)]
    unaliased: bool,
    name: ToolName,
    content: Vec<ToolResultContent>,
    outcome: ToolCallOutcome,
    diagnostic: Option<String>,
    detail: Option<ToolResultDetail>,
    skill: Option<SkillApplication>,
}
impl ResultEntry {
    fn into_entry(self) -> Result<ToolResultEntry, &'static str> {
        if self.unaliased && self.call.provider().is_none() {
            return Err("invalid local alias");
        }
        let id = self.call.wire().into_owned();
        let call_id = self
            .call
            .provider()
            .filter(|_| !self.unaliased)
            .map(|id| id.as_str().to_owned());
        Ok(ToolResultEntry {
            skill: self.skill.map(|application| SkillToolApplication {
                call_id: id.clone(),
                application,
            }),
            metadata: ToolResultMetadata {
                id,
                call_id,
                tool_name: self.name.to_string(),
                outcome: self.outcome,
                diagnostic: self.diagnostic,
                detail: self.detail,
            },
            result: ToolResult::for_outcome(self.call, self.name, self.content, self.outcome)
                .into(),
        })
    }
}

/// Inspect individual event payloads in schema tests. This is deliberately
/// unavailable in production. Boundary ownership is tested via full commits.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod fixture_event {
    use super::*;
    use serde_json::{Result, Value};
    use std::borrow::Borrow;
    pub fn to_vec(item: impl Borrow<Item>) -> Result<Vec<u8>> {
        let item = item.borrow();
        let boundary = match item {
            Item::RequestPrompt { request, .. } => {
                Some(RequestDirective::boundary(request.clone()))
            }
            _ => None,
        };
        serde_json::to_vec(&Event(item, boundary.as_ref()))
    }
    pub fn to_string(item: impl Borrow<Item>) -> Result<String> {
        Ok(String::from_utf8(to_vec(item)?).unwrap())
    }
    pub fn to_value(item: impl Borrow<Item>) -> Result<Value> {
        serde_json::from_slice(&to_vec(item)?)
    }
    pub fn from_slice(data: &[u8]) -> Result<Item> {
        match serde_json::from_slice(data)? {
            Fact::Item(item, _) => Ok(item),
            Fact::Boundary => Err(serde::de::Error::custom("boundary requires its commit")),
        }
    }
    pub fn from_str(data: &str) -> Result<Item> {
        from_slice(data.as_bytes())
    }
    pub fn from_value(value: Value) -> Result<Item> {
        from_slice(&serde_json::to_vec(&value)?)
    }
}
