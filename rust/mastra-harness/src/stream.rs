//! Records one Responses stream, event by event as it arrives, into harness events and stored rows.

use factory_turn::FactoryError;
use factory_turn::step_observer::StepObserver;
use serde_json::{Value, json};

use crate::env::Env;
use crate::messages::{
    TextRow, ToolCallRecord, text_row, text_start_event, tool_approval_row, tool_call_start_event,
};
use crate::request::{Model, Wire};
use crate::sync_cell::SyncCell;
use crate::usage::{anthropic_usage_update, usage_update};

/// Status the harness records for an `invalid_request_error` frame.
const INVALID_REQUEST_STATUS: u16 = 400;
/// Status the harness records for a `response.failed` that exhausted its retries.
const RESPONSE_FAILED_STATUS: u16 = 500;
/// The finish reason the provider reports for a `response.failed` event.
const FAILED_FINISH_REASON: &str = "error";

struct Text {
    id: String,
    item_id: String,
    text: String,
    /// Parts in the open message, counting the one in progress.
    parts: usize,
}

struct Tool {
    id: String,
    call_id: String,
    name: String,
}

fn str_of<'v>(v: &'v Value, key: &str) -> &'v str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Prepends `"type": kind` to a copy of the object.
fn merge_type(kind: &str, fields: &Value) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("type".to_owned(), Value::String(kind.to_owned()));
    if let Value::Object(m) = fields {
        for (k, v) in m {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// Collects one turn's events and stored rows. A function call parks the turn, so its
/// text and usage are not reported.
pub struct Recorder<'a, E: Env> {
    thread: &'a str,
    resource: &'a str,
    run_id: &'a str,
    env: &'a E,
    sink: &'a dyn crate::run::EventSink,
    model: Model,
    /// The request body of the attempt being streamed, reported in stream errors.
    request: SyncCell<Value>,
    events: SyncCell<Vec<Value>>,
    rows: SyncCell<Vec<Value>>,
    text: SyncCell<Option<Text>>,
    tool: SyncCell<Option<Tool>>,
    parked: SyncCell<bool>,
    error: SyncCell<Option<FactoryError>>,
    /// The `response.failed` event carrying an error payload. The attempt is retried with it.
    payload_error: SyncCell<Option<Value>>,
    /// Set when the stream failed for good; the run ends with an error.
    stream_failed: SyncCell<bool>,
    /// Anthropic usage: input tokens from `message_start`, output from `message_delta`.
    anth_input: SyncCell<u64>,
    anth_output: SyncCell<u64>,
}

impl<'a, E: Env> Recorder<'a, E> {
    pub fn new(
        model: Model,
        thread: &'a str,
        resource: &'a str,
        run_id: &'a str,
        env: &'a E,
        sink: &'a dyn crate::run::EventSink,
    ) -> Self {
        Self {
            thread,
            resource,
            run_id,
            model,
            env,
            sink,
            request: SyncCell::new(Value::Null),
            events: SyncCell::new(Vec::new()),
            rows: SyncCell::new(Vec::new()),
            text: SyncCell::new(None),
            tool: SyncCell::new(None),
            parked: SyncCell::new(false),
            error: SyncCell::new(None),
            payload_error: SyncCell::new(None),
            stream_failed: SyncCell::new(false),
            anth_input: SyncCell::new(0),
            anth_output: SyncCell::new(0),
        }
    }

    pub fn emit(&self, event: Value) {
        self.sink.emit(&event);
        self.events.borrow_mut().push(event);
    }

    pub fn store(&self, row: Value) {
        self.rows.borrow_mut().push(row);
    }

    /// Records the request body of the attempt about to be streamed.
    pub fn set_request(&self, body: &Value) {
        *self.request.borrow_mut() = body.clone();
    }

    /// The first error an event raised while being decoded, if any.
    pub fn take_error(&self) -> Option<FactoryError> {
        self.error.take()
    }

    /// The `response.failed` event of an attempt that should be retried, if any.
    pub fn take_payload_error(&self) -> Option<Value> {
        self.payload_error.take()
    }

    /// Whether the stream failed for good, so the run ends with an error.
    pub fn stream_failed(&self) -> bool {
        self.stream_failed.get()
    }

    /// The id of the assistant text message still open, if any.
    pub fn take_open_text(&self) -> Option<String> {
        self.text.take().map(|t| t.id)
    }

    /// The events and rows recorded so far, in order.
    pub fn into_parts(self) -> (Vec<Value>, Vec<Value>) {
        (self.events.into_inner(), self.rows.into_inner())
    }

    fn apply(&self, ev: &Value) -> Result<(), serde_json::Error> {
        match self.model.wire {
            Wire::Responses => self.apply_responses(ev),
            Wire::Anthropic => {
                self.apply_anthropic(ev);
                Ok(())
            }
        }
    }

    fn apply_responses(&self, ev: &Value) -> Result<(), serde_json::Error> {
        match str_of(ev, "type") {
            "response.output_item.added" => {
                let item = &ev["item"];
                match str_of(item, "type") {
                    "message" => self.start_text(str_of(item, "id").to_owned()),
                    "function_call" => {
                        let id = self.env.new_id();
                        let call_id = str_of(item, "call_id").to_owned();
                        let name = str_of(item, "name").to_owned();
                        self.emit(json!({"type": "tool_input_start", "threadId": self.thread,
                            "toolCallId": call_id, "toolName": name, "messageId": id}));
                        *self.tool.borrow_mut() = Some(Tool { id, call_id, name });
                    }
                    _ => {}
                }
            }
            "response.output_text.delta" => self.text_delta(str_of(ev, "delta")),
            "response.function_call_arguments.delta" => {
                if let Some(t) = self.tool.borrow().as_ref() {
                    self.emit(json!({"type": "tool_input_delta", "threadId": self.thread,
                        "toolCallId": t.call_id, "argsTextDelta": str_of(ev, "delta"),
                        "toolName": t.name, "messageId": t.id}));
                }
            }
            "response.function_call_arguments.done" => {
                if let Some(t) = self.tool.borrow().as_ref() {
                    self.emit(json!({"type": "tool_input_end", "threadId": self.thread,
                        "toolCallId": t.call_id, "messageId": t.id}));
                }
            }
            "response.output_item.done" if str_of(&ev["item"], "type") == "function_call" => {
                let Some(t) = self.tool.take() else {
                    return Ok(());
                };
                let item = &ev["item"];
                let args: Value = serde_json::from_str(str_of(item, "arguments"))?;
                let ts = self.env.now_iso();
                let approval = json!({"threadId": self.thread, "toolCallId": t.call_id,
                    "toolName": t.name, "args": args});
                self.emit(json!({"type": "message_start",
                    "message": tool_call_start_event(&self.model, &t.id, self.thread, &t.call_id, &t.name, &args, &ts)}));
                self.emit(merge_type("tool_start", &approval));
                self.emit(merge_type("tool_approval_required", &approval));
                let record = ToolCallRecord {
                    call_id: &t.call_id,
                    name: &t.name,
                    item_id: str_of(item, "id"),
                    args: &args,
                };
                self.store(tool_approval_row(
                    &self.model,
                    &t.id,
                    self.thread,
                    self.resource,
                    &record,
                    self.run_id,
                    &ts,
                ));
                self.parked.set(true);
            }
            "error" => self.frame_error(ev),
            "response.failed" => self.response_failed(ev),
            "response.completed" if !self.parked.get() => {
                self.close_text(Some(usage_update(&ev["response"]["usage"])), None);
            }
            "stream.ended" if self.payload_error.borrow().is_none() => self.close_text(None, None),
            _ => {}
        }
        Ok(())
    }

    fn text_delta(&self, delta: &str) {
        if let Some(t) = self.text.borrow_mut().as_mut() {
            t.text.push_str(delta);
            self.emit(json!({"type": "message_update", "id": t.id,
                "event": {"type": "text-delta", "delta": delta}}));
        }
    }

    /// Anthropic Messages events. Text blocks are recorded. The reducer refuses any other block
    /// before it reaches the turn, so nothing else arrives here.
    fn apply_anthropic(&self, ev: &Value) {
        match str_of(ev, "type") {
            "message_start" => {
                let input = ev["message"]["usage"]["input_tokens"].as_u64().unwrap_or(0);
                self.anth_input.set(input);
            }
            "content_block_start" if str_of(&ev["content_block"], "type") == "text" => {
                self.start_text(String::new());
            }
            "content_block_delta" if str_of(&ev["delta"], "type") == "text_delta" => {
                self.text_delta(str_of(&ev["delta"], "text"));
            }
            "message_delta" => {
                if let Some(output) = ev["usage"]["output_tokens"].as_u64() {
                    self.anth_output.set(output);
                }
            }
            "message_stop" => {
                let usage = anthropic_usage_update(self.anth_input.get(), self.anth_output.get());
                self.close_text_with(Some(usage), None, false);
            }
            "stream.ended" => self.close_text(None, None),
            _ => {}
        }
    }

    /// A text item. A retried attempt's item continues the open message as a new part, which
    /// replaces the partial text of the failed attempt.
    fn start_text(&self, item_id: String) {
        if let Some(t) = self.text.borrow_mut().as_mut() {
            let index = t.parts;
            t.parts += 1;
            t.item_id = item_id;
            t.text.clear();
            self.emit(json!({"type": "message_update", "id": t.id,
                "event": {"type": "part", "index": index,
                    "part": {"type": "text", "text": ""}}}));
            return;
        }
        let id = self.env.new_id();
        let ts = self.env.now_iso();
        self.emit(json!({"type": "message_start",
            "message": text_start_event(&self.model, &id, self.thread, &ts)}));
        *self.text.borrow_mut() = Some(Text {
            id,
            item_id,
            text: String::new(),
            parts: 1,
        });
    }

    /// An `error` frame: an invalid request. The run ends with it. The text streamed so far is
    /// kept, with the error after it, and without the provider's item id.
    fn frame_error(&self, ev: &Value) {
        let message = str_of(&ev["error"], "message");
        let kind = str_of(&ev["error"], "type");
        let request = self.request.borrow().clone();
        self.emit(json!({"type": "error", "error": {
            "type": kind,
            "statusCode": INVALID_REQUEST_STATUS,
            "isRetryable": false,
            "data": ev,
            "stack": format!("Error: {message}"),
            "requestBodyValues": request,
        }}));
        self.fail(
            json!({"name": "Error", "message": message,
                "statusCode": INVALID_REQUEST_STATUS, "codes": [kind]}),
            false,
        );
    }

    /// A `response.failed`. A payload retries the attempt, and the text stays open for it.
    /// Without one the run ends with an `AGENT_STREAM_ERROR`.
    fn response_failed(&self, ev: &Value) {
        let payload = &ev["response"]["error"];
        if !payload.is_null() {
            *self.payload_error.borrow_mut() = Some(ev.clone());
            return;
        }
        let message = format!(
            "Agent stream finished with finishReason \"{FAILED_FINISH_REASON}\" \
             (provider reported \"{FAILED_FINISH_REASON}\") but no error payload was provided"
        );
        let request = self.request.borrow().clone();
        self.emit(json!({"type": "error", "error": {
            "message": message.as_str(),
            "id": "AGENT_STREAM_ERROR",
            "domain": "AGENT",
            "category": "SYSTEM",
            "details": {"runId": self.run_id, "rawFinishReason": FAILED_FINISH_REASON},
            "stack": format!("Error: {message}"),
            "requestBodyValues": request,
        }}));
        self.fail(json!({"name": "Error", "message": message.as_str()}), true);
    }

    /// Ends the stream's text with `error` after it, and marks the stream failed.
    fn fail(&self, error: Value, with_item: bool) {
        self.stream_failed.set(true);
        self.close_text_with(None, Some(error), with_item);
    }

    /// Ends the stream once payload retries are exhausted: the error goes out and the open text
    /// closes with it.
    pub fn fail_exhausted(&self, ev: &Value) {
        let message = str_of(&ev["response"]["error"], "message");
        let request = self.request.borrow().clone();
        // The provider's schema keeps only these fields of the event.
        let data = json!({"type": str_of(ev, "type"), "sequence_number": ev["sequence_number"],
            "response": {"error": {"message": message}}});
        self.emit(json!({"type": "error", "error": {
            "type": "response.failed",
            "statusCode": RESPONSE_FAILED_STATUS,
            "isRetryable": true,
            "data": data,
            "stack": format!("Error: {message}"),
            "requestBodyValues": request,
        }}));
        self.stream_failed.set(true);
        self.close_text_with(
            None,
            Some(json!({"name": "Error", "message": message,
            "statusCode": RESPONSE_FAILED_STATUS})),
            false,
        );
    }

    /// Ends the streamed text message with its usage (when the reply carried any) and its end,
    /// and stores its row. `with_item` records the provider's item id on the text.
    fn close_text(&self, usage: Option<Value>, error: Option<Value>) {
        self.close_text_with(usage, error, true);
    }

    fn close_text_with(&self, usage: Option<Value>, error: Option<Value>, with_item: bool) {
        let Some(t) = self.text.take() else {
            return;
        };
        let ts = self.env.now_iso();
        if let Some(usage) = usage {
            self.emit(usage);
        }
        self.emit(json!({"type": "message_end", "id": t.id}));
        let item_id = with_item.then_some(t.item_id.as_str());
        self.store(text_row(TextRow {
            model: &self.model,
            id: &t.id,
            thread_id: self.thread,
            resource_id: self.resource,
            text: &t.text,
            item_id,
            error,
            ts: &ts,
        }));
    }
}

impl<E: Env> StepObserver for Recorder<'_, E> {
    fn event(&self, event: &Value) {
        if let Err(error) = self.apply(event) {
            *self.error.borrow_mut() = Some(FactoryError::new(error.to_string()));
        }
    }
}
