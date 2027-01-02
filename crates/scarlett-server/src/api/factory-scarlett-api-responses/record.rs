use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Create, message_id, text_content};

const MAX_TEXT_BYTES: usize = 1_048_576;
pub(super) const MAX_ANCHOR_BYTES: i64 = 16 * 1_048_576;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    incomplete_details: Option<Value>,
    #[serde(default, skip_serializing_if = "is_false")]
    refusal: bool,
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

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Status {
    Completed,
    Incomplete,
}

impl Status {
    fn from_wire(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "completed" => Some(Self::Completed),
            "incomplete" => Some(Self::Incomplete),
            _ => None,
        }
    }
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
        agent_version: &str,
        created_at: i64,
        response: &Value,
        parent: Option<&scarlett_runtime::pg::responses_lineage::StoredResponse>,
    ) -> Option<Self> {
        let status = response_status(response)?;
        let (text, refusal) = provider_text(response)?;
        let message_status = response
            .get("output")
            .and_then(Value::as_array)
            .and_then(|items| items.iter().find(|item| item["type"] != "reasoning"))
            .and_then(|message| Status::from_wire(&message["status"]))
            .unwrap_or(status);
        let created_at = response["created_at"].as_i64().unwrap_or(created_at);
        let id = message_id();
        let completed_at = response["completed_at"].as_i64().or_else(|| {
            (status == Status::Completed)
                .then(|| jiff::Timestamp::now().as_second().max(created_at))
        });
        let incomplete_details = incomplete_details(response);
        let metadata = Metadata {
            agent_id: agent_id.to_owned(),
            agent_version: Some(agent_version.to_owned()),
            model: response_model(response, model),
            created_at,
            completed_at,
            status,
            incomplete_details,
            refusal,
            usage: usage(&response["usage"]),
            instructions: input.instructions.map(str::to_owned),
            text: input.text.clone(),
            provider_options: response["id"]
                .as_str()
                .filter(|id| id.len() <= 256 && model.starts_with("openai/"))
                .map(|id| json!({"openai":{"responseId":id}})),
            tools: [],
            store: input.store,
            message_ids: [id.clone()],
            output_items: [output_item(&id, message_status, &text, refusal)],
        };
        let thread = parent
            .map(|parent| parent.conversation_id.clone())
            .or_else(|| input.conversation_id.map(str::to_owned))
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
            serde_json::from_value(content.pointer_mut("/metadata/scarlett/response")?.take())
                .ok()?;
        if !metadata.store
            || metadata.message_ids[0] != row.response_id
            || metadata.agent_id != row.agent_id
        {
            return None;
        }
        let text = take_text(content)?;
        let message_status =
            Status::from_wire(&metadata.output_items[0]["status"]).unwrap_or(metadata.status);
        if metadata.output_items
            != [output_item(
                &row.response_id,
                message_status,
                &text,
                metadata.refusal,
            )]
        {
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
        content["metadata"] = json!({"scarlett":{"response":self.metadata}});
        content
    }

    pub(super) fn public(&self) -> Value {
        let metadata = &self.metadata;
        let mut value = json!({
            "id":self.id, "object":"response", "created_at":metadata.created_at,
            "completed_at":metadata.completed_at, "model":metadata.model, "status":metadata.status,
            "output":metadata.output_items, "usage":metadata.usage, "error":null,
            "incomplete_details":metadata.incomplete_details.as_ref(), "instructions":metadata.instructions, "text":metadata.text.clone(),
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
    let text = part.get_mut("text")?.take();
    match text {
        Value::String(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

/// The model that answered, under the provider the caller asked for.
fn response_model(response: &Value, requested: &str) -> String {
    let provider = requested
        .split_once('/')
        .map_or("", |(provider, _)| provider);
    match response["model"].as_str().filter(|model| !model.is_empty()) {
        Some(model)
            if model
                .strip_prefix(provider)
                .is_some_and(|rest| rest.starts_with('/')) =>
        {
            model.to_owned()
        }
        Some(model) => format!("{provider}/{model}"),
        None => requested.to_owned(),
    }
}

fn incomplete_details(response: &Value) -> Option<Value> {
    response
        .get("incomplete_details")
        .filter(|details| !details.is_null())
        .cloned()
}

fn response_status(response: &Value) -> Option<Status> {
    match response["status"].as_str()? {
        "completed"
            if response
                .get("incomplete_details")
                .is_none_or(Value::is_null) =>
        {
            Some(Status::Completed)
        }
        "completed" | "incomplete" => Some(Status::Incomplete),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Status, response_status};

    #[test]
    fn accepts_only_terminal_response_statuses_and_keeps_incomplete() {
        assert!(matches!(
            response_status(&json!({"status":"completed"})),
            Some(Status::Completed)
        ));
        assert!(matches!(
            response_status(&json!({"status":"incomplete"})),
            Some(Status::Incomplete)
        ));
        assert!(matches!(
            response_status(&json!({
                "status":"completed",
                "incomplete_details":{"reason":"max_output_tokens"}
            })),
            Some(Status::Incomplete)
        ));
        for status in ["in_progress", "queued", "failed", "cancelled", "unknown"] {
            assert!(response_status(&json!({"status":status})).is_none());
        }
        for status in ["completed", "incomplete"] {
            assert!(response_status(&json!({"status":status,"incomplete_details":null})).is_some());
        }
        assert!(
            response_status(
                &json!({"status":"incomplete","incomplete_details":{"reason":"content_filter"}})
            )
            .is_some()
        );
        assert!(response_status(&json!({})).is_none());
    }

    #[test]
    fn refusal_only_response_is_returned_and_stored_as_a_refusal_part() {
        let input = super::super::request::Create {
            agent_id: Some("agent_test"),
            previous_response_id: None,
            conversation_id: None,
            model: None,
            instructions: None,
            request_context: None,
            messages: Vec::new(),
            store: true,
            stream: false,
            text: None,
            text_format: None,
        };
        let response = json!({
            "id":"resp_refusal",
            "status":"completed",
            "output":[{"type":"message","role":"assistant","content":[{
                "type":"refusal","refusal":"I cannot help with that request."
            }]}]
        });
        let record = super::Record::new(
            &input,
            "agent_test",
            "openai/test",
            "test-version",
            10,
            &response,
            None,
        )
        .expect("a terminal refusal is a usable response");

        let public = record.public();
        assert_eq!(public["status"], "completed");
        assert_eq!(
            public["output"][0]["content"],
            json!([{
                "type":"refusal","refusal":"I cannot help with that request."
            }])
        );
        assert!(public["completed_at"].as_i64().is_some());

        let stored = record.content();
        assert_eq!(
            stored["parts"],
            json!([{
                "type":"text","text":"I cannot help with that request."
            }])
        );
        assert_eq!(stored["metadata"]["scarlett"]["response"]["refusal"], true);
    }

    #[test]
    fn incomplete_status_and_details_survive_public_and_storage_serialization() {
        let details = json!({"reason":"max_output_tokens"});
        let input = super::super::request::Create {
            agent_id: Some("agent_test"),
            previous_response_id: None,
            conversation_id: None,
            model: None,
            instructions: None,
            request_context: None,
            messages: Vec::new(),
            store: true,
            stream: false,
            text: None,
            text_format: None,
        };
        let response = json!({
            "status":"incomplete",
            "incomplete_details":details,
            "output":[{
                "type":"message",
                "role":"assistant",
                "content":[{"type":"output_text","text":"partial answer"}]
            }]
        });
        let record = super::Record::new(
            &input,
            "agent_test",
            "openai/test",
            "test-version",
            10,
            &response,
            None,
        )
        .expect("incomplete response with text is recordable");

        let public = record.public();
        assert_eq!(public["status"], "incomplete");
        assert_eq!(public["incomplete_details"], details.clone());
        assert_eq!(public["completed_at"], Value::Null);
        assert_eq!(public["output"][0]["status"], "incomplete");

        let stored = record.content();
        assert_eq!(
            stored["metadata"]["scarlett"]["response"]["status"],
            "incomplete"
        );
        let metadata: super::Metadata =
            serde_json::from_value(stored["metadata"]["scarlett"]["response"].clone())
                .expect("stored response metadata deserializes");
        assert!(matches!(metadata.status, Status::Incomplete));
        assert_eq!(metadata.output_items[0]["status"], "incomplete");
        assert_eq!(metadata.incomplete_details, Some(details.clone()));
        let mut older_metadata = stored["metadata"]["scarlett"]["response"].clone();
        assert_eq!(
            older_metadata
                .as_object_mut()
                .expect("stored metadata is an object")
                .remove("incompleteDetails"),
            Some(details)
        );
        let older_data: super::Metadata = serde_json::from_value(older_metadata)
            .expect("older stored response metadata remains readable");
        assert_eq!(older_data.incomplete_details, None);
    }
}

fn output_item(id: &str, status: Status, text: &str, refusal: bool) -> Value {
    let part = if refusal {
        json!({"type":"refusal","refusal":text})
    } else {
        json!({"type":"output_text","text":text,"annotations":[],"logprobs":[]})
    };
    json!({"id":id,"type":"message","role":"assistant","status":status,"content":[part]})
}

/// The answer alone, for callers that keep no response record.
pub(super) fn answer(response: &Value, model: &str) -> Option<Value> {
    let status = response_status(response)?;
    let (text, refusal) = provider_text(response)?;
    Some(json!({
        "text": text,
        "refusal": refusal,
        "status": status,
        "model": response_model(response, model),
        "usage": usage(&response["usage"]),
    }))
}

fn provider_text(response: &Value) -> Option<(String, bool)> {
    let mut items = response
        .get("output")?
        .as_array()?
        .iter()
        .filter(|item| item["type"] != "reasoning");
    let message = items.next()?;
    if items.next().is_some() || message["type"] != "message" || message["role"] != "assistant" {
        return None;
    }
    let content = message.get("content")?.as_array()?;
    if let [part] = content.as_slice()
        && part["type"] == "refusal"
    {
        let text = part["refusal"].as_str()?;
        return (!text.is_empty() && text.len() <= MAX_TEXT_BYTES).then(|| (text.to_owned(), true));
    }
    let text = content.iter().try_fold(String::new(), |mut text, part| {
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
    (!text.is_empty()).then_some((text, false))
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
