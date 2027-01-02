use dioxus::prelude::*;

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) enum StreamEvent<'a> {
    Open,
    Frame(&'a str, &'a str),
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn use_project_events(
    _: String,
    _: String,
    _: impl FnMut(StreamEvent<'_>) + 'static,
) -> Signal<Option<String>> {
    use_signal(|| None)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn use_project_events(
    path: String,
    project: String,
    mut handler: impl FnMut(StreamEvent<'_>) + 'static,
) -> Signal<Option<String>> {
    let mut failure = use_signal(|| None);
    let task = use_hook(move || {
        spawn(async move {
            let (header, project) = match crate::api::project_header(&project) {
                Ok(value) => value,
                Err(error) => {
                    failure.set(Some(error.to_string()));
                    return;
                }
            };
            loop {
                match listen(&path, header, project, &mut handler, failure).await {
                    Ok(()) => {}
                    Err(error) => failure.set(Some(error)),
                }
                gloo_timers::future::TimeoutFuture::new(1_000).await;
            }
        })
    });
    use_drop(move || task.cancel());
    failure
}

#[cfg(target_arch = "wasm32")]
struct Connection(web_sys::AbortController);

#[cfg(target_arch = "wasm32")]
impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(target_arch = "wasm32")]
async fn listen(
    path: &str,
    header: &str,
    project: &str,
    handler: &mut impl FnMut(StreamEvent<'_>),
    mut failure: Signal<Option<String>>,
) -> Result<(), String> {
    use crate::screens::knowledge_graph::client::push_sse_text;
    use js_sys::Uint8Array;
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{ReadableStreamDefaultReader, TextDecodeOptions, TextDecoder};

    const MAX_FRAME: usize = 4 * 1024 * 1024;
    let connection = Connection(web_sys::AbortController::new().map_err(|_| "Cannot open the session stream.")?);
    let response = gloo_net::http::Request::get(path)
        .header("accept", "text/event-stream")
        .header(header, project)
        .abort_signal(Some(&connection.0.signal()))
        .send().await.map_err(|error| error.to_string())?;
    if !response.ok() {
        return Err(match crate::api::decode::<serde_json::Value>(response).await {
            Err(error) => error.to_string(),
            Ok(_) => "Unexpected session stream response.".into(),
        });
    }
    if !response.headers().get("content-type").is_some_and(|value| value.starts_with("text/event-stream")) {
        return Err("Unexpected session stream response.".into());
    }
    let body = response.body().ok_or("The session stream has no body.")?;
    let reader = ReadableStreamDefaultReader::new(&body).map_err(|_| "Cannot read the session stream.")?;
    let decoder = TextDecoder::new().map_err(|_| "Cannot decode the session stream.")?;
    let options = TextDecodeOptions::new();
    options.set_stream(true);
    let mut buffer = String::new();
    failure.set(None);
    handler(StreamEvent::Open);
    loop {
        let item = JsFuture::from(reader.read()).await.map_err(|_| "The session stream disconnected.")?;
        let done = js_sys::Reflect::get(&item, &"done".into()).map_err(|_| "Invalid session stream.")?;
        if done.as_bool() == Some(true) {
            return Ok(());
        }
        let chunk: Uint8Array = js_sys::Reflect::get(&item, &"value".into())
            .and_then(|value| value.dyn_into()).map_err(|_| "Invalid session stream data.")?;
        if buffer.len().saturating_add(chunk.length() as usize) > MAX_FRAME {
            return Err("The session stream returned an oversized event.".into());
        }
        let text = decoder.decode_with_js_u8_array_and_options(&chunk, &options)
            .map_err(|_| "Cannot decode the session stream.")?;
        for event in push_sse_text(&mut buffer, &text) {
            handler(StreamEvent::Frame(&event.name, &event.data));
        }
    }
}
