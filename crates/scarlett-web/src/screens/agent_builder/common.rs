use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde_json::Value;

use super::api::{ClientError, StreamEvent};

pub const MAX_EVENT_BYTES: usize = 256 * 1024;
pub const MAX_STREAM_EVENTS: usize = 65_536;
pub const IDLE_TIMEOUT_MS: u64 = 60_000;
pub const HEARTBEAT_COMMENT: &str = "heartbeat";
const MAX_RECONNECT_ATTEMPTS: u32 = 8;
const RECONNECT_RESET_MS: u64 = 30_000;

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
    let bytes = source.as_bytes();
    let mut index = 0;
    let mut pending_break = None;
    while index < bytes.len() {
        let delimiter = match bytes[index] {
            b'\r' if bytes.get(index + 1) == Some(&b'\n') => 2,
            b'\r' | b'\n' => 1,
            _ => 0,
        };
        if delimiter == 0 {
            pending_break = None;
            index += 1;
            continue;
        }
        if let Some((start, end)) = pending_break
            && end == index
        {
            if index + delimiter == bytes.len() && delimiter == 1 && bytes[index] == b'\r' {
                return None;
            }
            return Some((start, index + delimiter - start));
        }
        pending_break = Some((index, index + delimiter));
        index += delimiter;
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

pub fn finish_sse(buffer: &mut String) -> Result<Vec<StreamEvent>, ClientError> {
    let mut events = drain_sse(buffer)?;
    if !buffer.trim().is_empty() {
        events.extend(decode_sse_frame(buffer));
        buffer.clear();
    }
    Ok(events)
}

pub fn message_text(message: &Value) -> String {
    let content = message.get("content");
    if let Some(text) = content.and_then(Value::as_str) {
        return text.to_owned();
    }
    let parts = content
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
        .or_else(|| message.get("parts").and_then(Value::as_array));
    parts
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

fn now_ms() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now() as u64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0)
    }
}

pub fn session_expired(error: &ClientError) -> bool {
    error.status == Some(401)
}

pub fn permission_denied(error: &ClientError) -> bool {
    error.status == Some(403)
}

pub fn append_assistant_text(messages: &mut Vec<Value>, id: Option<String>, text: &str) {
    if text.is_empty() {
        return;
    }
    let appendable = messages.last().is_some_and(|message| {
        message.get("role").and_then(Value::as_str) == Some("assistant")
            && message.get("id").and_then(Value::as_str) == id.as_deref()
            && message.get("content").is_some_and(Value::is_string)
    });
    if appendable {
        let index = messages.len().saturating_sub(1);
        let previous = messages[index]
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        messages[index]["content"] = Value::String(previous + text);
        return;
    }
    let mut message = serde_json::json!({"role": "assistant", "content": text});
    if let Some(id) = id {
        message["id"] = Value::String(id);
    }
    messages.push(message);
}

pub fn text_delta(chunk: &Value) -> (Option<String>, &str) {
    let payload = chunk.get("payload");
    let id = payload
        .and_then(|payload| payload.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let text = payload
        .and_then(|payload| payload.get("text"))
        .and_then(Value::as_str)
        .or_else(|| chunk.get("textDelta").and_then(Value::as_str))
        .or_else(|| chunk.get("text").and_then(Value::as_str))
        .unwrap_or_default();
    (id, text)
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
    #[cfg(test)]
    DELAYS.with(|delays| delays.lock().unwrap().push(milliseconds));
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

pub fn retryable_stream_error(error: &ClientError) -> bool {
    error.status.is_none()
        || error
            .status
            .is_some_and(|status| status >= 500 && status != 501)
}

pub const STREAM_RETRY_TEST_ID: &str = "agent-builder-stream-retry";

pub async fn subscribe_stream(
    client: super::BuilderClient,
    agent_id: String,
    mut input: super::SubscribeInput,
    mut on_event: impl FnMut(StreamEvent),
) -> ClientError {
    let mut attempt = 0_u32;
    let mut clean_streak = 0_u32;
    loop {
        input.with_initial_history = true;
        let started = now_ms();
        let result = {
            let mut forward = |event: StreamEvent| on_event(event);
            client
                .subscribe_live(&agent_id, input.clone(), &mut forward)
                .await
        };
        if now_ms().saturating_sub(started) >= RECONNECT_RESET_MS {
            attempt = 0;
            clean_streak = 0;
        }
        let error = match result {
            Ok(()) => {
                clean_streak = clean_streak.saturating_add(1);
                sleep_ms(super::model::reconnect_delay(clean_streak)).await;
                continue;
            }
            Err(error) => {
                clean_streak = 0;
                if !retryable_stream_error(&error) {
                    return error;
                }
                error
            }
        };
        if attempt >= MAX_RECONNECT_ATTEMPTS {
            return error;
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

pub fn project_is_current(
    selected: Option<crate::screens::SelectedProject>,
    project_id: &str,
) -> bool {
    selected.is_none_or(|selected| selected.0.peek().as_deref() == Some(project_id))
}

pub fn thread_id_for(access: &super::AccessContext, agent_id: &str) -> String {
    match access.user_id.as_deref() {
        Some(user) => format!("{user}-{agent_id}"),
        None => agent_id.to_owned(),
    }
}

#[cfg(test)]
thread_local! {
    static DELAYS: std::sync::Mutex<Vec<u64>> = const { std::sync::Mutex::new(Vec::new()) };
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::AccessContext;
    use super::super::BuilderClient;
    use super::super::api::test_support::{ScriptedTransport, Session, block_on, subscribe_input};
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
        assert_eq!(next_sse_frame("data: 1\r\n\nnext"), Some((7, 3)));
        assert_eq!(next_sse_frame("data: 1\n\r\nnext"), Some((7, 3)));
        assert_eq!(next_sse_frame("data: 1\r\rnext"), Some((7, 2)));
        assert_eq!(next_sse_frame("data: partial"), None);
        assert_eq!(next_sse_frame(""), None);
    }

    #[test]
    fn a_split_crlf_after_a_break_stays_incomplete() {
        assert_eq!(next_sse_frame("data: 1\r\n\r"), None);
        assert_eq!(next_sse_frame("data: 1\r\n\r\n"), Some((7, 4)));
        assert_eq!(next_sse_frame("data: 1\r\r"), None);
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
    fn final_chunk_drains_complete_frames_before_the_remainder() {
        let mut buffer = "data: {\"type\":\"start\"}\n\ndata: {\"type\":\"finish\"}".to_owned();
        let events = finish_sse(&mut buffer).unwrap();
        assert_eq!(events.len(), 2);
        assert!(buffer.is_empty());
        assert!(matches!(&events[0], StreamEvent::Data(value) if value["type"] == "start"));
        assert!(matches!(&events[1], StreamEvent::Data(value) if value["type"] == "finish"));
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
    fn project_guards_allow_missing_context_and_reject_a_different_project() {
        assert!(project_is_current(None, "project-1"));
        fn fixture() -> dioxus::prelude::Element {
            let mut selected = dioxus::prelude::use_signal(|| Some("project-1".to_owned()));
            let context = crate::screens::SelectedProject(selected);
            assert!(project_is_current(Some(context), "project-1"));
            assert!(!project_is_current(Some(context), "project-2"));
            selected.set(Some("project-2".to_owned()));
            assert!(!project_is_current(Some(context), "project-1"));
            assert!(project_is_current(Some(context), "project-2"));
            rsx! {}
        }
        let mut dom = dioxus::prelude::VirtualDom::new(fixture);
        dom.rebuild_in_place();
    }

    #[test]
    fn text_deltas_read_payload_ids_and_append_to_the_matching_message() {
        let mut messages = vec![serde_json::json!({"role": "user", "content": "hello"})];
        let chunk = serde_json::json!({
            "type": "text-delta",
            "payload": {"id": "assistant-1", "text": "Hi"}
        });
        let (id, text) = text_delta(&chunk);
        append_assistant_text(&mut messages, id, text);
        let chunk = serde_json::json!({
            "type": "text-delta",
            "payload": {"id": "assistant-1", "text": " there"}
        });
        let (id, text) = text_delta(&chunk);
        append_assistant_text(&mut messages, id, text);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["content"], "Hi there");
        assert_eq!(messages[1]["id"], "assistant-1");
        let chunk = serde_json::json!({"type": "text-delta", "textDelta": "!"});
        let (id, text) = text_delta(&chunk);
        append_assistant_text(&mut messages, id, text);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[2]["content"], "!");
    }

    #[test]
    fn object_content_renders_its_text_parts() {
        let message = serde_json::json!({
            "role": "assistant",
            "content": {"format": 2, "parts": [{"type": "text", "text": "Hello"}, {"type": "text", "text": " world"}]}
        });
        assert_eq!(message_text(&message), "Hello world");
    }

    #[test]
    fn two_replies_and_a_clean_close_need_no_retry_click() {
        let (client, transport) = scripted(vec![
            Session::Events(vec![
                StreamEvent::Data(serde_json::json!({
                    "type": "text-delta",
                    "payload": {"id": "first-reply", "text": "First reply"}
                })),
                StreamEvent::Data(serde_json::json!({"type": "finish"})),
            ]),
            Session::Events(Vec::new()),
            Session::Events(vec![
                StreamEvent::Data(serde_json::json!({
                    "type": "text-delta",
                    "payload": {"id": "second-reply", "text": "Second reply"}
                })),
                StreamEvent::Data(serde_json::json!({"type": "finish"})),
            ]),
            Session::Error(ClientError::new(Some(400), "stop")),
        ]);
        let received = std::sync::Mutex::new(Vec::new());
        let error = block_on(subscribe_stream(
            client,
            "agent-1".into(),
            subscribe_input(),
            |event| {
                if let StreamEvent::Data(value) = event
                    && let Some(text) = value
                        .get("payload")
                        .and_then(|payload| payload.get("text"))
                        .and_then(Value::as_str)
                {
                    received.lock().unwrap().push(text.to_owned());
                }
            },
        ));
        assert_eq!(error.status, Some(400));
        assert_eq!(
            *received.lock().unwrap(),
            vec!["First reply".to_owned(), "Second reply".to_owned()]
        );
        assert_eq!(transport.requests.lock().unwrap().len(), 4);
    }

    #[test]
    fn clean_closes_do_not_spend_the_failure_budget() {
        let clean_closes = MAX_RECONNECT_ATTEMPTS + 2;
        let sessions = (0..clean_closes)
            .map(|_| Session::Events(Vec::new()))
            .chain(
                (0..=MAX_RECONNECT_ATTEMPTS)
                    .map(|_| Session::Error(ClientError::new(Some(503), "unavailable"))),
            )
            .collect::<Vec<_>>();
        let (client, transport) = scripted(sessions);
        let error = subscribe(&client);
        assert_eq!(error.message, "unavailable");
        assert_eq!(
            transport.requests.lock().unwrap().len(),
            (clean_closes + MAX_RECONNECT_ATTEMPTS + 1) as usize
        );
    }

    #[test]
    fn history_replaces_partial_messages() {
        let mut messages = vec![
            serde_json::json!({"role": "user", "content": "hello"}),
            serde_json::json!({"role": "assistant", "content": "partial"}),
        ];
        let changed = update_thread_history(
            &mut messages,
            &serde_json::json!({"messages": [{"role": "user", "content": "hello"}]}),
        );
        assert!(changed);
        assert_eq!(messages.len(), 1);
        let unchanged = update_thread_history(
            &mut messages,
            &serde_json::json!({"messages": [{"role": "user", "content": "hello"}]}),
        );
        assert!(!unchanged);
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

    fn scripted(sessions: Vec<Session>) -> (BuilderClient, Arc<ScriptedTransport>) {
        let transport = Arc::new(ScriptedTransport::new(sessions));
        (
            BuilderClient::new(transport.clone(), "project-1"),
            transport,
        )
    }

    fn subscribe(client: &BuilderClient) -> ClientError {
        block_on(subscribe_stream(
            client.clone(),
            "agent-1".into(),
            subscribe_input(),
            |_| {},
        ))
    }

    #[test]
    fn forbidden_subscriptions_are_not_retried() {
        let transport = Arc::new(ScriptedTransport::new([Session::Error(ClientError::new(
            Some(403),
            "denied",
        ))]));
        let error = block_on(subscribe_stream(
            BuilderClient::new(transport.clone(), "project-1"),
            "agent-1".into(),
            subscribe_input(),
            |_| {},
        ));
        assert_eq!(error.status, Some(403));
        assert_eq!(transport.requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn clean_eof_reconnects_with_a_growing_delay() {
        DELAYS.with(|delays| delays.lock().unwrap().clear());
        let clean_closes = 4_u32;
        let sessions = (0..clean_closes)
            .map(|_| Session::Events(Vec::new()))
            .chain([Session::Error(ClientError::new(Some(400), "stop"))])
            .collect::<Vec<_>>();
        let (client, transport) = scripted(sessions);
        let error = subscribe(&client);
        assert_eq!(error.status, Some(400));
        assert_eq!(
            transport.requests.lock().unwrap().len(),
            clean_closes as usize + 1
        );
        let delays = DELAYS.with(|delays| delays.lock().unwrap().clone());
        assert_eq!(
            delays,
            (1..=clean_closes)
                .map(super::super::model::reconnect_delay)
                .collect::<Vec<_>>()
        );
        assert!(delays.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn clean_close_delay_saturates_at_the_maximum() {
        DELAYS.with(|delays| delays.lock().unwrap().clear());
        let clean_closes = 20_u32;
        let sessions = (0..clean_closes)
            .map(|_| Session::Events(Vec::new()))
            .chain([Session::Error(ClientError::new(Some(400), "stop"))])
            .collect::<Vec<_>>();
        let (client, transport) = scripted(sessions);
        let error = subscribe(&client);
        assert_eq!(error.status, Some(400));
        let delays = DELAYS.with(|delays| delays.lock().unwrap().clone());
        assert_eq!(delays.len(), clean_closes as usize);
        assert_eq!(delays.last(), Some(&10_000));
        assert!(delays.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn not_implemented_is_not_retried() {
        let (client, transport) = scripted(vec![Session::Error(ClientError::new(
            Some(501),
            "unsupported",
        ))]);
        let error = subscribe(&client);
        assert_eq!(error.status, Some(501));
        assert_eq!(transport.requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn short_lived_sessions_do_not_reset_the_reconnect_budget() {
        let mut sessions = (0..MAX_RECONNECT_ATTEMPTS)
            .map(|_| {
                Session::EventsError(
                    vec![StreamEvent::Comment(HEARTBEAT_COMMENT.into())],
                    ClientError::new(None, "dropped"),
                )
            })
            .collect::<Vec<_>>();
        sessions.push(Session::Error(ClientError::new(None, "dropped")));
        let (client, transport) = scripted(sessions);
        let error = subscribe(&client);
        assert_eq!(error.message, "dropped");
        assert_eq!(
            transport.requests.lock().unwrap().len(),
            MAX_RECONNECT_ATTEMPTS as usize + 1
        );
    }

    #[test]
    fn retry_exhaustion_returns_the_last_server_error() {
        let transport = Arc::new(ScriptedTransport::new(
            (0..=MAX_RECONNECT_ATTEMPTS)
                .map(|_| Session::Error(ClientError::new(Some(503), "unavailable"))),
        ));
        let error = block_on(subscribe_stream(
            BuilderClient::new(transport.clone(), "project-1"),
            "agent-1".into(),
            subscribe_input(),
            |_| {},
        ));
        assert_eq!(error.message, "unavailable");
        assert_eq!(
            transport.requests.lock().unwrap().len(),
            MAX_RECONNECT_ATTEMPTS as usize + 1
        );
    }

    #[test]
    fn a_new_run_starts_a_new_bubble_instead_of_editing_an_older_answer() {
        let mut messages = vec![
            serde_json::json!({"role": "user", "content": "first"}),
            serde_json::json!({"role": "assistant", "id": "stable-id", "content": "old answer"}),
            serde_json::json!({"role": "user", "content": "second"}),
        ];
        append_assistant_text(&mut messages, Some("stable-id".into()), "new");
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[1]["content"], "old answer");
        assert_eq!(messages[3]["content"], "new");
        append_assistant_text(&mut messages, Some("stable-id".into()), " answer");
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[3]["content"], "new answer");
    }

    #[test]
    fn structured_assistant_content_is_never_overwritten_by_a_text_delta() {
        let structured =
            serde_json::json!({"format": 2, "parts": [{"type": "text", "text": "kept"}]});
        let mut messages = vec![serde_json::json!({
            "role": "assistant",
            "id": "stable-id",
            "content": structured.clone()
        })];
        append_assistant_text(&mut messages, Some("stable-id".into()), "delta");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["content"], structured);
        assert_eq!(messages[1]["content"], "delta");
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
