use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use dioxus::prelude::*;
use serde_json::{Value, json};

use super::super::{
    api::{StudioClient, text},
    common::sleep,
    mcp_extras::{FeedState, event_error},
    mcp_model::{EventFeed, MAX_PENDING_SSE_BYTES, apply_stream_frame, sse_data, take_sse_frame},
};

pub(super) struct EventStreamSession {
    pub client: StudioClient,
    pub server: String,
    pub name: String,
    pub arguments: Value,
    pub feed: Rc<RefCell<EventFeed>>,
    pub output: Signal<FeedState>,
    pub warning: Signal<Option<String>>,
    pub generation: Signal<u64>,
    pub current: u64,
    pub abort: Signal<Option<web_sys::AbortController>>,
}

impl EventStreamSession {
    fn active(&self) -> bool {
        **self.generation.peek() == self.current
    }

    fn publish(&mut self) {
        self.output
            .set(FeedState::Ready(self.feed.borrow().clone()));
    }

    async fn attempt(&self, terminal: Rc<Cell<bool>>) -> Result<bool, String> {
        let cursor = self.feed.borrow().cursor.clone();
        let body = StudioClient::event_request_body(self.arguments.clone(), cursor.as_deref());
        let controller = web_sys::AbortController::new().ok();
        let mut abort = self.abort;
        abort.set(controller.clone());
        let stream_feed = self.feed.clone();
        let mut output = self.output;
        let mut warning = self.warning;
        let generation = self.generation;
        let current = self.current;
        stream_event(
            &self.client,
            &self.server,
            &self.name,
            body,
            controller.as_ref(),
            move |frame| {
                if **generation.peek() != current {
                    return;
                }
                match text(frame, "type") {
                    "terminated" => terminal.set(true),
                    "active" => warning.set(None),
                    _ => {}
                }
                let mut next = stream_feed.borrow_mut();
                if let Some(message) = apply_stream_frame(&mut next, frame) {
                    warning.set(Some(message));
                }
                output.set(FeedState::Ready((*next).clone()));
            },
        )
        .await
    }

    pub async fn run(mut self) {
        for attempt in 0..=MAX_EVENT_STREAM_RECONNECTS {
            if !self.active() {
                return;
            }
            let terminal = Rc::new(Cell::new(false));
            let result = self.attempt(terminal.clone()).await;
            if !self.active() {
                return;
            }
            self.abort.set(None);
            let done = matches!(&result, Ok(true)) || terminal.get();
            let final_attempt = attempt == MAX_EVENT_STREAM_RECONNECTS;
            {
                let mut next = self.feed.borrow_mut();
                next.listening = false;
                next.connecting = !done && !final_attempt;
                if done {
                    apply_stream_frame(&mut next, &json!({"type": "terminated"}));
                }
                if final_attempt && !done {
                    next.error = Some(match result {
                        Err(error) => error,
                        Ok(_) => "Event stream disconnected; reconnect limit reached".to_owned(),
                    });
                }
            }
            self.publish();
            if done || final_attempt {
                return;
            }
            self.warning.set(Some(format!(
                "Event stream disconnected; reconnecting ({attempt}/{MAX_EVENT_STREAM_RECONNECTS})"
            )));
            if !sleep(reconnect_delay(attempt)).await || !self.active() {
                return;
            }
        }
    }
}

const MAX_EVENT_STREAM_RECONNECTS: u32 = 5;

fn reconnect_delay(attempt: u32) -> i32 {
    250 * (1 << attempt.min(4))
}

async fn stream_event(
    client: &StudioClient,
    server_id: &str,
    name: &str,
    body: Value,
    controller: Option<&web_sys::AbortController>,
    mut on_frame: impl FnMut(&Value),
) -> Result<bool, String> {
    let project = client
        .required_project_id()
        .map_err(|error| error.to_string())?;
    let signal = controller.map(web_sys::AbortController::signal);
    let response = gloo_net::http::Request::post(&client.event_stream_url(server_id, name))
        .header("accept", "text/event-stream")
        .header("X-Scarlett-Project", project)
        .abort_signal(signal.as_ref())
        .json(&body)
        .map_err(|error| error.to_string())?
        .send()
        .await
        .map_err(|error| error.to_string())?;
    if !response.ok() {
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        return match super::super::api::decode_body(status, &body) {
            Ok(_) => Err(format!("Event stream failed with status {status}")),
            Err(error) => Err(event_error(error)),
        };
    }
    let body = response
        .body()
        .ok_or_else(|| "Response body is null".to_owned())?;
    let reader = web_sys::ReadableStreamDefaultReader::new(&body)
        .map_err(|_| "Could not read event stream".to_owned())?;
    let result = read_event_stream(&reader, &mut on_frame).await;
    let _ = reader.cancel();
    reader.release_lock();
    result
}

async fn read_event_stream(
    reader: &web_sys::ReadableStreamDefaultReader,
    on_frame: &mut impl FnMut(&Value),
) -> Result<bool, String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let decoder =
        web_sys::TextDecoder::new().map_err(|_| "Could not create stream decoder".to_owned())?;
    let options = web_sys::TextDecodeOptions::new();
    options.set_stream(true);
    let mut pending = String::new();
    loop {
        let result = JsFuture::from(reader.read())
            .await
            .map_err(|_| "Event stream interrupted".to_owned())?;
        let done = js_sys::Reflect::get(&result, &"done".into())
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        if done {
            break;
        }
        let bytes = js_sys::Reflect::get(&result, &"value".into())
            .map_err(|_| "Invalid stream chunk".to_owned())?
            .dyn_into::<js_sys::Uint8Array>()
            .map_err(|_| "Invalid stream chunk".to_owned())?;
        pending.push_str(
            &decoder
                .decode_with_js_u8_array_and_options(&bytes, &options)
                .map_err(|_| "Invalid event stream encoding".to_owned())?,
        );
        while let Some(frame) = take_sse_frame(&mut pending) {
            if accept_event_frame(&frame, on_frame)? {
                return Ok(true);
            }
        }
        if pending.len() > MAX_PENDING_SSE_BYTES {
            return Err("Event stream exceeded the pending frame size limit".to_owned());
        }
    }
    pending.push_str(
        &decoder
            .decode()
            .map_err(|_| "Invalid event stream encoding".to_owned())?,
    );
    while let Some(frame) = take_sse_frame(&mut pending) {
        if accept_event_frame(&frame, on_frame)? {
            return Ok(true);
        }
    }
    if !pending.trim().is_empty() && accept_event_frame(&pending, on_frame)? {
        return Ok(true);
    }
    Ok(false)
}

fn accept_event_frame(frame: &str, on_frame: &mut impl FnMut(&Value)) -> Result<bool, String> {
    let Some(data) = sse_data(frame) else {
        return if frame.len() > MAX_PENDING_SSE_BYTES {
            Err("Event stream contained an oversized frame".to_owned())
        } else {
            Ok(false)
        };
    };
    if data == "[DONE]" {
        return Ok(true);
    }
    let value =
        serde_json::from_str(&data).map_err(|error| format!("Invalid event frame: {error}"))?;
    on_frame(&value);
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_ends_the_frame_without_emitting_it() {
        let mut received = Vec::new();
        assert!(
            accept_event_frame("data: [DONE]", &mut |frame| received.push(frame.clone())).unwrap()
        );
        assert!(received.is_empty());
        assert!(
            !accept_event_frame("data: {\"type\":\"heartbeat\"}", &mut |frame| received
                .push(frame.clone()))
            .unwrap()
        );
        assert_eq!(received.len(), 1);
    }

    #[test]
    fn reconnect_delays_are_bounded_and_exponential() {
        assert_eq!(
            (0..MAX_EVENT_STREAM_RECONNECTS)
                .map(reconnect_delay)
                .collect::<Vec<_>>(),
            vec![250, 500, 1000, 2000, 4000]
        );
    }
}
