use gloo_net::http::Request;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api;

pub(super) const AGENT_METADATA_KEY: &str = "scarlettChat";
pub(super) const MAX_MESSAGES: usize = 200;
pub(super) const MAX_HISTORY_CHARS: usize = 200_000;
const MAX_CONTENT_JSON_BYTES: usize = 1024 * 1024;
const MAX_CONTENT_DEPTH: usize = 4;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Agent {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) memory: Option<Value>,
}

impl Agent {
    pub(super) fn read_only(&self) -> bool {
        let memory = self.memory.as_ref();
        memory
            .and_then(|memory| memory.get("readOnly"))
            .or_else(|| memory.and_then(|memory| memory.pointer("/config/options/readOnly")))
            .or_else(|| memory.and_then(|memory| memory.pointer("/options/readOnly")))
            == Some(&Value::Bool(true))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Thread {
    pub(super) id: String,
    pub(super) resource_id: String,
    #[serde(default)]
    pub(super) title: Option<String>,
    #[serde(default)]
    pub(super) metadata: Option<Value>,
}

impl Thread {
    pub(super) fn agent_id(&self) -> Option<&str> {
        self.metadata
            .as_ref()?
            .get(AGENT_METADATA_KEY)?
            .get("agentId")?
            .as_str()
            .filter(|id| !id.is_empty())
    }

    pub(super) fn title(&self) -> &str {
        self.title
            .as_deref()
            .filter(|title| !title.is_empty())
            .unwrap_or("Conversation")
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Message {
    pub(super) id: String,
    pub(super) role: String,
    pub(super) content: Value,
    #[serde(default)]
    pub(super) created_at: Option<String>,
}

impl Message {
    pub(super) fn text(&self) -> String {
        content_text(&self.content)
    }

    fn wire(&self) -> Option<Value> {
        let role = match self.role.as_str() {
            "user" => "user",
            "assistant" => "assistant",
            _ => return None,
        };
        Some(json!({"role": role, "content": self.text()}))
    }
}

#[derive(Deserialize)]
struct MessagePage {
    #[serde(default)]
    messages: Vec<Message>,
}

#[derive(Deserialize)]
struct SavedMessages {
    #[serde(default)]
    messages: Vec<Message>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AbortResult {
    pub(super) aborted: bool,
    pub(super) reason: Option<String>,
}

pub(super) fn content_text(content: &Value) -> String {
    content_text_at(content, 0)
}

fn content_text_at(content: &Value, depth: usize) -> String {
    match content {
        Value::String(text)
            if depth < MAX_CONTENT_DEPTH
                && text.len() <= MAX_CONTENT_JSON_BYTES
                && (text.starts_with('{') || text.starts_with('[')) =>
        {
            serde_json::from_str::<Value>(text)
                .ok()
                .map_or_else(|| text.clone(), |parsed| content_text_at(&parsed, depth + 1))
        }
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts_text(parts),
        Value::Object(_) => content
            .get("parts")
            .and_then(Value::as_array)
            .map_or_else(String::new, |parts| parts_text(parts)),
        _ => String::new(),
    }
}

fn parts_text(parts: &[Value]) -> String {
    parts
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn stored_content(text: &str) -> Value {
    json!({"format": 2, "parts": [{"type": "text", "text": text}]})
}

pub(super) fn agent_metadata(agent_id: &str) -> Value {
    json!({AGENT_METADATA_KEY: {"agentId": agent_id}})
}

async fn send<T: for<'de> Deserialize<'de>>(
    request: gloo_net::http::Request,
) -> Result<T, String> {
    let response = request.send().await.map_err(|error| error.to_string())?;
    api::decode(response).await.map_err(|error| error.to_string())
}

fn get(project: &str, url: &str) -> Result<gloo_net::http::Request, String> {
    Request::get(url)
        .header("accept", "application/json")
        .header("x-scarlett-project", project)
        .build()
        .map_err(|error| error.to_string())
}

fn post(project: &str, url: &str) -> gloo_net::http::RequestBuilder {
    Request::post(url)
        .header("accept", "application/json")
        .header("x-scarlett-project", project)
}

pub(super) async fn agents(project: &str) -> Result<Vec<Agent>, String> {
    let mut entries = send::<std::collections::BTreeMap<String, Agent>>(get(
        project,
        "/api/agents?partial=true",
    )?)
    .await?
    .into_values()
    .collect::<Vec<_>>();
    entries.sort_by(|left, right| left.name.cmp(&right.name).then(left.id.cmp(&right.id)));
    Ok(entries)
}

pub(super) async fn agent(project: &str, agent_id: &str) -> Result<Agent, String> {
    let url = format!("/api/agents/{}", api::encode(agent_id));
    send(get(project, &url)?).await
}

pub(super) async fn create_thread(
    project: &str,
    agent_id: &str,
    resource_id: &str,
    title: &str,
) -> Result<Thread, String> {
    let url = format!(
        "/api/memory/threads?agentId={}",
        api::encode(agent_id)
    );
    let body = json!({
        "resourceId": resource_id,
        "title": title,
        "metadata": agent_metadata(agent_id),
    });
    let request = post(project, &url).json(&body).map_err(|error| error.to_string())?;
    send(request).await
}

pub(super) async fn load_thread(project: &str, thread_id: &str) -> Result<Thread, String> {
    let url = format!("/api/memory/threads/{}", api::encode(thread_id));
    send(get(project, &url)?).await
}

pub(super) async fn load_messages(
    project: &str,
    thread_id: &str,
    agent_id: &str,
) -> Result<Vec<Message>, String> {
    let url = format!(
        "/api/memory/threads/{}/messages?agentId={}&perPage=false",
        api::encode(thread_id),
        api::encode(agent_id)
    );
    let page = send::<MessagePage>(get(project, &url)?).await?;
    if page.messages.len() > MAX_MESSAGES {
        return Err("This conversation exceeds the display limit.".into());
    }
    Ok(page.messages)
}

pub(super) async fn save_message(
    project: &str,
    agent_id: &str,
    thread_id: &str,
    resource_id: &str,
    role: &str,
    text: &str,
) -> Result<Message, String> {
    let message = json!({
        "threadId": thread_id,
        "resourceId": resource_id,
        "role": role,
        "content": stored_content(text),
    });
    let url = format!("/api/memory/save-messages?agentId={}", api::encode(agent_id));
    let request = post(project, &url)
        .json(&json!({"messages": [message]}))
        .map_err(|error| error.to_string())?;
    let saved = send::<SavedMessages>(request).await?;
    saved
        .messages
        .into_iter()
        .next()
        .ok_or_else(|| "The server did not return the saved message.".to_owned())
}

pub(super) async fn abort(
    project: &str,
    agent_id: &str,
    thread_id: &str,
    resource_id: &str,
    run_id: Option<&str>,
) -> Result<AbortResult, String> {
    let url = format!("/api/agents/{}/threads/abort", api::encode(agent_id));
    let mut body = json!({"threadId": thread_id, "resourceId": resource_id});
    if let Some(run_id) = run_id {
        body["expectedRunId"] = json!(run_id);
    }
    let request = post(project, &url).json(&body).map_err(|error| error.to_string())?;
    send(request).await
}

pub(super) fn turn_body(messages: Vec<Value>, resource_id: &str, thread_id: &str) -> Value {
    json!({
        "messages": messages,
        "memory": {"resource": resource_id, "thread": thread_id},
    })
}

pub(super) fn history(messages: &[Message], extra: Option<(&str, &str)>) -> Vec<Value> {
    let mut total = 0usize;
    let mut wire = Vec::new();
    for message in messages.iter().rev().take(MAX_MESSAGES) {
        let text = message.text();
        let length = text.chars().count();
        if total.saturating_add(length) > MAX_HISTORY_CHARS {
            break;
        }
        total += length;
        if let Some(turn) = message.wire() {
            wire.push(turn);
        }
    }
    wire.reverse();
    if let Some((role, text)) = extra {
        wire.push(json!({"role": role, "content": text}));
    }
    wire
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_body_matches_server_stream_shape() {
        let body = turn_body(vec![json!({"role": "user", "content": "hi"})], "res-1", "thread-1");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"], "hi");
        assert_eq!(body["memory"]["resource"], "res-1");
        assert_eq!(body["memory"]["thread"], "thread-1");
    }

    #[test]
    fn history_builds_role_content_turns() {
        let wire = history(&[], Some(("user", "hello")));
        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0]["role"], "user");
        assert_eq!(wire[0]["content"], "hello");
    }
}
