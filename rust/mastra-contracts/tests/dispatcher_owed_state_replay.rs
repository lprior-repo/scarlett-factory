//! Replays the owed tool-result reconcile state captured from the shipped `rules/dispatcher.js`
//! (`dispatcher_owed_state_original.json`). Each scenario is a sequence of steps; the captured
//! trace lists, per step, the reconcile starts (`R`) and loop delays (`T:<ms>`) in order. The model
//! must emit the same trace.

use mastra_contracts::factory_dispatch_owed::OwedReconcile;
use mastra_contracts::factory_dispatch_policy::next_cycle_delay_ms;
use serde_json::Value;
use std::error::Error;

const FIXTURE: &str = include_str!("dispatcher_owed_state_original.json");

type Check<T> = Result<T, Box<dyn Error>>;

fn field<'a>(value: &'a Value, key: &str) -> Check<&'a Value> {
    value
        .get(key)
        .ok_or_else(|| format!("fixture is missing {key}").into())
}

/// One dispatcher cycle at `now_ms`: the owed transitions, then the delay the loop schedules.
fn cycle(owed: &mut OwedReconcile, now_ms: i64, active: bool, events: &mut Vec<String>) {
    if owed.begin_cycle(now_ms, active, false) {
        events.push("R".to_owned());
    }
    let due: Vec<i64> = owed.due_ms().into_iter().collect();
    let delay = next_cycle_delay_ms(now_ms, false, &due);
    events.push(format!("T:{delay}"));
}

fn replay(scenario: &Value) -> Check<Vec<Value>> {
    let interval_ms = field(scenario, "reconcileIntervalMs")?
        .as_i64()
        .ok_or("reconcileIntervalMs is not an integer")?;
    let start_ms = field(scenario, "startMs")?
        .as_i64()
        .ok_or("startMs is not an integer")?;
    let mut owed = OwedReconcile::new(true, interval_ms);
    let mut active = false;
    let mut out = Vec::new();
    for entry in field(scenario, "trace")?
        .as_array()
        .ok_or("trace is not an array")?
    {
        let op = field(entry, "op")?;
        let kind = field(op, "kind")?.as_str().ok_or("kind is not a string")?;
        let now_ms = start_ms + op.get("at").and_then(Value::as_i64).unwrap_or(0);
        if let Some(on) = op.get("active").and_then(Value::as_bool) {
            active = on;
        }
        let mut events = Vec::new();
        match kind {
            "start" | "wake" => cycle(&mut owed, now_ms, active, &mut events),
            "bound" => {
                if owed.note_bound_thread_run(now_ms) {
                    cycle(&mut owed, now_ms, active, &mut events);
                }
            }
            other => return Err(format!("unknown step kind {other}").into()),
        }
        out.push(Value::Array(
            events.into_iter().map(Value::String).collect(),
        ));
    }
    Ok(out)
}

#[test]
fn owed_reconcile_state_replays_js_capture() -> Check<()> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    for scenario in field(&fixture, "scenarios")?
        .as_array()
        .ok_or("scenarios is not an array")?
    {
        let name = field(scenario, "name")?.as_str().unwrap_or_default();
        let expected: Vec<Value> = field(scenario, "trace")?
            .as_array()
            .ok_or("trace is not an array")?
            .iter()
            .map(|entry| field(entry, "events").cloned())
            .collect::<Check<_>>()?;
        let actual = replay(scenario)?;
        if actual != expected {
            return Err(format!(
                "scenario {name}:\n  actual   {actual:?}\n  expected {expected:?}"
            )
            .into());
        }
    }
    Ok(())
}
