//! Replays the recorded harness sessions through the native turn loop and compares the emitted
//! events, stored rows and provider requests with the recorder fixture. The same cases also run
//! through the async kickoff, which must emit the same events and rows.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::error::Error;
use std::sync::{Arc, Mutex, PoisonError};

use mastra_harness::{Env, Provider, ProviderResponse, RunGuard, RunLifecycle, Runtime, Turn};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../parity/harness-recorder/fixtures/harness-session.json"
);
const THREAD: &str = "00000000-0000-4000-8000-0000000000aa";
const TS: &str = "2024-01-01T00:00:00.000Z";
const HTTP_DATE: &str = "Mon, 01 Jan 2024 00:00:00 GMT";
const PROVIDER_URL: &str = "http://127.0.0.1:4010/v1/responses";

struct FakeEnv {
    ids: Cell<u64>,
}

impl Env for FakeEnv {
    fn now_iso(&self) -> String {
        TS.to_owned()
    }

    fn new_id(&self) -> String {
        let n = self.ids.get() + 1;
        self.ids.set(n);
        format!("00000000-0000-4000-8000-{n:012x}")
    }

    fn sleep_ms(&self, _ms: u64) {}
}

/// Serves the recorded exchanges in order and keeps the request bodies it received.
struct FakeProvider {
    script: RefCell<VecDeque<Value>>,
    seen: RefCell<Vec<Value>>,
}

impl Provider for FakeProvider {
    fn post_responses(&self, body: &Value) -> ProviderResponse {
        self.seen.borrow_mut().push(body.clone());
        let exchange = self.script.borrow_mut().pop_front().unwrap_or(Value::Null);
        let response = &exchange["response"];
        let status = u16::try_from(response["status"].as_u64().unwrap_or(0)).unwrap_or(0);
        let text = response["body"].as_str().unwrap_or_default().to_owned();
        if status == 200 {
            return ProviderResponse::Ok { body: text };
        }
        // The recorder keeps only the headers the fake server set; the client also sees the
        // framing and date headers that the wire adds.
        let mut headers: BTreeMap<String, String> = response["headers"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect();
        headers.insert("content-length".to_owned(), text.len().to_string());
        headers.insert("date".to_owned(), HTTP_DATE.to_owned());
        ProviderResponse::Http {
            url: PROVIDER_URL.to_owned(),
            status,
            headers,
            body: text,
        }
    }
}

/// Records each turn's `agent_end(suspended)` flag.
struct Lifecycle {
    ends: Arc<Mutex<Vec<bool>>>,
}

struct Guard {
    ends: Arc<Mutex<Vec<bool>>>,
}

impl RunLifecycle for Lifecycle {
    type Guard = Guard;

    fn begin_run(&self, _thread: &str, _run_id: &str) -> Guard {
        Guard {
            ends: Arc::clone(&self.ends),
        }
    }
}

impl RunGuard for Guard {
    fn agent_end(&mut self, suspended: bool) {
        self.ends
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(suspended);
    }
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

/// Maps a string onto the fixture's placeholders: uuids become `id-N` by first appearance,
/// and the provider port is elided.
fn normalize_string(s: &str, ids: &mut Vec<String>) -> String {
    if is_uuid(s) {
        let index = match ids.iter().position(|known| known == s) {
            Some(index) => index,
            None => {
                ids.push(s.to_owned());
                ids.len() - 1
            }
        };
        return format!("id-{}", index + 1);
    }
    if let Some(rest) = s.strip_prefix("http://127.0.0.1:") {
        let path = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        return format!("http://127.0.0.1:<port>{path}");
    }
    s.to_owned()
}

fn normalize(value: &Value, ids: &mut Vec<String>) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, v)| {
                    let normalized = match key.as_str() {
                        "createdAt" | "acceptedAt" => json!("<ts>"),
                        "requestBodyValues" => json!("<request-body>"),
                        "stack" => json!("<stack>"),
                        "date" => json!("<http-date>"),
                        _ => normalize(v, ids),
                    };
                    (key.clone(), normalized)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|v| normalize(v, ids)).collect()),
        Value::String(s) => Value::String(normalize_string(s, ids)),
        other => other.clone(),
    }
}

fn runtime(
    exchanges: &[Value],
    ends: &Arc<Mutex<Vec<bool>>>,
) -> Runtime<FakeProvider, FakeEnv, Lifecycle> {
    Runtime {
        provider: FakeProvider {
            script: RefCell::new(exchanges.iter().cloned().collect()),
            seen: RefCell::new(Vec::new()),
        },
        env: FakeEnv { ids: Cell::new(0) },
        lifecycle: Lifecycle {
            ends: Arc::clone(ends),
        },
    }
}

/// Compares the turn's events and stored rows with the recorded case.
fn check_turn(name: &str, case: &Value, turn: &Turn) -> TestResult {
    let mut ids = Vec::new();
    let events: Vec<Value> = turn.events.iter().map(|e| normalize(e, &mut ids)).collect();
    let messages: Vec<Value> = turn
        .messages
        .iter()
        .map(|m| normalize(m, &mut ids))
        .collect();
    assert_eq!(Value::Array(events), case["events"], "{name}: events");
    assert_eq!(Value::Array(messages), case["messages"], "{name}: messages");
    Ok(())
}

fn run_case(case: &Value) -> TestResult {
    let name = case["name"].as_str().ok_or("case name")?;
    let exchanges = case["exchanges"].as_array().ok_or("exchanges")?;
    let prompt = case["prompt"].as_str().ok_or("prompt")?;

    let ends = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime(exchanges, &ends);
    let turn = runtime.run_turn(THREAD, "r1", prompt)?;
    check_turn(name, case, &turn)?;

    let seen = runtime.provider.seen.borrow();
    assert_eq!(seen.len(), exchanges.len(), "{name}: provider call count");
    for (request, exchange) in seen.iter().zip(exchanges) {
        assert_eq!(request, &exchange["body"], "{name}: provider request");
    }

    let parked = !turn.events.iter().any(|e| e["type"] == "agent_end");
    let recorded = ends.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*recorded, vec![parked], "{name}: run end");
    Ok(())
}

/// Runs the case through the async kickoff: the run id is known before the turn completes, and
/// the finished turn matches the recorded case.
fn run_case_through_kickoff(case: &Value) -> TestResult {
    let name = case["name"].as_str().ok_or("case name")?;
    let exchanges = case["exchanges"].as_array().ok_or("exchanges")?;
    let prompt = case["prompt"].as_str().ok_or("prompt")?;

    let ends = Arc::new(Mutex::new(Vec::new()));
    let started =
        runtime(exchanges, &ends).start_turn(THREAD.to_owned(), "r1".to_owned(), prompt.to_owned());
    assert!(is_uuid(started.run_id()), "{name}: run id");
    let turn = started.finish()?;
    check_turn(name, case, &turn)?;

    let parked = !turn.events.iter().any(|e| e["type"] == "agent_end");
    let recorded = ends.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*recorded, vec![parked], "{name}: run end through kickoff");
    Ok(())
}

#[test]
fn recorded_sessions_replay_exactly() -> TestResult {
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    for case in fixture["cases"].as_array().ok_or("cases")? {
        run_case(case)?;
    }
    Ok(())
}

#[test]
fn recorded_sessions_replay_through_kickoff() -> TestResult {
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    for case in fixture["cases"].as_array().ok_or("cases")? {
        run_case_through_kickoff(case)?;
    }
    Ok(())
}
