//! Deterministic simulation of the rig-driven turn loop (`drive_turn`, and
//! `resume_turn` after a park): scripted model steps, HTTP errors, malformed
//! replies, tools that crash or are missing, per-tool authorization (allow,
//! deny, park), and cancellation at a checkpoint or a send. Each run checks
//! the loop's safety properties.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use proptest::prelude::*;
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::provider::{AsyncProvider, ProviderReply, WireRequest};
use scarlett_runtime::turn::turn_loop::{
    Authorization, MAX_STEPS, Resume, RunLifecycle, ToolAuthorizer, TurnFailure, TurnOutput,
    drive_turn, resume_turn,
};
use scarlett_runtime::turn::turn_messages::Message;
use scarlett_runtime::turn::turn_registry::{Registry, TurnTools};
use scarlett_runtime::turn::turn_tools::{Tool, ToolFuture, ToolHandler};
use scarlett_runtime::turn::turn_wire::ModelConfig;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
enum Step {
    Text(String),
    /// Tool calls by tool name; ids are assigned uniquely.
    Calls(Vec<&'static str>),
    Status(u16),
    Malformed,
    SendError,
}

#[derive(Clone, Debug)]
struct Scenario {
    steps: Vec<Step>,
    /// Cancel at the n-th checkpoint.
    cancel_at_checkpoint: Option<usize>,
    /// Cancel during the n-th send.
    cancel_at_send: Option<usize>,
    /// Resume a parked turn with this decision.
    resume: Option<bool>,
}

#[derive(Default)]
struct Log {
    sends: usize,
    requests: Vec<Value>,
    sends_after_cancel: usize,
    runs: Vec<String>,
    runs_after_cancel: usize,
}

struct Provider {
    steps: Vec<Step>,
    next: AtomicUsize,
    log: Arc<Mutex<Log>>,
    cancel: Arc<AtomicBool>,
    cancel_at_send: Option<usize>,
}

impl AsyncProvider for Provider {
    async fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let index = self.next.fetch_add(1, Ordering::SeqCst);
        {
            let mut log = self.log.lock().expect("log");
            log.sends += 1;
            if self.cancel.load(Ordering::SeqCst) {
                log.sends_after_cancel += 1;
            }
            log.requests.push(request.body.clone());
        }
        if self.cancel_at_send == Some(index + 1) {
            self.cancel.store(true, Ordering::SeqCst);
        }
        let step = self
            .steps
            .get(index)
            .cloned()
            .unwrap_or_else(|| Step::Text("fallback".to_owned()));
        let message = |content: Value, stop: &str| {
            let body = json!({"id":"msg","type":"message","role":"assistant","model":"m",
                "content":content,"stop_reason":stop,"stop_sequence":null,
                "usage":{"input_tokens":3,"output_tokens":2}});
            ProviderReply {
                status: 200,
                raw: body.to_string(),
                body,
            }
        };
        match step {
            Step::Text(text) => Ok(message(json!([{"type":"text","text":text}]), "end_turn")),
            Step::Calls(names) => {
                let content: Vec<Value> = names
                    .iter()
                    .enumerate()
                    .map(|(n, name)| {
                        json!({"type":"tool_use","id":format!("toolu_{index}_{n}"),
                            "name":name,"input":{"text":"hi","call":format!("toolu_{index}_{n}")}})
                    })
                    .collect();
                Ok(message(Value::Array(content), "tool_use"))
            }
            Step::Status(status) => {
                let body =
                    json!({"type":"error","error":{"type":"overloaded_error","message":"busy"}});
                Ok(ProviderReply {
                    status,
                    raw: body.to_string(),
                    body,
                })
            }
            Step::Malformed => {
                let body = json!({"unexpected": true});
                Ok(ProviderReply {
                    status: 200,
                    raw: body.to_string(),
                    body,
                })
            }
            Step::SendError => Err(FactoryError::new("transport: connection reset")),
        }
    }
}

struct Handler {
    log: Arc<Mutex<Log>>,
    cancel: Arc<AtomicBool>,
    fail: bool,
}

impl ToolHandler for Handler {
    fn call(&self, input: Value) -> ToolFuture {
        let log = Arc::clone(&self.log);
        let cancelled = self.cancel.load(Ordering::SeqCst);
        let fail = self.fail;
        Box::pin(async move {
            let mut log = log.lock().expect("log");
            if cancelled {
                log.runs_after_cancel += 1;
            }
            log.runs
                .push(input["call"].as_str().unwrap_or_default().to_owned());
            if fail {
                Err(FactoryError::new("tool crashed"))
            } else {
                Ok(json!({"echoed": input["text"]}))
            }
        })
    }
}

fn tools(log: &Arc<Mutex<Log>>, cancel: &Arc<AtomicBool>) -> TurnTools {
    let tool = |name: &str, fail: bool| Tool {
        name: name.to_owned(),
        description: name.to_owned(),
        input_schema: json!({"type":"object","properties":{"text":{"type":"string"}}}),
        handler: Box::new(Handler {
            log: Arc::clone(log),
            cancel: Arc::clone(cancel),
            fail,
        }),
    };
    // `ghost` is never registered.
    Registry::new(vec![
        tool("echo", false),
        tool("fail", true),
        tool("nope", false),
        tool("wait", false),
    ])
    .and_then(|registry| registry.for_turn(None))
    .expect("tools")
}

/// echo and fail are allowed, nope is denied, wait parks.
struct Policy;

impl ToolAuthorizer for Policy {
    fn authorize(&self, name: &str, _input: &Value) -> Authorization {
        match name {
            "nope" => Authorization::Deny {
                reason: "not allowed".to_owned(),
            },
            "wait" => Authorization::Park,
            _ => Authorization::Allow,
        }
    }
}

struct Lifecycle {
    cancel: Arc<AtomicBool>,
    checkpoints: AtomicUsize,
    cancel_at: Option<usize>,
}

impl RunLifecycle for Lifecycle {
    fn checkpoint(&self, _steps: usize, _messages: &[Message]) {
        let n = self.checkpoints.fetch_add(1, Ordering::SeqCst) + 1;
        if self.cancel_at == Some(n) {
            self.cancel.store(true, Ordering::SeqCst);
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

fn config() -> ModelConfig {
    ModelConfig {
        model: "claude-test".to_owned(),
        max_tokens: 64,
        instructions: None,
        api_key: Some("key".to_owned()),
    }
}

struct Run {
    first: Result<TurnOutput, TurnFailure>,
    resumed: Option<Result<TurnOutput, TurnFailure>>,
    log: Log,
}

fn run(scenario: &Scenario) -> Run {
    let log = Arc::new(Mutex::new(Log::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = Provider {
        steps: scenario.steps.clone(),
        next: AtomicUsize::new(0),
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_at_send: scenario.cancel_at_send,
    };
    let tools = tools(&log, &cancel);
    let lifecycle = Lifecycle {
        cancel: Arc::clone(&cancel),
        checkpoints: AtomicUsize::new(0),
        cancel_at: scenario.cancel_at_checkpoint,
    };
    let config = config();
    let first = futures_executor::block_on(drive_turn(
        &provider, &Policy, &lifecycle, &config, "go", &tools,
    ));
    let resumed = match (&first, scenario.resume) {
        (Ok(output), Some(allow)) if output.parked.is_some() && !cancel.load(Ordering::SeqCst) => {
            let parked = output.parked.clone().expect("parked");
            let resume = Resume {
                transcript: output.transcript.clone(),
                steps: output.steps,
                step_records: output.step_records.clone(),
                call_id: parked.id,
                decision: if allow {
                    Authorization::Allow
                } else {
                    Authorization::Deny {
                        reason: "declined".to_owned(),
                    }
                },
            };
            Some(futures_executor::block_on(resume_turn(
                &provider, &Policy, &lifecycle, &config, "go", &tools, resume,
            )))
        }
        _ => None,
    };
    drop(provider);
    drop(tools);
    let log = Arc::try_unwrap(log)
        .ok()
        .expect("handles dropped")
        .into_inner()
        .expect("log");
    Run {
        first,
        resumed,
        log,
    }
}

fn check_pairing(request: &Value) -> Result<(), String> {
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    let mut ids = BTreeSet::new();
    for (index, message) in messages.iter().enumerate() {
        if message["role"] != "assistant" {
            continue;
        }
        let calls: Vec<String> = message["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "tool_use")
            .filter_map(|part| part["id"].as_str().map(str::to_owned))
            .collect();
        if calls.is_empty() {
            continue;
        }
        for id in &calls {
            if !ids.insert(id.clone()) {
                return Err(format!("tool_use id {id} repeats"));
            }
        }
        let Some(next) = messages.get(index + 1) else {
            return Err(format!("calls {calls:?} end the request without results"));
        };
        let results: BTreeSet<String> = next["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "tool_result")
            .filter_map(|part| part["tool_use_id"].as_str().map(str::to_owned))
            .collect();
        let wanted: BTreeSet<String> = calls.into_iter().collect();
        if results != wanted {
            return Err(format!(
                "results {results:?} do not answer calls {wanted:?}"
            ));
        }
    }
    Ok(())
}

fn check(scenario: &Scenario, run: &Run) -> Result<(), String> {
    let log = &run.log;
    let legs = 1 + usize::from(run.resumed.is_some());
    if log.sends > MAX_STEPS * legs {
        return Err(format!("{} sends over {legs} legs", log.sends));
    }
    if log.sends_after_cancel > 0 || log.runs_after_cancel > 0 {
        return Err("work started after cancellation".to_owned());
    }
    let mut seen = BTreeSet::new();
    for call in &log.runs {
        if !seen.insert(call) {
            return Err(format!("call {call} ran twice"));
        }
    }
    // Denied calls never run; a parked call runs only after an Allow resume.
    for (index, step) in scenario.steps.iter().enumerate() {
        let Step::Calls(names) = step else { continue };
        for (n, name) in names.iter().enumerate() {
            let id = format!("toolu_{index}_{n}");
            let ran = log.runs.contains(&id);
            let allowed_park = scenario.resume == Some(true) && run.resumed.is_some();
            match *name {
                "nope" | "ghost" if ran => return Err(format!("{name} call {id} ran")),
                "wait" if ran && !allowed_park => {
                    return Err(format!("parked call {id} ran without approval"));
                }
                _ => {}
            }
        }
    }
    for (number, request) in log.requests.iter().enumerate() {
        check_pairing(request).map_err(|error| format!("request {number}: {error}"))?;
    }
    for output in [Some(&run.first), run.resumed.as_ref()]
        .into_iter()
        .flatten()
    {
        if let Ok(output) = output {
            if output.steps > MAX_STEPS {
                return Err(format!("{} steps", output.steps));
            }
            let steps = u64::try_from(output.step_records.len()).expect("count");
            if output.usage().input_tokens != Some(3 * steps) && steps > 0 {
                return Err("usage does not sum the recorded steps".to_owned());
            }
        }
        if let Err(TurnFailure::ApiCall {
            status,
            is_retryable,
            ..
        }) = output
            && *is_retryable != (matches!(status, 408 | 409 | 429) || *status >= 500)
        {
            return Err(format!("status {status} retryable flag {is_retryable}"));
        }
    }
    Ok(())
}

fn step() -> impl Strategy<Value = Step> {
    let name = prop_oneof![
        5 => Just("echo"),
        1 => Just("fail"),
        2 => Just("nope"),
        2 => Just("wait"),
        1 => Just("ghost"),
    ];
    prop_oneof![
        2 => "[a-z]{1,8}".prop_map(Step::Text),
        6 => prop::collection::vec(name, 1..4).prop_map(Step::Calls),
        1 => prop_oneof![Just(400u16), Just(429u16), Just(500u16), Just(529u16)].prop_map(Step::Status),
        1 => Just(Step::Malformed),
        1 => Just(Step::SendError),
    ]
}

fn scenario() -> impl Strategy<Value = Scenario> {
    (
        prop::collection::vec(step(), 1..8),
        prop::option::weighted(0.2, 1usize..5),
        prop::option::weighted(0.2, 1usize..5),
        prop::option::weighted(0.7, any::<bool>()),
    )
        .prop_map(
            |(steps, cancel_at_checkpoint, cancel_at_send, resume)| Scenario {
                steps,
                cancel_at_checkpoint,
                cancel_at_send,
                resume,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: std::env::var("SCARLETT_SIM_CASES").ok().and_then(|c| c.parse().ok()).unwrap_or(2048),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn turn_loop_keeps_its_safety_properties(scenario in scenario()) {
        let run = run(&scenario);
        if let Err(violation) = check(&scenario, &run) {
            return Err(TestCaseError::fail(format!(
                "{violation}\nfirst: {:?}\nresumed: {:?}\nruns: {:?}",
                run.first.as_ref().map(|o| (o.steps, o.finish_reason, o.parked.clone())),
                run.resumed.as_ref().map(|r| r.as_ref().map(|o| (o.steps, o.finish_reason))),
                run.log.runs,
            )));
        }
    }
}
