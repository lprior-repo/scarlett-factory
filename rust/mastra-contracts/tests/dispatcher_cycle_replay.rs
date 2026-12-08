//! Replays claim sequences captured from the original `rules/dispatcher.js` (`dispatcher_original.json`,
//! made by a scripted store with a spied `setTimeout`) against the `Cycle` planner.
//!
//! The original only calls a stage that has capacity, so a cycle's claim calls are a subsequence of
//! `STAGES` in order. A cursor walks that order and resets at each `runSlots` snapshot, which closes a
//! cycle. Each claim must request the captured limit; each snapshot must match the held slots and caps.

use mastra_contracts::factory_dispatch_cycle::{Cycle, STAGES, Stage};
use mastra_contracts::factory_dispatch_policy::{
    DEFAULT_MAX_IN_FLIGHT, MAX_INTERACTIVE_IN_FLIGHT, SlotsInUse,
};
use serde_json::Value;
use std::error::Error;

const CAPTURE: &str = include_str!("dispatcher_original.json");

fn number(value: &Value, key: &str) -> Result<usize, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .ok_or_else(|| format!("missing {key} in {value}").into())
}

/// Finds the stage this call claims: pending starts is always the first stage, deferred claims take
/// the next stage with capacity at or after `cursor`.
fn stage_for_call(
    cycle: &Cycle,
    call: &str,
    cursor: usize,
) -> Result<(usize, Stage), Box<dyn Error>> {
    match call {
        "claimPendingStarts" => Ok((0, Stage::PendingStarts)),
        "claimDeferredDecisions" => (cursor.max(1)..STAGES.len())
            .find(|&index| cycle.request(STAGES[index]).is_some())
            .map(|index| (index + 1, STAGES[index]))
            .ok_or_else(|| "deferred claim with no stage left in this cycle".into()),
        other => Err(format!("unknown call {other}").into()),
    }
}

fn check_snapshot(cycle: &Cycle, snapshot: &Value, scenario: &str) -> Result<(), Box<dyn Error>> {
    let slots = cycle.slots();
    let interactive = &snapshot["interactive"];
    let checks = [
        ("run inUse", slots.run, number(snapshot, "inUse")?),
        ("run cap", DEFAULT_MAX_IN_FLIGHT, number(snapshot, "cap")?),
        (
            "interactive inUse",
            slots.interactive,
            number(interactive, "inUse")?,
        ),
        (
            "interactive cap",
            MAX_INTERACTIVE_IN_FLIGHT,
            number(interactive, "cap")?,
        ),
    ];
    for (what, have, want) in checks {
        if have != want {
            return Err(format!("{scenario}: {what} is {have} but original has {want}").into());
        }
    }
    Ok(())
}

/// Runs one captured scenario. Returns an error naming the first step that diverges.
fn replay_scenario(steps: &[Value], scenario: &str) -> Result<(), Box<dyn Error>> {
    let mut cycle = Cycle::new(SlotsInUse::default());
    let mut cursor = 0usize;
    for step in steps {
        if let Some(snapshot) = step.get("runSlots") {
            check_snapshot(&cycle, snapshot, scenario)?;
            cursor = 0;
            continue;
        }
        let call = step["call"].as_str().ok_or("step has no call")?;
        let (next_cursor, stage) = stage_for_call(&cycle, call, cursor)?;
        cursor = next_cursor;
        let request = cycle
            .request(stage)
            .ok_or_else(|| format!("{scenario}: {call} has no capacity in the planner"))?;
        let want_limit = number(step, "limit")?;
        if request.limit != want_limit {
            return Err(format!(
                "{scenario}: {call} requested {} but original asked {want_limit}",
                request.limit
            )
            .into());
        }
        cycle.record(request, number(step, "returned")?);
    }
    Ok(())
}

#[test]
fn captured_original_claim_sequences_match_cycle_planner() -> Result<(), Box<dyn Error>> {
    let capture: Value = serde_json::from_str(CAPTURE)?;
    let scenarios = capture["scenarios"]
        .as_array()
        .ok_or("capture has no scenarios")?;
    if scenarios.is_empty() {
        return Err("capture has no scenarios".into());
    }
    for scenario in scenarios {
        let name = scenario["name"].as_str().ok_or("scenario has no name")?;
        let steps = scenario["steps"]
            .as_array()
            .ok_or("scenario has no steps")?;
        replay_scenario(steps, name)?;
    }
    Ok(())
}
