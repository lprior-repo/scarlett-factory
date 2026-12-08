//! Replays settle and wake steps captured from the original `rules/dispatcher.js` `#track` handler
//! (`dispatcher_pool_original.json`, a real loop from `dist` with gated effects) against `Cycle`.
//!
//! A settle releases its pool's slot. Every pool but background then wakes the loop, which runs one
//! cycle: each deferred claim must request the captured limit, and once the claims are walked no
//! later stage may still have capacity. A background settle must leave the loop idle.

use mastra_contracts::factory_dispatch_cycle::{Cycle, Pool, STAGES};
use mastra_contracts::factory_dispatch_policy::SlotsInUse;
use serde_json::Value;
use std::error::Error;

const CAPTURE: &str = include_str!("dispatcher_pool_original.json");

fn number(value: &Value, key: &str) -> Result<usize, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .ok_or_else(|| format!("missing {key} in {value}").into())
}

fn pool_named(name: &str) -> Result<Pool, Box<dyn Error>> {
    match name {
        "run" => Ok(Pool::Run),
        "interactive" => Ok(Pool::Interactive),
        "bookkeeping" => Ok(Pool::Bookkeeping),
        "background" => Ok(Pool::Background),
        other => Err(format!("unknown pool {other}").into()),
    }
}

/// Walks one cycle's deferred claims in stage order, checking each limit and recording its rows.
fn run_cycle(cycle: &mut Cycle, claims: &[Value], scenario: &str) -> Result<(), Box<dyn Error>> {
    let mut cursor = 1usize;
    for claim in claims {
        let index = (cursor..STAGES.len())
            .find(|&index| cycle.request(STAGES[index]).is_some())
            .ok_or_else(|| format!("{scenario}: claim with no stage left in this cycle"))?;
        cursor = index + 1;
        let request = cycle.request(STAGES[index]).ok_or("stage lost capacity")?;
        let want_limit = number(claim, "limit")?;
        if request.limit != want_limit {
            return Err(format!(
                "{scenario}: stage {:?} requested {} but original asked {want_limit}",
                STAGES[index], request.limit
            )
            .into());
        }
        let rows = claim["claimed"].as_array().map_or(0, Vec::len);
        cycle.record(request, rows);
    }
    if let Some(stage) = STAGES[cursor.min(STAGES.len())..]
        .iter()
        .find(|stage| cycle.request(**stage).is_some())
    {
        return Err(format!("{scenario}: original never claimed stage {stage:?}").into());
    }
    Ok(())
}

fn replay_scenario(scenario: &Value) -> Result<(), Box<dyn Error>> {
    let name = scenario["name"].as_str().ok_or("scenario has no name")?;
    let mut cycle = Cycle::new(SlotsInUse::default());
    let steps = scenario["trace"]
        .as_array()
        .ok_or("scenario has no trace")?;
    for step in steps {
        let op = &step["op"];
        let claims = step["claims"].as_array().ok_or("step has no claims")?;
        match op.get("pool").and_then(Value::as_str) {
            None => run_cycle(&mut cycle, claims, name)?,
            Some(pool) => {
                let wakes = cycle.settle(pool_named(pool)?);
                match (wakes, claims.is_empty()) {
                    (true, _) => run_cycle(&mut cycle, claims, name)?,
                    (false, true) => {}
                    (false, false) => {
                        return Err(format!("{name}: background settle woke a claim").into());
                    }
                }
            }
        }
        let pending = step["bookkeepingPending"].as_array().map_or(0, Vec::len);
        if cycle.slots().bookkeeping != pending {
            return Err(format!(
                "{name}: bookkeeping slots {} but original holds {pending}",
                cycle.slots().bookkeeping
            )
            .into());
        }
    }
    Ok(())
}

#[test]
fn captured_settle_and_wake_match_cycle_pool_rules() -> Result<(), Box<dyn Error>> {
    let capture: Value = serde_json::from_str(CAPTURE)?;
    let scenarios = capture["scenarios"]
        .as_array()
        .ok_or("capture has no scenarios")?;
    if scenarios.is_empty() {
        return Err("capture has no scenarios".into());
    }
    for scenario in scenarios {
        replay_scenario(scenario)?;
    }
    Ok(())
}
