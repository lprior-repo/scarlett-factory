//! Replays `parity/sandbox_lifecycle.json`, captured from the real `@mastra/core`
//! `LocalSandbox` lifecycle: each scenario runs `start`, `stop`, `destroy` or `reset` steps
//! and records the returned outcome or error, the status after the step, every hook call
//! with the status it observed, and whether the working directory exists.

use std::error::Error;
use std::path::PathBuf;

use factory_live_sessions::sandbox_lifecycle::{
    Hooks, Lifecycle, LifecycleError, Outcome, Provider, Status,
};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn load() -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join("sandbox_lifecycle.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

/// Stands in for `LocalSandbox`: the working directory exists once a start has created it.
#[derive(Default)]
struct FakeProvider {
    created: bool,
}

impl Provider for FakeProvider {
    fn start(&mut self) -> Result<Outcome, String> {
        if self.created {
            return Ok(Outcome::Connected);
        }
        self.created = true;
        Ok(Outcome::Created)
    }

    fn stop(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn destroy(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// Records each hook call as the fixture does, and fails `onStart` when the scenario says so.
#[derive(Default)]
struct Recorder {
    fail_on_start: Option<String>,
    calls: Vec<Value>,
}

impl Hooks for Recorder {
    fn on_start(&mut self, status: Status, outcome: Outcome) -> Result<(), String> {
        self.calls.push(json!({
            "hook": "onStart",
            "statusSeen": status.as_str(),
            "outcome": outcome.as_str(),
        }));
        match &self.fail_on_start {
            Some(detail) => Err(detail.clone()),
            None => Ok(()),
        }
    }

    fn on_stop(&mut self, status: Status) -> Result<(), String> {
        self.calls
            .push(json!({ "hook": "onStop", "statusSeen": status.as_str() }));
        Ok(())
    }

    fn on_destroy(&mut self, status: Status) -> Result<(), String> {
        self.calls
            .push(json!({ "hook": "onDestroy", "statusSeen": status.as_str() }));
        Ok(())
    }
}

/// Runs one step and returns its observable output in the fixture's shape.
fn step(
    lifecycle: &mut Lifecycle,
    provider: &mut FakeProvider,
    hooks: &mut Recorder,
    op: &str,
) -> Result<Map<String, Value>, Box<dyn Error>> {
    let mut out = Map::new();
    let result: Result<(), LifecycleError> = match op {
        "start" => lifecycle.start(provider, hooks).map(|outcome| {
            out.insert("result".to_owned(), json!(outcome.as_str()));
        }),
        "stop" => lifecycle.stop(provider, hooks),
        "destroy" => lifecycle.destroy(provider, hooks),
        "reset" => lifecycle.reset(provider),
        other => return Err(format!("unknown op {other}").into()),
    };
    if let Err(error) = result {
        out.insert("error".to_owned(), json!(error.to_string()));
    }
    out.insert("status".to_owned(), json!(lifecycle.status().as_str()));
    out.insert(
        "hooks".to_owned(),
        Value::Array(std::mem::take(&mut hooks.calls)),
    );
    out.insert("dirExists".to_owned(), json!(provider.created));
    Ok(out)
}

fn run_scenario(scenario: &Value) -> Result<Vec<Value>, Box<dyn Error>> {
    let id = scenario["id"].as_str().ok_or("scenario id")?;
    let fail_on_start = scenario["options"]
        .get("failOnStart")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut lifecycle = Lifecycle::new(id);
    let mut provider = FakeProvider::default();
    let mut hooks = Recorder {
        fail_on_start,
        calls: Vec::new(),
    };
    let steps = scenario["steps"].as_array().ok_or("scenario steps")?;
    let mut out = Vec::with_capacity(steps.len());
    for raw in steps {
        let op = raw["op"].as_str().ok_or("step op")?;
        out.push(Value::Object(step(
            &mut lifecycle,
            &mut provider,
            &mut hooks,
            op,
        )?));
    }
    Ok(out)
}

#[test]
fn sandbox_lifecycle_replays_captured_local_sandbox() -> TestResult {
    let fixture = load()?;
    let scenarios = fixture["scenarios"].as_array().ok_or("scenarios")?;
    for scenario in scenarios {
        let name = scenario["name"].as_str().ok_or("scenario name")?;
        let observed = run_scenario(scenario)?;
        let expected = scenario["expected"].as_array().ok_or("expected")?;
        if observed != *expected {
            return Err(format!(
                "{name}: expected {}, got {}",
                Value::Array(expected.clone()),
                Value::Array(observed)
            )
            .into());
        }
    }
    Ok(())
}
