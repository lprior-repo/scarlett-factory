use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::approval_park::{ApprovalHub, ParkWait, ParkingApprovalGate, Response};
use scarlett_runtime::turn::controller_chat::{CancelFlag, ChatProvider, ChatReply};
use scarlett_runtime::turn::controller_turn::{
    ApprovalDecision, ApprovalGate, AuthenticatedTurn, AuthorId, Clock, IdSource, RowSink,
    ToolRunner, TurnConfig, TurnDeps, TurnRecord, send, send_authenticated_streaming,
    send_streaming,
};
use scarlett_runtime::turn::thread_history::ThreadHistory;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/controller_turn.json");
const THREAD_FIXTURE: &str = include_str!("fixtures/thread_history.json");
const APPROVAL_FIXTURE: &str = include_str!("fixtures/approval_turns.json");
const LIVE_HTTP_FIXTURE: &str =
    include_str!("../../../../rust/parity/factory-live-controller-http-original.json");
const CLOCK: &str = "2026-01-01T00:00:00.000Z";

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
                    if let Some(error) = chunk["fixtureReadFailure"].as_str() {
                        return Err(FactoryError::new(error));
                    }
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

const GATE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

const GATE_THREAD: &str = "thread";
const GATE_RUN: &str = "run";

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

fn id_draws(case: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    if case["maskIds"].as_bool().unwrap_or(false) {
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
        logical_turn_id: "controller-turn-replay".to_owned(),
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
        // The old approval capture exceeded the budget. Assert its exact
        // permitted prefix, including the saved rows, then the new stop reason.
        let mut expected;
        let case = if matches!(
            name,
            "step-limit-yolo" | "step-limit-approval" | "steps-then-next"
        ) {
            expected = case.clone();
            assert_eq!(case["maxSteps"], 3);
            if name == "step-limit-approval" {
                for (key, keep) in [("steps", 3), ("requests", 3), ("messages", 4), ("ids", 4)] {
                    expected[key]
                        .as_array_mut()
                        .ok_or("missing fixture array")?
                        .truncate(keep);
                }
                let events = expected["events"].as_array_mut().ok_or("missing events")?;
                let (cut, _) = events
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e["type"] == "tool_input_start")
                    .nth(3)
                    .ok_or("missing fourth tool request")?;
                assert_eq!(events.last().ok_or("missing end")?["type"], "agent_end");
                events.drain(cut..events.len() - 1);
            }
            let end = expected["events"]
                .as_array_mut()
                .ok_or("missing events")?
                .iter_mut()
                .find(|event| event["type"] == "agent_end")
                .ok_or("missing step-limit terminal event")?;
            assert_eq!(end["reason"], "complete");
            end["reason"] = json!("budget_exhausted");
            &expected
        } else {
            case
        };
        replay_case(&fixture, case).map_err(|e| format!("case {name}: {e}"))?;
    }
    Ok(())
}

struct CapturedClock<'a> {
    stamps: [&'a str; 3],
    next: Cell<usize>,
}

impl Clock for CapturedClock<'_> {
    fn now(&self) -> String {
        let index = self.next.get();
        self.next.set(index + 1);
        self.stamps
            .get(index)
            .copied()
            .unwrap_or_default()
            .to_owned()
    }
}

fn capture_authored_turn(
    fixture: &Value,
    captured_signal: &Value,
) -> Result<(Vec<Value>, SavedRows), Box<dyn Error>> {
    let turn_fixture: Value = serde_json::from_str(FIXTURE)?;
    let mut plain = turn_fixture["cases"][0].clone();
    let assistant = &fixture["storedRows"][1];
    let assistant_start = &fixture["frames"][4]["message"]["createdAt"];
    let assistant_end = &fixture["transcript"]["messages"][0]["createdAt"];
    let reply = fixture["frames"][5]["event"]["delta"]
        .as_str()
        .ok_or("missing captured provider text")?;
    plain["steps"][0]["chunks"][0]["choices"][0]["delta"]["content"] = json!(reply);
    let config = TurnConfig {
        thread_id: captured_str(assistant, "threadId")?.to_owned(),
        resource_id: captured_str(assistant, "resourceId")?.to_owned(),
        model: captured_str(&assistant["content"]["metadata"], "modelId")?.to_owned(),
        provider: captured_str(&assistant["content"]["metadata"], "provider")?.to_owned(),
        ..turn_config(&turn_fixture)
    };
    let now = captured_signal["createdAt"]
        .as_str()
        .ok_or("missing capture time")?;
    let authenticated = AuthenticatedTurn {
        author: AuthorId::new("local").ok_or("missing local principal")?,
        accepted_at: captured_signal["acceptedAt"]
            .as_str()
            .ok_or("missing acceptance time")?,
    };
    let clock = CapturedClock {
        stamps: [
            now,
            assistant_start.as_str().ok_or("missing assistant start")?,
            assistant_end
                .as_str()
                .ok_or("missing assistant storage timestamp")?,
        ],
        next: Cell::new(0),
    };
    let mut ids = QueueIds {
        queue: vec![
            captured_signal["id"]
                .as_str()
                .ok_or("missing signal id")?
                .to_owned(),
            captured_str(assistant, "id")?.to_owned(),
        ],
        next: 0,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = ScriptedProvider {
        steps: plain["steps"]
            .as_array()
            .cloned()
            .ok_or("missing provider steps")?,
        next: Cell::new(0),
        bodies: RefCell::new(Vec::new()),
        abort: Arc::clone(&cancel),
    };
    let mut events = Vec::new();
    let mut sink = SavedRows::default();
    let text = fixture["command"]["message"]
        .as_str()
        .ok_or("missing captured input")?;
    run_gated(&plain, |approval| {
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
                history: &StoredRows(Vec::new()),
                sink: &mut sink,
            },
            &mut |event| events.push(event),
        )
        .map(drop)
    })?;
    Ok((events, sink))
}

fn captured_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, Box<dyn Error>> {
    value[field]
        .as_str()
        .ok_or_else(|| format!("missing capture field {field}").into())
}

#[test]
fn authenticated_signal_matches_live_http_capture() -> TestResult {
    let fixture: Value = serde_json::from_str(LIVE_HTTP_FIXTURE)?;
    let captured_event = &fixture["frames"][1];
    let captured_signal = &captured_event["message"]["content"]["metadata"]["signal"];
    let captured_row = &fixture["storedRows"][0];
    let (events, sink) = capture_authored_turn(&fixture, captured_signal)?;
    let streamed = events.get(1).ok_or("missing signal start")?;
    if serde_json::to_vec(streamed)? != serde_json::to_vec(captured_event)? {
        return Err(format!("authored signal frame differs from the recording: {streamed}").into());
    }
    let stored = sink.0.first().ok_or("missing stored signal")?;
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
    let mut expected = fixture["storedRows"].clone();
    let expected = expected.as_array_mut().ok_or("missing captured rows")?;
    let transcript = fixture["transcript"]["messages"]
        .as_array()
        .ok_or("missing captured transcript")?;
    for row in expected.iter_mut() {
        let transcript_row = transcript
            .iter()
            .find(|entry| entry["id"] == row["id"])
            .ok_or("stored row missing from transcript")?;
        row["createdAt"] = transcript_row["createdAt"].clone();
    }
    assert_eq_json(&json!(sink.0), &json!(expected))?;
    Ok(())
}

struct StoredRows(Vec<Value>);

impl ThreadHistory for StoredRows {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
        Ok(self.0.clone())
    }
}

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
    fn arm(&mut self, call_id: &str, name: &str, args: &Value) -> Result<(), FactoryError> {
        self.gate.arm(call_id, name, args)
    }

    fn decide(
        &mut self,
        call_id: &str,
        name: &str,
        args: &Value,
    ) -> Result<ApprovalDecision, FactoryError> {
        let announced = self.events.borrow().iter().any(|event| {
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

struct CommitProbe<'a> {
    sink: &'a mut dyn RowSink,
    committed: &'a Cell<bool>,
}

impl RowSink for CommitProbe<'_> {
    fn save(&mut self, rows: &[Value]) -> Result<(), FactoryError> {
        self.sink.save(rows)?;
        self.committed.set(true);
        Ok(())
    }
}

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
    let committed = Cell::new(false);
    let premature_completion = Cell::new(false);
    let mut sink = CommitProbe {
        sink,
        committed: &committed,
    };
    let outcome = run_gated(case, |gate| {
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
                sink: &mut sink,
            },
            &mut |event| {
                if event["type"] == "agent_end" && !committed.get() {
                    premature_completion.set(true);
                }
                events.borrow_mut().push(event);
            },
        )
    });
    if premature_completion.get() {
        return Err("agent_end arrived before the transcript was readable".into());
    }
    let rows = outcome?;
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

#[test]
fn interrupted_provider_stream_persists_user_and_redacted_error_not_partial_reply() -> TestResult {
    for (terminal, reason) in [
        (
            json!({"fixtureReadFailure":"private upstream diagnostic"}),
            "private upstream diagnostic",
        ),
        (
            json!({"choices":[{"delta":{"refusal":"private refusal","tool_calls":[{"index":0,"id":"bad","function":{"name":"read","arguments":"{}"}}]}}]}),
            "provider refused completion",
        ),
        (
            json!({"choices":[{"delta":{},"finish_reason":"content_filter"}]}),
            "provider refused completion",
        ),
    ] {
        assert_provider_failure(terminal, reason)?;
    }
    Ok(())
}

fn assert_provider_failure(terminal: Value, reason: &str) -> TestResult {
    let fixture: Value = serde_json::from_str(APPROVAL_FIXTURE)?;
    let case = first_approval_case(&fixture)?;
    let mut config = case_config(&fixture, case)?;
    config.yolo = false;
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = ScriptedProvider {
        steps: vec![json!({"kind":"stream", "chunks":[
            {"choices":[{"delta":{"content":"incomplete draft"}}]},
            terminal
        ]})],
        next: Cell::new(0),
        bodies: RefCell::new(Vec::new()),
        abort: Arc::clone(&cancel),
    };
    let mut sink = SavedRows::default();
    let mut events = Vec::new();
    let result = run_gated(case, |approval| {
        send_streaming(
            &config,
            "keep my prompt",
            TurnDeps {
                provider: &provider,
                ids: &mut CountingIds::default(),
                clock: &FixedClock,
                tools: &mut EchoTools::default(),
                approval,
                cancel,
                history: &StoredRows(Vec::new()),
                sink: &mut sink,
            },
            &mut |event| events.push(event),
        )
    });
    assert_eq!(
        result.err().ok_or("fault reported as success")?.to_string(),
        reason
    );
    assert_eq!(provider.next.get(), 1);
    assert!(!events.iter().any(|e| matches!(
        e["type"].as_str(),
        Some("tool_start" | "tool_approval_required")
    )));
    let [user, error] = sink.0.as_slice() else {
        return Err("expected the user's prompt and one failed reply".into());
    };
    assert_eq!(user["content"]["parts"][0]["text"], "keep my prompt");
    assert_eq!(
        error["content"]["parts"][0]["error"],
        json!({"name":"ProviderStreamError"})
    );
    assert!(!error.to_string().contains("incomplete draft"));
    let started = events
        .iter()
        .find(|event| event["type"] == "message_start" && event["message"]["role"] == "assistant")
        .ok_or("partial reply did not start")?;
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "message_end" && event["id"] == started["message"]["id"])
    );
    Ok(())
}

struct FailingSink;

impl RowSink for FailingSink {
    fn save(&mut self, _rows: &[Value]) -> Result<(), FactoryError> {
        Err(FactoryError::new("sink unavailable"))
    }
}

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
    match run_approval_case(&fixture, case, &StoredRows(Vec::new()), &mut sink) {
        Err(error) if error.to_string() == "sink unavailable" => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err("turn completed despite a failed transcript write".into()),
    }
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

#[test]
fn mutation_proofs_catch_identity_corruptions() -> TestResult {
    let fixture: Value = serde_json::from_str(APPROVAL_FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is not an array")?;
    let case = &cases[0];

    let mut sink = SavedRows::default();
    let run = run_approval_case(&fixture, case, &StoredRows(Vec::new()), &mut sink)?;
    let (events, rows, stored) = (run.record.events, run.record.rows, sink.0);
    let (bodies, ids) = (run.bodies, run.ids);

    event_mutations(case, &bodies, &events, &rows, &stored, &ids)?;
    save_mutations(case, &bodies, &events, &rows, &stored, &ids)
}

fn event_mutations(
    case: &Value,
    bodies: &[Value],
    events: &[Value],
    rows: &[Value],
    stored: &[Value],
    ids: &QueueIds,
) -> TestResult {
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

#[test]
fn usage_reports_leave_the_turn_unchanged() -> TestResult {
    let fixture: Value = serde_json::from_str(APPROVAL_FIXTURE)?;
    let case = first_approval_case(&fixture)?;
    let report = json!({
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": {}, "finish_reason": null}],
        "usage": {"total_tokens": 42, "cost_usd": 0.25}
    });
    let mut metered = case.clone();
    let mut streams = 0;
    for step in metered["steps"].as_array_mut().into_iter().flatten() {
        if step["kind"] == "stream"
            && let Some(chunks) = step["chunks"].as_array_mut()
        {
            chunks.push(report.clone());
            streams += 1;
        }
    }
    assert!(streams > 0);
    let plain = run_approval_case(
        &fixture,
        case,
        &StoredRows(Vec::new()),
        &mut SavedRows::default(),
    )?;
    let run = run_approval_case(
        &fixture,
        &metered,
        &StoredRows(Vec::new()),
        &mut SavedRows::default(),
    )?;
    let (usage, rest): (Vec<Value>, Vec<Value>) = run
        .record
        .events
        .into_iter()
        .partition(|event| event["type"] == "usage");
    assert_eq!(usage.len(), streams);
    assert!(usage.iter().all(|event| event["usage"] == report["usage"]));
    assert_eq!(rest, plain.record.events);
    assert_eq!(run.record.rows, plain.record.rows);
    Ok(())
}
