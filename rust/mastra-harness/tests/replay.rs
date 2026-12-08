//! Replays the recorded harness sessions through the native turn loop and compares the emitted
//! events, stored rows and provider requests with the recorder fixture. The same cases also run
//! through the async kickoff, which must emit the same events and rows.

use std::collections::{BTreeMap, VecDeque};
use std::error::Error;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use mastra_harness::messages::UserTurn;
use mastra_harness::request::{Model, Wire, anthropic, responses};
use mastra_harness::rig::turn_model;
use mastra_harness::{Env, Provider, ProviderResponse, RunGuard, RunLifecycle, Runtime, Turn};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../parity/harness-recorder/fixtures/harness-session.json"
);
const THREAD: &str = "00000000-0000-4000-8000-0000000000aa";
/// The agent instructions the recorded oracles send as the system prompt.
const RECORDED_INSTRUCTIONS: &str = "Be helpful";
const TS: &str = "2024-01-01T00:00:00.000Z";
const HTTP_DATE: &str = "Mon, 01 Jan 2024 00:00:00 GMT";
const PROVIDER_BASE: &str = "http://127.0.0.1:4010";

struct FakeEnv {
    ids: AtomicU64,
}

impl Env for FakeEnv {
    fn now_iso(&self) -> String {
        TS.to_owned()
    }

    fn new_id(&self) -> String {
        let n = self.ids.fetch_add(1, Ordering::Relaxed) + 1;
        format!("00000000-0000-4000-8000-{n:012x}")
    }

    async fn sleep_ms(&self, _ms: u64) {}
}

/// Serves the recorded exchanges in order and keeps the request bodies it received.
struct FakeProvider {
    script: Mutex<VecDeque<Value>>,
    seen: Mutex<Vec<Value>>,
}

impl Provider for FakeProvider {
    async fn post(&self, wire: Wire, body: &Value) -> ProviderResponse {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(body.clone());
        let exchange = self
            .script
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or(Value::Null);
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
            url: format!("{PROVIDER_BASE}{}", wire.path()),
            status,
            headers,
            body: text,
        }
    }
}

/// Records each turn's `agent_end(suspended)` flag.
struct Lifecycle {
    ends: Arc<Mutex<Vec<bool>>>,
    begun: Arc<Mutex<Vec<String>>>,
}

struct Guard {
    ends: Arc<Mutex<Vec<bool>>>,
}

impl RunLifecycle for Lifecycle {
    type Guard = Guard;

    fn begin_run(&self, _thread: &str, run_id: &str) -> Guard {
        self.begun
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(run_id.to_owned());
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

/// The model a recorded case calls, from the wire its first request used.
fn model_of(case: &Value) -> Model {
    match case["exchanges"][0]["path"].as_str() {
        Some("/v1/messages") => anthropic(),
        _ => responses(),
    }
}

fn runtime(
    exchanges: &[Value],
    model: Model,
    ends: &Arc<Mutex<Vec<bool>>>,
    begun: &Arc<Mutex<Vec<String>>>,
) -> Runtime<FakeProvider, FakeEnv, Lifecycle> {
    Runtime {
        model,
        provider: FakeProvider {
            script: Mutex::new(exchanges.iter().cloned().collect()),
            seen: Mutex::new(Vec::new()),
        },
        env: FakeEnv {
            ids: AtomicU64::new(0),
        },
        lifecycle: Lifecycle {
            ends: Arc::clone(ends),
            begun: Arc::clone(begun),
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

async fn run_case(case: &Value) -> TestResult {
    let name = case["name"].as_str().ok_or("case name")?;
    let exchanges = case["exchanges"].as_array().ok_or("exchanges")?;
    let prompt = UserTurn::text(case["prompt"].as_str().ok_or("prompt")?);

    let ends = Arc::new(Mutex::new(Vec::new()));
    let begun = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime(exchanges, model_of(case), &ends, &begun);
    let turn = runtime
        .run_turn(THREAD, "r1", RECORDED_INSTRUCTIONS, &prompt)
        .await?;
    check_turn(name, case, &turn)?;

    let seen = runtime
        .provider
        .seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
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
async fn run_case_through_kickoff(case: &Value) -> TestResult {
    let name = case["name"].as_str().ok_or("case name")?;
    let exchanges = case["exchanges"].as_array().ok_or("exchanges")?;
    let prompt = UserTurn::text(case["prompt"].as_str().ok_or("prompt")?);

    let ends = Arc::new(Mutex::new(Vec::new()));
    let begun = Arc::new(Mutex::new(Vec::new()));
    let started = runtime(exchanges, model_of(case), &ends, &begun)
        .start_turn(
            THREAD.to_owned(),
            "r1".to_owned(),
            RECORDED_INSTRUCTIONS.to_owned(),
            prompt.clone(),
        )
        .await?;
    assert!(is_uuid(started.run_id()), "{name}: run id");
    let registered = begun.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(
        registered,
        vec![started.run_id().to_owned()],
        "{name}: registered before kickoff returns"
    );
    let turn = started.finish().await?;
    check_turn(name, case, &turn)?;

    let parked = !turn.events.iter().any(|e| e["type"] == "agent_end");
    let recorded = ends.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*recorded, vec![parked], "{name}: run end through kickoff");
    Ok(())
}

#[tokio::test]
async fn recorded_sessions_replay_exactly() -> TestResult {
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    for case in fixture["cases"].as_array().ok_or("cases")? {
        run_case(case).await?;
    }
    Ok(())
}

#[tokio::test]
async fn recorded_sessions_replay_through_kickoff() -> TestResult {
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    for case in fixture["cases"].as_array().ok_or("cases")? {
        run_case_through_kickoff(case).await?;
    }
    Ok(())
}

/// Serves the recorded exchanges in order over loopback, one connection each. Returns the base
/// URL and a handle that yields the request bodies the client sent.
fn serve_exchanges(exchanges: &[Value]) -> io::Result<(String, thread::JoinHandle<Vec<Value>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    let replies: Vec<Value> = exchanges.iter().map(|e| e["response"].clone()).collect();
    let handle = thread::spawn(move || {
        let mut bodies = Vec::new();
        for reply in replies {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let Ok((_, body)) = read_request(&stream) else {
                break;
            };
            bodies.push(serde_json::from_str(&body).unwrap_or(Value::Null));
            let _ = stream.write_all(http_reply(&reply).as_bytes());
        }
        bodies
    });
    Ok((base, handle))
}

fn read_request(stream: &TcpStream) -> io::Result<(String, String)> {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        let end = line == "\r\n";
        head.push_str(&line);
        if end {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok((head, String::from_utf8_lossy(&body).into_owned()))
}

/// Writes a recorded response, keeping its headers but pinning the framing and date.
fn http_reply(response: &Value) -> String {
    let status = response["status"].as_u64().unwrap_or(0);
    let text = response["body"].as_str().unwrap_or_default();
    let mut out = format!("HTTP/1.0 {status} Recorded\r\n");
    for (key, value) in response["headers"].as_object().into_iter().flatten() {
        let Some(value) = value.as_str() else {
            continue;
        };
        if ["content-length", "date", "connection"]
            .iter()
            .any(|skip| key.eq_ignore_ascii_case(skip))
        {
            continue;
        }
        out.push_str(&format!("{key}: {value}\r\n"));
    }
    out.push_str(&format!(
        "date: {HTTP_DATE}\r\ncontent-length: {}\r\n\r\n{text}",
        text.len()
    ));
    out
}

/// Runs the case with the real `build_turn_model` client against loopback, through kickoff. The
/// requests on the wire must equal the recorded bodies, and the turn must match the case.
async fn run_case_over_rig(case: &Value) -> TestResult {
    let name = case["name"].as_str().ok_or("case name")?;
    let exchanges = case["exchanges"].as_array().ok_or("exchanges")?;
    let prompt = UserTurn::text(case["prompt"].as_str().ok_or("prompt")?);

    let (base, server) = serve_exchanges(exchanges)?;
    let ends = Arc::new(Mutex::new(Vec::new()));
    let runtime = Runtime {
        model: model_of(case),
        provider: turn_model("test-model", base, "test-key")?,
        env: FakeEnv {
            ids: AtomicU64::new(0),
        },
        lifecycle: Lifecycle {
            ends: Arc::clone(&ends),
            begun: Arc::new(Mutex::new(Vec::new())),
        },
    };
    let turn = runtime
        .start_turn(
            THREAD.to_owned(),
            "r1".to_owned(),
            RECORDED_INSTRUCTIONS.to_owned(),
            prompt.clone(),
        )
        .await?
        .finish()
        .await?;
    check_turn(name, case, &turn)?;

    let sent = server.join().map_err(|_| "server thread panicked")?;
    assert_eq!(sent.len(), exchanges.len(), "{name}: rig request count");
    for (request, exchange) in sent.iter().zip(exchanges) {
        assert_eq!(request, &exchange["body"], "{name}: rig request");
    }
    let parked = !turn.events.iter().any(|e| e["type"] == "agent_end");
    let recorded = ends.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*recorded, vec![parked], "{name}: run end over rig");
    Ok(())
}

#[tokio::test]
async fn recorded_sessions_replay_over_rig_kickoff() -> TestResult {
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    for case in fixture["cases"].as_array().ok_or("cases")? {
        run_case_over_rig(case).await?;
    }
    Ok(())
}

/// Every provider call fails at the transport layer, before any response arrives.
struct Unreachable;

impl Provider for Unreachable {
    async fn post(&self, _wire: Wire, _body: &Value) -> ProviderResponse {
        ProviderResponse::Transport {
            message: "connection reset".to_owned(),
        }
    }
}

/// A transport failure ends the registered run as a non-suspended error through kickoff: the run
/// is registered before its id is returned, and the failure surfaces from `finish`.
#[tokio::test]
async fn transport_failure_ends_the_run_through_kickoff() -> TestResult {
    let ends = Arc::new(Mutex::new(Vec::new()));
    let begun = Arc::new(Mutex::new(Vec::new()));
    let runtime = Runtime {
        model: responses(),
        provider: Unreachable,
        env: FakeEnv {
            ids: AtomicU64::new(0),
        },
        lifecycle: Lifecycle {
            ends: Arc::clone(&ends),
            begun: Arc::clone(&begun),
        },
    };
    let started = runtime
        .start_turn(
            THREAD.to_owned(),
            "r1".to_owned(),
            RECORDED_INSTRUCTIONS.to_owned(),
            UserTurn::text("hi"),
        )
        .await?;
    let run_id = started.run_id().to_owned();
    assert!(
        started.finish().await.is_err(),
        "transport failure surfaces as an error"
    );
    assert_eq!(
        *begun.lock().unwrap_or_else(PoisonError::into_inner),
        vec![run_id],
        "registered before kickoff returns"
    );
    assert_eq!(
        *ends.lock().unwrap_or_else(PoisonError::into_inner),
        vec![false],
        "run ended on transport failure"
    );
    Ok(())
}

const PARK_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../parity/harness-recorder/fixtures/park-decline-resume.json"
);

/// Parks a `submit_plan` call, declines it, and checks that the continuation's provider request
/// and stored rows match the recorded decline.
#[tokio::test]
async fn parked_call_declined_replays_through_continuation() -> TestResult {
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(PARK_FIXTURE)?)?;
    let case = fixture["cases"]
        .as_array()
        .and_then(|cases| {
            cases
                .iter()
                .find(|c| c["name"] == "park-submit-plan-decline")
        })
        .ok_or("park-submit-plan-decline case")?;
    let exchanges = case["exchanges"].as_array().ok_or("exchanges")?;
    let prompt = UserTurn::text(case["prompt"].as_str().ok_or("prompt")?);

    let ends = Arc::new(Mutex::new(Vec::new()));
    let begun = Arc::new(Mutex::new(Vec::new()));
    let parking = runtime(&exchanges[..1], model_of(case), &ends, &begun);
    let parked_turn = parking
        .run_turn(THREAD, "r1", RECORDED_INSTRUCTIONS, &prompt)
        .await?;
    let parked = parked_turn.parked.clone().ok_or("turn did not park")?;
    assert_eq!(parked.name, "submit_plan");

    let declining = runtime(&exchanges[1..], model_of(case), &ends, &begun);
    let continued = declining
        .decline_parked(&mastra_harness::run::NoSink, "r1", THREAD, "r1", RECORDED_INSTRUCTIONS, &prompt, &parked)
        .await?;

    let seen = declining
        .provider
        .seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(seen.len(), 1, "continuation provider call count");
    assert_eq!(
        seen[0], exchanges[1]["body"],
        "continuation provider request"
    );
    let text = continued
        .messages
        .iter()
        .filter_map(|m| m["content"]["content"].as_str())
        .collect::<Vec<_>>()
        .join("");
    assert_eq!(text, "Done.", "continuation reply");
    let recorded = ends.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*recorded, vec![true, false], "run ends: park then complete");
    Ok(())
}

/// Parks a `submit_plan` call, then approves it as a persisted run: the call re-parks with no
/// model call, emitting `agent_start` and `tool_approval_required` for the same call.
#[tokio::test]
async fn parked_call_approved_after_restart_reparks_without_a_model_call() -> TestResult {
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(PARK_FIXTURE)?)?;
    let case = fixture["cases"]
        .as_array()
        .and_then(|cases| {
            cases
                .iter()
                .find(|c| c["name"] == "park-submit-plan-decline")
        })
        .ok_or("park-submit-plan-decline case")?;
    let exchanges = case["exchanges"].as_array().ok_or("exchanges")?;
    let prompt = UserTurn::text(case["prompt"].as_str().ok_or("prompt")?);

    let ends = Arc::new(Mutex::new(Vec::new()));
    let begun = Arc::new(Mutex::new(Vec::new()));
    let parking = runtime(&exchanges[..1], model_of(case), &ends, &begun);
    let parked = parking
        .run_turn(THREAD, "r1", RECORDED_INSTRUCTIONS, &prompt)
        .await?
        .parked
        .ok_or("turn did not park")?;

    let reparking = runtime(&[], model_of(case), &ends, &begun);
    let turn = reparking
        .follow_up_persisted(
            &mastra_harness::run::NoSink,
            "r1",
            THREAD,
            "r1",
            RECORDED_INSTRUCTIONS,
            &prompt,
            &parked,
            true,
        )
        .await?;

    let seen = reparking
        .provider
        .seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert!(seen.is_empty(), "a re-park makes no model call");
    let types: Vec<&Value> = turn.events.iter().map(|e| &e["type"]).collect();
    assert_eq!(
        types,
        vec![&json!("agent_start"), &json!("tool_approval_required")]
    );
    let approval = &turn.events[1];
    assert_eq!(approval["toolCallId"], json!(parked.id));
    assert_eq!(approval["toolName"], json!("submit_plan"));
    assert_eq!(approval["args"], parked.input);
    assert_eq!(turn.parked.as_ref(), Some(&parked));
    let recorded = ends.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*recorded, vec![true, true], "run ends: park then re-park");
    Ok(())
}
