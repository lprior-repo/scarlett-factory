use std::cell::{Cell, RefCell};

use crate::turn::FactoryError;
use crate::turn::step_observer::StepObserver;
use serde_json::{Value, json};

use crate::harness::env::Env;
use crate::harness::messages::{
    ToolCallRecord, text_row, text_start_event, tool_approval_row, tool_call_start_event,
};
use crate::harness::usage::{anthropic_usage_update, usage_update};

const INVALID_REQUEST_STATUS: u16 = 400;
const FAILED_FINISH_REASON: &str = "error";

struct Text {
    id: String,
    item_id: String,
    text: String,
}

struct Tool {
    id: String,
    call_id: String,
    name: String,
}

fn str_of<'v>(v: &'v Value, key: &str) -> &'v str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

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

pub struct Recorder<'a, E: Env> {
    thread: &'a str,
    resource: &'a str,
    run_id: &'a str,
    env: &'a E,
    request: RefCell<Value>,
    events: RefCell<Vec<Value>>,
    rows: RefCell<Vec<Value>>,
    text: RefCell<Option<Text>>,
    tool: RefCell<Option<Tool>>,
    parked: Cell<bool>,
    error: RefCell<Option<FactoryError>>,
    payload_error: RefCell<Option<Value>>,
    stream_failed: Cell<bool>,
    anthropic_usage: RefCell<Option<Value>>,
}

impl<'a, E: Env> Recorder<'a, E> {
    pub fn new(thread: &'a str, resource: &'a str, run_id: &'a str, env: &'a E) -> Self {
        Self {
            thread,
            resource,
            run_id,
            env,
            request: RefCell::new(Value::Null),
            events: RefCell::new(Vec::new()),
            rows: RefCell::new(Vec::new()),
            text: RefCell::new(None),
            tool: RefCell::new(None),
            parked: Cell::new(false),
            error: RefCell::new(None),
            payload_error: RefCell::new(None),
            stream_failed: Cell::new(false),
            anthropic_usage: RefCell::new(None),
        }
    }

    pub fn emit(&self, event: Value) {
        self.events.borrow_mut().push(event);
    }

    pub fn store(&self, row: Value) {
        self.rows.borrow_mut().push(row);
    }

    pub fn set_request(&self, body: &Value) {
        *self.request.borrow_mut() = body.clone();
    }

    pub fn take_error(&self) -> Option<FactoryError> {
        self.error.take()
    }

    pub fn take_payload_error(&self) -> Option<Value> {
        self.payload_error.take()
    }

    pub fn stream_failed(&self) -> bool {
        self.stream_failed.get()
    }

    pub fn take_open_text(&self) -> Option<String> {
        self.text.take().map(|t| t.id)
    }

    pub fn into_parts(self) -> (Vec<Value>, Vec<Value>) {
        (self.events.into_inner(), self.rows.into_inner())
    }

    fn apply(&self, ev: &Value) -> Result<(), serde_json::Error> {
        match str_of(ev, "type") {
            "response.output_item.added" => {
                let item = &ev["item"];
                match str_of(item, "type") {
                    "message" => {
                        let id = self.env.new_id();
                        let ts = self.env.now_iso();
                        self.emit(json!({"type": "message_start",
                            "message": text_start_event(&id, self.thread, &ts)}));
                        *self.text.borrow_mut() = Some(Text {
                            id,
                            item_id: str_of(item, "id").to_owned(),
                            text: String::new(),
                        });
                    }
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
            "response.output_text.delta" => {
                if let Some(t) = self.text.borrow_mut().as_mut() {
                    let delta = str_of(ev, "delta");
                    t.text.push_str(delta);
                    self.emit(json!({"type": "message_update", "id": t.id,
                        "event": {"type": "text-delta", "delta": delta}}));
                }
            }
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
                    "message": tool_call_start_event(&t.id, self.thread, &t.call_id, &t.name, &args, &ts)}));
                self.emit(merge_type("tool_start", &approval));
                self.emit(merge_type("tool_approval_required", &approval));
                let record = ToolCallRecord {
                    call_id: &t.call_id,
                    name: &t.name,
                    item_id: str_of(item, "id"),
                    args: &args,
                };
                self.store(tool_approval_row(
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
            "message_start" => {
                if let Some(usage) = ev
                    .pointer("/message/usage")
                    .filter(|usage| usage.is_object())
                {
                    *self.anthropic_usage.borrow_mut() = Some(usage.clone());
                }
            }
            "message_delta" => {
                let Some(delta) = ev.get("usage").filter(|usage| usage.is_object()) else {
                    return Ok(());
                };
                let mut current = self.anthropic_usage.borrow_mut();
                let usage = current.get_or_insert_with(|| Value::Object(Default::default()));
                if let (Value::Object(target), Value::Object(delta)) = (usage, delta) {
                    for (key, value) in delta {
                        if value.is_number() {
                            target.insert(key.clone(), value.clone());
                        }
                    }
                }
            }

            "response.completed" if !self.parked.get() => {
                let usage = ev
                    .pointer("/response/usage")
                    .filter(|usage| usage.is_object());
                self.close_text(usage, None);
            }
            "response.incomplete" => {
                let usage = ev
                    .pointer("/response/usage")
                    .filter(|usage| usage.is_object());
                self.close_text(usage, None);
            }
            "stream.ended" if self.payload_error.borrow().is_none() => {
                let usage = self.anthropic_usage.borrow();
                self.close_text_with(usage.as_ref(), None, true, usage.is_some());
            }
            _ => {}
        }
        Ok(())
    }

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

    fn response_failed(&self, ev: &Value) {
        let payload = &ev["response"]["error"];
        if !payload.is_null() {
            *self.payload_error.borrow_mut() = Some(payload.clone());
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

    fn fail(&self, error: Value, with_item: bool) {
        self.stream_failed.set(true);
        self.close_text_with(None, Some(error), with_item, false);
    }

    fn close_text(&self, usage: Option<&Value>, error: Option<Value>) {
        self.close_text_with(usage, error, true, false);
    }

    fn close_text_with(
        &self,
        usage: Option<&Value>,
        error: Option<Value>,
        with_item: bool,
        anthropic_usage: bool,
    ) {
        let Some(t) = self.text.take() else {
            return;
        };
        let ts = self.env.now_iso();
        if let Some(usage) = usage {
            self.emit(if anthropic_usage {
                anthropic_usage_update(usage)
            } else {
                usage_update(usage)
            });
        }
        self.emit(json!({"type": "message_end", "id": t.id}));
        let item_id = with_item.then_some(t.item_id.as_str());
        self.store(text_row(
            &t.id,
            self.thread,
            self.resource,
            &t.text,
            item_id,
            error,
            &ts,
        ));
    }
}

impl<E: Env> StepObserver for Recorder<'_, E> {
    fn event(&self, event: &Value) {
        if let Err(error) = self.apply(event) {
            *self.error.borrow_mut() = Some(FactoryError::new(error.to_string()));
        }
    }
}
