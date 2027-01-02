use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde_json::Value;

use super::api::{ClientError, StreamEvent};

pub const MAX_EVENT_BYTES: usize = 256 * 1024;
pub const MAX_STREAM_EVENTS: usize = 65_536;
pub const IDLE_TIMEOUT_MS: u64 = 60_000;
pub const HEARTBEAT_COMMENT: &str = "heartbeat";
const MAX_RECONNECT_ATTEMPTS: u32 = 8;

pub fn parse_query(search: &str) -> BTreeMap<String, Vec<String>> {
    let mut query: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, value) in form_urlencoded::parse(search.trim_start_matches('?').as_bytes()) {
        query
            .entry(key.into_owned())
            .or_default()
            .push(value.into_owned());
    }
    query
}

#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Loading,
    Ready(T),
    Failed(ClientError),
}

pub fn next_sse_frame(source: &str) -> Option<(usize, usize)> {
    let mut search = source;
    let mut offset = 0;
    while !search.is_empty() {
        if let Some(position) = search.find("\n\n") {
            return Some((offset + position, 2));
        }
        if let Some(position) = search.find("\r\n\r\n") {
            return Some((offset + position, 4));
        }
        if let Some(position) = search.find('\n') {
            let rest = &search[position + 1..];
            offset += position + 1;
            search = rest;
            continue;
        }
        return None;
    }
    None
}

pub fn drain_records(
    buffer: &mut String,
    final_chunk: bool,
) -> Result<Vec<StreamEvent>, ClientError> {
    let mut events = Vec::new();
    while let Some(end) = buffer.find('\u{1e}') {
        let record = buffer[..end].trim().to_owned();
        buffer.drain(..=end);
        if record.is_empty() {
            continue;
        }
        let value = serde_json::from_str(&record).map_err(|error| {
            ClientError::new(
                None,
                format!("The server sent an invalid stream record: {error}"),
            )
        })?;
        events.push(StreamEvent::Data(value));
        if events.len() > MAX_STREAM_EVENTS {
            return Err(ClientError::new(
                None,
                "The server sent too many stream events.",
            ));
        }
    }
    if final_chunk && !buffer.trim().is_empty() {
        let record = std::mem::take(buffer);
        let value = serde_json::from_str(record.trim()).map_err(|error| {
            ClientError::new(
                None,
                format!("The server sent an invalid final stream record: {error}"),
            )
        })?;
        events.push(StreamEvent::Data(value));
    }
    if buffer.len() > MAX_EVENT_BYTES {
        return Err(ClientError::new(
            None,
            "A stream record exceeded the size limit.",
        ));
    }
    Ok(events)
}

pub fn decode_sse_frame(frame: &str) -> Vec<StreamEvent> {
    let mut data = String::new();
    let mut comments = Vec::new();
    for line in frame.lines() {
        if let Some(rest) = line.strip_prefix(':') {
            comments.push(rest.trim().to_owned());
        } else if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    let mut events: Vec<StreamEvent> = comments.into_iter().map(StreamEvent::Comment).collect();
    if !data.is_empty() {
        match serde_json::from_str::<Value>(&data) {
            Ok(value) => events.push(StreamEvent::Data(value)),
            Err(_) => events.push(StreamEvent::Comment(data)),
        }
    }
    events
}

pub fn drain_sse(buffer: &mut String) -> Result<Vec<StreamEvent>, ClientError> {
    let mut events = Vec::new();
    while let Some((length, delimiter)) = next_sse_frame(buffer) {
        if length > MAX_EVENT_BYTES {
            return Err(ClientError::new(
                None,
                "The server sent an oversized stream event.",
            ));
        }
        events.extend(decode_sse_frame(&buffer[..length]));
        buffer.drain(..length + delimiter);
    }
    if buffer.len() > MAX_EVENT_BYTES {
        return Err(ClientError::new(
            None,
            "The server sent an oversized stream event.",
        ));
    }
    Ok(events)
}

pub fn session_expired(error: &ClientError) -> bool {
    error.status == Some(401)
}

pub fn permission_denied(error: &ClientError) -> bool {
    error.status == Some(403)
}

pub fn update_thread_history(history: &mut Vec<Value>, payload: &Value) -> bool {
    let messages = payload
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let changed = history.as_slice() != messages.as_slice();
    if changed {
        *history = messages;
    }
    changed
}

pub fn stream_chunks(events: &[StreamEvent]) -> Vec<&Value> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::Data(value) => Some(value),
            StreamEvent::Comment(_) => None,
        })
        .collect()
}

pub fn stream_comments(events: &[StreamEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::Comment(comment) => Some(comment.as_str()),
            StreamEvent::Data(_) => None,
        })
        .collect()
}

pub fn finish_reason(chunk: &Value) -> Option<&str> {
    chunk
        .get("payload")?
        .get("stepResult")?
        .get("reason")?
        .as_str()
}

pub fn is_heartbeat(event: &StreamEvent) -> bool {
    matches!(event, StreamEvent::Comment(comment) if comment == HEARTBEAT_COMMENT)
}

pub async fn sleep_ms(milliseconds: u64) {
    #[cfg(target_arch = "wasm32")]
    {
        let promise = js_sys::Promise::new(&mut |resolve, _| {
            let _ = web_sys::window().map(|window| {
                window.set_timeout_with_callback_and_timeout_and_arguments_0(
                    &resolve,
                    milliseconds as i32,
                )
            });
        });
        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = milliseconds;
    }
}

pub async fn reconnect_subscribe(
    client: super::BuilderClient,
    agent_id: String,
    mut input: super::SubscribeInput,
    mut attempt: u32,
) -> Result<Vec<StreamEvent>, ClientError> {
    loop {
        input.with_initial_history = true;
        match client.subscribe(&agent_id, input.clone()).await {
            Ok(events) => {
                if events.iter().any(|event| !is_heartbeat(event)) {
                    return Ok(events);
                }
            }
            Err(error) => return Err(error),
        }
        if attempt >= MAX_RECONNECT_ATTEMPTS {
            return Err(ClientError::new(
                None,
                "The agent stream did not become ready. Please try again.",
            ));
        }
        attempt = attempt.saturating_add(1);
        sleep_ms(super::model::reconnect_delay(attempt)).await;
    }
}

pub fn visible_error(error: &ClientError) -> String {
    if error.message.trim().is_empty() {
        "Something went wrong. Please try again.".to_owned()
    } else {
        error.message.clone()
    }
}

pub fn send_blocked(message: &str, sending: bool, subscribed: bool) -> bool {
    message.trim().is_empty() || sending || !subscribed
}

pub fn can_write_agents(access: &super::AccessContext) -> bool {
    access.can_write_agents
}

pub fn can_write_skills(access: &super::AccessContext) -> bool {
    access.can_write_skills
}

pub fn can_use_favorites(access: &super::AccessContext) -> bool {
    access.can_use_favorites
}

pub fn thread_id_for(access: &super::AccessContext, agent_id: &str) -> String {
    match access.user_id.as_deref() {
        Some(user) => format!("{user}-{agent_id}"),
        None => agent_id.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::AccessContext;
    use super::*;

    #[test]
    fn query_parsing_keeps_repeated_keys() {
        let query = parse_query("?runId=abc&runId=def&resume=true&provider=openai");
        assert_eq!(query.get("runId").unwrap(), &["abc", "def"]);
        assert_eq!(query.get("resume").unwrap(), &["true"]);
        assert!(query.get("missing").is_none());
    }

    #[test]
    fn record_separator_frames_handle_fragmentation_and_errors() {
        let mut buffer = "{\"type\":\"start\"}".to_owned();
        buffer.push('\u{1e}');
        buffer.push_str("{\"type\":");
        let events = drain_records(&mut buffer, false).unwrap();
        assert_eq!(events.len(), 1);
        buffer.push_str("\"finish\"}\u{1e}");
        assert_eq!(drain_records(&mut buffer, false).unwrap().len(), 1);
        assert!(buffer.is_empty());
        let mut invalid = "not-json\u{1e}".to_owned();
        assert!(drain_records(&mut invalid, false).is_err());
    }

    #[test]
    fn sse_frames_split_on_double_newlines_only() {
        assert_eq!(next_sse_frame("data: 1\ndata: 2\n\nnext"), Some((15, 2)));
        assert_eq!(next_sse_frame("data: 1\r\n\r\nnext"), Some((7, 4)));
        assert_eq!(next_sse_frame("data: partial"), None);
        assert_eq!(next_sse_frame(""), None);
    }

    #[test]
    fn sse_frames_decode_data_and_heartbeats() {
        let events = decode_sse_frame(": heartbeat\n\ndata: {\"type\":\"finish\"}\n\n");
        assert!(events.contains(&StreamEvent::Comment("heartbeat".into())));
        assert!(
            events.iter().any(
                |event| matches!(event, StreamEvent::Data(value) if value["type"] == "finish")
            )
        );
    }

    #[test]
    fn multi_line_data_is_rejoined_before_json() {
        let events = decode_sse_frame("data: {\"text\":\ndata: \"hello\"}\n\n");
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::Data(value) if value["text"] == "hello"))
        );
    }

    #[test]
    fn drain_keeps_partial_frames_and_rejects_oversize() {
        let mut buffer = "data: {\"a\":1}\n\nRUN".to_owned();
        let events = drain_sse(&mut buffer).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(buffer, "RUN");
        let mut oversized = format!("data: {}\n\n", "x".repeat(MAX_EVENT_BYTES + 1));
        assert!(drain_sse(&mut oversized).is_err());
    }

    #[test]
    fn finish_reason_reads_payload_step_result() {
        let chunk = serde_json::json!({"type":"finish","payload":{"stepResult":{"reason":"stop"}}});
        assert_eq!(finish_reason(&chunk), Some("stop"));
        assert_eq!(finish_reason(&serde_json::json!({"type":"text"})), None);
    }

    #[test]
    fn auth_errors_map_to_visible_states() {
        assert!(session_expired(&ClientError::new(Some(401), "")));
        assert!(permission_denied(&ClientError::new(Some(403), "")));
        assert!(!permission_denied(&ClientError::new(Some(500), "")));
        assert_eq!(
            visible_error(&ClientError::new(Some(500), "  ")),
            "Something went wrong. Please try again."
        );
    }

    #[test]
    fn chat_send_requires_a_draft_and_a_live_subscription() {
        assert!(send_blocked("   ", false, true));
        assert!(send_blocked("hello", true, true));
        assert!(send_blocked("hello", false, false));
        assert!(!send_blocked("hello", false, true));
    }

    #[test]
    fn thread_ids_prefix_the_user() {
        let access = AccessContext {
            user_id: Some("u1".into()),
            ..Default::default()
        };
        assert_eq!(thread_id_for(&access, "a1"), "u1-a1");
        assert_eq!(thread_id_for(&AccessContext::default(), "a1"), "a1");
    }
}
