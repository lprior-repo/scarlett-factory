//! Reduces one Responses API SSE stream into harness events and stored rows.

use crate::env::Env;
use crate::messages::{
    ToolCallRecord, text_row, text_start_event, tool_approval_row, tool_call_start_event,
};
use crate::usage::usage_update;
use serde_json::{Value, json};

/// How a stream ended for this turn.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Text answer finished; the run ends with `agent_end complete`.
    Complete,
    /// A function call is waiting on approval; the run suspends with no `agent_end`.
    Parked,
}

pub struct Ctx<'a, E: Env> {
    pub thread: &'a str,
    pub resource: &'a str,
    pub run_id: &'a str,
    pub env: &'a E,
}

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

/// Applies each SSE payload in order, appending to `events` and `rows`.
pub fn reduce<E: Env>(
    ctx: &Ctx<'_, E>,
    sse: &[Value],
    events: &mut Vec<Value>,
    rows: &mut Vec<Value>,
) -> Result<Outcome, serde_json::Error> {
    let mut text: Option<Text> = None;
    let mut tool: Option<Tool> = None;
    let mut parked = false;
    for ev in sse {
        match str_of(ev, "type") {
            "response.output_item.added" => {
                let item = &ev["item"];
                match str_of(item, "type") {
                    "message" => {
                        let id = ctx.env.new_id();
                        let ts = ctx.env.now_iso();
                        events.push(json!({"type": "message_start",
                            "message": text_start_event(&id, ctx.thread, &ts)}));
                        text = Some(Text {
                            id,
                            item_id: str_of(item, "id").to_owned(),
                            text: String::new(),
                        });
                    }
                    "function_call" => {
                        let id = ctx.env.new_id();
                        let call_id = str_of(item, "call_id").to_owned();
                        let name = str_of(item, "name").to_owned();
                        events.push(json!({"type": "tool_input_start", "threadId": ctx.thread,
                            "toolCallId": call_id, "toolName": name, "messageId": id}));
                        tool = Some(Tool { id, call_id, name });
                    }
                    _ => {}
                }
            }
            "response.output_text.delta" => {
                if let Some(t) = text.as_mut() {
                    let delta = str_of(ev, "delta");
                    t.text.push_str(delta);
                    events.push(json!({"type": "message_update", "id": t.id,
                        "event": {"type": "text-delta", "delta": delta}}));
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(t) = tool.as_ref() {
                    events.push(json!({"type": "tool_input_delta", "threadId": ctx.thread,
                        "toolCallId": t.call_id, "argsTextDelta": str_of(ev, "delta"),
                        "toolName": t.name, "messageId": t.id}));
                }
            }
            "response.function_call_arguments.done" => {
                if let Some(t) = tool.as_ref() {
                    events.push(json!({"type": "tool_input_end", "threadId": ctx.thread,
                        "toolCallId": t.call_id, "messageId": t.id}));
                }
            }
            "response.output_item.done" if str_of(&ev["item"], "type") == "function_call" => {
                let Some(t) = tool.take() else {
                    continue;
                };
                let item = &ev["item"];
                let args: Value = serde_json::from_str(str_of(item, "arguments"))?;
                let ts = ctx.env.now_iso();
                let approval = json!({"threadId": ctx.thread, "toolCallId": t.call_id,
                    "toolName": t.name, "args": args});
                events.push(json!({"type": "message_start",
                    "message": tool_call_start_event(&t.id, ctx.thread, &t.call_id, &t.name, &args, &ts)}));
                events.push(merge_type("tool_start", &approval));
                events.push(merge_type("tool_approval_required", &approval));
                let record = ToolCallRecord {
                    call_id: &t.call_id,
                    name: &t.name,
                    item_id: str_of(item, "id"),
                    args: &args,
                };
                rows.push(tool_approval_row(
                    &t.id,
                    ctx.thread,
                    ctx.resource,
                    &record,
                    ctx.run_id,
                    &ts,
                ));
                parked = true;
            }
            "response.completed" => {
                if parked {
                    return Ok(Outcome::Parked);
                }
                if let Some(t) = text.take() {
                    let ts = ctx.env.now_iso();
                    events.push(usage_update(&ev["response"]["usage"]));
                    events.push(json!({"type": "message_end", "id": t.id}));
                    rows.push(text_row(
                        &t.id,
                        ctx.thread,
                        ctx.resource,
                        &t.text,
                        &t.item_id,
                        &ts,
                    ));
                }
                return Ok(Outcome::Complete);
            }
            _ => {}
        }
    }
    Ok(Outcome::Complete)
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
