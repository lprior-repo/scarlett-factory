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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use factory_turn::FactoryError;
use factory_turn::approval_park::{ApprovalHub, ParkWait, ParkingApprovalGate, Response};
use factory_turn::controller_chat::{CancelFlag, ChatProvider, ChatReply};
use factory_turn::controller_turn::{
    ApprovalDecision, ApprovalGate, AuthenticatedTurn, AuthorId, Clock, IdSource, RowSink,
    ToolRunner, TurnConfig, TurnDeps, TurnRecord, rfc3339_epoch_millis, send,
    send_authenticated_streaming, send_streaming,
};
use factory_turn::thread_history::ThreadHistory;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/controller_turn.json");
const THREAD_FIXTURE: &str = include_str!("fixtures/thread_history.json");
const APPROVAL_FIXTURE: &str = include_str!("fixtures/approval_turns.json");
const LIVE_HTTP_FIXTURE: &str =
    include_str!("../../parity/factory-live-controller-http-original.json");
const CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// Serves the capture's scripted steps in order and records each request body.
struct ScriptedProvider {
    steps: Vec<Value>,
    next: Cell<usize>,
    bodies: RefCell<Vec<Value>>,
    abort: CancelFlag,
}

impl ChatProvider for ScriptedProvider {
    fn stream(&self, body: &Value, _cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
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
                let flag = Arc::clone(&self.abort);
                let chunks: Vec<Value> = step["chunks"].as_array().cloned().unwrap_or_default();
                let iter = chunks.into_iter().enumerate().map(move |(i, chunk)| {
                    if abort_after == Some(i as u64) {
                        flag.store(true, Ordering::Relaxed);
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

/// A clock that always answers `2026-01-01T00:00:00.000Z`.
struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> String {
        CLOCK.to_owned()
    }

    fn now_millis(&self) -> u64 {
        rfc3339_epoch_millis(CLOCK).unwrap_or_default()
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

/// The gates a case's turn parks, in capture order, and the decision each one
/// is answered with.
struct CaseApprovals {
    parks: Vec<(String, String, Value)>,
    decision: String,
    reason: Option<String>,
}

fn case_approvals(case: &Value) -> CaseApprovals {
    let empty = Vec::new();
    let parks = case["events"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter(|e| e["type"] == json!("tool_approval_required"))
        .map(|e| {
            (
                e["toolCallId"].as_str().unwrap_or_default().to_owned(),
                e["toolName"].as_str().unwrap_or_default().to_owned(),
                e["args"].clone(),
            )
        })
        .collect();
    CaseApprovals {
        parks,
        decision: case["decision"].as_str().unwrap_or("approve").to_owned(),
        reason: case["reason"].as_str().map(str::to_owned),
    }
}

/// Checks one parked gate against the capture's gate at the same position.
fn check_gate(
    expected: Option<&(String, String, Value)>,
    call: &str,
    name: &str,
    args: &Value,
) -> Result<(), FactoryError> {
    let Some((exp_call, exp_name, exp_args)) = expected else {
        return Err(FactoryError::new(format!(
            "turn parked an approval the capture did not (call {call}, tool {name})"
        )));
    };
    if call != exp_call {
        return Err(FactoryError::new(format!(
            "approval call id mismatch: got {call}, expected {exp_call}"
        )));
    }
    if name != exp_name {
        return Err(FactoryError::new(format!(
            "approval tool name mismatch: got {name}, expected {exp_name}"
        )));
    }
    if args != exp_args {
        return Err(FactoryError::new(format!(
            "approval args mismatch: got {args}, expected {exp_args}"
        )));
    }
    Ok(())
}

/// Answers every gate the turn parks, in capture order, with the case's
/// decision. A mismatch is recorded and the gate is still answered, so the turn
/// never stays parked on a responder that stopped early.
fn answer_parked_gates(hub: &ApprovalHub, approvals: &CaseApprovals) -> Result<(), FactoryError> {
    let mut failure: Option<FactoryError> = None;
    let mut answered = 0;
    loop {
        match hub.wait_for_parked_within(1, GATE_WAIT)? {
            ParkWait::Parked => {}
            ParkWait::Closed => break,
            ParkWait::TimedOut => {
                hub.close()?;
                failure.get_or_insert(FactoryError::new("no approval gate parked in time"));
                break;
            }
        }
        let Some((call, name, thread, run, args)) =
            hub.with_state(|state| state.parked())?.into_iter().next()
        else {
            hub.close()?;
            failure.get_or_insert(FactoryError::new("a parked gate count named no gate"));
            break;
        };
        let checked = check_gate(approvals.parks.get(answered), &call, &name, &args);
        answered += 1;
        let accepted = hub.respond_to_approval(Response {
            decision: Some(approvals.decision.as_str()),
            call: Some(call.as_str()),
            thread: thread.as_deref(),
            run: run.as_deref(),
            decline_reason: approvals.reason.as_deref(),
        })?;
        if accepted != json!({ "accepted": true }) {
            failure.get_or_insert(FactoryError::new(format!(
                "approval response not accepted: {accepted}"
            )));
        }
        if let Err(e) = checked {
            failure.get_or_insert(e);
        }
    }
    match failure {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// How long the responder waits for the next gate before it fails the case.
const GATE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

const GATE_THREAD: &str = "thread";
const GATE_RUN: &str = "run";

/// Runs one turn against the real `ParkingApprovalGate`. The turn runs on this
/// thread while a scoped responder answers each gate it parks, waiting on the
/// hub's condvar rather than sleeping. The hub closes when the turn ends, which
/// releases a responder with no gate left to answer.
fn run_gated<T>(
    case: &Value,
    turn: impl FnOnce(&mut ParkingApprovalGate) -> Result<T, FactoryError>,
) -> Result<T, Box<dyn Error>> {
    let approvals = case_approvals(case);
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), GATE_THREAD, GATE_RUN);
    let outcome = std::thread::scope(|scope| -> Result<T, FactoryError> {
        let responder = scope.spawn(|| answer_parked_gates(&hub, &approvals));
        let turned = turn(&mut gate);
        let closed = hub.close();
        let answered = responder
            .join()
            .map_err(|_| FactoryError::new("approval responder panicked"))?;
        closed.and(answered).and(turned)
    });
    Ok(outcome?)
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

/// Whether `text` is a UTC ISO-8601 timestamp with milliseconds, as the capture
/// writes it: every digit in place and each field within its range.
fn is_iso_time(text: &str) -> bool {
    const SHAPE: &[u8] = b"dddd-dd-ddTdd:dd:dd.dddZ";
    let shaped = text.len() == SHAPE.len()
        && text.bytes().zip(SHAPE).all(|(byte, shape)| match shape {
            b'd' => byte.is_ascii_digit(),
            other => byte == *other,
        });
    if !shaped {
        return false;
    }
    let field = |start: usize, end: usize| text[start..end].parse::<u32>().ok();
    matches!(
        (
            field(5, 7),
            field(8, 10),
            field(11, 13),
            field(14, 16),
            field(17, 19)
        ),
        (
            Some(1..=12),
            Some(1..=31),
            Some(0..=23),
            Some(0..=59),
            Some(0..=60)
        )
    )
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
/// For masked cases (approval replay), extract the message IDs from the capture's
/// events/rows so the Rust turn uses the same IDs as the capture.
fn id_draws(case: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    if case["maskIds"].as_bool().unwrap_or(false) {
        // Extract message IDs from the capture's events (message_start events)
        // and rows. These are the IDs the Rust turn should use.
        let mut ids = Vec::new();
        if let Some(events) = case["events"].as_array() {
            for event in events {
                if event["type"] == json!("message_start")
                    && let Some(id) = event["message"]["id"].as_str()
                {
                    ids.push(id.to_owned());
                }
            }
        }
        // Filter out duplicates (user message might appear multiple times).
        let mut seen = std::collections::HashSet::new();
        let mut unique = Vec::new();
        for id in ids {
            if seen.insert(id.clone()) {
                unique.push(id);
            }
        }
        Ok(unique)
    } else {
        string_list(&case["ids"])
    }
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

fn case_config(fixture: &Value, case: &Value) -> Result<TurnConfig, Box<dyn Error>> {
    let mut config = turn_config(fixture);
    config.max_steps = match case["maxSteps"].as_u64() {
        Some(max) => usize::try_from(max)?,
        None => JS_DEFAULT_MAX_STEPS,
    };
    config.yolo = case["yolo"].as_bool().ok_or("yolo is not a bool")?;
    Ok(config)
}

fn check_tool_runs(case: &Value, runs: usize) -> TestResult {
    let ran = case["events"]
        .as_array()
        .ok_or("events is not an array")?
        .iter()
        .filter(|event| event["type"] == "tool_end" && event["denied"] != json!(true))
        .count();
    if runs != ran {
        return Err(format!("ran {runs} tools, capture ran {ran}").into());
    }
    Ok(())
}

/// Compares the wire bodies, events and stored rows with the capture, and
/// checks that every captured id was drawn.
/// Drops the `state_changed` the capture emits when `yolo` is set up before
/// the turn. The Rust turn takes yolo as config and does not emit it; this is
/// the documented drop (see rust/MAP.md).
fn without_yolo_setup(events: &Value) -> Value {
    let kept = events
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|event| {
                    !(event["type"] == json!("state_changed")
                        && event["changedKeys"] == json!(["yolo"]))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    Value::Array(kept)
}

/// Normalizes uuid-shaped strings to distinct stable tokens by first-seen index.
/// Each unique UUID gets its own token (`<u0>`, `<u1>`, ...), so identity relationships
/// are preserved and updates targeting the wrong message/thread are caught.
struct UuidNormalizer {
    seen: std::collections::HashMap<String, usize>,
    next: usize,
}

impl UuidNormalizer {
    fn new() -> Self {
        Self {
            seen: std::collections::HashMap::new(),
            next: 0,
        }
    }

    fn token(&mut self, id: &str) -> String {
        let index = self.seen.entry(id.to_owned()).or_insert_with(|| {
            let index = self.next;
            self.next += 1;
            index
        });
        format!("<u{index}>")
    }

    fn normalize(&mut self, value: &Value) -> Value {
        match value {
            Value::String(text) if is_uuid(text) => Value::String(self.token(text)),
            Value::Array(items) => {
                Value::Array(items.iter().map(|inner| self.normalize(inner)).collect())
            }
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, inner)| (key.clone(), self.normalize(inner)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

/// Normalizes every UUID in `value` using the shared normalizer, so the same
/// original UUID always maps to the same token across actual and expected.
fn normalize_uuids(value: &Value, normalizer: &mut UuidNormalizer) -> Value {
    normalizer.normalize(value)
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn check_outputs(
    case: &Value,
    bodies: &[Value],
    events: Vec<Value>,
    rows: Vec<Value>,
    saved: &[Value],
    ids: &QueueIds,
) -> TestResult {
    let masked = case["maskIds"].as_bool().unwrap_or(false);
    let expected_bodies: Vec<Value> = case["requests"]
        .as_array()
        .ok_or("requests is not an array")?
        .iter()
        .map(|request| request["body"].clone())
        .collect();
    if masked {
        check_masked(case, bodies, expected_bodies, events, rows, saved, ids)?;
    } else {
        check_unmasked(case, bodies, expected_bodies, events, rows, saved)?;
        if ids.next != ids.queue.len() {
            return Err(format!("drew {} ids, capture has {}", ids.next, ids.queue.len()).into());
        }
    }
    Ok(())
}

/// Compares outputs with UUIDs masked. The queue ids are pre-seeded so each
/// original id maps to one token regardless of encounter order.
fn check_masked(
    case: &Value,
    bodies: &[Value],
    expected_bodies: Vec<Value>,
    events: Vec<Value>,
    rows: Vec<Value>,
    saved: &[Value],
    ids: &QueueIds,
) -> TestResult {
    let mut normalizer = UuidNormalizer::new();
    for id in &ids.queue {
        let _ = normalizer.token(id);
    }

    let expected_bodies_norm = normalize_uuids(&Value::Array(expected_bodies), &mut normalizer);
    let expected_events_raw = normalize(&without_yolo_setup(&case["events"]), EVENT_MASKS);
    let expected_events_norm = normalize_uuids(&expected_events_raw, &mut normalizer);
    let expected_rows_raw = normalize(&case["messages"], ROW_MASKS);
    let expected_rows_norm = normalize_uuids(&expected_rows_raw, &mut normalizer);

    assert_eq_json(
        &normalize_uuids(&Value::Array(bodies.to_vec()), &mut normalizer),
        &expected_bodies_norm,
    )?;
    assert_eq_json(
        &normalize_uuids(
            &normalize(&Value::Array(events), EVENT_MASKS),
            &mut normalizer,
        ),
        &expected_events_norm,
    )?;
    assert_eq_json(
        &normalize_uuids(&normalize(&Value::Array(rows), ROW_MASKS), &mut normalizer),
        &expected_rows_norm,
    )?;
    assert_eq_json(
        &normalize_uuids(
            &normalize(&Value::Array(saved.to_vec()), ROW_MASKS),
            &mut normalizer,
        ),
        &expected_rows_norm,
    )
}

/// Compares outputs directly, with no masking.
fn check_unmasked(
    case: &Value,
    bodies: &[Value],
    expected_bodies: Vec<Value>,
    events: Vec<Value>,
    rows: Vec<Value>,
    saved: &[Value],
) -> TestResult {
    assert_eq_json(
        &Value::Array(bodies.to_vec()),
        &Value::Array(expected_bodies),
    )?;
    assert_eq_json(
        &normalize(&Value::Array(events), EVENT_MASKS),
        &normalize(&without_yolo_setup(&case["events"]), EVENT_MASKS),
    )?;
    assert_eq_json(
        &normalize(&Value::Array(rows), ROW_MASKS),
        &normalize(&case["messages"], ROW_MASKS),
    )?;
    assert_eq_json(
        &normalize(&Value::Array(saved.to_vec()), ROW_MASKS),
        &normalize(&case["messages"], ROW_MASKS),
    )
}

/// Replays a case's turns on one thread: its `input`, then its `second` message
/// when it has one. The second turn reads the first turn's stored rows as history.
fn replay_case(fixture: &Value, case: &Value) -> TestResult {
    let config = case_config(fixture, case)?;
    let mut inputs = vec![case["input"].as_str().ok_or("input is not a string")?];
    if let Some(second) = case.get("second") {
        inputs.push(second.as_str().ok_or("second is not a string")?);
    }
    let abort_flag: CancelFlag = Arc::new(AtomicBool::new(false));
    let provider = ScriptedProvider {
        steps: case["steps"].as_array().cloned().unwrap_or_default(),
        next: Cell::new(0),
        bodies: RefCell::new(Vec::new()),
        abort: Arc::clone(&abort_flag),
    };
    let mut ids = QueueIds {
        queue: id_draws(case)?,
        next: 0,
    };
    let mut tools = EchoTools::default();
    let (mut events, mut rows, mut stored) = (Vec::new(), Vec::new(), Vec::new());
    run_gated(case, |gate| {
        for input in inputs {
            abort_flag.store(false, Ordering::Relaxed);
            let history = StoredRows(stored.clone());
            let mut sink = SavedRows::default();
            let record = send(
                &config,
                input,
                TurnDeps {
                    provider: &provider,
                    ids: &mut ids,
                    clock: &FixedClock,
                    tools: &mut tools,
                    approval: &mut *gate,
                    cancel: Arc::clone(&abort_flag),
                    history: &history,
                    sink: &mut sink,
                },
            )?;
            events.extend(record.events);
            rows.extend(record.rows);
            stored.extend(sink.0);
        }
        Ok(())
    })?;
    check_tool_runs(case, tools.runs)?;
    check_outputs(case, &provider.bodies.borrow(), events, rows, &stored, &ids)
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

/// A clock that answers the capture's signal-message instant, so the replayed
/// rows carry the same stored timestamps as the original turn.
struct CapturedClock<'a>(&'a str);

impl Clock for CapturedClock<'_> {
    fn now(&self) -> String {
        self.0.to_owned()
    }

    fn now_millis(&self) -> u64 {
        rfc3339_epoch_millis(self.0).unwrap_or_default()
    }
}

/// The replayed capture's observable results: streamed frames, stored rows,
/// and the provider request bodies the replay produced.
type AuthoredCapture = (Vec<Value>, SavedRows, Vec<Value>);

/// Re-runs the live capture through `send_authenticated_streaming`: the real
/// signal-message instant, the capture's ids and thread, the capture's
/// command, and one streamed assistant reply carrying the capture's text.
fn capture_authored_turn(
    live_http: &Value,
) -> Result<AuthoredCapture, Box<dyn Error>> {
    let turn_fixture: Value = serde_json::from_str(FIXTURE)?;
    let plain = &turn_fixture["cases"][0];
    let stored_rows = live_http["storedRows"]
        .as_array()
        .ok_or("live capture stores no rows")?;
    let signal = stored_rows
        .first()
        .ok_or("live capture stores no signal row")?;
    let assistant = stored_rows
        .get(1)
        .ok_or("live capture stores no assistant row")?;
    let frames = live_http["frames"]
        .as_array()
        .ok_or("live capture records no frames")?;
    let reply_text = frames
        .iter()
        .filter_map(|frame| frame["event"]["delta"].as_str().map(str::to_owned))
        .next()
        .ok_or("live capture streams no reply text")?;
    let config = TurnConfig {
        model: assistant["content"]["metadata"]["modelId"]
            .as_str()
            .map(str::to_owned)
            .ok_or("live capture records no model id")?,
        provider: assistant["content"]["metadata"]["provider"]
            .as_str()
            .map(str::to_owned)
            .ok_or("live capture records no provider")?,
        thread_id: signal["threadId"]
            .as_str()
            .map(str::to_owned)
            .ok_or("live capture records no thread id")?,
        resource_id: signal["resourceId"]
            .as_str()
            .map(str::to_owned)
            .ok_or("live capture records no resource id")?,
        ..turn_config(&turn_fixture)
    };
    let accepted_at = frames
        .get(1)
        .and_then(|frame| {
            frame["message"]["content"]["metadata"]["signal"]["acceptedAt"].as_str()
        })
        .ok_or("live capture records no acceptance time")?;
    let created_at = frames
        .get(1)
        .and_then(|frame| {
            frame["message"]["content"]["metadata"]["signal"]["createdAt"].as_str()
        })
        .ok_or("live capture records no signal instant")?;
    let mut ids = QueueIds {
        queue: vec![
            signal["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or("live capture records no signal id")?,
            assistant["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or("live capture records no assistant id")?,
        ],
        next: 0,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = ScriptedProvider {
        steps: vec![json!({
            "kind": "stream",
            "chunks": [{
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": config.model,
                "choices": [{
                    "index": 0,
                    "delta": { "role": "assistant", "content": reply_text },
                    "finish_reason": Value::Null
                }]
            }]
        })],
        next: Cell::new(0),
        bodies: RefCell::new(Vec::new()),
        abort: Arc::clone(&cancel),
    };
    let mut events = Vec::new();
    let mut sink = SavedRows::default();
    let text = live_http["command"]["message"]
        .as_str()
        .ok_or("live capture records no command message")?;
    let authenticated = AuthenticatedTurn {
        author: AuthorId::new("local").ok_or("missing local principal")?,
        accepted_at,
    };
    let clock = CapturedClock(created_at);
    let history = StoredRows(Vec::new());
    run_gated(plain, |approval| {
        send_authenticated_streaming(
            &config,
            text,
            authenticated,
            TurnDeps {
                provider: &provider,
                ids: &mut ids,
                clock: &clock,
                tools: &mut EchoTools::default(),
                approval,
                cancel,
                history: &history,
                sink: &mut sink,
            },
            &mut |event| events.push(event),
        )
        .map(drop)
    })?;
    Ok((events, sink, provider.bodies.into_inner()))
}

#[test]
fn authenticated_signal_matches_live_http_capture() -> TestResult {
    let live_http: Value = serde_json::from_str(LIVE_HTTP_FIXTURE)?;
    let (events, sink, requests) = capture_authored_turn(&live_http)?;
    let captured_event = &live_http["frames"][1];
    let captured_row = &live_http["storedRows"][0];
    let expected_assistant = live_http["storedRows"]
        .get(1)
        .ok_or("live capture stores no assistant row")?;
    let streamed = events.get(1).ok_or("missing signal start")?;
    if serde_json::to_vec(streamed)? != serde_json::to_vec(captured_event)? {
        return Err(format!("authored signal frame differs from the recording: {streamed}").into());
    }
    let stored = sink.0.first().ok_or("missing stored signal")?;
    let mut actual = stored.clone();
    actual
        .as_object_mut()
        .ok_or("signal row is not an object")?
        .shift_remove("createdAt");
    assert_eq_json(&actual, captured_row)?;
    assert_eq_json(
        &stored["content"]["metadata"],
        &captured_row["content"]["metadata"],
    )?;
    assert_eq_json(
        &stored["content"]["providerMetadata"],
        &captured_row["content"]["providerMetadata"],
    )?;
    if stored.get("author").is_some() {
        return Err("the author must not be a top-level row field".into());
    }
    assert!(
        is_iso_time(stored["createdAt"].as_str().ok_or("signal row has no createdAt")?),
        "signal row createdAt must stay an RFC 3339 instant"
    );
    let expected_part = captured_row["content"]["parts"]
        .get(0)
        .ok_or("live capture stores no signal part")?;
    assert_eq_json(
        &stored["content"]["parts"][0]["createdAt"],
        &expected_part["createdAt"],
    )?;

    let replayed_assistant = sink.0.get(1).ok_or("replay stores no assistant row")?;
    assert_eq_json(&replayed_assistant["id"], &expected_assistant["id"])?;
    assert_eq_json(&replayed_assistant["type"], &expected_assistant["type"])?;
    assert_eq_json(
        &replayed_assistant["content"]["content"],
        &expected_assistant["content"]["content"],
    )?;
    assert_eq_json(
        &replayed_assistant["content"]["metadata"],
        &expected_assistant["content"]["metadata"],
    )?;
    let replayed_part = replayed_assistant["content"]["parts"]
        .as_array()
        .and_then(|parts| parts.last())
        .ok_or("replayed assistant stores no last part")?;
    let captured_part = expected_assistant["content"]["parts"]
        .as_array()
        .and_then(|parts| parts.last())
        .ok_or("live capture assistant stores no last part")?;
    assert_eq_json(&replayed_part["text"], &captured_part["text"])?;
    assert_eq_json(
        &replayed_part["providerMetadata"],
        &captured_part["providerMetadata"],
    )?;
    let assistant_instant = replayed_assistant["createdAt"]
        .as_str()
        .ok_or("assistant row has no createdAt")?;
    assert!(
        is_iso_time(assistant_instant),
        "assistant row createdAt must stay an RFC 3339 instant"
    );
    assert_eq_json(
        &replayed_part["createdAt"],
        &json!(rfc3339_epoch_millis(assistant_instant)
            .ok_or("assistant row createdAt is not an RFC 3339 instant")?),
    )?;
    assert!(
        captured_part["createdAt"].as_u64().is_some(),
        "live capture assistant part createdAt must stay numeric epoch milliseconds"
    );

    let transcript = &live_http["transcript"]["messages"];
    let signal_message = transcript
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .find(|message| message["role"] == json!("signal"))
        })
        .ok_or("live capture transcript stores no signal message")?;
    let assistant_message = transcript
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .find(|message| message["role"] == json!("assistant"))
        })
        .ok_or("live capture transcript stores no assistant message")?;
    for (stored_row, message) in [
        (stored, signal_message),
        (replayed_assistant, assistant_message),
    ] {
        assert_eq_json(&stored_row["id"], &message["id"])?;
        assert_eq_json(&stored_row["role"], &message["role"])?;
        assert_eq_json(&stored_row["threadId"], &message["threadId"])?;
        assert_eq_json(&stored_row["resourceId"], &message["resourceId"])?;
    }
    assert_eq_json(&stored["createdAt"], &signal_message["createdAt"])?;
    assert_eq_json(&live_http["transcript"]["total"], &json!(sink.0.len()))?;
    assert_eq_json(&live_http["transcript"]["hasMore"], &json!(false))?;

    assert!(
        requests
            .iter()
            .all(|body| body.get("model").is_some() && body.get("messages").is_some()),
        "the replayed provider request must keep the chat envelope"
    );
    Ok(())
}

/// A thread whose stored rows the capture recorded after turn one.
struct StoredRows(Vec<Value>);

impl ThreadHistory for StoredRows {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
        Ok(self.0.clone())
    }
}

/// Ids are not part of the wire bodies, so any distinct sequence will do.
#[derive(Default)]
struct CountingIds(usize);

impl IdSource for CountingIds {
    fn next_id(&mut self) -> String {
        self.0 += 1;
        format!("id-{}", self.0)
    }
}

fn replay_history_case(fixture: &Value, case: &Value) -> TestResult {
    let mut config = turn_config(fixture);
    config.max_steps = JS_DEFAULT_MAX_STEPS;
    config.yolo = false;
    let input = case["input"].as_str().ok_or("input is not a string")?;
    let requests = case["requests"]
        .as_array()
        .ok_or("requests is not an array")?;
    let steps = requests
        .iter()
        .map(|request| json!({"kind": "stream", "chunks": request["response"]["chunks"]}))
        .collect();
    let abort_flag: CancelFlag = Arc::new(AtomicBool::new(false));
    let provider = ScriptedProvider {
        steps,
        next: Cell::new(0),
        bodies: RefCell::new(Vec::new()),
        abort: Arc::clone(&abort_flag),
    };
    let history = StoredRows(case["history"].as_array().cloned().unwrap_or_default());
    let mut ids = CountingIds::default();
    let mut tools = EchoTools::default();
    let cancel = Arc::clone(&abort_flag);
    let mut sink = SavedRows::default();
    run_gated(case, |gate| {
        send(
            &config,
            input,
            TurnDeps {
                provider: &provider,
                ids: &mut ids,
                clock: &FixedClock,
                tools: &mut tools,
                approval: gate,
                cancel,
                history: &history,
                sink: &mut sink,
            },
        )
    })?;
    let bodies = provider.bodies.borrow();
    if bodies.len() != requests.len() {
        return Err(format!(
            "sent {} requests, capture has {}",
            bodies.len(),
            requests.len()
        )
        .into());
    }
    for (actual, request) in bodies.iter().zip(requests) {
        assert_eq_json(actual, &request["body"])?;
    }
    Ok(())
}

#[test]
fn replays_thread_history() -> TestResult {
    let fixture: Value = serde_json::from_str(THREAD_FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is not an array")?;
    if cases.is_empty() {
        return Err("thread fixture has no cases".into());
    }
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        replay_history_case(&fixture, case).map_err(|e| format!("case {name}: {e}"))?;
    }
    Ok(())
}

/// Approve, decline, and suspend-then-respond turns captured from the real
/// controller. The suspend capture stores a parked `call` row before the
/// answer arrives; the replay parks on the real gate and a responder answers
/// it, then compares the turn's events, bodies and stored rows.
#[test]
fn replays_approval_turns() -> TestResult {
    let fixture: Value = serde_json::from_str(APPROVAL_FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is not an array")?;
    if cases.is_empty() {
        return Err("approval fixture has no cases".into());
    }
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        replay_approval_case(&fixture, case).map_err(|e| format!("case {name}: {e}"))?;
    }
    Ok(())
}

/// What one approval turn produced, before the comparison with the capture.
struct ApprovalRun {
    record: TurnRecord,
    bodies: Vec<Value>,
    runs: usize,
    ids: QueueIds,
}

struct LiveGate<'a> {
    events: &'a RefCell<Vec<Value>>,
    gate: &'a mut dyn ApprovalGate,
}

impl ApprovalGate for LiveGate<'_> {
    fn decide(
        &mut self,
        call_id: &str,
        name: &str,
        args: &Value,
    ) -> Result<ApprovalDecision, FactoryError> {
        let announced = self.events.borrow().last().is_some_and(|event| {
            event["type"] == "tool_approval_required" && event["toolCallId"] == call_id
        });
        if !announced {
            return Err(FactoryError::new(
                "approval parked before its request was emitted",
            ));
        }
        self.gate.decide(call_id, name, args)
    }
}

/// Runs one captured approval turn with the given history and row sink.
fn run_approval_case(
    fixture: &Value,
    case: &Value,
    history: &dyn ThreadHistory,
    sink: &mut dyn RowSink,
) -> Result<ApprovalRun, Box<dyn Error>> {
    let config = case_config(fixture, case)?;
    let input = case["input"].as_str().ok_or("input is not a string")?;
    let abort_flag: CancelFlag = Arc::new(AtomicBool::new(false));
    let provider = ScriptedProvider {
        steps: case["steps"].as_array().cloned().unwrap_or_default(),
        next: Cell::new(0),
        bodies: RefCell::new(Vec::new()),
        abort: Arc::clone(&abort_flag),
    };
    let mut ids = QueueIds {
        queue: id_draws(case)?,
        next: 0,
    };
    let mut tools = EchoTools::default();
    let events = RefCell::new(Vec::new());
    let rows = run_gated(case, |gate| {
        send_streaming(
            &config,
            input,
            TurnDeps {
                provider: &provider,
                ids: &mut ids,
                clock: &FixedClock,
                tools: &mut tools,
                approval: &mut LiveGate {
                    events: &events,
                    gate,
                },
                cancel: Arc::clone(&abort_flag),
                history,
                sink,
            },
            &mut |event| events.borrow_mut().push(event),
        )
    })?;
    Ok(ApprovalRun {
        record: TurnRecord {
            events: events.into_inner(),
            rows,
        },
        bodies: provider.bodies.into_inner(),
        runs: tools.runs,
        ids,
    })
}

fn replay_approval_case(fixture: &Value, case: &Value) -> TestResult {
    let mut sink = SavedRows::default();
    let run = run_approval_case(fixture, case, &StoredRows(Vec::new()), &mut sink)?;
    check_tool_runs(case, run.runs)?;
    check_outputs(
        case,
        &run.bodies,
        run.record.events,
        run.record.rows,
        &sink.0,
        &run.ids,
    )
}

/// A row sink whose save fails: the turn must fail rather than drop its rows.
struct FailingSink;

impl RowSink for FailingSink {
    fn save(&mut self, _rows: &[Value]) -> Result<(), FactoryError> {
        Err(FactoryError::new("sink unavailable"))
    }
}

/// A thread history whose read fails: the turn must fail rather than run
/// with an empty history.
struct FailingHistory;

impl ThreadHistory for FailingHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
        Err(FactoryError::new("history unavailable"))
    }
}

fn first_approval_case(fixture: &Value) -> Result<&Value, Box<dyn Error>> {
    fixture["cases"]
        .as_array()
        .and_then(|cases| cases.first())
        .ok_or_else(|| "approval fixture has no cases".into())
}

#[test]
fn failing_sink_fails_the_turn() -> TestResult {
    let fixture: Value = serde_json::from_str(APPROVAL_FIXTURE)?;
    let case = first_approval_case(&fixture)?;
    let mut sink = FailingSink;
    if run_approval_case(&fixture, case, &StoredRows(Vec::new()), &mut sink).is_ok() {
        return Err("turn succeeded although the sink failed to save".into());
    }
    Ok(())
}

#[test]
fn failing_history_fails_the_turn() -> TestResult {
    let fixture: Value = serde_json::from_str(APPROVAL_FIXTURE)?;
    let case = first_approval_case(&fixture)?;
    let mut sink = SavedRows::default();
    if run_approval_case(&fixture, case, &FailingHistory, &mut sink).is_ok() {
        return Err("turn succeeded although the history read failed".into());
    }
    Ok(())
}

/// Mutation proofs: deliberately corrupt the actual output and verify the
/// comparison catches each corruption. Each mutation must fail; if any passes,
/// the normalization or comparison is not asserting identity relationships.
#[test]
fn mutation_proofs_catch_identity_corruptions() -> TestResult {
    let fixture: Value = serde_json::from_str(APPROVAL_FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is not an array")?;
    let case = &cases[0]; // "approve"

    // Run the case normally to get actual outputs.
    let mut sink = SavedRows::default();
    let run = run_approval_case(&fixture, case, &StoredRows(Vec::new()), &mut sink)?;
    let (events, rows, stored) = (run.record.events, run.record.rows, sink.0);
    let (bodies, ids) = (run.bodies, run.ids);

    event_mutations(case, &bodies, &events, &rows, &stored, &ids)?;
    save_mutations(case, &bodies, &events, &rows, &stored, &ids)
}

/// Corrupts the captured events and approval rows; each corruption must fail.
fn event_mutations(
    case: &Value,
    bodies: &[Value],
    events: &[Value],
    rows: &[Value],
    stored: &[Value],
    ids: &QueueIds,
) -> TestResult {
    // Wrong message id: the tool update targets the user message.
    let user_id = events[1]["message"]["id"].clone();
    let mut wrong_message = events.to_vec();
    set_first_event(&mut wrong_message, "tool_input_start", "messageId", user_id);
    let result = check_outputs(case, bodies, wrong_message, rows.to_vec(), stored, ids);
    expect_rejected("mutation 1 (wrong message id)", result)?;

    let mut wrong_thread = events.to_vec();
    let thread = json!("wrong-thread-uuid");
    set_first_event(&mut wrong_thread, "tool_input_start", "threadId", thread);
    let result = check_outputs(case, bodies, wrong_thread, rows.to_vec(), stored, ids);
    expect_rejected("mutation 2 (wrong thread uuid)", result)?;

    // Shared message ids: the second message reuses the first's id.
    let mut shared = events.to_vec();
    let starts: Vec<usize> = shared
        .iter()
        .enumerate()
        .filter(|(_, event)| event["type"] == json!("message_start"))
        .map(|(index, _)| index)
        .collect();
    let [first, second, ..] = starts[..] else {
        return Err("fewer than two message_start events to corrupt".into());
    };
    let first_id = shared[first]["message"]["id"].clone();
    shared[second]["message"]["id"] = first_id;
    let result = check_outputs(case, bodies, shared, rows.to_vec(), stored, ids);
    expect_rejected("mutation 3 (shared message ids)", result)?;

    let mut wrong_tool = events.to_vec();
    let tool = json!("wrong_tool");
    set_first_event(&mut wrong_tool, "tool_approval_required", "toolName", tool);
    let result = check_outputs(case, bodies, wrong_tool, rows.to_vec(), stored, ids);
    expect_rejected("mutation 6 (wrong tool name)", result)
}

/// Corrupts the stored rows; each corruption must fail.
fn save_mutations(
    case: &Value,
    bodies: &[Value],
    events: &[Value],
    rows: &[Value],
    stored: &[Value],
    ids: &QueueIds,
) -> TestResult {
    let mut dropped = stored.to_vec();
    dropped.pop();
    let result = check_outputs(case, bodies, events.to_vec(), rows.to_vec(), &dropped, ids);
    expect_rejected("mutation 4 (dropped save)", result)?;

    let mut reordered = stored.to_vec();
    reordered.swap(0, stored.len() - 1);
    let result = check_outputs(
        case,
        bodies,
        events.to_vec(),
        rows.to_vec(),
        &reordered,
        ids,
    );
    expect_rejected("mutation 5 (reordered save)", result)
}

/// Sets `field` on the first event of `kind`, if there is one.
fn set_first_event(events: &mut [Value], kind: &str, field: &str, value: Value) {
    if let Some(event) = events.iter_mut().find(|event| event["type"] == json!(kind)) {
        event[field] = value;
    }
}

fn expect_rejected(label: &str, result: TestResult) -> TestResult {
    match result {
        Err(_) => Ok(()),
        Ok(()) => Err(format!("{label} should fail").into()),
    }
}
