use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Create, message_id, text_content};

const MAX_TEXT_BYTES: usize = 1_048_576;
pub(super) const MAX_ANCHOR_BYTES: i32 = 16 * 1_048_576;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Metadata {
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_version: Option<String>,
    model: String,
    created_at: i64,
    completed_at: Option<i64>,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    incomplete_details: Option<IncompleteDetails>,
    usage: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_options: Option<Value>,
    tools: [Value; 0],
    store: bool,
    message_ids: [String; 1],
    output_items: [Value; 1],
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    InProgress,
    Completed,
    Incomplete,
}

impl Status {
    fn from_wire(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            "incomplete" => Some(Self::Incomplete),
            _ => None,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IncompleteDetails {
    reason: String,
}

pub(super) struct Record {
    pub id: String,
    pub thread: Option<String>,
    pub metadata: Metadata,
    text: String,
}

impl Record {
    pub(super) fn new(
        input: &Create<'_>,
        model: &str,
        agent_version: &str,
        created_at: i64,
        response: &Value,
    ) -> Option<Self> {
        let status = Status::from_wire(&response["status"])?;
        if matches!(status, Status::InProgress) {
            return None;
        }
        let (message_status, text) = provider_message(response, status)?;
        let created_at = match response["created_at"].as_i64() {
            Some(at) => at,
            None => created_at,
        };
        let id = message_id();
        let metadata = Metadata {
            agent_id: input.agent_id.to_owned(),
            agent_version: Some(agent_version.to_owned()),
            model: response_model(response, model),
            created_at,
            completed_at: response["completed_at"].as_i64(),
            status,
            incomplete_details: response
                .pointer("/incomplete_details/reason")
                .and_then(Value::as_str)
                .map(|reason| IncompleteDetails { reason: reason.to_owned() }),
            usage: usage(&response["usage"]),
            instructions: input.instructions.map(str::to_owned),
            text: input.text.clone(),
            provider_options: response["id"].as_str().filter(|id| id.len() <= 256)
                .map(|id| json!({"openai":{"responseId":id}})),
            tools: [],
            store: input.store,
            message_ids: [id.clone()],
            output_items: [output_item(&id, message_status, &text)],
        };
        Some(Self { id, thread: input.store.then(|| uuid::Uuid::new_v4().to_string()), metadata, text })
    }

    pub(super) fn from_anchor(id: &str, thread: String, content: &Value) -> Option<Self> {
        let metadata: Metadata = serde_json::from_value(content.pointer("/metadata/mastra/response")?.clone()).ok()?;
        if !metadata.store
            || matches!(metadata.status, Status::InProgress)
            || metadata.message_ids.first()?.as_str() != id
            || uuid::Uuid::parse_str(id.strip_prefix("msg_")?).is_err()
            || content["format"] != 2
        {
            return None;
        }
        let [part] = content.get("parts")?.as_array()?.as_slice() else { return None; };
        if part["type"] != "text" {
            return None;
        }
        let text = part["text"].as_str()?.to_owned();
        let message_status = Status::from_wire(&metadata.output_items.first()?["status"])?;
        if metadata.output_items != [output_item(id, message_status, &text)] {
            return None;
        }
        Some(Self { id: id.to_owned(), thread: Some(thread), metadata, text })
    }

    pub(super) fn content(&self) -> Value {
        let mut content = text_content(&self.text);
        content["metadata"] = json!({"mastra":{"response":self.metadata}});
        content
    }

    pub(super) fn public(&self) -> Value {
        let metadata = &self.metadata;
        let mut value = json!({
            "id":self.id, "object":"response", "created_at":metadata.created_at,
            "completed_at":metadata.completed_at, "model":metadata.model, "status":metadata.status,
            "output":metadata.output_items, "usage":metadata.usage, "error":null,
            "incomplete_details":metadata.incomplete_details, "instructions":metadata.instructions, "text":metadata.text.clone(),
            "previous_response_id":null, "conversation_id":self.thread, "tools":metadata.tools,
            "store":metadata.store,
        });
        if let Some(options) = &metadata.provider_options {
            value["providerOptions"] = options.clone();
        }
        value
    }
}

fn output_item(id: &str, status: Status, text: &str) -> Value {
    json!({"id":id,"type":"message","role":"assistant","status":status,"content":[{
        "type":"output_text","text":text,"annotations":[],"logprobs":[]
    }]})
}

fn response_model(response: &Value, requested: &str) -> String {
    let model = match response["model"].as_str() {
        Some(model) if !model.is_empty() => model,
        _ => requested,
    };
    if model.starts_with("openai/") {
        model.to_owned()
    } else {
        format!("openai/{model}")
    }
}

fn provider_message(response: &Value, response_status: Status) -> Option<(Status, String)> {
    let mut items = response.get("output")?.as_array()?.iter().filter(|item| item["type"] != "reasoning");
    let message = items.next()?;
    if items.next().is_some() || message["type"] != "message" || message["role"] != "assistant" {
        return None;
    }
    let status = match message.get("status") {
        Some(status) => Status::from_wire(status)?,
        None => response_status,
    };
    let text = message.get("content")?.as_array()?.iter().try_fold(String::new(), |mut text, part| {
        if part["type"] != "output_text" {
            return None;
        }
        let part = part["text"].as_str()?;
        if text.len().checked_add(part.len())? > MAX_TEXT_BYTES {
            return None;
        }
        text.push_str(part);
        Some(text)
    })?;
    (!text.is_empty()).then_some((status, text))
}

fn usage(wire: &Value) -> Value {
    let (Some(input), Some(output), Some(total)) = (
        wire["input_tokens"].as_u64(),
        wire["output_tokens"].as_u64(),
        wire["total_tokens"].as_u64(),
    ) else {
        return Value::Null;
    };
    let mut usage = json!({"input_tokens":input,"output_tokens":output,"total_tokens":total});
    if let Some(cached) = wire
        .pointer("/input_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
    {
        usage["input_tokens_details"] = json!({"cached_tokens":cached});
    }
    if let Some(reasoning) = wire
        .pointer("/output_tokens_details/reasoning_tokens")
        .and_then(Value::as_u64)
    {
        usage["output_tokens_details"] = json!({"reasoning_tokens":reasoning});
    }
    usage
}
