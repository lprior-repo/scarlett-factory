use serde_json::Value;

use super::api::{ClientError, RequestSpec, StreamCallback, StreamEvent};

#[cfg(target_arch = "wasm32")]
fn browser_request(
    request: &RequestSpec,
    method: gloo_net::http::Method,
    accept: &str,
) -> gloo_net::http::RequestBuilder {
    let builder = gloo_net::http::RequestBuilder::new(&request.url)
        .method(method)
        .header("accept", accept);
    match &request.project_id {
        Some(project_id) => builder.header("X-Scarlett-Project", project_id),
        None => builder,
    }
}

#[cfg(target_arch = "wasm32")]
async fn browser_send(
    builder: gloo_net::http::RequestBuilder,
    body: Option<Value>,
) -> Result<gloo_net::http::Response, ClientError> {
    let response = match body {
        Some(body) => {
            builder
                .json(&body)
                .map_err(|error| ClientError::new(None, error.to_string()))?
                .send()
                .await
        }
        None => builder.send().await,
    };
    response.map_err(|error| ClientError::new(None, error.to_string()))
}

#[cfg(target_arch = "wasm32")]
async fn stream_response(
    request: RequestSpec,
    accept: &str,
) -> Result<gloo_net::http::Response, ClientError> {
    use gloo_net::http::Method;

    let method = Method::from_bytes(request.method.as_bytes())
        .map_err(|error| ClientError::new(None, error.to_string()))?;
    let builder = browser_request(&request, method, accept);
    let response = browser_send(builder, request.body).await?;
    let status = response.status();
    if !(200..300).contains(&status) {
        let value: Value = response.json().await.unwrap_or(Value::Null);
        return Err(ClientError::new(
            Some(status),
            error_message(&value, status),
        ));
    }
    Ok(response)
}

#[cfg(target_arch = "wasm32")]
fn stream_reader(
    response: &gloo_net::http::Response,
) -> Result<
    (
        web_sys::ReadableStreamDefaultReader,
        web_sys::TextDecoder,
        web_sys::TextDecodeOptions,
    ),
    ClientError,
> {
    use web_sys::{ReadableStreamDefaultReader, TextDecodeOptions, TextDecoder};

    let body = response
        .body()
        .ok_or_else(|| ClientError::new(None, "The server returned no stream body."))?;
    let reader = ReadableStreamDefaultReader::new(&body)
        .map_err(|_| ClientError::new(None, "Could not read the server stream."))?;
    let decoder = TextDecoder::new()
        .map_err(|_| ClientError::new(None, "Could not decode the server stream."))?;
    let options = TextDecodeOptions::new();
    options.set_stream(true);
    Ok((reader, decoder, options))
}

#[cfg(target_arch = "wasm32")]
struct StreamChunk {
    text: String,
    done: bool,
}

#[cfg(target_arch = "wasm32")]
async fn next_chunk(
    reader: &web_sys::ReadableStreamDefaultReader,
    decoder: &web_sys::TextDecoder,
    options: &web_sys::TextDecodeOptions,
) -> Result<StreamChunk, ClientError> {
    use js_sys::{Reflect, Uint8Array};
    use wasm_bindgen::JsValue;
    use wasm_bindgen_futures::JsFuture;

    let result = JsFuture::from(reader.read())
        .await
        .map_err(|_| ClientError::new(None, "The server stream ended unexpectedly."))?;
    let done = Reflect::get(&result, &JsValue::from_str("done"))
        .ok()
        .and_then(|value| value.as_bool())
        .unwrap_or(true);
    if done {
        let text = decoder
            .decode()
            .map_err(|_| ClientError::new(None, "Could not decode the final stream chunk."))?;
        return Ok(StreamChunk { text, done });
    }
    let value = Reflect::get(&result, &JsValue::from_str("value"))
        .map_err(|_| ClientError::new(None, "The server returned an invalid stream chunk."))?;
    let bytes = Uint8Array::new(&value);
    let mut chunk = vec![0; bytes.length() as usize];
    bytes.copy_to(&mut chunk);
    let text = decoder
        .decode_with_u8_array_and_options(&chunk, options)
        .map_err(|_| ClientError::new(None, "Could not decode a stream chunk."))?;
    Ok(StreamChunk { text, done })
}

#[cfg(target_arch = "wasm32")]
pub(super) async fn stream_records_http(
    request: RequestSpec,
) -> Result<Vec<StreamEvent>, ClientError> {
    let response = stream_response(request, "application/x-ndjson").await?;
    let (reader, decoder, options) = stream_reader(&response)?;
    let mut pending = String::new();
    let mut events = Vec::new();
    loop {
        let chunk = next_chunk(&reader, &decoder, &options).await?;
        pending.push_str(&chunk.text);
        events.extend(super::common::drain_records(&mut pending, chunk.done)?);
        if events.len() > super::common::MAX_STREAM_EVENTS
            || pending.len() > super::common::MAX_EVENT_BYTES
        {
            return Err(ClientError::new(
                None,
                "The server sent too much stream data.",
            ));
        }
        if chunk.done {
            return Ok(events);
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) async fn stream_http(request: RequestSpec) -> Result<Vec<StreamEvent>, ClientError> {
    let response = stream_response(request, "text/event-stream").await?;
    let (reader, decoder, options) = stream_reader(&response)?;
    let mut pending = String::new();
    let mut events = Vec::new();
    loop {
        let chunk = next_chunk(&reader, &decoder, &options).await?;
        pending.push_str(&chunk.text);
        if chunk.done {
            events.extend(super::common::finish_sse(&mut pending)?);
            return Ok(events);
        }
        events.extend(super::common::drain_sse(&mut pending)?);
        if events.len() > super::common::MAX_STREAM_EVENTS {
            return Err(ClientError::new(
                None,
                "The server sent too many stream events.",
            ));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn stream_http(request: RequestSpec) -> Result<Vec<StreamEvent>, ClientError> {
    let _ = request;
    Err(ClientError::new(
        None,
        "Streaming requires the browser target.",
    ))
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn stream_records_http(
    request: RequestSpec,
) -> Result<Vec<StreamEvent>, ClientError> {
    let _ = request;
    Err(ClientError::new(
        None,
        "Streaming requires the browser target.",
    ))
}

#[cfg(target_arch = "wasm32")]
pub(super) async fn stream_live_http(
    request: RequestSpec,
    mut on_event: StreamCallback<'_>,
) -> Result<(), ClientError> {
    let response = stream_response(request, "text/event-stream").await?;
    let (reader, decoder, options) = stream_reader(&response)?;
    let mut pending = String::new();
    let mut event_count = 0_usize;
    loop {
        let chunk = next_chunk(&reader, &decoder, &options).await?;
        pending.push_str(&chunk.text);
        let events = if chunk.done {
            super::common::finish_sse(&mut pending)?
        } else {
            super::common::drain_sse(&mut pending)?
        };
        event_count = event_count.saturating_add(events.len());
        if event_count > super::common::MAX_STREAM_EVENTS {
            return Err(ClientError::new(
                None,
                "The server sent too many stream events.",
            ));
        }
        for event in events {
            on_event(event);
        }
        if chunk.done {
            return Ok(());
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn stream_live_http(
    request: RequestSpec,
    _on_event: StreamCallback<'_>,
) -> Result<(), ClientError> {
    let _ = request;
    Err(ClientError::new(
        None,
        "Streaming requires the browser target.",
    ))
}

#[cfg(target_arch = "wasm32")]
pub(super) async fn execute_http(request: RequestSpec) -> Result<Value, ClientError> {
    use gloo_net::http::Method;

    let method = Method::from_bytes(request.method.as_bytes())
        .map_err(|error| ClientError::new(None, error.to_string()))?;
    let builder = browser_request(&request, method, "application/json");
    let response = browser_send(builder, request.body).await?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| ClientError::new(None, error.to_string()))?;
    let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    if (200..300).contains(&status) {
        return Ok(value);
    }
    Err(ClientError::new(
        Some(status),
        error_message(&value, status),
    ))
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn execute_http(request: RequestSpec) -> Result<Value, ClientError> {
    let _ = request;
    Err(ClientError::new(None, "HTTP requires the browser target."))
}

#[cfg(any(target_arch = "wasm32", test))]
pub(super) fn error_message(value: &Value, status: u16) -> String {
    ["message", "error", "reason"]
        .into_iter()
        .find_map(|key| value.get(key)?.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Request failed with HTTP {status}."))
}
