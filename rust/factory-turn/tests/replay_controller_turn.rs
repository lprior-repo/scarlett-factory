//! Replays `fixtures/controller_turn.json`, captured from the original
//! `@mastra/core` AgentController turn against a stub OpenAI-compatible SSE
//! provider. Each case's scripted steps are served to the Rust turn in order;
//! the wire bodies it sends, the events it emits and the rows it stores must
//! equal the capture after masking timestamps, stacks, URLs and dates on both
//! sides. Ids are supplied by a queue holding the capture's ids in draw order,
//! so a turn that draws a different number of ids fails.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::error::Error;
use std::rc::Rc;

use factory_turn::FactoryError;
use factory_turn::controller_chat::{ChatProvider, ChatReply};
use factory_turn::controller_turn::{
    AbortSignal, Clock, IdSource, RowSink, ToolRunner, TurnConfig, TurnDeps, send,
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

/// Runs the capture's `echo` tool: `{ "echoed": text }`.
struct EchoTools;

impl ToolRunner for EchoTools {
    fn run(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError> {
        match name {
            "echo" => Ok(json!({ "echoed": args["text"] })),
            other => Err(FactoryError::new(format!("unknown tool {other}"))),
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

/// Masks the fields the capture masks: timestamps, error stacks, URLs, dates.
fn normalize(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, inner)| {
                    let masked = match key.as_str() {
                        "createdAt" | "updatedAt" | "acceptedAt" => json!("<time>"),
                        "stack" => json!("<stack>"),
                        "url" => json!("<url>"),
                        "date" => json!("<date>"),
                        _ => normalize(inner),
                    };
                    (key.clone(), masked)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(normalize).collect()),
        other => other.clone(),
    }
}

fn string_list(value: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or("ids is not an array")?
        .iter()
        .map(|id| Ok(id.as_str().ok_or("id is not a string")?.to_owned()))
        .collect()
}

/// The ids the turn draws, in order. Rows keep only some of them: the abort
/// case also draws the streamed message's id (`029`) that its partial row
/// does not reuse, so that draw is listed explicitly.
fn id_draws(case: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    let rows = string_list(&case["ids"])?;
    if case["name"].as_str() == Some("abort") {
        let stream_id = "00000000-0000-4000-8000-000000000029";
        return Ok(vec![rows[0].clone(), stream_id.to_owned(), rows[1].clone()]);
    }
    Ok(rows)
}

fn replay_case(fixture: &Value, case: &Value) -> TestResult {
    let config_json = &fixture["config"];
    let config = TurnConfig {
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
    };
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
    let mut tools = EchoTools;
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
            abort: &abort,
            sink: &mut sink,
        },
    )?;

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
        &normalize(&Value::Array(record.events)),
        &normalize(&case["events"]),
    )?;
    assert_eq_json(
        &normalize(&Value::Array(record.rows)),
        &normalize(&case["messages"]),
    )?;
    assert_eq_json(
        &normalize(&Value::Array(sink.0)),
        &normalize(&case["messages"]),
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
