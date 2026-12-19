use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Create, message_id, text_content};

const MAX_TEXT_BYTES: usize = 1_048_576;
pub(super) const MAX_ANCHOR_BYTES: i64 = 16 * 1_048_576;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Metadata {
    pub agent_id: String,
    model: String,
    created_at: i64,
    completed_at: i64,
    status: Status,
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
#[serde(rename_all = "lowercase")]
enum Status {
    Completed,
    Incomplete,
}

pub(super) struct Record {
    pub id: String,
    pub thread: Option<String>,
    previous: Option<String>,
    metadata: Metadata,
    text: String,
}

impl Record {
    pub(super) fn new(
        input: &Create<'_>,
        agent_id: &str,
        model: &str,
        created_at: i64,
        response: &Value,
        parent: Option<&scarlett_runtime::pg::responses_lineage::StoredResponse>,
    ) -> Option<Self> {
        if !matches!(response["status"].as_str()?, "completed" | "incomplete") {
            return None;
        }
        let status = Status::Completed;
        let text = provider_text(response)?;
        let id = message_id();
        let metadata = Metadata {
            agent_id: agent_id.to_owned(),
            model: format!("openai/{model}"),
            created_at,
            completed_at: chrono::Utc::now().timestamp().max(created_at),
            status,
            usage: usage(response),
            instructions: input.instructions.map(str::to_owned),
            text: input.text.clone(),
            provider_options: response["id"]
                .as_str()
                .filter(|id| id.len() <= 256)
                .map(|id| json!({"openai":{"responseId":id}})),
            tools: [],
            store: input.store,
            message_ids: [id.clone()],
            output_items: [output_item(&id, status, &text)],
        };
        let thread = parent
            .map(|parent| parent.conversation_id.clone())
            .or_else(|| input.store.then(|| uuid::Uuid::new_v4().to_string()));
        let previous = parent.map(|parent| parent.response_id.clone());
        Some(Self {
            id,
            thread,
            previous,
            metadata,
            text,
        })
    }

    pub(super) fn from_stored(
        row: scarlett_runtime::pg::responses_lineage::StoredResponse,
        mut content: Value,
    ) -> Option<Self> {
        let metadata: Metadata =
            serde_json::from_value(content.pointer_mut("/metadata/mastra/response")?.take())
                .ok()?;
        if !metadata.store
            || metadata.message_ids[0] != row.response_id
            || metadata.agent_id != row.agent_id
        {
            return None;
        }
        let text = take_text(content)?;
        if metadata.output_items != [output_item(&row.response_id, metadata.status, &text)] {
            return None;
        }
        Some(Self {
            id: row.response_id,
            thread: Some(row.conversation_id),
            previous: row.previous_response_id,
            metadata,
            text,
        })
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
            "incomplete_details":null, "instructions":metadata.instructions, "text":metadata.text.clone(),
            "previous_response_id":self.previous, "conversation_id":self.thread, "tools":metadata.tools,
            "store":metadata.store,
        });
        if let Some(options) = &metadata.provider_options {
            value["providerOptions"] = options.clone();
        }
        value
    }
}

pub(super) fn take_text(mut content: Value) -> Option<String> {
    if content["format"] != 2 {
        return None;
    }
    let [part] = content.get_mut("parts")?.as_array_mut()?.as_mut_slice() else {
        return None;
    };
    if part["type"] != "text" {
        return None;
    }
    match part.get_mut("text")?.take() {
        Value::String(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

fn output_item(id: &str, status: Status, text: &str) -> Value {
    json!({"id":id,"type":"message","role":"assistant","status":status,"content":[{
        "type":"output_text","text":text,"annotations":[],"logprobs":[]
    }]})
}

fn provider_text(response: &Value) -> Option<String> {
    let mut items = response
        .get("output")?
        .as_array()?
        .iter()
        .filter(|item| item["type"] != "reasoning");
    let message = items.next()?;
    if items.next().is_some() || message["type"] != "message" || message["role"] != "assistant" {
        return None;
    }
    let text =
        message
            .get("content")?
            .as_array()?
            .iter()
            .try_fold(String::new(), |mut text, part| {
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
    (!text.is_empty()).then_some(text)
}

fn usage(response: &Value) -> Value {
    let usage = &response["usage"];
    let Some(input) = usage["input_tokens"].as_u64() else {
        return Value::Null;
    };
    let Some(output) = usage["output_tokens"].as_u64() else {
        return Value::Null;
    };
    let total = usage["total_tokens"]
        .as_u64()
        .or_else(|| input.checked_add(output));
    match total {
        Some(total) => json!({"input_tokens":input,"output_tokens":output,"total_tokens":total,
            "input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":0}}),
        None => Value::Null,
    }
}
