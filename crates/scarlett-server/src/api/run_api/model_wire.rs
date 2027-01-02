#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use rig_core::completion::{
    CompletionRequest as RigRequest, CompletionResponse, Effort, FinishReason, GenerationOptions,
    Reasoning, ToolDefinition, Usage,
};
use rig_core::message::{
    AssistantContent, AssistantMessage, Audio, AudioMediaType, CallId, DocumentContent,
    DocumentMediaType, DocumentSourceKind, Image, ImageDetail, ImageMediaType, Message, MimeType,
    Opaque, ToolChoice, ToolFunction, ToolName, ToolResult, ToolResultContent, UserContent,
};
use rig_core::streaming::{Item, PartKind, Relayed, StreamEvent};
use serde_json::{Map, Value, json};

use super::models::{
    Completion, CompletionContentPart, CompletionMessage, CompletionRequest,
    CompletionResponseFormat, CompletionRole, CompletionToolChoice, CompletionToolDefinition,
    CompletionToolDefinitionKind, LlmFailure, ReasoningEffort, TokenCounts,
};

pub const OPENAI_RESPONSES: &str = "openai-responses";
pub const ANTHROPIC_MESSAGES: &str = "anthropic-messages";
pub const GOOGLE_GENERATE_CONTENT: &str = "google-generate-content";
pub const CHAT_COMPLETIONS: &str = "openai-chat-completions";

pub fn invalid_request(message: impl Into<String>) -> LlmFailure {
    LlmFailure {
        kind: "invalid_request".to_owned(),
        message: message.into(),
    }
}

pub fn rig_request(request: &CompletionRequest) -> Result<RigRequest, LlmFailure> {
    let document: super::models::CreateCompletionRequest =
        serde_json::from_value(request.document.clone())
            .map_err(|error| invalid_request(format!("invalid completion document: {error}")))?;
    let messages = convert_messages(&document)?;
    let (last, previous) = messages
        .split_last()
        .ok_or_else(|| invalid_request("completion requires at least one message"))?;
    let mut converted = RigRequest::new(last.as_ref().clone()).messages(previous.to_vec());
    apply_generation(&mut converted, &document)?;
    apply_tools(&mut converted, &document)?;
    apply_response_format(&mut converted, request, &document)?;
    apply_provider_options(&mut converted, request, &document)?;
    Ok(converted)
}

fn convert_messages(
    document: &super::models::CreateCompletionRequest,
) -> Result<Vec<Arc<Message>>, LlmFailure> {
    let mut messages = Vec::new();
    if let Some(system) = &document.system {
        messages.push(Arc::new(Message::system(system.clone())));
    }
    let mut calls = BTreeMap::new();
    for message in &document.messages {
        remember_calls(message, &mut calls)?;
        messages.extend(convert_message(message, &calls)?);
    }
    Ok(messages)
}

fn remember_calls(
    message: &CompletionMessage,
    calls: &mut BTreeMap<String, String>,
) -> Result<(), LlmFailure> {
    for part in &message.content {
        if let CompletionContentPart::ToolCall { id, name, .. } = part {
            call_id(id)?;
            calls.insert(id.clone(), name.clone());
        }
    }
    Ok(())
}

fn apply_generation(
    converted: &mut RigRequest,
    document: &super::models::CreateCompletionRequest,
) -> Result<(), LlmFailure> {
    converted.temperature = document.temperature;
    converted.max_tokens = document
        .max_output_tokens
        .map(|limit| {
            u64::try_from(limit)
                .map_err(|_| invalid_request("max_output_tokens must not be negative"))
        })
        .transpose()?;
    converted.options = GenerationOptions::default();
    converted.options.top_p = document.top_p;
    converted.options.stop = document.stop_sequences.clone();
    converted.options.reasoning = document.reasoning_effort.map(reasoning);
    Ok(())
}

fn reasoning(effort: ReasoningEffort) -> Reasoning {
    Reasoning::Effort(match effort {
        ReasoningEffort::Minimal => Effort::Minimal,
        ReasoningEffort::Low => Effort::Low,
        ReasoningEffort::Medium => Effort::Medium,
        ReasoningEffort::High => Effort::High,
        ReasoningEffort::Xhigh => Effort::XHigh,
        ReasoningEffort::Max => Effort::Max,
    })
}

fn apply_tools(
    converted: &mut RigRequest,
    document: &super::models::CreateCompletionRequest,
) -> Result<(), LlmFailure> {
    converted.tools = document
        .tools
        .iter()
        .map(|tool| convert_tool(tool).map(Arc::new))
        .collect::<Result<Vec<_>, _>>()?;
    converted.tool_choice = document
        .tool_choice
        .clone()
        .map(convert_tool_choice)
        .transpose()?;
    Ok(())
}

fn apply_response_format(
    converted: &mut RigRequest,
    request: &CompletionRequest,
    document: &super::models::CreateCompletionRequest,
) -> Result<(), LlmFailure> {
    let schema = match (&request.structured_schema, &document.response_format) {
        (Some(schema), _) => Some(("response".to_owned(), schema.clone())),
        (None, Some(CompletionResponseFormat::JsonSchema { name, schema })) => {
            Some((name.clone(), schema.clone()))
        }
        _ => None,
    };
    if let Some((name, mut schema)) = schema {
        if let Some(object) = schema.as_object_mut() {
            object.insert("title".to_owned(), json!(name));
        }
        converted.output_schema =
            Some(serde_json::from_value(schema).map_err(|error| {
                invalid_request(format!("response schema is invalid: {error}"))
            })?);
    }
    Ok(())
}

fn apply_provider_options(
    converted: &mut RigRequest,
    request: &CompletionRequest,
    document: &super::models::CreateCompletionRequest,
) -> Result<(), LlmFailure> {
    let mut additional = Map::new();
    if let Some(format) = &document.response_format
        && converted.output_schema.is_none()
    {
        let value = match format {
            CompletionResponseFormat::Text => json!({"type": "text"}),
            CompletionResponseFormat::JsonObject => json!({"type": "json_object"}),
            CompletionResponseFormat::JsonSchema { .. } => Value::Null,
        };
        if !value.is_null() {
            additional.insert("response_format".to_owned(), value);
        }
    }
    if let Some(options) = document.provider_options.get(&request.provider) {
        let options = options.as_object().ok_or_else(|| {
            invalid_request(format!(
                "provider_options for '{}' must be an object",
                request.provider
            ))
        })?;
        for (key, value) in options {
            additional
                .entry(key.clone())
                .or_insert_with(|| value.clone());
        }
    }
    if !additional.is_empty() {
        converted.additional_params = Some(Value::Object(additional));
    }
    Ok(())
}

fn convert_message(
    message: &CompletionMessage,
    calls: &BTreeMap<String, String>,
) -> Result<Vec<Arc<Message>>, LlmFailure> {
    if matches!(
        message.role,
        CompletionRole::System | CompletionRole::Developer | CompletionRole::Tool
    ) {
        let converted = match message.role {
            CompletionRole::System | CompletionRole::Developer => system_message(message)?,
            CompletionRole::Tool => user_message(message, calls, true)?,
            _ => return Err(invalid_request("unsupported message role")),
        };
        return Ok(converted.into_iter().map(Arc::new).collect());
    }
    let tool_parts = message
        .content
        .iter()
        .filter(|part| matches!(part, CompletionContentPart::ToolResult { .. }))
        .cloned()
        .collect::<Vec<_>>();
    let other_parts = message
        .content
        .iter()
        .filter(|part| !matches!(part, CompletionContentPart::ToolResult { .. }))
        .cloned()
        .collect::<Vec<_>>();
    let mut converted = Vec::new();
    if !other_parts.is_empty() {
        let mut primary = message.clone();
        primary.content = other_parts;
        let primary = match message.role {
            CompletionRole::Assistant => assistant_message(&primary)?,
            CompletionRole::User => user_message(&primary, calls, false)?,
            _ => return Err(invalid_request("unsupported message role")),
        };
        converted.extend(primary.map(Arc::new));
    }
    for part in tool_parts {
        let tool_message = CompletionMessage {
            role: CompletionRole::Tool,
            content: vec![part],
            name: message.name.clone(),
            tool_call_id: message.tool_call_id.clone(),
        };
        converted.extend(user_message(&tool_message, calls, true)?.map(Arc::new));
    }
    Ok(converted)
}

fn system_message(message: &CompletionMessage) -> Result<Option<Message>, LlmFailure> {
    let mut text = String::new();
    for part in &message.content {
        match part {
            CompletionContentPart::Text { text: value } => text.push_str(value),
            CompletionContentPart::Json { value } => text.push_str(&value.to_string()),
            other => {
                return Err(invalid_request(format!(
                    "content part type '{}' is not valid in a system message",
                    content_kind(other)
                )));
            }
        }
    }
    Ok((!text.is_empty()).then(|| Message::system(text)))
}

fn assistant_message(message: &CompletionMessage) -> Result<Option<Message>, LlmFailure> {
    let content = message
        .content
        .iter()
        .map(convert_assistant_part)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((!content.is_empty()).then(|| Message::Assistant(AssistantMessage::new(content))))
}

fn convert_assistant_part(part: &CompletionContentPart) -> Result<AssistantContent, LlmFailure> {
    match part {
        CompletionContentPart::Text { text } => Ok(AssistantContent::text(text.clone())),
        CompletionContentPart::Json { value } => Ok(AssistantContent::text(value.to_string())),
        CompletionContentPart::Reasoning {
            text,
            signature,
            redacted,
        } => {
            if signature.is_some() {
                return Err(invalid_request(
                    "signed reasoning requires its provider native item and cannot be replayed",
                ));
            }
            let mut value = AssistantContent::reasoning(text.clone());
            if let AssistantContent::Reasoning(reasoning) = &mut value {
                reasoning.redacted = *redacted;
            }
            Ok(value)
        }
        CompletionContentPart::ToolCall { id, name, input } => {
            call_id(id)?;
            Ok(AssistantContent::tool_call(
                id.clone(),
                tool_name(name)?,
                input.clone(),
            ))
        }
        CompletionContentPart::Image { source } => match convert_image(source)? {
            UserContent::Image(image) => Ok(AssistantContent::Image(image)),
            _ => Err(invalid_request("invalid assistant image")),
        },
        CompletionContentPart::Opaque { data, .. } => Ok(AssistantContent::Opaque(Opaque {
            item: data.clone(),
            replay: true,
        })),
        other => Err(invalid_request(format!(
            "content part type '{}' is not valid in an assistant message",
            content_kind(other)
        ))),
    }
}

fn user_message(
    message: &CompletionMessage,
    calls: &BTreeMap<String, String>,
    tool_only: bool,
) -> Result<Option<Message>, LlmFailure> {
    let mut content = Vec::new();
    for part in &message.content {
        match part {
            CompletionContentPart::ToolResult {
                tool_call_id,
                content: parts,
                is_error,
            } => content.push(UserContent::ToolResult(convert_result(
                message,
                calls,
                tool_call_id,
                parts,
                *is_error,
            )?)),
            _ if tool_only => {
                return Err(invalid_request(
                    "tool messages may contain only tool_result content parts",
                ));
            }
            CompletionContentPart::Text { text } => content.push(UserContent::text(text.clone())),
            CompletionContentPart::Json { value } => {
                content.push(UserContent::text(value.to_string()));
            }
            CompletionContentPart::Image { source } => content.push(convert_image(source)?),
            CompletionContentPart::Audio { source } => content.push(convert_audio(source)?),
            CompletionContentPart::Document { source } => content.push(convert_document(source)?),
            other => {
                return Err(invalid_request(format!(
                    "content part type '{}' is not valid in a user message",
                    content_kind(other)
                )));
            }
        }
    }
    Ok((!content.is_empty()).then(|| Message::User { content }))
}

fn convert_result(
    message: &CompletionMessage,
    calls: &BTreeMap<String, String>,
    id: &str,
    parts: &[CompletionContentPart],
    is_error: bool,
) -> Result<ToolResult, LlmFailure> {
    call_id(id)?;
    if message.tool_call_id.as_deref().is_some_and(|message_id| message_id != id)
        || parts.iter().any(|part| {
            matches!(part, CompletionContentPart::ToolResult { tool_call_id, .. } if tool_call_id != id)
        })
    {
        return Err(invalid_request(
            "tool message tool_call_id must match its tool_result tool_call_id",
        ));
    }
    let name = message
        .name
        .as_deref()
        .or_else(|| calls.get(id).map(String::as_str))
        .ok_or_else(|| {
            invalid_request("tool result requires name or a matching prior tool call")
        })?;
    Ok(ToolResult {
        call: CallId::from_wire(id),
        name: tool_name(name)?,
        content: convert_tool_result(parts)?,
        is_error,
    })
}

fn convert_tool_result(
    parts: &[CompletionContentPart],
) -> Result<Vec<ToolResultContent>, LlmFailure> {
    parts
        .iter()
        .map(|part| match part {
            CompletionContentPart::Text { text } => Ok(ToolResultContent::text(text.clone())),
            CompletionContentPart::Json { value } => Ok(ToolResultContent::json(value.clone())),
            CompletionContentPart::Image { source } => match convert_image(source)? {
                UserContent::Image(image) => Ok(ToolResultContent::Image(image)),
                _ => Err(invalid_request("invalid tool result image")),
            },
            other => Err(invalid_request(format!(
                "content part type '{}' is not valid inside a tool result",
                content_kind(other)
            ))),
        })
        .collect()
}

fn content_kind(part: &CompletionContentPart) -> &'static str {
    match part {
        CompletionContentPart::Text { .. } => "text",
        CompletionContentPart::Image { .. } => "image",
        CompletionContentPart::Audio { .. } => "audio",
        CompletionContentPart::Document { .. } => "document",
        CompletionContentPart::Reasoning { .. } => "reasoning",
        CompletionContentPart::ToolCall { .. } => "tool_call",
        CompletionContentPart::ToolResult { .. } => "tool_result",
        CompletionContentPart::Json { .. } => "json",
        CompletionContentPart::Opaque { .. } => "opaque",
        CompletionContentPart::Unknown(_) => "unknown",
    }
}

fn convert_image(source: &Value) -> Result<UserContent, LlmFailure> {
    let (data, media_type, detail) = media_source(source, "image")?;
    let media_type = parse_media_type::<ImageMediaType>(media_type.as_deref(), "image")?;
    let detail = detail
        .as_deref()
        .map(|value| match value {
            "low" => Ok(ImageDetail::Low),
            "high" => Ok(ImageDetail::High),
            "auto" => Ok(ImageDetail::Auto),
            _ => Err(invalid_request(format!("unknown image detail '{value}'"))),
        })
        .transpose()?;
    let source = match data {
        MediaData::Url(url) => DocumentSourceKind::Url(url),
        MediaData::Base64(data) => DocumentSourceKind::Base64(data),
        MediaData::FileId(id) => DocumentSourceKind::FileId(id),
    };
    Ok(UserContent::Image(Image {
        data: source,
        media_type,
        detail,
        native: None,
    }))
}

fn convert_audio(source: &Value) -> Result<UserContent, LlmFailure> {
    let (data, media_type, _) = media_source(source, "audio")?;
    let media_type = parse_media_type::<AudioMediaType>(media_type.as_deref(), "audio")?;
    Ok(match data {
        MediaData::Url(url) => UserContent::audio_url(url, media_type),
        MediaData::Base64(data) => UserContent::audio_base64(data, media_type),
        MediaData::FileId(id) => UserContent::Audio(Audio {
            data: DocumentSourceKind::FileId(id),
            media_type,
        }),
    })
}

fn convert_document(source: &Value) -> Result<UserContent, LlmFailure> {
    let (data, media_type, _) = media_source(source, "document")?;
    let media_type = parse_media_type::<DocumentMediaType>(media_type.as_deref(), "document")?;
    Ok(match data {
        MediaData::Url(url) => UserContent::document_url(url, media_type),
        MediaData::Base64(data) => UserContent::document_base64(data, media_type),
        MediaData::FileId(id) => UserContent::Document(DocumentContent {
            data: DocumentSourceKind::FileId(id).into(),
            media_type,
            additional_params: None,
        }),
    })
}

fn parse_media_type<T: MimeType>(mime: Option<&str>, kind: &str) -> Result<Option<T>, LlmFailure> {
    mime.map(|mime| {
        T::from_mime_type(mime)
            .ok_or_else(|| invalid_request(format!("unknown {kind} media type '{mime}'")))
    })
    .transpose()
}

enum MediaData {
    Url(String),
    Base64(String),
    FileId(String),
}

fn media_source(
    source: &Value,
    kind: &str,
) -> Result<(MediaData, Option<String>, Option<String>), LlmFailure> {
    if let Some(url) = source.as_str() {
        return Ok((MediaData::Url(url.to_owned()), None, None));
    }
    let object = source.as_object().ok_or_else(|| {
        invalid_request(format!("{kind} source must be a URL string or an object"))
    })?;
    let media_type = object
        .get("media_type")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let detail = object
        .get("detail")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(url) = object.get("url").and_then(Value::as_str) {
        return Ok((MediaData::Url(url.to_owned()), media_type, detail));
    }
    if let Some(id) = object.get("file_id").and_then(Value::as_str) {
        return Ok((MediaData::FileId(id.to_owned()), media_type, detail));
    }
    let data = object
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_request(format!("{kind} source requires url, data or file_id")))?;
    Ok((MediaData::Base64(data.to_owned()), media_type, detail))
}

fn convert_tool(tool: &CompletionToolDefinition) -> Result<ToolDefinition, LlmFailure> {
    let schema = match &tool.kind {
        CompletionToolDefinitionKind::Function { input_schema } => input_schema.clone(),
        CompletionToolDefinitionKind::Custom { .. } => {
            return Err(invalid_request("custom tools are not supported"));
        }
    };
    Ok(ToolDefinition::new(
        tool_name(&tool.name)?,
        tool.description.clone(),
        schema,
    ))
}

fn convert_tool_choice(choice: CompletionToolChoice) -> Result<ToolChoice, LlmFailure> {
    Ok(match choice {
        CompletionToolChoice::Auto => ToolChoice::Auto,
        CompletionToolChoice::None => ToolChoice::None,
        CompletionToolChoice::Required => ToolChoice::Required,
        CompletionToolChoice::Tool { name } => ToolChoice::Specific {
            function_names: vec![tool_name(&name)?],
        },
    })
}

fn tool_name(name: &str) -> Result<ToolName, LlmFailure> {
    ToolName::new(name).map_err(|_| invalid_request("tool name must not be empty"))
}

fn call_id(id: &str) -> Result<(), LlmFailure> {
    if id.is_empty() {
        Err(invalid_request("tool call id must not be empty"))
    } else {
        Ok(())
    }
}

pub fn completion(
    provider: &str,
    model: &str,
    reply: &CompletionResponse,
    structured: bool,
) -> Result<Completion, LlmFailure> {
    let output = if structured {
        let text = AssistantContent::concat_text(&reply.choice);
        Some(serde_json::from_str(&text).map_err(|error| {
            invalid_request(format!(
                "structured provider reply was not valid JSON: {error}"
            ))
        })?)
    } else {
        None
    };
    Ok(Completion {
        response: response_value(provider, model, reply),
        output,
    })
}

pub fn response_value(provider: &str, model: &str, reply: &CompletionResponse) -> Value {
    json!({
        "id": reply.response_id(),
        "model": {"provider": provider, "model": model},
        "content": reply.choice.iter().map(content_value).collect::<Vec<_>>(),
        "finish_reason": finish_reason_value(reply.finish_reason()),
        "usage": token_counts(&reply.usage),
    })
}

fn content_value(content: &AssistantContent) -> Value {
    match content {
        AssistantContent::Text(text) => json!({"type": "text", "text": text.text}),
        AssistantContent::ToolCall(call) => json!({
            "type": "tool_call",
            "id": call.id.wire(),
            "name": call.function.name.as_str(),
            "input": tool_input(&call.function),
        }),
        AssistantContent::Reasoning(reasoning) => json!({
            "type": "reasoning",
            "text": reasoning.text,
            "redacted": reasoning.redacted,
        }),
        AssistantContent::Image(image) => json!({
            "type": "image",
            "source": document_source(&image.data),
        }),
        AssistantContent::Opaque(opaque) => json!({
            "type": "opaque",
            "kind": opaque.kind().unwrap_or("unknown"),
            "data": opaque.item,
        }),
        _ => json!({"type": "opaque", "kind": "unknown", "data": Value::Null}),
    }
}

fn tool_input(function: &ToolFunction) -> Value {
    function.invalid_arguments.as_ref().map_or_else(
        || function.arguments_value(),
        |raw| serde_json::from_str(raw).unwrap_or_else(|_| json!({"raw": raw})),
    )
}

fn document_source(source: &DocumentSourceKind) -> Value {
    match source {
        DocumentSourceKind::Url(url) => json!(url),
        DocumentSourceKind::Base64(data) => json!({"data": data}),
        DocumentSourceKind::FileId(id) => json!({"file_id": id}),
        DocumentSourceKind::Raw(bytes) => json!({"bytes": bytes.len()}),
        _ => Value::Null,
    }
}

pub fn token_counts(usage: &Usage) -> TokenCounts {
    let cache_read = usage.cached_input_tokens.unwrap_or(0);
    let cache_write = usage.cache_creation_input_tokens.unwrap_or(0);
    let reasoning = usage.reasoning_tokens.unwrap_or(0);
    TokenCounts {
        input: usage
            .input_tokens
            .unwrap_or(0)
            .saturating_sub(cache_read)
            .saturating_sub(cache_write),
        output: usage.output_tokens.unwrap_or(0).saturating_sub(reasoning),
        reasoning,
        cache_read,
        cache_write,
        long_cache_write: 0,
    }
}

pub fn token_counts_from_value(usage: &Value) -> TokenCounts {
    let counts = scarlett_runtime::providers::chat_usage::chat_token_counts(usage);
    TokenCounts {
        input: counts.input.unwrap_or(0),
        output: counts.output.unwrap_or(0),
        reasoning: counts.reasoning.unwrap_or(0),
        cache_read: counts.cache_read.unwrap_or(0),
        cache_write: counts.cache_write.unwrap_or(0),
        long_cache_write: counts.long_cache_write.unwrap_or(0),
    }
}

pub fn provider_failure(provider: &str, error: &rig_core::ProviderError) -> LlmFailure {
    report_failure(provider, &error.report())
}

pub fn stream_failure(provider: &str, error: &rig_core::ErrorReport) -> LlmFailure {
    report_failure(provider, error)
}

fn report_failure(provider: &str, error: &rig_core::ErrorReport) -> LlmFailure {
    use rig_core::ErrorKind;
    let status = error.http_status;
    let kind = match error.kind {
        ErrorKind::Timeout => "timeout",
        ErrorKind::Http => "network",
        ErrorKind::Request | ErrorKind::Json | ErrorKind::Url => "invalid_request",
        ErrorKind::ProviderResponse
            if status.is_some_and(|status| (400..500).contains(&status)) =>
        {
            "provider_rejected"
        }
        _ => "provider",
    };
    let body = error.provider_response_json().ok().flatten();
    let detail = body
        .as_ref()
        .and_then(provider_message)
        .or_else(|| error.provider_response_body().map(str::to_owned))
        .unwrap_or_else(|| error.message.clone());
    let message = status.map_or_else(
        || format!("model provider '{provider}' failed: {detail}"),
        |status| format!("model provider '{provider}' returned {status}: {detail}"),
    );
    LlmFailure {
        kind: kind.to_owned(),
        message,
    }
}

fn provider_message(body: &Value) -> Option<String> {
    body.get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .or_else(|| body.get("message").and_then(Value::as_str))
        .map(str::to_owned)
}

#[derive(Default)]
pub struct StreamProjection {
    provider: String,
    model: String,
    started: bool,
    ended: bool,
    id: Option<String>,
    parts: BTreeMap<usize, StreamPart>,
    usage: TokenCounts,
    finish_reason: Option<FinishReason>,
}

#[derive(Default)]
struct StreamPart {
    kind: Option<PartKind>,
    name: Option<String>,
    id: Option<String>,
    text: String,
    arguments: String,
    content: Option<AssistantContent>,
}

impl StreamProjection {
    pub fn new(provider: String, model: String) -> Self {
        Self {
            provider,
            model,
            ..Self::default()
        }
    }

    pub fn push(&mut self, relayed: Relayed) -> Vec<Result<Value, LlmFailure>> {
        match relayed {
            Relayed::Origin(origin) => {
                self.id = origin.response_id;
                if self.started {
                    Vec::new()
                } else {
                    vec![Ok(self.started())]
                }
            }
            Relayed::Item(Item::Event(event)) => self.event(event),
            Relayed::Item(Item::Unknown(_)) => Vec::new(),
            Relayed::Usage(usage) => {
                self.usage = token_counts(&usage);
                vec![Ok(json!({"type": "usage", "usage": self.usage}))]
            }
            Relayed::Done(response) => self.done(response),
        }
    }

    fn done(&mut self, response: Arc<CompletionResponse>) -> Vec<Result<Value, LlmFailure>> {
        if self.ended {
            return Vec::new();
        }
        self.ended = true;
        let mut events = Vec::new();
        if !self.started {
            events.push(Ok(self.started()));
        }
        events.push(Ok(json!({
            "type": "ended",
            "response": response_value(&self.provider, &self.model, &response),
        })));
        events
    }

    pub fn finish(&mut self) -> Vec<Result<Value, LlmFailure>> {
        if self.ended {
            return Vec::new();
        }
        self.ended = true;
        let mut events = Vec::new();
        if !self.started {
            events.push(Ok(self.started()));
        }
        let content = self
            .parts
            .values()
            .filter_map(StreamPart::content)
            .collect::<Vec<_>>();
        events.push(Ok(json!({
            "type": "ended",
            "response": {
                "id": self.id,
                "model": {"provider": self.provider, "model": self.model},
                "content": content,
                "finish_reason": finish_reason_value(self.finish_reason.clone()),
                "usage": self.usage,
            }
        })));
        events
    }

    fn started(&mut self) -> Value {
        self.started = true;
        json!({
            "type": "started",
            "id": self.id,
            "model": {"provider": self.provider, "model": self.model},
        })
    }

    fn event(&mut self, event: StreamEvent) -> Vec<Result<Value, LlmFailure>> {
        let mut events = Vec::new();
        if !self.started {
            events.push(Ok(self.started()));
        }
        match event {
            StreamEvent::Start { part, kind, name } => {
                let stored = self.parts.entry(part.index()).or_default();
                stored.kind = Some(kind);
                stored.name = name.map(|name| name.as_str().to_owned());
                if kind == PartKind::ToolCall {
                    events.push(Ok(tool_delta(part.index(), stored, Value::Null)));
                }
            }
            StreamEvent::Text { part, text } => {
                self.parts
                    .entry(part.index())
                    .or_default()
                    .text
                    .push_str(&text);
                if !text.is_empty() {
                    events.push(Ok(json!({"type": "text_delta", "text": text})));
                }
            }
            StreamEvent::Reasoning { part, text } => {
                self.parts
                    .entry(part.index())
                    .or_default()
                    .text
                    .push_str(&text);
                if !text.is_empty() {
                    events.push(Ok(json!({"type": "reasoning_delta", "text": text})));
                }
            }
            StreamEvent::Arguments {
                part,
                json: fragment,
            } => {
                let stored = self.parts.entry(part.index()).or_default();
                stored.arguments.push_str(&fragment);
                events.push(Ok(tool_delta(part.index(), stored, json!(fragment))));
            }
            StreamEvent::End { part, content } => {
                let index = part.index();
                let stored = self.parts.entry(index).or_default();
                if let AssistantContent::ToolCall(call) = &content {
                    stored.id = Some(call.id.wire().into_owned());
                    stored.name = Some(call.function.name.as_str().to_owned());
                    events.push(Ok(tool_delta(index, stored, Value::Null)));
                }
                stored.content = Some(content);
            }
        }
        events
    }
}

fn tool_delta(index: usize, part: &StreamPart, arguments: Value) -> Value {
    json!({
        "type": "tool_call_delta",
        "tool_call": {
            "id": part.id,
            "index": index,
            "name": part.name,
            "arguments": arguments,
        }
    })
}

impl StreamPart {
    fn content(&self) -> Option<Value> {
        self.content
            .as_ref()
            .map(content_value)
            .or_else(|| match self.kind? {
                PartKind::Text if !self.text.is_empty() => {
                    Some(json!({"type": "text", "text": self.text}))
                }
                PartKind::Reasoning if !self.text.is_empty() => {
                    Some(json!({"type": "reasoning", "text": self.text, "redacted": false}))
                }
                PartKind::ToolCall => {
                    let input = serde_json::from_str(&self.arguments)
                        .unwrap_or_else(|_| json!({"raw": self.arguments}));
                    Some(json!({
                        "type": "tool_call",
                        "id": self.id,
                        "name": self.name,
                        "input": input,
                    }))
                }
                _ => None,
            })
    }
}

pub fn finish_reason_value(reason: Option<FinishReason>) -> Value {
    reason.map_or(Value::Null, |reason| {
        serde_json::to_value(reason).unwrap_or(Value::Null)
    })
}

#[cfg(test)]
mod tests {
    use super::super::models::Caller;
    use super::*;
    use rig_core::message::Origin;

    fn request(document: Value) -> CompletionRequest {
        CompletionRequest {
            caller: Caller {
                org_id: "org".to_owned(),
                user_id: "user".to_owned(),
                project_id: "project".to_owned(),
                scope: super::super::super::contract::ProjectScope::new(
                    "org",
                    uuid::Uuid::nil(),
                ),
            },
            provider: "acme".to_owned(),
            model: "acme-large".to_owned(),
            document,
            structured_schema: None,
        }
    }

    fn user(text: &str) -> Value {
        json!({"role": "user", "content": [{"type": "text", "text": text}]})
    }

    #[test]
    fn document_maps_without_an_empty_prompt() {
        let converted = rig_request(&request(json!({
            "system": "Be brief",
            "messages": [user("hi")],
            "max_output_tokens": 32,
            "temperature": 0.2,
            "top_p": 0.8,
            "stop_sequences": ["END"],
            "reasoning_effort": "high",
        })))
        .expect("request maps");
        assert_eq!(converted.chat_history.len(), 2);
        assert!(
            matches!(&*converted.chat_history[1], Message::User { content } if content[0].as_text() == Some("hi"))
        );
        assert_eq!(converted.max_tokens, Some(32));
        assert_eq!(
            converted.options.reasoning,
            Some(Reasoning::Effort(Effort::High))
        );
    }

    #[test]
    fn tool_result_uses_the_matching_prior_call_name() {
        let converted = rig_request(&request(json!({
            "messages": [
                {"role": "assistant", "content": [{"type": "tool_call", "id": "call-1", "name": "lookup", "input": {"q": "rust"}}]},
                {"role": "tool", "tool_call_id": "call-1", "content": [{"type": "tool_result", "tool_call_id": "call-1", "content": [{"type": "text", "text": "found"}]}]}
            ]
        })))
        .expect("request maps");
        assert_eq!(converted.chat_history.len(), 2);
        let Message::User { content } = &*converted.chat_history[1] else {
            panic!("tool result must be a user message");
        };
        let UserContent::ToolResult(result) = &content[0] else {
            panic!("expected tool result");
        };
        assert_eq!(result.name.as_str(), "lookup");
        assert_eq!(result.call.wire(), "call-1");
    }

    #[test]
    fn empty_tool_call_ids_are_rejected() {
        let error = rig_request(&request(json!({
            "messages": [{"role": "assistant", "content": [{"type": "tool_call", "id": "", "name": "lookup", "input": {}}]}]
        })))
        .expect_err("empty IDs must not be replaced with random UUIDs");
        assert_eq!(error.kind, "invalid_request");
    }

    #[test]
    fn fragmented_tool_arguments_keep_their_raw_json_strings() {
        let mut projection = StreamProjection::new("acme".to_owned(), "acme-large".to_owned());
        let mut events = projection.push(Relayed::Item(Item::Event(StreamEvent::Start {
            part: rig_core::streaming::Part::new(0),
            kind: PartKind::ToolCall,
            name: Some(rig_core::message::ToolName::new("lookup").expect("tool name")),
        })));
        for fragment in ["{\"q\":", "\"rust\"}"] {
            events.extend(
                projection.push(Relayed::Item(Item::Event(StreamEvent::Arguments {
                    part: rig_core::streaming::Part::new(0),
                    json: fragment.to_owned(),
                }))),
            );
        }
        events.extend(projection.push(Relayed::Item(Item::Event(StreamEvent::End {
            part: rig_core::streaming::Part::new(0),
            content: AssistantContent::tool_call(
                "call-1",
                rig_core::message::ToolName::new("lookup").expect("tool name"),
                json!({"q": "rust"}),
            ),
        }))));
        let values = events
            .into_iter()
            .map(|event| event.expect("event"))
            .collect::<Vec<_>>();
        let arguments = values
            .iter()
            .filter_map(|event| event["tool_call"]["arguments"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(arguments, ["{\"q\":", "\"rust\"}"]);
        assert!(values.iter().any(|event| {
            event["tool_call"]["id"] == "call-1"
                && event["tool_call"]["name"] == "lookup"
                && event["tool_call"]["arguments"].is_null()
        }));
    }

    #[test]
    fn reply_maps_to_completion_with_usage() {
        let reply = CompletionResponse::new(
            vec![AssistantContent::text("Hello")],
            Usage::new()
                .input_tokens(200)
                .output_tokens(30)
                .cached_input_tokens(50)
                .cache_creation_input_tokens(100)
                .reasoning_tokens(20),
            Origin::new("openai_chat_completions", "acme", "acme-large"),
            Value::Null,
        );
        let reply = reply.with_finish_reason(FinishReason::Stop);
        let completion = completion("acme", "acme-large", &reply, false).expect("reply maps");
        assert_eq!(
            completion.response["content"],
            json!([{"type": "text", "text": "Hello"}])
        );
        assert_eq!(completion.response["usage"]["input"], 50);
        assert_eq!(completion.response["usage"]["output"], 10);
        assert_eq!(completion.response["finish_reason"], "stop");
    }

    #[test]
    fn structured_replies_return_the_parsed_output_object() {
        let reply = CompletionResponse::new(
            vec![AssistantContent::text("{\"answer\":42}")],
            Usage::new(),
            Origin::new("openai_chat_completions", "acme", "acme-large"),
            Value::Null,
        );
        let completion = completion("acme", "acme-large", &reply, true).expect("reply maps");
        assert_eq!(completion.output, Some(json!({"answer": 42})));
    }

    #[test]
    fn stream_projects_deltas_usage_and_one_terminal_response() {
        let mut projection = StreamProjection::new("acme".to_owned(), "acme-large".to_owned());
        let origin = Origin::new("openai_chat_completions", "acme", "acme-large");
        let mut events = projection.push(Relayed::Origin(origin.clone()));
        events.extend(
            projection.push(Relayed::Item(Item::Event(StreamEvent::Text {
                part: rig_core::streaming::Part::new(0),
                text: "Hello".to_owned(),
            }))),
        );
        events.extend(projection.push(Relayed::Usage(
            Usage::new().input_tokens(4).output_tokens(2),
        )));
        let response = CompletionResponse::new(
            vec![AssistantContent::text("Hello")],
            Usage::new().input_tokens(4).output_tokens(2),
            origin,
            Value::Null,
        );
        events.extend(projection.push(Relayed::Done(Arc::new(response))));
        events.extend(projection.finish());
        let values = events
            .into_iter()
            .map(|event| event.expect("event"))
            .collect::<Vec<_>>();
        assert_eq!(
            values
                .iter()
                .filter(|event| event["type"] == "started")
                .count(),
            1
        );
        assert!(values.iter().any(|event| event["type"] == "text_delta"));
        assert!(values.iter().any(|event| event["type"] == "usage"));
        assert_eq!(
            values
                .iter()
                .filter(|event| event["type"] == "ended")
                .count(),
            1
        );
    }
}
