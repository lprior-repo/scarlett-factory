//! Records one Responses stream, event by event as it arrives, into harness events and stored rows.

use std::cell::{Cell, RefCell};

use factory_turn::FactoryError;
use factory_turn::step_observer::StepObserver;
use serde_json::{Value, json};

use crate::env::Env;
use crate::messages::{
    ToolCallRecord, text_row, text_start_event, tool_approval_row, tool_call_start_event,
};
use crate::usage::usage_update;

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
    events: RefCell<Vec<Value>>,
    rows: RefCell<Vec<Value>>,
    text: RefCell<Option<Text>>,
    tool: RefCell<Option<Tool>>,
    parked: Cell<bool>,
    error: RefCell<Option<FactoryError>>,
}

impl<'a, E: Env> Recorder<'a, E> {
    pub fn new(thread: &'a str, resource: &'a str, run_id: &'a str, env: &'a E) -> Self {
        Self {
            thread,
            resource,
            run_id,
            env,
            events: RefCell::new(Vec::new()),
            rows: RefCell::new(Vec::new()),
            text: RefCell::new(None),
            tool: RefCell::new(None),
            parked: Cell::new(false),
            error: RefCell::new(None),
        }
    }

    pub fn emit(&self, event: Value) {
        self.events.borrow_mut().push(event);
    }

    pub fn store(&self, row: Value) {
        self.rows.borrow_mut().push(row);
    }

    /// The first error an event raised, if any.
    pub fn take_error(&self) -> Option<FactoryError> {
        self.error.take()
    }

    /// The events and rows recorded so far, in order.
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
            "response.completed" if !self.parked.get() => {
                if let Some(t) = self.text.take() {
                    let ts = self.env.now_iso();
                    self.emit(usage_update(&ev["response"]["usage"]));
                    self.emit(json!({"type": "message_end", "id": t.id}));
                    self.store(text_row(
                        &t.id,
                        self.thread,
                        self.resource,
                        &t.text,
                        &t.item_id,
                        &ts,
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl<E: Env> StepObserver for Recorder<'_, E> {
    fn event(&self, event: &Value) {
        if let Err(error) = self.apply(event) {
            *self.error.borrow_mut() = Some(FactoryError::new(error.to_string()));
        }
    }
}
