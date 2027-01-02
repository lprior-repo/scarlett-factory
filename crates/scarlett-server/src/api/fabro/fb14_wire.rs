#![forbid(unsafe_code)]

//! Translates the FB14 completion document into an OpenAI-compatible chat
//! completions request and the provider reply back into the FB14 response and
//! stream-event shapes. Providers whose registry entry speaks another wire
//! family are rejected explicitly instead of being sent a body they cannot
//! parse.

use serde_json::{Map, Value, json};

use super::models::{Completion, CompletionRequest, LlmFailure, TokenCounts};

pub const CHAT_COMPLETIONS: &str = "openai-chat-completions";

pub fn unsupported_adapter(provider: &str, adapter: &str) -> LlmFailure {
    LlmFailure {
        kind: "unsupported_adapter".to_owned(),
        message: format!(
            "model provider '{provider}' uses adapter '{adapter}', which this server cannot call yet"
        ),
    }
}

pub fn invalid_request(message: impl Into<String>) -> LlmFailure {
    LlmFailure {
        kind: "invalid_request".to_owned(),
        message: message.into(),
    }
}

/// Request path and body for the selected provider/model.
pub fn chat_request(
    request: &CompletionRequest,
    streaming: bool,
) -> Result<(String, Value), LlmFailure> {
    let document = request
        .document
        .as_object()
        .ok_or_else(|| invalid_request("completion document must be an object"))?;
    let mut body = Map::new();
    body.insert("model".to_owned(), json!(request.model));
    body.insert("stream".to_owned(), json!(streaming));
    if streaming {
        body.insert("stream_options".to_owned(), json!({"include_usage": true}));
    }
    let mut messages = Vec::new();
    if let Some(system) = document.get("system").and_then(Value::as_str) {
        messages.push(json!({"role": "system", "content": system}));
    }
    for message in document
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_request("messages must be an array"))?
    {
        messages.extend(chat_message(message)?);
    }
    body.insert("messages".to_owned(), Value::Array(messages));
    copy_if_present(document, &mut body, "temperature");
    copy_if_present(document, &mut body, "top_p");
    if let Some(limit) = document.get("max_output_tokens").and_then(Value::as_i64) {
        body.insert("max_completion_tokens".to_owned(), json!(limit));
    }
    if let Some(stop) = document
        .get("stop_sequences")
        .and_then(Value::as_array)
        .filter(|stop| !stop.is_empty())
    {
        body.insert("stop".to_owned(), Value::Array(stop.clone()));
    }
    if let Some(effort) = document.get("reasoning_effort").and_then(Value::as_str) {
        body.insert("reasoning_effort".to_owned(), json!(effort));
    }
    if let Some(tools) = document
        .get("tools")
        .and_then(Value::as_array)
        .filter(|tools| !tools.is_empty())
    {
        let mut converted = Vec::with_capacity(tools.len());
        for tool in tools {
            converted.push(chat_tool(tool)?);
        }
        body.insert("tools".to_owned(), Value::Array(converted));
    }
    if let Some(choice) = document
        .get("tool_choice")
        .filter(|choice| !choice.is_null())
    {
        body.insert("tool_choice".to_owned(), chat_tool_choice(choice)?);
    }
    if let Some(format) = document
        .get("response_format")
        .filter(|format| !format.is_null())
    {
        body.insert("response_format".to_owned(), chat_response_format(format)?);
    }
    if let Some(schema) = request.structured_schema.as_ref() {
        body.insert(
            "response_format".to_owned(),
            json!({
                "type": "json_schema",
                "json_schema": {"name": "response", "schema": schema, "strict": true},
            }),
        );
    }
    if let Some(options) = document
        .get("provider_options")
        .and_then(Value::as_object)
        .and_then(|options| options.get(&request.provider))
        .and_then(Value::as_object)
    {
        for (key, value) in options {
            body.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    Ok(("/chat/completions".to_owned(), Value::Object(body)))
}

fn copy_if_present(document: &Map<String, Value>, body: &mut Map<String, Value>, key: &str) {
    if let Some(value) = document.get(key).filter(|value| !value.is_null()) {
        body.insert(key.to_owned(), value.clone());
    }
}

/// One FB14 message can expand into several wire messages (a tool result part
/// becomes its own `tool` message).
fn chat_message(message: &Value) -> Result<Vec<Value>, LlmFailure> {
    let object = message
        .as_object()
        .ok_or_else(|| invalid_request("each message must be an object"))?;
    let role = object
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_request("each message requires a role"))?;
    let role = match role {
        "developer" => "system",
        other => other,
    };
    let parts = object
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_request("each message requires a content array"))?;
    let mut text = String::new();
    let mut content = Vec::new();
    let mut tool_calls = Vec::new();
    let mut extra = Vec::new();
    for part in parts {
        let kind = part.get("type").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "text" => {
                let value = part
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_request("text content part requires text"))?;
                text.push_str(value);
                content.push(json!({"type": "text", "text": value}));
            }
            "image" => {
                let source = part
                    .get("source")
                    .cloned()
                    .ok_or_else(|| invalid_request("image content part requires source"))?;
                content.push(json!({"type": "image_url", "image_url": image_url(&source)?}));
            }
            "tool_call" => {
                tool_calls.push(json!({
                    "id": part.get("id").cloned().unwrap_or(Value::Null),
                    "type": "function",
                    "function": {
                        "name": part.get("name").cloned().unwrap_or(Value::Null),
                        "arguments": part.get("input").cloned().unwrap_or_else(|| json!({})).to_string(),
                    }
                }));
            }
            "tool_result" => {
                extra.push(tool_result_message(part)?);
            }
            "json" => {
                let value = part.get("value").cloned().unwrap_or(Value::Null);
                text.push_str(&value.to_string());
                content.push(json!({"type": "text", "text": value.to_string()}));
            }
            "reasoning" | "audio" | "document" | "opaque" => {
                return Err(invalid_request(format!(
                    "content part type '{kind}' is not supported by the chat completions adapter"
                )));
            }
            other => {
                return Err(invalid_request(format!(
                    "unknown content part type '{other}'"
                )));
            }
        }
    }
    let emit_converted = role != "tool"
        || !text.is_empty()
        || !content.is_empty()
        || !tool_calls.is_empty()
        || extra.is_empty();
    let mut converted = Map::new();
    converted.insert("role".to_owned(), json!(role));
    if role == "tool" {
        converted.insert(
            "tool_call_id".to_owned(),
            object
                .get("tool_call_id")
                .cloned()
                .ok_or_else(|| invalid_request("tool messages require tool_call_id"))?,
        );
        converted.insert("content".to_owned(), json!(text));
    } else if content.len() == 1 && tool_calls.is_empty() {
        converted.insert("content".to_owned(), json!(text));
    } else {
        converted.insert("content".to_owned(), Value::Array(content));
    }
    if let Some(name) = object.get("name").filter(|name| !name.is_null()) {
        converted.insert("name".to_owned(), name.clone());
    }
    if !tool_calls.is_empty() {
        converted.insert("tool_calls".to_owned(), Value::Array(tool_calls));
    }
    let mut messages = Vec::new();
    if emit_converted {
        messages.push(Value::Object(converted));
    }
    messages.extend(extra);
    Ok(messages)
}

fn tool_result_message(part: &Value) -> Result<Value, LlmFailure> {
    let mut text = String::new();
    for item in part
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_request("tool_result requires a content array"))?
    {
        if item.get("type").and_then(Value::as_str) == Some("text") {
            text.push_str(
                item.get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_request("tool_result text part requires text"))?,
            );
        }
    }
    Ok(json!({
        "role": "tool",
        "tool_call_id": part.get("tool_call_id").cloned().unwrap_or(Value::Null),
        "content": text,
    }))
}

fn image_url(source: &Value) -> Result<Value, LlmFailure> {
    if let Some(url) = source.as_str() {
        return Ok(json!({"url": url}));
    }
    let object = source
        .as_object()
        .ok_or_else(|| invalid_request("image source must be a URL string or an object"))?;
    if let Some(url) = object.get("url").and_then(Value::as_str) {
        return Ok(json!({
            "url": url,
            "detail": object.get("detail").cloned().unwrap_or(json!("auto")),
        }));
    }
    let data = object
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_request("image source requires url or data"))?;
    let media_type = object
        .get("media_type")
        .and_then(Value::as_str)
        .unwrap_or("image/png");
    Ok(json!({"url": format!("data:{media_type};base64,{data}")}))
}

fn chat_tool(tool: &Value) -> Result<Value, LlmFailure> {
    let name = tool
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_request("each tool requires a name"))?;
    let description = tool
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let kind = tool.get("kind").cloned().unwrap_or(Value::Null);
    let schema = match kind.get("type").and_then(Value::as_str) {
        Some("function") => kind
            .get("input_schema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"})),
        Some("custom") => {
            return Err(invalid_request(
                "custom tools are not supported by the chat completions adapter",
            ));
        }
        _ => tool
            .get("input_schema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"})),
    };
    Ok(json!({
        "type": "function",
        "function": {"name": name, "description": description, "parameters": schema},
    }))
}

fn chat_tool_choice(choice: &Value) -> Result<Value, LlmFailure> {
    if let Some(simple) = choice.as_str() {
        return match simple {
            "auto" | "none" | "required" => Ok(json!(simple)),
            other => Err(invalid_request(format!("unknown tool_choice '{other}'"))),
        };
    }
    match choice.get("type").and_then(Value::as_str) {
        Some("auto") => Ok(json!("auto")),
        Some("none") => Ok(json!("none")),
        Some("required") => Ok(json!("required")),
        Some("tool") => Ok(json!({
            "type": "function",
            "function": {"name": choice.get("name").cloned().unwrap_or(Value::Null)},
        })),
        _ => Err(invalid_request(
            "tool_choice must be auto, none, required or a tool",
        )),
    }
}

fn chat_response_format(format: &Value) -> Result<Value, LlmFailure> {
    if let Some(simple) = format.as_str() {
        return match simple {
            "text" => Ok(json!({"type": "text"})),
            "json_object" => Ok(json!({"type": "json_object"})),
            other => Err(invalid_request(format!(
                "unknown response_format '{other}'"
            ))),
        };
    }
    match format.get("type").and_then(Value::as_str) {
        Some("text") => Ok(json!({"type": "text"})),
        Some("json_object") => Ok(json!({"type": "json_object"})),
        Some("json_schema") => Ok(json!({
            "type": "json_schema",
            "json_schema": {
                "name": format.get("name").cloned().unwrap_or_else(|| json!("response")),
                "schema": format.get("schema").cloned().unwrap_or_else(|| json!({})),
            }
        })),
        _ => Err(invalid_request(
            "response_format must be text, json_object or json_schema",
        )),
    }
}

/// Non-streaming provider reply -> FB14 completion response.
pub fn chat_completion(
    provider: &str,
    model: &str,
    reply: &Value,
    structured: bool,
) -> Result<Completion, LlmFailure> {
    if let Some(error) = reply.get("error").filter(|error| !error.is_null()) {
        return Err(invalid_request(format!(
            "provider returned an error envelope: {}",
            error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown provider error")
        )));
    }
    let choice = reply
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| invalid_request("provider reply has no choices"))?;
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let content = reply_content(&message);
    let usage = token_counts(reply.get("usage").unwrap_or(&Value::Null));
    let response = json!({
        "id": reply.get("id").cloned().unwrap_or(Value::Null),
        "model": {"provider": provider, "model": model},
        "content": content,
        "finish_reason": choice.get("finish_reason").cloned().unwrap_or(Value::Null),
        "usage": usage,
    });
    let output = if structured {
        let text = message
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_request("structured provider reply has no text content"))?;
        Some(serde_json::from_str(text).map_err(|error| {
            invalid_request(format!(
                "structured provider reply was not valid JSON: {error}"
            ))
        })?)
    } else {
        None
    };
    Ok(Completion { response, output })
}

fn reply_content(message: &Value) -> Vec<Value> {
    let mut content = Vec::new();
    if let Some(text) = message
        .get("content")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        content.push(json!({"type": "text", "text": text}));
    }
    for call in message
        .get("tool_calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        content.push(tool_call_content(call));
    }
    content
}

fn tool_call_content(call: &Value) -> Value {
    let function = call.get("function").cloned().unwrap_or(Value::Null);
    let arguments = function
        .get("arguments")
        .and_then(Value::as_str)
        .map_or_else(
            || json!({}),
            |arguments| {
                serde_json::from_str(arguments).unwrap_or_else(|_| json!({"raw": arguments}))
            },
        );
    json!({
        "type": "tool_call",
        "id": call.get("id").cloned().unwrap_or(Value::Null),
        "name": function.get("name").cloned().unwrap_or(Value::Null),
        "input": arguments,
    })
}

pub fn token_counts(usage: &Value) -> TokenCounts {
    let prompt = usage.get("prompt_tokens_details").unwrap_or(&Value::Null);
    let completion = usage
        .get("completion_tokens_details")
        .unwrap_or(&Value::Null);
    let cache_read = prompt
        .get("cached_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = prompt
        .get("cache_write_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning = completion
        .get("reasoning_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    TokenCounts {
        input: usage
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_sub(cache_read)
            .saturating_sub(cache_write),
        output: usage
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_sub(reasoning),
        reasoning,
        cache_read,
        cache_write,
        long_cache_write: 0,
    }
}

/// Incremental decoder for a provider's `text/event-stream` body. Chunks can
/// split an event anywhere, so partial lines stay buffered until the next read.
#[derive(Default)]
pub struct SseDecoder {
    buffer: Vec<u8>,
    started: bool,
    finished: bool,
    ended: bool,
    id: Value,
    content: String,
    tool_calls: Vec<Value>,
    usage: TokenCounts,
    finish_reason: Value,
}

impl SseDecoder {
    pub fn push(
        &mut self,
        provider: &str,
        model: &str,
        bytes: &[u8],
    ) -> Vec<Result<Value, LlmFailure>> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(&self.buffer[..end])
                .trim_end_matches('\r')
                .to_owned();
            self.buffer.drain(..=end);
            self.push_line(provider, model, &line, &mut events);
        }
        events
    }

    /// Flush at end of body. Emits a terminal `ended` event when the provider
    /// never sent `[DONE]`/a finish reason, and reports a truncated tail.
    pub fn finish(&mut self, provider: &str, model: &str) -> Vec<Result<Value, LlmFailure>> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let tail = std::mem::take(&mut self.buffer);
        let mut events = Vec::new();
        if !String::from_utf8_lossy(&tail).trim().is_empty() {
            events.push(Err(LlmFailure {
                kind: "provider".to_owned(),
                message: "provider stream ended with an incomplete event".to_owned(),
            }));
        }
        if !self.ended {
            self.ended = true;
            events.push(Ok(self.ended_event(provider, model)));
        }
        events
    }

    fn ended_event(&self, provider: &str, model: &str) -> Value {
        let mut content = Vec::new();
        if !self.content.is_empty() {
            content.push(json!({"type": "text", "text": self.content}));
        }
        content.extend(
            self.tool_calls
                .iter()
                .filter(|call| !call.is_null())
                .map(tool_call_content),
        );
        json!({
            "type": "ended",
            "response": {
                "id": self.id,
                "model": {"provider": provider, "model": model},
                "content": content,
                "finish_reason": self.finish_reason,
                "usage": self.usage.clone(),
            }
        })
    }

    fn record_chunk(&mut self, value: &Value) {
        if let Some(id) = value.get("id").filter(|id| !id.is_null()) {
            self.id = id.clone();
        }
        let choice = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first());
        let delta = choice.and_then(|choice| choice.get("delta"));
        if let Some(text) = delta
            .and_then(|delta| delta.get("content"))
            .and_then(Value::as_str)
        {
            self.content.push_str(text);
        }
        for call in delta
            .and_then(|delta| delta.get("tool_calls"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let index = call
                .get("index")
                .and_then(Value::as_u64)
                .and_then(|index| usize::try_from(index).ok())
                .unwrap_or(0);
            if index >= 64 {
                continue;
            }
            if index >= self.tool_calls.len() {
                self.tool_calls.resize(index + 1, Value::Null);
            }
            let stored = &mut self.tool_calls[index];
            if stored.is_null() {
                *stored = json!({});
            }
            let Some(object) = stored.as_object_mut() else {
                continue;
            };
            if let Some(id) = call.get("id") {
                object.insert("id".to_owned(), id.clone());
            }
            if let Some(function) = call.get("function") {
                let entry = object
                    .entry("function".to_owned())
                    .or_insert_with(|| json!({}));
                if let Some(stored_function) = entry.as_object_mut() {
                    if let Some(name) = function.get("name") {
                        stored_function.insert("name".to_owned(), name.clone());
                    }
                    if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                        let combined = stored_function
                            .get("arguments")
                            .and_then(Value::as_str)
                            .map_or_else(
                                || arguments.to_owned(),
                                |current| format!("{current}{arguments}"),
                            );
                        stored_function.insert("arguments".to_owned(), json!(combined));
                    }
                }
            }
        }
        if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
            self.usage = token_counts(usage);
        }
        if let Some(reason) = choice
            .and_then(|choice| choice.get("finish_reason"))
            .filter(|reason| !reason.is_null())
        {
            self.finish_reason = reason.clone();
        }
    }

    fn push_line(
        &mut self,
        provider: &str,
        model: &str,
        line: &str,
        events: &mut Vec<Result<Value, LlmFailure>>,
    ) {
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let data = data.trim();
        if data.is_empty() {
            return;
        }
        if data == "[DONE]" {
            self.finished = true;
            if !self.ended {
                self.ended = true;
                events.push(Ok(self.ended_event(provider, model)));
            }
            return;
        }
        match serde_json::from_str::<Value>(data) {
            Ok(value) => {
                self.record_chunk(&value);
                if !self.started {
                    self.started = true;
                    events.push(Ok(json!({
                        "type": "started",
                        "id": value.get("id").cloned().unwrap_or(Value::Null),
                        "model": {"provider": provider, "model": model},
                    })));
                }
                events.extend(sse_events(provider, model, &value));
            }
            Err(error) => events.push(Err(LlmFailure {
                kind: "provider".to_owned(),
                message: format!("provider stream event was not JSON: {error}"),
            })),
        }
    }
}

fn sse_events(provider: &str, model: &str, value: &Value) -> Vec<Result<Value, LlmFailure>> {
    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        return vec![Err(LlmFailure {
            kind: "provider".to_owned(),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| error.to_string()),
        })];
    }
    let choice = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first());
    let delta = choice
        .and_then(|choice| choice.get("delta"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut events = Vec::new();
    if let Some(text) = delta
        .get("content")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        events.push(Ok(json!({"type": "text_delta", "text": text})));
    }
    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let function = call.get("function").cloned().unwrap_or(Value::Null);
            events.push(Ok(json!({
                "type": "tool_call_delta",
                "tool_call": {
                    "id": call.get("id").cloned().unwrap_or(Value::Null),
                    "index": call.get("index").cloned().unwrap_or(Value::Null),
                    "name": function.get("name").cloned().unwrap_or(Value::Null),
                    "arguments": function.get("arguments").cloned().unwrap_or(Value::Null),
                },
            })));
        }
    }
    if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
        events.push(Ok(json!({"type": "usage", "usage": token_counts(usage)})));
    }
    events
}

#[cfg(test)]
mod tests {
    use super::super::models::Caller;
    use super::*;

    fn request(document: Value) -> CompletionRequest {
        CompletionRequest {
            caller: Caller {
                org_id: "org".to_owned(),
                user_id: "user".to_owned(),
                project_id: "project".to_owned(),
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
    fn document_maps_to_chat_completions_body() {
        let (path, body) = chat_request(
            &request(json!({
                "system": "Be brief",
                "messages": [user("hi")],
                "max_output_tokens": 32,
                "temperature": 0.2,
                "stop_sequences": ["END"],
                "reasoning_effort": "high",
                "stream": false,
            })),
            false,
        )
        .expect("request maps");
        assert_eq!(path, "/chat/completions");
        assert_eq!(body["model"], "acme-large");
        assert_eq!(body["max_completion_tokens"], 32);
        assert_eq!(body["stop"], json!(["END"]));
        assert_eq!(body["reasoning_effort"], "high");
        assert_eq!(
            body["messages"][0],
            json!({"role": "system", "content": "Be brief"})
        );
        assert_eq!(
            body["messages"][1],
            json!({"role": "user", "content": "hi"})
        );
        assert_eq!(body["stream"], false);
        assert!(body.get("stream_options").is_none());
    }

    #[test]
    fn streaming_requests_include_usage() {
        let (_, body) =
            chat_request(&request(json!({"messages": [user("hi")]})), true).expect("request maps");
        assert_eq!(body["stream_options"], json!({"include_usage": true}));
    }

    #[test]
    fn developer_messages_become_system_messages() {
        let (_, body) = chat_request(
            &request(json!({"messages": [{"role": "developer", "content": [{"type": "text", "text": "rules"}]}]})),
            false,
        )
        .expect("request maps");
        assert_eq!(body["messages"][0]["role"], "system");
    }

    #[test]
    fn tool_results_become_separate_tool_messages() {
        let (_, body) = chat_request(
            &request(json!({"messages": [
                {"role": "assistant", "content": [{"type": "tool_call", "id": "call-1", "name": "lookup", "input": {"q": "rust"}}]},
                {"role": "tool", "tool_call_id": "call-1", "content": [{"type": "tool_result", "tool_call_id": "call-1", "content": [{"type": "text", "text": "found"}], "is_error": false}]},
            ]})),
            false,
        )
        .expect("request maps");
        assert_eq!(body["messages"][0]["tool_calls"][0]["id"], "call-1");
        assert_eq!(
            body["messages"][0]["tool_calls"][0]["function"]["arguments"],
            "{\"q\":\"rust\"}"
        );
        assert_eq!(body["messages"][1]["role"], "tool");
        assert_eq!(body["messages"][1]["tool_call_id"], "call-1");
        assert_eq!(body["messages"][1]["content"], "found");
    }

    #[test]
    fn empty_tool_result_still_emits_separate_tool_message() {
        // Empty text part + tool_result: converted tool message (content "")
        // is kept AND the tool_result becomes its own separate tool message.
        let (_, empty) = chat_request(
            &request(json!({"messages": [
                {"role": "tool", "tool_call_id": "call-empty", "content": [
                    {"type": "text", "text": ""},
                    {"type": "tool_result", "tool_call_id": "call-empty", "content": [{"type": "text", "text": ""}], "is_error": false}
                ]},
            ]})),
            false,
        )
        .expect("empty tool result maps");
        assert_eq!(empty["messages"].as_array().map(Vec::len), Some(2));
        assert_eq!(empty["messages"][0]["role"], "tool");
        assert_eq!(empty["messages"][0]["tool_call_id"], "call-empty");
        assert_eq!(empty["messages"][0]["content"], "");
        assert_eq!(empty["messages"][1]["role"], "tool");
        assert_eq!(empty["messages"][1]["tool_call_id"], "call-empty");
        assert_eq!(empty["messages"][1]["content"], "");

        // Non-empty text + tool_result: same two-message shape, both messages
        // carry their respective text.
        let (_, non_empty) = chat_request(
            &request(json!({"messages": [
                {"role": "tool", "tool_call_id": "call-1", "content": [
                    {"type": "text", "text": "prefix"},
                    {"type": "tool_result", "tool_call_id": "call-1", "content": [{"type": "text", "text": "found"}], "is_error": false}
                ]},
            ]})),
            false,
        )
        .expect("non-empty tool result maps");
        assert_eq!(non_empty["messages"].as_array().map(Vec::len), Some(2));
        assert_eq!(non_empty["messages"][0]["role"], "tool");
        assert_eq!(non_empty["messages"][0]["content"], "prefix");
        assert_eq!(non_empty["messages"][1]["role"], "tool");
        assert_eq!(non_empty["messages"][1]["tool_call_id"], "call-1");
        assert_eq!(non_empty["messages"][1]["content"], "found");
    }

    #[test]
    fn tools_and_response_format_are_converted() {
        let (_, body) = chat_request(
            &request(json!({
                "messages": [user("hi")],
                "tools": [{"name": "lookup", "description": "Look up", "kind": {"type": "function", "input_schema": {"type": "object"}}}],
                "tool_choice": {"type": "tool", "name": "lookup"},
                "response_format": {"type": "json_schema", "name": "answer", "schema": {"type": "object"}},
            })),
            false,
        )
        .expect("request maps");
        assert_eq!(body["tools"][0]["function"]["name"], "lookup");
        assert_eq!(
            body["tools"][0]["function"]["parameters"],
            json!({"type": "object"})
        );
        assert_eq!(body["tool_choice"]["function"]["name"], "lookup");
        assert_eq!(body["response_format"]["json_schema"]["name"], "answer");
    }

    #[test]
    fn structured_schema_forces_json_schema_response_format() {
        let mut request = request(json!({"messages": [user("hi")]}));
        request.structured_schema = Some(json!({"type": "object"}));
        let (_, body) = chat_request(&request, false).expect("request maps");
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(
            body["response_format"]["json_schema"]["schema"],
            json!({"type": "object"})
        );
    }

    #[test]
    fn unsupported_content_parts_are_rejected() {
        let error = chat_request(
            &request(json!({"messages": [{"role": "user", "content": [{"type": "audio", "source": {}}]}]})),
            false,
        )
        .expect_err("audio is rejected");
        assert_eq!(error.kind, "invalid_request");
        assert!(error.message.contains("audio"));
    }

    #[test]
    fn reply_maps_to_completion_with_usage() {
        let completion = chat_completion(
            "acme",
            "acme-large",
            &json!({
                "id": "chatcmpl-1",
                "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "Hello"}}],
                "usage": {"prompt_tokens": 200, "completion_tokens": 30, "prompt_tokens_details": {"cached_tokens": 50, "cache_write_tokens": 100}, "completion_tokens_details": {"reasoning_tokens": 20}},
            }),
            false,
        )
        .expect("reply maps");
        assert_eq!(completion.response["id"], "chatcmpl-1");
        assert_eq!(
            completion.response["content"],
            json!([{"type": "text", "text": "Hello"}])
        );
        assert_eq!(
            completion.response["usage"],
            json!({"input": 50, "output": 10, "reasoning": 20, "cache_read": 50, "cache_write": 100})
        );
        assert_eq!(completion.output, None);
    }

    #[test]
    fn tool_call_replies_become_tool_call_content() {
        let completion = chat_completion(
            "acme",
            "acme-large",
            &json!({
                "id": "chatcmpl-2",
                "choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null, "tool_calls": [{"id": "call-1", "type": "function", "function": {"name": "lookup", "arguments": "{\"q\":\"rust\"}"}}]}}],
            }),
            false,
        )
        .expect("reply maps");
        assert_eq!(
            completion.response["content"][0],
            json!({"type": "tool_call", "id": "call-1", "name": "lookup", "input": {"q": "rust"}})
        );
        assert_eq!(completion.response["usage"]["input"], 0);
    }

    #[test]
    fn provider_error_envelopes_are_failures() {
        let error = chat_completion(
            "acme",
            "acme-large",
            &json!({"error": {"message": "bad key"}}),
            false,
        )
        .expect_err("error envelope fails");
        assert!(error.message.contains("bad key"));
    }

    #[test]
    fn sse_decoder_handles_split_chunks_and_usage() {
        let mut decoder = SseDecoder::default();
        let first = decoder.push(
            "acme",
            "acme-large",
            b"data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"delta\":{\"content\":\"Hel",
        );
        assert!(first.is_empty());
        let second = decoder.push(
            "acme",
            "acme-large",
            b"lo\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n",
        );
        let values: Vec<Value> = second
            .into_iter()
            .map(|event| event.expect("event"))
            .collect();
        assert!(
            values
                .iter()
                .any(|event| event["type"] == "text_delta" && event["text"] == "Hello")
        );
        assert!(
            values
                .iter()
                .any(|event| event["type"] == "usage" && event["usage"]["input"] == 4)
        );
        let ended = values
            .iter()
            .filter(|event| event["type"] == "ended")
            .collect::<Vec<_>>();
        assert_eq!(ended.len(), 1);
        assert_eq!(
            ended[0]["response"]["content"],
            json!([{"type": "text", "text": "Hello"}])
        );
        assert_eq!(ended[0]["response"]["finish_reason"], "stop");
        assert_eq!(ended[0]["response"]["usage"]["input"], 4);
        assert!(decoder.finish("acme", "acme-large").is_empty());
    }

    #[test]
    fn structured_replies_return_the_parsed_output_object() {
        let completion = chat_completion(
            "acme",
            "acme-large",
            &json!({"choices": [{"finish_reason": "stop", "message": {"content": "{\"answer\":42}"}}]}),
            true,
        )
        .expect("structured reply maps");
        assert_eq!(completion.output, Some(json!({"answer": 42})));
        assert!(completion.response.get("output").is_none());
    }

    #[test]
    fn invalid_structured_json_is_rejected() {
        let error = chat_completion(
            "acme",
            "acme-large",
            &json!({"choices": [{"message": {"content": "not json"}}]}),
            true,
        )
        .expect_err("structured reply must be JSON");
        assert_eq!(error.kind, "invalid_request");
    }

    #[test]
    fn sse_decoder_preserves_utf8_split_across_network_chunks() {
        let mut decoder = SseDecoder::default();
        let mut first = b"data: {\"choices\":[{\"delta\":{\"content\":\"".to_vec();
        first.extend_from_slice("A".as_bytes());
        first.extend_from_slice(&"€".as_bytes()[..2]);
        assert!(decoder.push("acme", "acme-large", &first).is_empty());
        let mut second = "€".as_bytes()[2..].to_vec();
        second.extend_from_slice(b"\"}}]}\n\ndata: [DONE]\n\n");
        let events = decoder.push("acme", "acme-large", &second);
        let values: Vec<Value> = events
            .into_iter()
            .map(|event| event.expect("event"))
            .collect();
        assert!(
            values
                .iter()
                .any(|event| event["type"] == "text_delta" && event["text"] == "A€")
        );
        let ended = values
            .iter()
            .find(|event| event["type"] == "ended")
            .expect("ended event");
        assert_eq!(
            ended["response"]["content"],
            json!([{"type": "text", "text": "A€"}])
        );
    }

    #[test]
    fn sse_decoder_reports_provider_error_events() {
        let mut decoder = SseDecoder::default();
        let events = decoder.push(
            "acme",
            "acme-large",
            b"data: {\"error\":{\"message\":\"rate limited\"}}\n\n",
        );
        assert_eq!(events.len(), 2);
        let error = events
            .into_iter()
            .last()
            .expect("error")
            .expect_err("failure");
        assert!(error.message.contains("rate limited"));
    }
}
