use axum::http::StatusCode;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum QueueTarget {
    Run {
        run_id: String,
        resource_id: Option<String>,
        thread_id: Option<String>,
    },
    Thread {
        resource_id: String,
        thread_id: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ActiveOptions {
    pub(super) behavior: Option<ActiveBehavior>,
    pub(super) attributes: Option<BTreeMap<String, Value>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ActiveBehavior {
    Deliver,
    Persist,
    Discard,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct IdleOptions {
    pub(super) behavior: Option<IdleBehavior>,
    pub(super) stream_options: Option<Value>,
    pub(super) attributes: Option<BTreeMap<String, Value>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IdleBehavior {
    Wake,
    Persist,
    Discard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SignalType {
    User,
    State,
    Reactive,
    Notification,
}

impl SignalType {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::State => "state",
            Self::Reactive => "reactive",
            Self::Notification => "notification",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ClientSignalMetadata {
    pub(super) id: Option<String>,
    pub(super) created_at: Option<String>,
    pub(super) accepted_at: Option<String>,
    pub(super) signal_type: SignalType,
    pub(super) cache_key: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) value: Option<Value>,
    pub(super) delta: Option<Value>,
    pub(super) tag_name: String,
    pub(super) contents: SignalContents,
    pub(super) attributes: Option<BTreeMap<String, Value>>,
    pub(super) metadata: Option<Value>,
    pub(super) provider_options: Option<Value>,
    pub(super) transient: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum SignalContents {
    Text(String),
    Parts(Vec<SignalPart>),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum SignalPart {
    Text {
        text: String,
        provider_options: Option<Value>,
    },
    File {
        data: String,
        media_type: String,
        filename: Option<String>,
        provider_options: Option<Value>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ClientMessage {
    pub(super) contents: SignalContents,
    pub(super) attributes: Option<BTreeMap<String, Value>>,
    pub(super) metadata: Option<Value>,
    pub(super) provider_options: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "moved once per call; boxing would add an allocation"
)]
pub(super) enum QueuedPayload {
    Signal(ClientSignalMetadata),
    Message(ClientMessage),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ModelMessage {
    pub(super) role: &'static str,
    pub(super) content: Value,
    pub(super) provider_options: Option<Value>,
}

impl ModelMessage {
    pub(super) fn to_value(&self) -> Value {
        let mut message = Map::new();
        message.insert("role".to_owned(), Value::String(self.role.to_owned()));
        message.insert("content".to_owned(), self.content.clone());
        if let Some(options) = &self.provider_options {
            message.insert("providerOptions".to_owned(), options.clone());
        }
        Value::Object(message)
    }
}

impl ClientSignalMetadata {
    pub(super) fn to_value(&self) -> Value {
        let mut signal = Map::new();
        if let Some(id) = &self.id {
            signal.insert("id".to_owned(), json!(id));
        }
        if let Some(created_at) = &self.created_at {
            signal.insert("createdAt".to_owned(), json!(created_at));
        }
        if let Some(accepted_at) = &self.accepted_at {
            signal.insert("acceptedAt".to_owned(), json!(accepted_at));
        }
        signal.insert("type".to_owned(), json!(self.signal_type.as_str()));
        if let Some(cache_key) = &self.cache_key {
            signal.insert("cacheKey".to_owned(), json!(cache_key));
        }
        if let Some(mode) = &self.mode {
            signal.insert("mode".to_owned(), json!(mode));
        }
        if let Some(value) = &self.value {
            signal.insert("value".to_owned(), value.clone());
        }
        if let Some(delta) = &self.delta {
            signal.insert("delta".to_owned(), delta.clone());
        }
        signal.insert("tagName".to_owned(), json!(self.tag_name));
        signal.insert("contents".to_owned(), contents_value(&self.contents));
        if let Some(attributes) = &self.attributes {
            signal.insert("attributes".to_owned(), attributes_value(attributes));
        }
        if let Some(metadata) = &self.metadata {
            signal.insert("metadata".to_owned(), metadata.clone());
        }
        if let Some(options) = &self.provider_options {
            signal.insert("providerOptions".to_owned(), options.clone());
        }
        if self.transient {
            signal.insert("transient".to_owned(), json!(true));
        }
        Value::Object(signal)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct QueuedInput {
    pub(super) target: QueueTarget,
    pub(super) if_active: Option<ActiveOptions>,
    pub(super) if_idle: Option<IdleOptions>,
    pub(super) payload: QueuedPayload,
    pub(super) model_messages: Vec<ModelMessage>,
}

impl QueuedInput {
    pub(super) fn select_active_attributes(&mut self) -> Result<(), (StatusCode, Value)> {
        let attributes = self
            .if_active
            .as_mut()
            .and_then(|active| active.attributes.take());
        if attributes.is_some()
            || self
                .if_idle
                .as_ref()
                .is_some_and(|idle| idle.attributes.is_some())
        {
            self.model_messages[0] = payload_model_message(&self.payload, attributes.as_ref())?;
        }
        self.if_idle = Some(IdleOptions {
            behavior: None,
            attributes,
            stream_options: None,
        });
        Ok(())
    }

    pub(super) fn into_execution(self) -> (QueueTarget, Value, Value) {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let Self {
            target,
            if_idle,
            payload,
            model_messages,
            ..
        } = self;
        let provider_messages = model_messages
            .iter()
            .map(ModelMessage::to_value)
            .collect::<Vec<_>>();
        let mut signal = match payload {
            QueuedPayload::Signal(signal) => {
                let mut value = signal.to_value();
                if value.get("id").is_none() {
                    value["id"] = json!(uuid::Uuid::new_v4().to_string());
                }
                if value.get("createdAt").is_none() {
                    value["createdAt"] = json!(now);
                }
                value
            }
            QueuedPayload::Message(message) => {
                let mut value = json!({
                    "id": uuid::Uuid::new_v4().to_string(),
                    "type": "user",
                    "tagName": "user",
                    "contents": contents_value(&message.contents),
                    "createdAt": now
                });
                if let Some(attributes) = message.attributes {
                    value["attributes"] = attributes_value(&attributes);
                }
                if let Some(metadata) = message.metadata {
                    value["metadata"] = metadata;
                }
                if let Some(options) = message.provider_options {
                    value["providerOptions"] = options;
                }
                value
            }
        };
        signal["acceptedAt"] = json!(now);
        if let Some(attributes) = if_idle.as_ref().and_then(|idle| idle.attributes.as_ref()) {
            let merged = signal
                .get("attributes")
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(|current| current.iter())
                .map(|(key, value)| (key.clone(), value.clone()))
                .chain(
                    attributes
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone())),
                )
                .collect::<Map<String, Value>>();
            signal["attributes"] = Value::Object(merged);
        }
        let mut stream_options = if_idle
            .and_then(|idle| idle.stream_options)
            .unwrap_or_else(|| json!({}));
        if !stream_options.is_object() {
            stream_options = json!({});
        }
        stream_options["messages"] = Value::Array(provider_messages);
        (target, stream_options, signal)
    }
}

pub(super) fn parse(
    body: Option<Value>,
    is_signal: bool,
) -> Result<QueuedInput, (StatusCode, Value)> {
    let Some(mut body) = body else {
        return Err(invalid("body", "Required"));
    };
    let Some(record) = body.as_object_mut() else {
        return Err(invalid("body", "Expected object"));
    };
    let target = parse_target(record)?;
    if record.get("ifActive").is_some_and(Value::is_null) {
        return Err(invalid("ifActive", "Expected object"));
    }
    if record.get("ifIdle").is_some_and(Value::is_null) {
        return Err(invalid("ifIdle", "Expected object"));
    }
    let if_active = record.get("ifActive").map(parse_active).transpose()?;
    let if_idle = record.get("ifIdle").map(parse_idle).transpose()?;
    let payload_key = if is_signal { "signal" } else { "message" };
    let payload_value = record
        .get_mut(payload_key)
        .ok_or_else(|| invalid(payload_key, "Required"))?;
    let payload = if is_signal {
        QueuedPayload::Signal(parse_signal(payload_value)?)
    } else {
        QueuedPayload::Message(parse_message(payload_value)?)
    };
    let model_message = payload_model_message(
        &payload,
        if_idle.as_ref().and_then(|idle| idle.attributes.as_ref()),
    )?;
    Ok(QueuedInput {
        target,
        if_active,
        if_idle,
        payload,
        model_messages: vec![model_message],
    })
}

fn parse_target(record: &Map<String, Value>) -> Result<QueueTarget, (StatusCode, Value)> {
    if let Some(run_id) = record.get("runId").filter(|value| !value.is_null()) {
        let run_id = run_id
            .as_str()
            .ok_or_else(|| invalid("runId", "Expected string"))?;
        if record.contains_key("ifIdle") {
            return Err(invalid("ifIdle", "Expected undefined for a run target"));
        }
        return Ok(QueueTarget::Run {
            run_id: run_id.to_owned(),
            resource_id: optional_string(record, "resourceId")?,
            thread_id: optional_string(record, "threadId")?,
        });
    }
    if record.contains_key("runId") {
        return Err(invalid("runId", "Expected undefined for a thread target"));
    }
    let resource_id = required_string(record, "resourceId")?;
    let thread_id = required_string(record, "threadId")?;
    Ok(QueueTarget::Thread {
        resource_id,
        thread_id,
    })
}

fn parse_active(value: &Value) -> Result<ActiveOptions, (StatusCode, Value)> {
    let record = value
        .as_object()
        .ok_or_else(|| invalid("ifActive", "Expected object"))?;
    let behavior = record
        .get("behavior")
        .filter(|value| !value.is_null())
        .map(|value| match value.as_str() {
            Some("deliver") => Ok(ActiveBehavior::Deliver),
            Some("persist") => Ok(ActiveBehavior::Persist),
            Some("discard") => Ok(ActiveBehavior::Discard),
            _ => Err(invalid("ifActive.behavior", "Invalid enum value")),
        })
        .transpose()?;
    Ok(ActiveOptions {
        behavior,
        attributes: optional_attributes(record, "ifActive.attributes")?,
    })
}

fn parse_idle(value: &Value) -> Result<IdleOptions, (StatusCode, Value)> {
    let record = value
        .as_object()
        .ok_or_else(|| invalid("ifIdle", "Expected object"))?;
    let behavior = record
        .get("behavior")
        .filter(|value| !value.is_null())
        .map(|value| match value.as_str() {
            Some("wake") => Ok(IdleBehavior::Wake),
            Some("persist") => Ok(IdleBehavior::Persist),
            Some("discard") => Ok(IdleBehavior::Discard),
            _ => Err(invalid("ifIdle.behavior", "Invalid enum value")),
        })
        .transpose()?;
    let mut stream_options = record
        .get("streamOptions")
        .filter(|value| !value.is_null())
        .cloned();
    if let Some(options) = stream_options.as_mut() {
        let options = options
            .as_object_mut()
            .ok_or_else(|| invalid("ifIdle.streamOptions", "Expected object"))?;
        if let Some(context) = options.get_mut("context") {
            if !context.is_array() {
                return Err(invalid("ifIdle.streamOptions.context", "Expected array"));
            }
            strip_authored_marks(context);
        }
        if let Some(versions) = options.get("versions")
            && !versions.is_object()
        {
            return Err(invalid("ifIdle.streamOptions.versions", "Expected object"));
        }
    }
    Ok(IdleOptions {
        behavior,
        stream_options,
        attributes: optional_attributes(record, "ifIdle.attributes")?,
    })
}

fn parse_signal(value: &Value) -> Result<ClientSignalMetadata, (StatusCode, Value)> {
    let record = value
        .as_object()
        .ok_or_else(|| invalid("signal", "Expected object"))?;
    let raw_type = required_string_field(record, "type", "signal.type")?;
    let input_type = match raw_type.as_str() {
        "user" | "user-message" => SignalType::User,
        "state" => SignalType::State,
        "reactive" | "system-reminder" => SignalType::Reactive,
        "notification" => SignalType::Notification,
        _ => return Err(invalid("signal.type", "Invalid enum value")),
    };
    let transient = match record.get("transient") {
        None => false,
        Some(_) if input_type == SignalType::State => {
            return Err(invalid(
                "signal.transient",
                "Expected undefined for state signals",
            ));
        }
        Some(value) => value
            .as_bool()
            .ok_or_else(|| invalid("signal.transient", "Expected boolean"))?,
    };
    if input_type == SignalType::State
        && record
            .get("mode")
            .filter(|mode| !mode.is_null())
            .is_some_and(|mode| !matches!(mode.as_str(), Some("snapshot" | "delta")))
    {
        return Err(invalid("signal.mode", "Invalid enum value"));
    }

    let tag_name = optional_string_field(record, "tagName", "signal.tagName")?.unwrap_or_else(
        || match raw_type.as_str() {
            "user-message" => "user".to_owned(),
            "reactive" | "system-reminder" => "system-reminder".to_owned(),
            "notification" => "notification".to_owned(),
            _ => input_type.as_str().to_owned(),
        },
    );
    validate_xml_name(&tag_name, "signal.tagName")?;
    let attributes = optional_attributes(record, "signal.attributes")?;
    if let Some(attributes) = &attributes {
        for name in attributes.keys() {
            validate_xml_name(name, "signal.attributes")?;
        }
    }
    if input_type == SignalType::State {
        if !record.get("id").is_some_and(Value::is_string)
            || !record.get("cacheKey").is_some_and(Value::is_string)
        {
            return Err(invalid("signal", "State signals require id and cacheKey"));
        }
        if record.contains_key("transient") {
            return Err(invalid(
                "signal.transient",
                "Expected undefined for state signals",
            ));
        }
    }
    let mut metadata = optional_json_record(record, "metadata", "signal.metadata")?;
    strip_metadata_mark(&mut metadata);
    Ok(ClientSignalMetadata {
        id: optional_string(record, "id")?,
        created_at: optional_string(record, "createdAt")?,
        signal_type: input_type,
        accepted_at: None,
        cache_key: optional_string_field(record, "cacheKey", "signal.cacheKey")?,
        mode: optional_string_field(record, "mode", "signal.mode")?,
        value: record.get("value").cloned(),
        delta: record.get("delta").cloned(),
        tag_name,
        contents: parse_contents(record.get("contents"), "signal.contents")?,
        attributes,
        metadata,
        provider_options: optional_provider_options(
            record,
            "providerOptions",
            "signal.providerOptions",
        )?,
        transient,
    })
}

fn parse_message(value: &Value) -> Result<ClientMessage, (StatusCode, Value)> {
    let (contents, attributes, mut metadata, provider_options) =
        if let Some(record) = value.as_object() {
            if record.contains_key("author") {
                return Err(invalid(
                    "message.author",
                    "Message author is server-authored",
                ));
            }
            (
                parse_contents(record.get("contents"), "message.contents")?,
                optional_attributes(record, "message.attributes")?,
                optional_json_record(record, "metadata", "message.metadata")?,
                optional_provider_options(record, "providerOptions", "message.providerOptions")?,
            )
        } else {
            (parse_contents(Some(value), "message")?, None, None, None)
        };
    strip_metadata_mark(&mut metadata);
    if let Some(attributes) = &attributes {
        for name in attributes.keys() {
            validate_xml_name(name, "message.attributes")?;
        }
    }
    Ok(ClientMessage {
        contents,
        attributes,
        metadata,
        provider_options,
    })
}

fn parse_contents(
    value: Option<&Value>,
    field: &str,
) -> Result<SignalContents, (StatusCode, Value)> {
    match value {
        Some(Value::String(text)) => Ok(SignalContents::Text(text.clone())),
        Some(Value::Array(parts)) => parts
            .iter()
            .enumerate()
            .map(|(index, part)| parse_part(part, &format!("{field}[{index}]")))
            .collect::<Result<Vec<_>, _>>()
            .map(SignalContents::Parts),
        Some(_) => Err(invalid(field, "Expected string or array")),
        None => Err(invalid(field, "Required")),
    }
}

fn parse_part(value: &Value, field: &str) -> Result<SignalPart, (StatusCode, Value)> {
    let record = value
        .as_object()
        .ok_or_else(|| invalid(field, "Expected object"))?;
    let kind = required_string_field(record, "type", &format!("{field}.type"))?;
    let provider_options = optional_provider_options(
        record,
        "providerOptions",
        &format!("{field}.providerOptions"),
    )?;
    match kind.as_str() {
        "text" => Ok(SignalPart::Text {
            text: required_string_field(record, "text", &format!("{field}.text"))?,
            provider_options,
        }),
        "file" => Ok(SignalPart::File {
            data: required_string_field(record, "data", &format!("{field}.data"))?,
            media_type: required_string_field(record, "mediaType", &format!("{field}.mediaType"))?,
            filename: optional_string_field(record, "filename", &format!("{field}.filename"))?,
            provider_options,
        }),
        _ => Err(invalid(&format!("{field}.type"), "Invalid enum value")),
    }
}

fn model_message(
    signal_type: SignalType,
    tag_name: &str,
    attributes: Option<&BTreeMap<String, Value>>,
    contents: &SignalContents,
    provider_options: Option<&Value>,
) -> Result<ModelMessage, (StatusCode, Value)> {
    let parts = content_parts(contents);
    let has_attributes =
        attributes.is_some_and(|attributes| attributes.values().any(|value| !value.is_null()));
    let has_part_options = parts.iter().any(|part| match part {
        SignalPart::Text {
            provider_options, ..
        }
        | SignalPart::File {
            provider_options, ..
        } => provider_options.is_some(),
    });
    let content = if signal_type == SignalType::User && !has_attributes {
        if let [
            SignalPart::Text {
                text,
                provider_options: None,
            },
        ] = parts.as_slice()
        {
            json!(text)
        } else {
            parts_value(&parts)
        }
    } else if parts.iter().all(|part| {
        matches!(
            part,
            SignalPart::Text {
                provider_options: None,
                ..
            }
        )
    }) && !has_part_options
    {
        let joined = parts
            .iter()
            .filter_map(|part| match part {
                SignalPart::Text { text, .. } => Some(text.as_str()),
                SignalPart::File { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        json!(signal_markup(
            signal_type,
            tag_name,
            attributes,
            &joined,
            true
        )?)
    } else {
        let mut projected = parts;
        if let Some(index) = projected
            .iter()
            .position(|part| matches!(part, SignalPart::Text { .. }))
        {
            if let SignalPart::Text { text, .. } = &mut projected[index] {
                *text = signal_markup(signal_type, tag_name, attributes, text, false)?;
            }
        } else {
            projected.insert(
                0,
                SignalPart::Text {
                    text: signal_markup(signal_type, tag_name, attributes, "", true)?,
                    provider_options: None,
                },
            );
        }
        parts_value(&projected)
    };
    Ok(ModelMessage {
        role: "user",
        content,
        provider_options: provider_options.cloned(),
    })
}

fn payload_model_message(
    payload: &QueuedPayload,
    delivery_attributes: Option<&BTreeMap<String, Value>>,
) -> Result<ModelMessage, (StatusCode, Value)> {
    match payload {
        QueuedPayload::Signal(signal) => {
            let merged = delivery_attributes
                .map(|attributes| merged_attributes(signal.attributes.as_ref(), attributes));
            model_message(
                signal.signal_type,
                &signal.tag_name,
                merged.as_ref().or(signal.attributes.as_ref()),
                &signal.contents,
                signal.provider_options.as_ref(),
            )
        }
        QueuedPayload::Message(message) => {
            let merged = delivery_attributes
                .map(|attributes| merged_attributes(message.attributes.as_ref(), attributes));
            model_message(
                SignalType::User,
                "user",
                merged.as_ref().or(message.attributes.as_ref()),
                &message.contents,
                message.provider_options.as_ref(),
            )
        }
    }
}

fn merged_attributes(
    original: Option<&BTreeMap<String, Value>>,
    delivery: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    original
        .into_iter()
        .flat_map(|attributes| attributes.iter())
        .map(|(key, value)| (key.clone(), value.clone()))
        .chain(
            delivery
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        )
        .collect()
}

fn content_parts(contents: &SignalContents) -> Vec<SignalPart> {
    match contents {
        SignalContents::Text(text) => vec![SignalPart::Text {
            text: text.clone(),
            provider_options: None,
        }],
        SignalContents::Parts(parts) => parts.clone(),
    }
}

fn parts_value(parts: &[SignalPart]) -> Value {
    Value::Array(
        parts
            .iter()
            .map(|part| match part {
                SignalPart::Text {
                    text,
                    provider_options,
                } => {
                    let mut value = json!({"type":"text", "text":text});
                    if let Some(options) = provider_options {
                        value["providerOptions"] = options.clone();
                    }
                    value
                }
                SignalPart::File {
                    data,
                    media_type,
                    filename,
                    provider_options,
                } => {
                    let mut value = json!({"type":"file", "data":data, "mediaType":media_type});
                    if let Some(filename) = filename {
                        value["filename"] = json!(filename);
                    }
                    if let Some(options) = provider_options {
                        value["providerOptions"] = options.clone();
                    }
                    value
                }
            })
            .collect(),
    )
}

fn signal_markup(
    _signal_type: SignalType,
    tag_name: &str,
    attributes: Option<&BTreeMap<String, Value>>,
    contents: &str,
    _empty_as_marker: bool,
) -> Result<String, (StatusCode, Value)> {
    validate_xml_name(tag_name, "signal.tagName")?;
    if let Some(attributes) = attributes {
        for name in attributes.keys() {
            validate_xml_name(name, "signal.attributes")?;
        }
    }
    let signal = json!({
        "tagName": tag_name,
        "attributes": attributes.map(attributes_value).unwrap_or_else(|| json!({})),
        "contents": contents
    });
    crate::units::factory_scarlett_task_state::to_llm_message(&signal)["content"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("signal", "Could not project signal"))
}

fn validate_xml_name(value: &str, field: &str) -> Result<(), (StatusCode, Value)> {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return Err(invalid(field, "Invalid XML name"));
    };
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'))
    {
        return Err(invalid(field, "Invalid XML name"));
    }
    Ok(())
}

fn optional_provider_options(
    record: &Map<String, Value>,
    key: &str,
    field: &str,
) -> Result<Option<Value>, (StatusCode, Value)> {
    let Some(value) = record.get(key) else {
        return Ok(None);
    };
    let providers = value
        .as_object()
        .ok_or_else(|| invalid(field, "Expected record"))?;
    if providers
        .values()
        .any(|provider| !provider.is_object() || invalid_json_value(provider))
    {
        return Err(invalid(field, "Expected provider option records"));
    }
    Ok(Some(value.clone()))
}

fn optional_json_record(
    record: &Map<String, Value>,
    key: &str,
    field: &str,
) -> Result<Option<Value>, (StatusCode, Value)> {
    match record.get(key) {
        None => Ok(None),
        Some(value) if value.is_object() => {
            if invalid_json_value(value) {
                Err(invalid(field, "Expected JSON-compatible record values"))
            } else {
                Ok(Some(value.clone()))
            }
        }
        Some(_) => Err(invalid(field, "Expected record")),
    }
}

fn optional_attributes(
    record: &Map<String, Value>,
    field: &str,
) -> Result<Option<BTreeMap<String, Value>>, (StatusCode, Value)> {
    let Some(value) = record.get("attributes") else {
        return Ok(None);
    };
    let attributes = value
        .as_object()
        .ok_or_else(|| invalid(field, "Expected record"))?;
    let mut parsed = BTreeMap::new();
    for (key, value) in attributes {
        if !(value.is_string() || value.is_number() || value.is_boolean() || value.is_null()) {
            return Err(invalid(field, "Expected primitive attribute value"));
        }
        parsed.insert(key.clone(), value.clone());
    }
    Ok(Some(parsed))
}

fn strip_metadata_mark(metadata: &mut Option<Value>) {
    let Some(Value::Object(record)) = metadata.as_mut() else {
        return;
    };
    strip_metadata_object(record);
    if record.is_empty() {
        *metadata = None;
    }
}

fn strip_authored_marks(value: &mut Value) {
    let Some(messages) = value.as_array_mut() else {
        return;
    };
    for message in messages {
        let Some(record) = message.as_object_mut() else {
            continue;
        };
        if let Some(Value::Object(metadata)) = record.get_mut("metadata") {
            strip_metadata_object(metadata);
            if metadata.is_empty() {
                record.remove("metadata");
            }
        }
        if let Some(Value::Object(content)) = record.get_mut("content")
            && let Some(Value::Object(metadata)) = content.get_mut("metadata")
        {
            strip_metadata_object(metadata);
            if metadata.is_empty() {
                content.remove("metadata");
            }
        }
    }
}

fn strip_metadata_object(metadata: &mut Map<String, Value>) {
    if let Some(Value::Object(scarlett)) = metadata.get_mut("scarlett") {
        scarlett.remove("userTurn");
        if scarlett.is_empty() {
            metadata.remove("scarlett");
        }
    }
}

fn attributes_value(attributes: &BTreeMap<String, Value>) -> Value {
    Value::Object(
        attributes
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

fn contents_value(contents: &SignalContents) -> Value {
    match contents {
        SignalContents::Text(text) => json!(text),
        SignalContents::Parts(parts) if parts.len() == 1 => match &parts[0] {
            SignalPart::Text {
                text,
                provider_options: None,
            } => json!(text),
            _ => parts_value(parts),
        },
        SignalContents::Parts(parts) => parts_value(parts),
    }
}

fn optional_string_field(
    record: &Map<String, Value>,
    key: &str,
    field: &str,
) -> Result<Option<String>, (StatusCode, Value)> {
    match record.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(str::to_owned)
            .map(Some)
            .ok_or_else(|| invalid(field, "Expected string")),
    }
}

fn optional_string(
    record: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, (StatusCode, Value)> {
    optional_string_field(record, key, key)
}

fn required_string_field(
    record: &Map<String, Value>,
    key: &str,
    field: &str,
) -> Result<String, (StatusCode, Value)> {
    record
        .get(key)
        .ok_or_else(|| invalid(field, "Required"))?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid(field, "Expected string"))
}

fn required_string(record: &Map<String, Value>, key: &str) -> Result<String, (StatusCode, Value)> {
    required_string_field(record, key, key)
}

fn invalid_json_value(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
        Value::Array(values) => values.iter().any(invalid_json_value),
        Value::Object(values) => values.values().any(invalid_json_value),
    }
}

fn invalid(field: &str, message: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{"field": field, "message": message}]
        }),
    )
}

#[cfg(test)]
#[path = "factory-agent-queue-input-tests.rs"]
mod tests;
