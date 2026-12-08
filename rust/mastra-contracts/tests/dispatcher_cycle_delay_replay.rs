//! Replays cycle delays captured from the original `rules/dispatcher.js` `#cycle` (via `#runLoop`'s
//! `setTimeout` delay) in `dispatcher_cycle_delay_original.json`.
//!
//! Each scenario starts a tool-result reconcile at `startMs`, then runs one cycle at `nowMs`. The
//! reconcile is owed when the capture says so; its due time comes from the same `ReconcileClock`
//! throttle the dispatcher uses. The delay must equal the captured `delayMs`.

use mastra_contracts::factory_dispatch_maintenance::ReconcileClock;
use mastra_contracts::factory_dispatch_policy::next_cycle_delay_ms;
use serde_json::Value;
use std::error::Error;

const CAPTURE: &str = include_str!("dispatcher_cycle_delay_original.json");

fn number(value: &Value, key: &str) -> Result<i64, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("missing integer `{key}`").into())
}

#[test]
fn captured_cycle_delays_match_original_dispatcher() -> Result<(), Box<dyn Error>> {
    let capture: Value = serde_json::from_str(CAPTURE)?;
    let scenarios = capture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("scenarios missing")?;
    if scenarios.is_empty() {
        return Err("no captured scenarios".into());
    }
    for scenario in scenarios {
        let name = scenario.get("name").and_then(Value::as_str).unwrap_or("?");
        let input = scenario.get("input").ok_or("input missing")?;
        let interval = number(input, "reconcileIntervalMs")?;
        let start = number(input, "startMs")?;
        let now = number(input, "nowMs")?;
        let owed = input
            .get("reconcileOwed")
            .and_then(Value::as_bool)
            .ok_or("reconcileOwed missing")?;

        let mut due = Vec::new();
        if let Some(next) = input.get("nextClaimableAtMs").and_then(Value::as_i64) {
            due.push(next);
        }
        if owed {
            let mut clock = ReconcileClock::default();
            if !clock.try_start(start, false, interval) {
                return Err(format!("{name}: reconcile did not start").into());
            }
            due.push(clock.due_ms(interval));
        }

        let delay = next_cycle_delay_ms(now, false, &due);
        let expected = number(scenario, "delayMs")?;
        if delay != expected {
            return Err(format!("{name}: delay {delay}, captured {expected}").into());
        }
    }
    Ok(())
}
