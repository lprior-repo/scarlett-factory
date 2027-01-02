use std::{future::Future, pin::Pin};

use serde_json::Value;

use super::{api::ClientError, live::RunStreamItem};

pub type StreamFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Clone)]
pub struct StreamUpdate {
    pub items: Vec<RunStreamItem>,
    pub state: StreamState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamState {
    Live,
    Disconnected,
}

pub type StreamUpdateHandler = Box<dyn FnMut(StreamUpdate)>;

pub trait EventStreamClient {
    fn connect(
        &self,
        project_id: &str,
        run_ids: Vec<String>,
        attempt: u64,
        update: StreamUpdateHandler,
    ) -> StreamFuture<'_, Result<(), ClientError>>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HttpEventStreamClient;

impl EventStreamClient for HttpEventStreamClient {
    fn connect(
        &self,
        project_id: &str,
        run_ids: Vec<String>,
        _attempt: u64,
        update: StreamUpdateHandler,
    ) -> StreamFuture<'_, Result<(), ClientError>> {
        let project_id = project_id.to_owned();
        Box::pin(async move { attach_once(&project_id, &run_ids, update).await })
    }
}

#[cfg(target_arch = "wasm32")]
async fn attach_once(
    project_id: &str,
    run_ids: &[String],
    mut update: impl FnMut(StreamUpdate),
) -> Result<(), ClientError> {
    use gloo_net::http::Request;
    use js_sys::Uint8Array;
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::ReadableStreamDefaultReader;

    let query = run_ids
        .iter()
        .map(|id| super::api::encode_public(id))
        .collect::<Vec<_>>()
        .join(",");
    if query.is_empty() {
        return Err(
            ClientError::new(400, "No runs in this project are available to stream.")
                .at(super::api::ATTACH_ROUTE),
        );
    }
    let url = format!("/api/v1/attach?run_id={query}");
    let response = Request::get(&url)
        .header("accept", "text/event-stream")
        .header(super::api::PROJECT_HEADER, project_id)
        .send()
        .await
        .map_err(super::api::transport_error)
        .map_err(|error| error.at(super::api::ATTACH_ROUTE))?;
    if !response.ok() {
        return Err(super::api::response_error(response)
            .await
            .at(super::api::ATTACH_ROUTE));
    }
    let stream = response.body().ok_or_else(|| {
        ClientError::new(0, "The event stream has no response body.").at(super::api::ATTACH_ROUTE)
    })?;
    let reader: ReadableStreamDefaultReader = stream.get_reader().unchecked_into();
    let decoder = web_sys::TextDecoder::new().map_err(|error| {
        ClientError::new(0, format!("Could not decode the event stream: {error:?}"))
            .at(super::api::ATTACH_ROUTE)
    })?;
    let decode_options = web_sys::TextDecodeOptions::new();
    decode_options.set_stream(true);
    let mut pending = String::new();
    let mut items = Vec::new();
    update(StreamUpdate {
        items: Vec::new(),
        state: StreamState::Live,
    });
    loop {
        let result = JsFuture::from(reader.read()).await.map_err(|error| {
            ClientError::new(0, format!("Event stream failed: {error:?}"))
                .at(super::api::ATTACH_ROUTE)
        })?;
        let done = js_sys::Reflect::get(&result, &wasm_bindgen::JsValue::from_str("done"))
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        if done {
            break;
        }
        let value = js_sys::Reflect::get(&result, &wasm_bindgen::JsValue::from_str("value"))
            .map_err(|error| {
                ClientError::new(
                    0,
                    format!("Event stream returned an invalid chunk: {error:?}"),
                )
                .at(super::api::ATTACH_ROUTE)
            })?;
        let bytes = Uint8Array::new(&value);
        let chunk = decoder
            .decode_with_u8_array_and_options(&bytes.to_vec(), &decode_options)
            .map_err(|error| {
                ClientError::new(0, format!("Could not decode the event stream: {error:?}"))
                    .at(super::api::ATTACH_ROUTE)
            })?;
        pending.push_str(&chunk);
        while let Some(end) = pending.find("\n\n") {
            let frame = pending[..end].replace("\r\n", "\n");
            pending.drain(..end + 2);
            if let Some(item) = parse_data_frame(&frame) {
                items.push(item);
            }
        }
        if !items.is_empty() {
            update(StreamUpdate {
                items: std::mem::take(&mut items),
                state: StreamState::Live,
            });
        }
    }
    let final_chunk = decoder.decode_with_u8_array(&[]).map_err(|error| {
        ClientError::new(0, format!("Could not decode the event stream: {error:?}"))
            .at(super::api::ATTACH_ROUTE)
    })?;
    pending.push_str(&final_chunk);
    if let Some(item) = parse_data_frame(&pending) {
        items.push(item);
    }
    if !items.is_empty() {
        update(StreamUpdate {
            items: std::mem::take(&mut items),
            state: StreamState::Live,
        });
    }
    update(StreamUpdate {
        items,
        state: StreamState::Disconnected,
    });
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
async fn attach_once(
    _project_id: &str,
    _run_ids: &[String],
    _update: impl FnMut(StreamUpdate),
) -> Result<(), ClientError> {
    Err(ClientError::new(0, "Event streams require the web renderer.").at(super::api::ATTACH_ROUTE))
}

pub fn parse_data_frame(frame: &str) -> Option<RunStreamItem> {
    let data = frame
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    let payload = serde_json::from_str::<Value>(&data).ok()?;
    RunStreamItem::from_payload(&payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn malformed_and_non_stream_frames_are_dropped() {
        assert!(parse_data_frame("data: nope\n\n").is_none());
        assert!(parse_data_frame("data: {}\n\n").is_none());
        let item = RunStreamItem {
            run_id: "run".into(),
            stream_seq: 1,
            kind: "workflow".into(),
            id: "id".into(),
            recorded_at: 1,
            item: json!({"record":{"body":{"event":"run.started"}}}),
        };
        let frame = format!("data: {}\n\n", serde_json::to_string(&item).unwrap());
        assert_eq!(parse_data_frame(&frame), Some(item));
    }

    #[test]
    fn frames_can_span_chunks_and_use_crlf() {
        let item = RunStreamItem {
            run_id: "run".into(),
            stream_seq: 2,
            kind: "platform".into(),
            id: "id".into(),
            recorded_at: 2,
            item: json!({"record":{"kind":"run.notice"}}),
        };
        let frame = format!(
            "event: message\r\ndata: {}\r\n\r\n",
            serde_json::to_string(&item).unwrap()
        );
        assert_eq!(
            parse_data_frame(
                frame
                    .trim_end_matches("\r\n\r\n")
                    .replace("\r\n", "\n")
                    .as_str()
            ),
            Some(item)
        );
    }
}
