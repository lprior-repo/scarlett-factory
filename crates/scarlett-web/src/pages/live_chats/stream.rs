use gloo_net::http::{Request, Response};
use serde_json::Value;

use crate::api;

#[cfg(target_arch = "wasm32")]
use js_sys::{Reflect, Uint8Array};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::{JsCast, JsValue};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::JsFuture;
#[cfg(target_arch = "wasm32")]
use web_sys::{ReadableStreamDefaultReader, TextDecodeOptions, TextDecoder};

const MAX_EVENT_BYTES: usize = 64 * 1024;
const MAX_STREAM_BYTES: usize = 4 * 1024 * 1024;
const MAX_STREAM_CHUNKS: usize = 16_384;
const MAX_REPLY_CHARS: usize = 262_144;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum StreamUpdate {
    Run(String),
    Text(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct StreamTurn {
    pub(super) text: String,
    pub(super) run_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct StreamState {
    turn: StreamTurn,
    finished: bool,
    failure: Option<String>,
    aborted: bool,
    done: bool,
}

pub(super) async fn send(
    project: &str,
    agent_id: &str,
    body: &Value,
    mut on_update: impl FnMut(StreamUpdate),
) -> Result<StreamTurn, String> {
    let url = format!("/api/agents/{}/stream", api::encode(agent_id));
    #[cfg(test)]
    if let Some(events) = api::test_stream(&url, body.clone(), project) {
        let mut state = StreamState::default();
        for event in events.await.map_err(|error| error.to_string())? {
            if let crate::screens::agent_builder::StreamEvent::Data(value) = event {
                accept_frame(&format!("data: {value}"), &mut state, &mut on_update)?;
            }
        }
        return finish_state(state);
    }
    let response = Request::post(&url)
        .header("accept", "text/event-stream")
        .header("x-scarlett-project", project)
        .json(body)
        .map_err(|error| error.to_string())?
        .send()
        .await
        .map_err(|error| format!("Could not start the chat turn: {error}"))?;
    read_response(response, on_update).await
}

#[cfg(target_arch = "wasm32")]
async fn read_response(
    response: Response,
    on_update: impl FnMut(StreamUpdate),
) -> Result<StreamTurn, String> {
    if !response.ok() {
        let status = response.status();
        return Err(api::decode::<Value>(response)
            .await
            .err()
            .map_or_else(|| format!("Chat turn returned HTTP {status}."), |error| error.to_string()));
    }
    if !response
        .headers()
        .get("content-type")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .starts_with("text/event-stream")
    {
        return Err("Chat turn returned an unexpected response type.".into());
    }
    let body = response
        .body()
        .ok_or_else(|| "Chat turn returned no stream body.".to_owned())?;
    let reader = ReadableStreamDefaultReader::new(&body)
        .map_err(|_| "Could not read the chat stream.".to_owned())?;
    let result = read_stream(&reader, on_update).await;
    let _ = reader.cancel();
    reader.release_lock();
    result
}

#[cfg(not(target_arch = "wasm32"))]
async fn read_response(
    _response: Response,
    _on_update: impl FnMut(StreamUpdate),
) -> Result<StreamTurn, String> {
    Err("Chat turns require the browser build.".into())
}

#[cfg(target_arch = "wasm32")]
async fn read_stream(
    reader: &ReadableStreamDefaultReader,
    mut on_update: impl FnMut(StreamUpdate),
) -> Result<StreamTurn, String> {
    let decoder = TextDecoder::new().map_err(|_| "Could not decode the chat stream.".to_owned())?;
    let options = TextDecodeOptions::new();
    options.set_stream(true);
    let done_key = JsValue::from_str("done");
    let value_key = JsValue::from_str("value");
    let invalid_chunk = || "Chat stream returned an invalid chunk.".to_owned();
    let mut pending = String::new();
    let mut state = StreamState::default();
    let mut bytes_read = 0usize;
    let mut chunks = 0usize;

    loop {
        let result = JsFuture::from(reader.read())
            .await
            .map_err(|_| "Chat stream ended unexpectedly.".to_owned())?;
        let done = Reflect::get(&result, &done_key)
            .map_err(|_| invalid_chunk())?
            .as_bool()
            .ok_or_else(invalid_chunk)?;
        if done {
            pending.push_str(
                &decoder
                    .decode()
                    .map_err(|_| "Could not decode the final chat stream chunk.".to_owned())?,
            );
            drain_frames(&mut pending, |frame| {
                accept_frame(frame, &mut state, &mut on_update)
            })?;
            break;
        }
        chunks += 1;
        if chunks > MAX_STREAM_CHUNKS {
            return Err("Chat stream exceeded the chunk limit.".into());
        }
        let chunk: Uint8Array = Reflect::get(&result, &value_key)
            .map_err(|_| invalid_chunk())?
            .dyn_into()
            .map_err(|_| invalid_chunk())?;
        bytes_read = bytes_read.saturating_add(chunk.length() as usize);
        if bytes_read > MAX_STREAM_BYTES {
            return Err("Chat stream exceeded the response size limit.".into());
        }
        pending.push_str(
            &decoder
                .decode_with_js_u8_array_and_options(&chunk, &options)
                .map_err(|_| "Could not decode the chat stream.".to_owned())?,
        );
        drain_frames(&mut pending, |frame| {
            accept_frame(frame, &mut state, &mut on_update)
        })?;
    }
    finish_state(state)
}

fn finish_state(state: StreamState) -> Result<StreamTurn, String> {
    if state.aborted {
        return Err("Chat turn was aborted.".into());
    }
    if let Some(message) = state.failure {
        return Err(message);
    }
    if state.finished && !state.turn.text.trim().is_empty() {
        return Ok(state.turn);
    }
    if state.finished {
        return Err("The agent finished without a reply.".into());
    }
    Err("Chat stream ended without a successful terminal event.".into())
}

fn event_text(event: &Value) -> Option<String> {
    event.pointer("/payload/text").and_then(Value::as_str).map(str::to_owned)
        .or_else(|| event.pointer("/payload/delta").and_then(Value::as_str).map(str::to_owned))
        .or_else(|| event.pointer("/payload/data/text").and_then(Value::as_str).map(str::to_owned))
}

fn event_error(event: &Value) -> Option<String> {
    event.pointer("/payload/error/message").and_then(Value::as_str).map(str::to_owned)
        .or_else(|| event.pointer("/payload/error").and_then(Value::as_str).map(str::to_owned))
        .or_else(|| event.pointer("/payload/message").and_then(Value::as_str).map(str::to_owned))
        .or_else(|| event.get("error").and_then(Value::as_str).map(str::to_owned))
}

#[cfg(target_arch = "wasm32")]
fn drain_frames(
    pending: &mut String,
    mut accept: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    let mut consumed = 0usize;
    while let Some((length, delimiter)) = next_frame(&pending[consumed..]) {
        if length > MAX_EVENT_BYTES {
            return Err("Chat stream contained an oversized event.".into());
        }
        let end = consumed.saturating_add(length);
        accept(&pending[consumed..end])?;
        consumed = end.saturating_add(delimiter);
    }
    pending.drain(..consumed);
    if pending.len() > MAX_EVENT_BYTES {
        return Err("Chat stream contained an oversized event.".into());
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn next_frame(pending: &str) -> Option<(usize, usize)> {
    let lf = pending.find("\n\n").map(|index| (index, 2));
    let crlf = pending.find("\r\n\r\n").map(|index| (index, 4));
    match (lf, crlf) {
        (Some(left), Some(right)) if left.0 <= right.0 => Some(left),
        (Some(_), Some(right)) => Some(right),
        (Some(frame), None) | (None, Some(frame)) => Some(frame),
        (None, None) => None,
    }
}

#[cfg(any(target_arch = "wasm32", test))]
fn accept_frame(
    frame: &str,
    state: &mut StreamState,
    on_update: &mut impl FnMut(StreamUpdate),
) -> Result<(), String> {
    if frame.len() > MAX_EVENT_BYTES {
        return Err("Chat stream contained an oversized event.".into());
    }
    if state.failure.is_some() || state.aborted || state.finished {
        return Ok(());
    }
    let data = frame
        .lines()
        .filter_map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            line.strip_prefix("data:")
                .map(|value| value.strip_prefix(' ').unwrap_or(value))
                .or((line == "data").then_some(""))
        })
        .collect::<Vec<_>>()
        .join("\n");
    if data.is_empty() {
        return Ok(());
    }
    if data == "[DONE]" {
        state.done = true;
        return Ok(());
    }
    let event: Value = serde_json::from_str(&data)
        .map_err(|_| "Chat stream returned malformed event data.".to_owned())?;
    match event.get("type").and_then(Value::as_str) {
        Some("text-delta") => {
            let text = event_text(&event)
                .ok_or_else(|| "Chat stream returned an invalid text event.".to_owned())?;
            let length = state.turn.text.chars().count().saturating_add(text.chars().count());
            if length > MAX_REPLY_CHARS {
                return Err("Chat turn exceeded the reply size limit.".into());
            }
            state.turn.text.push_str(&text);
            on_update(StreamUpdate::Text(text));
        }
        Some("finish") => state.finished = true,
        Some("error") => {
            state.failure = Some(
                event_error(&event)
                    .unwrap_or_else(|| "The agent could not complete this chat turn.".to_owned()),
            );
        }
        Some("abort") => state.aborted = true,
        _ => {}
    }
    if let Some(run_id) = event.get("runId").and_then(Value::as_str) {
        if state.turn.run_id.as_deref() != Some(run_id) {
            state.turn.run_id = Some(run_id.to_owned());
            on_update(StreamUpdate::Run(run_id.to_owned()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_delta_reads_payload_text() {
        let event = serde_json::from_str(r#"{"type":"text-delta","runId":"r1","from":"AGENT","payload":{"id":"t1","text":"hello"}}"#).unwrap();
        assert_eq!(event_text(&event).as_deref(), Some("hello"));
    }

    #[test]
    fn error_reads_payload_error_message() {
        let event = serde_json::from_str(r#"{"type":"error","runId":"r1","from":"AGENT","payload":{"error":{"message":"boom"}}}"#).unwrap();
        assert_eq!(event_error(&event).as_deref(), Some("boom"));
    }

    #[test]
    fn finish_state_accepts_finished_without_done() {
        let mut state = StreamState::default();
        state.finished = true;
        state.turn.text = "hi".into();
        assert_eq!(finish_state(state).unwrap().text, "hi");
    }

    #[test]
    fn finish_state_rejects_a_reply_without_text() {
        let state = StreamState {
            finished: true,
            ..StreamState::default()
        };
        assert!(finish_state(state).is_err());
    }

    #[test]
    fn finish_state_rejects_no_terminal_event() {
        assert!(finish_state(StreamState::default()).is_err());
    }
}
