use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::error::Error;
use std::rc::Rc;

use scarlett_runtime::harness::{Env, Provider, ProviderResponse, RunGuard, RunLifecycle, Runtime};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../rust/parity/harness-recorder/fixtures/harness-session.json"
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

struct Lifecycle {
    ends: Rc<RefCell<Vec<bool>>>,
}

struct Guard {
    ends: Rc<RefCell<Vec<bool>>>,
}

impl RunLifecycle for Lifecycle {
    type Guard = Guard;

    fn begin_run(&self, _thread: &str, _run_id: &str) -> Guard {
        Guard {
            ends: Rc::clone(&self.ends),
        }
    }
}

impl RunGuard for Guard {
    fn agent_end(&mut self, suspended: bool) {
        self.ends.borrow_mut().push(suspended);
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

fn run_case(case: &Value) -> TestResult {
    let name = case["name"].as_str().ok_or("case name")?;
    let exchanges = case["exchanges"].as_array().ok_or("exchanges")?;
    let prompt = case["prompt"].as_str().ok_or("prompt")?;

    let ends = Rc::new(RefCell::new(Vec::new()));
    let runtime = Runtime {
        provider: FakeProvider {
            script: RefCell::new(exchanges.iter().cloned().collect()),
            seen: RefCell::new(Vec::new()),
        },
        env: FakeEnv { ids: Cell::new(0) },
        lifecycle: Lifecycle {
            ends: Rc::clone(&ends),
        },
    };
    let turn = runtime.run_turn(THREAD, "r1", prompt)?;

    let mut ids = Vec::new();
    let events: Vec<Value> = turn.events.iter().map(|e| normalize(e, &mut ids)).collect();
    let messages: Vec<Value> = turn
        .messages
        .iter()
        .map(|m| normalize(m, &mut ids))
        .collect();
    assert_eq!(Value::Array(events), case["events"], "{name}: events");
    assert_eq!(Value::Array(messages), case["messages"], "{name}: messages");

    let seen = runtime.provider.seen.borrow();
    assert_eq!(seen.len(), exchanges.len(), "{name}: provider call count");
    for (request, exchange) in seen.iter().zip(exchanges) {
        assert_eq!(request, &exchange["body"], "{name}: provider request");
    }

    let parked = !turn.events.iter().any(|e| e["type"] == "agent_end");
    assert_eq!(*ends.borrow(), vec![parked], "{name}: run end");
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
fn incomplete_response_uses_sdk_length_reason_and_closes_partial_message_once() -> TestResult {
    let response = include_str!("../turn/fixtures/response-incomplete.sse");
    let ends = Rc::new(RefCell::new(Vec::new()));
    let runtime = Runtime {
        provider: FakeProvider {
            script: RefCell::new(VecDeque::from([json!({
                "response": {"status": 200, "body": response}
            })])),
            seen: RefCell::new(Vec::new()),
        },
        env: FakeEnv { ids: Cell::new(0) },
        lifecycle: Lifecycle {
            ends: Rc::clone(&ends),
        },
    };

    let turn = runtime.run_turn(THREAD, "r1", "Continue the response")?;

    let terminal = turn.events.last().ok_or("missing terminal event")?;
    assert_eq!(terminal["type"], "agent_end");
    assert_eq!(terminal["reason"], "length");
    let assistant_id = turn
        .events
        .iter()
        .find(|event| event["type"] == "message_start" && event["message"]["role"] == "assistant")
        .and_then(|event| event["message"]["id"].as_str())
        .ok_or("missing assistant message start")?;
    let assistant_ends = turn
        .events
        .iter()
        .filter(|event| event["type"] == "message_end" && event["id"] == assistant_id)
        .count();
    assert_eq!(assistant_ends, 1);
    let message = turn
        .messages
        .iter()
        .find(|message| message["role"] == "assistant")
        .ok_or("missing assistant message row")?;
    assert_eq!(message["content"]["content"], "partial answer");
    assert_eq!(*ends.borrow(), vec![false]);
    Ok(())
}

fn runtime_with(
    bodies: &[&str],
) -> (
    Runtime<FakeProvider, FakeEnv, Lifecycle>,
    Rc<RefCell<Vec<bool>>>,
) {
    let ends = Rc::new(RefCell::new(Vec::new()));
    let script = bodies
        .iter()
        .map(|body| json!({"response": {"status": 200, "body": body}}))
        .collect();
    let runtime = Runtime {
        provider: FakeProvider {
            script: RefCell::new(script),
            seen: RefCell::new(Vec::new()),
        },
        env: FakeEnv { ids: Cell::new(0) },
        lifecycle: Lifecycle {
            ends: Rc::clone(&ends),
        },
    };
    (runtime, ends)
}

#[test]
fn stream_without_terminal_response_is_not_a_successful_turn() -> TestResult {
    let truncated = "event: response.created\n\
data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n\
event: response.output_text.delta\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n";
    let (runtime, ends) = runtime_with(&[truncated]);

    let result = runtime.run_turn(THREAD, "r1", "Continue");

    let error = result
        .err()
        .ok_or("truncated stream became a successful turn")?;
    assert!(error.to_string().contains("incomplete provider stream"));
    assert_eq!(
        runtime.provider.seen.borrow().len(),
        1,
        "no retry of a truncated stream"
    );
    assert!(ends.borrow().iter().all(|suspended| !suspended));
    Ok(())
}

#[test]
fn completed_response_without_usage_emits_no_zero_usage_update() -> TestResult {
    let completed = "event: response.output_item.added\n\
data: {\"type\":\"response.output_item.added\",\"item\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[]}}\n\n\
event: response.output_text.delta\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
event: response.completed\n\
data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"hi\",\"annotations\":[]}]}]}}\n\n";
    let (runtime, _ends) = runtime_with(&[completed]);

    let turn = runtime.run_turn(THREAD, "r1", "Continue")?;

    assert!(
        turn.events
            .iter()
            .all(|event| event["type"] != "usage_update"),
        "absent usage must not be zero-filled"
    );
    assert!(
        turn.events
            .iter()
            .any(|event| event["type"] == "message_end")
    );
    Ok(())
}

#[test]
fn response_failed_with_error_payload_is_retried_then_succeeds() -> TestResult {
    let failed = "event: response.failed\n\
data: {\"type\":\"response.failed\",\"response\":{\"id\":\"resp_1\",\"status\":\"failed\",\"error\":{\"code\":\"server_error\",\"message\":\"boom\"}}}\n\n";
    let incomplete = include_str!("../turn/fixtures/response-incomplete.sse");
    let (runtime, _ends) = runtime_with(&[failed, incomplete]);

    let turn = runtime.run_turn(THREAD, "r1", "Continue")?;

    assert_eq!(runtime.provider.seen.borrow().len(), 2);
    let terminal = turn.events.last().ok_or("missing terminal event")?;
    assert_eq!(terminal["type"], "agent_end");
    Ok(())
}
