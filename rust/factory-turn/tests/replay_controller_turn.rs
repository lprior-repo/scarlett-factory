//! Replays `fixtures/controller_turn.json`, captured from the original
//! `@mastra/core` AgentController turn against a stub OpenAI-compatible SSE
//! provider. Each case's scripted steps are served to the Rust turn in order;
//! the wire bodies it sends, the events it emits and the rows it stores must
//! equal the capture after masking the listed dynamic fields on both sides; each
//! masked field must have the expected shape. Ids are supplied by a queue
//! holding the capture's ids in draw order, so a turn that draws a different
//! number of ids fails.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::error::Error;
use std::rc::Rc;

use factory_turn::FactoryError;
use factory_turn::controller_chat::{ChatProvider, ChatReply};
use factory_turn::controller_turn::{
    AbortSignal, ApprovalDecision, ApprovalGate, Clock, IdSource, RowSink, ToolRunner, TurnConfig,
    TurnDeps, send,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/controller_turn.json");
const CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// Serves the capture's scripted steps in order and records each request body.
struct ScriptedProvider {
    steps: Vec<Value>,
    next: Cell<usize>,
    bodies: RefCell<Vec<Value>>,
    abort: Rc<Cell<bool>>,
}

impl ChatProvider for ScriptedProvider {
    fn stream(&self, body: &Value) -> Result<ChatReply, FactoryError> {
        self.bodies.borrow_mut().push(body.clone());
        let index = self.next.get();
        self.next.set(index + 1);
        let step = self
            .steps
            .get(index)
            .ok_or_else(|| FactoryError::new("provider called more times than captured"))?;
        match step["kind"].as_str() {
            Some("status") => Ok(ChatReply::Status {
                status: step["status"]
                    .as_u64()
                    .and_then(|s| u16::try_from(s).ok())
                    .ok_or_else(|| FactoryError::new("step status"))?,
                url: "http://stub/v1/chat/completions".to_owned(),
                headers: step["headers"]
                    .as_object()
                    .ok_or_else(|| FactoryError::new("step headers"))?
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
                    .collect::<BTreeMap<_, _>>(),
                body: step["body"].as_str().unwrap_or_default().to_owned(),
            }),
            Some("stream") => {
                let abort_after = step["abortAfterChunk"].as_u64();
                let flag = Rc::clone(&self.abort);
                let chunks: Vec<Value> = step["chunks"].as_array().cloned().unwrap_or_default();
                let iter = chunks.into_iter().enumerate().map(move |(i, chunk)| {
                    if abort_after == Some(i as u64) {
                        flag.set(true);
                    }
                    Ok(chunk)
                });
                Ok(ChatReply::Stream(Box::new(iter)))
            }
            _ => Err(FactoryError::new("unknown step kind")),
        }
    }
}

/// Draws the capture's ids in order; running out means the turn drew extra.
struct QueueIds {
    queue: Vec<String>,
    next: usize,
}

impl IdSource for QueueIds {
    fn next_id(&mut self) -> String {
        let id = self
            .queue
            .get(self.next)
            .cloned()
            .unwrap_or_else(|| "<exhausted>".to_owned());
        self.next += 1;
        id
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> String {
        CLOCK.to_owned()
    }
}

/// Runs the capture's `echo` tool: `{ "echoed": text }`, counting its runs.
#[derive(Default)]
struct EchoTools {
    runs: usize,
}

impl ToolRunner for EchoTools {
    fn run(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError> {
        self.runs += 1;
        match name {
            "echo" => Ok(json!({ "echoed": args["text"] })),
            other => Err(FactoryError::new(format!("unknown tool {other}"))),
        }
    }
}

/// Answers every approval request with the case's captured decision.
struct CaseDecision {
    decline: bool,
}

impl ApprovalGate for CaseDecision {
    fn decide(&mut self, _call_id: &str, _name: &str, _args: &Value) -> ApprovalDecision {
        if self.decline {
            ApprovalDecision::Denied {
                reason: "Tool call was not approved by the user".to_owned(),
            }
        } else {
            ApprovalDecision::Approved
        }
    }
}

struct FlagAbort(Rc<Cell<bool>>);

impl AbortSignal for FlagAbort {
    fn requested(&self) -> bool {
        self.0.get()
    }
}

#[derive(Default)]
struct SavedRows(Vec<Value>);

impl RowSink for SavedRows {
    fn save(&mut self, rows: &[Value]) -> Result<(), FactoryError> {
        self.0 = rows.to_vec();
        Ok(())
    }
}

/// The dynamic fields the capture masks, by path from each event or row.
/// `[]` steps through an array. Every other key is compared exactly.
#[derive(Clone, Copy)]
enum Dynamic {
    Time,
    Stack,
    Url,
    Date,
}

const EVENT_MASKS: &[(&[&str], Dynamic)] = &[
    (&["error", "stack"], Dynamic::Stack),
    (&["error", "url"], Dynamic::Url),
    (&["error", "responseHeaders", "date"], Dynamic::Date),
    (&["message", "createdAt"], Dynamic::Time),
    (
        &["message", "content", "metadata", "signal", "createdAt"],
        Dynamic::Time,
    ),
    (
        &["message", "content", "metadata", "signal", "acceptedAt"],
        Dynamic::Time,
    ),
    (
        &["message", "content", "parts", "[]", "data", "createdAt"],
        Dynamic::Time,
    ),
    (
        &["message", "content", "parts", "[]", "data", "acceptedAt"],
        Dynamic::Time,
    ),
];

const ROW_MASKS: &[(&[&str], Dynamic)] = &[
    (&["createdAt"], Dynamic::Time),
    (
        &["content", "metadata", "signal", "createdAt"],
        Dynamic::Time,
    ),
    (
        &["content", "metadata", "signal", "acceptedAt"],
        Dynamic::Time,
    ),
    (&["content", "parts", "[]", "createdAt"], Dynamic::Time),
    (&["content", "parts", "[]", "updatedAt"], Dynamic::Time),
];

/// Replaces the value at `path` when it has the kind's shape. A value of
/// another shape is left as it is, so the comparison fails on it.
fn mask_at(value: &mut Value, path: &[&str], kind: Dynamic) {
    match path.split_first() {
        None => mask_leaf(value, kind),
        Some((&"[]", rest)) => {
            if let Value::Array(items) = value {
                for item in items {
                    mask_at(item, rest, kind);
                }
            }
        }
        Some((key, rest)) => {
            if let Some(inner) = value.get_mut(*key) {
                mask_at(inner, rest, kind);
            }
        }
    }
}

fn mask_leaf(value: &mut Value, kind: Dynamic) {
    let shaped = match kind {
        Dynamic::Time => value.is_number() || value.as_str().is_some_and(is_iso_time),
        // The port has no JS call stack, so its error stack is null.
        Dynamic::Stack => value.is_string() || value.is_null(),
        Dynamic::Url => value.as_str().is_some_and(|u| u.starts_with("http://")),
        Dynamic::Date => value.as_str().is_some_and(|d| d.ends_with(" GMT")),
    };
    if shaped {
        *value = json!(match kind {
            Dynamic::Time => "<time>",
            Dynamic::Stack => "<stack>",
            Dynamic::Url => "<url>",
            Dynamic::Date => "<date>",
        });
    }
}

fn is_iso_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 24
        && bytes[4] == b'-'
        && bytes[10] == b'T'
        && bytes[23] == b'Z'
        && bytes[..4].iter().all(u8::is_ascii_digit)
}

/// Masks the dynamic fields of every event or row in `items`.
fn normalize(items: &Value, masks: &[(&[&str], Dynamic)]) -> Value {
    let mut out = items.clone();
    if let Value::Array(list) = &mut out {
        for item in list {
            for (path, kind) in masks {
                mask_at(item, path, *kind);
            }
        }
    }
    out
}

fn string_list(value: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or("ids is not an array")?
        .iter()
        .map(|id| Ok(id.as_str().ok_or("id is not a string")?.to_owned()))
        .collect()
}

/// The ids the turn draws, in order. The capture records every draw, including
/// the streamed message's id, which its partial row does not reuse.
fn id_draws(case: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    string_list(&case["ids"])
}

/// The turn configuration the capture's fixture records.
fn turn_config(fixture: &Value) -> TurnConfig {
    let config_json = &fixture["config"];
    TurnConfig {
        model: config_json["model"].as_str().unwrap_or_default().to_owned(),
        provider: config_json["provider"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        instructions: config_json["instructions"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        thread_id: config_json["threadId"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        resource_id: config_json["resourceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        tools: fixture["tools"].as_array().cloned().unwrap_or_default(),
        max_steps: JS_DEFAULT_MAX_STEPS,
        yolo: false,
    }
}

/// The `@mastra/core` AgentController default when `maxSteps` is unset.
const JS_DEFAULT_MAX_STEPS: usize = 1000;

fn replay_case(fixture: &Value, case: &Value) -> TestResult {
    let mut config = turn_config(fixture);
    config.max_steps = match case["maxSteps"].as_u64() {
        Some(max) => usize::try_from(max)?,
        None => JS_DEFAULT_MAX_STEPS,
    };
    config.yolo = case["yolo"].as_bool().ok_or("yolo is not a bool")?;
    let input = case["input"].as_str().ok_or("input is not a string")?;
    let abort_flag = Rc::new(Cell::new(false));
    let provider = ScriptedProvider {
        steps: case["steps"].as_array().cloned().unwrap_or_default(),
        next: Cell::new(0),
        bodies: RefCell::new(Vec::new()),
        abort: Rc::clone(&abort_flag),
    };
    let mut ids = QueueIds {
        queue: id_draws(case)?,
        next: 0,
    };
    let mut tools = EchoTools::default();
    let mut approval = CaseDecision {
        decline: case["decision"].as_str() == Some("decline"),
    };
    let abort = FlagAbort(abort_flag);
    let mut sink = SavedRows::default();

    let record = send(
        &config,
        input,
        TurnDeps {
            provider: &provider,
            ids: &mut ids,
            clock: &FixedClock,
            tools: &mut tools,
            approval: &mut approval,
            abort: &abort,
            sink: &mut sink,
        },
    )?;
    let ran = case["events"]
        .as_array()
        .ok_or("events is not an array")?
        .iter()
        .filter(|event| event["type"] == "tool_end" && event["denied"] != json!(true))
        .count();
    if tools.runs != ran {
        return Err(format!("ran {} tools, capture ran {ran}", tools.runs).into());
    }

    let expected_bodies: Vec<Value> = case["requests"]
        .as_array()
        .ok_or("requests is not an array")?
        .iter()
        .map(|request| request["body"].clone())
        .collect();
    let bodies = provider.bodies.borrow();
    assert_eq_json(
        &Value::Array(bodies.clone()),
        &Value::Array(expected_bodies),
    )?;
    assert_eq_json(
        &normalize(&Value::Array(record.events), EVENT_MASKS),
        &normalize(&case["events"], EVENT_MASKS),
    )?;
    assert_eq_json(
        &normalize(&Value::Array(record.rows), ROW_MASKS),
        &normalize(&case["messages"], ROW_MASKS),
    )?;
    assert_eq_json(
        &normalize(&Value::Array(sink.0), ROW_MASKS),
        &normalize(&case["messages"], ROW_MASKS),
    )?;
    if ids.next != ids.queue.len() {
        return Err(format!("drew {} ids, capture has {}", ids.next, ids.queue.len()).into());
    }
    Ok(())
}

fn assert_eq_json(actual: &Value, expected: &Value) -> TestResult {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("mismatch\nactual:   {actual}\nexpected: {expected}").into())
    }
}

#[test]
fn replays_every_captured_turn() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is not an array")?;
    if cases.is_empty() {
        return Err("fixture has no cases".into());
    }
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        replay_case(&fixture, case).map_err(|e| format!("case {name}: {e}"))?;
    }
    Ok(())
}
