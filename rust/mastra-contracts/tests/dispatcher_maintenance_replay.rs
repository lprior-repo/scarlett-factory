//! Replays the maintenance passes of the original `rules/dispatcher.js` (`dispatcher_maintenance_original.json`,
//! captured by a scripted store with a fake clock) against the `factory_dispatch_maintenance` module:
//! the sweep cadence and its cutoff, the keep predicate for each binding fact set, and the reconcile
//! throttle.

use mastra_contracts::factory_dispatch_maintenance::{
    CardFacts, Phase, ReconcileClock, Runner, SessionFacts, SweepClock, Unreadable, keep_binding,
    works_open_card,
};
use serde_json::Value;
use std::error::Error;

const CAPTURE: &str = include_str!("dispatcher_maintenance_original.json");

type TestResult = Result<(), Box<dyn Error>>;

fn scenario<'a>(capture: &'a Value, prefix: &str) -> Result<&'a Value, Box<dyn Error>> {
    capture["scenarios"]
        .as_array()
        .and_then(|all| {
            all.iter().find(|s| {
                s["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with(prefix))
            })
        })
        .ok_or_else(|| format!("no scenario starting {prefix}").into())
}

fn int(value: &Value, key: &str) -> Result<i64, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("missing integer {key} in {value}").into())
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string {key} in {value}").into())
}

fn steps(scenario: &Value) -> Result<&Vec<Value>, Box<dyn Error>> {
    scenario["steps"]
        .as_array()
        .ok_or_else(|| "scenario without steps".into())
}

#[test]
fn sweep_cadence_matches_original() -> TestResult {
    let capture: Value = serde_json::from_str(CAPTURE)?;
    let sc = scenario(&capture, "sweep cadence")?;
    let (interval, ttl, start) = (
        int(&sc["input"], "intervalMs")?,
        int(&sc["input"], "ttlMs")?,
        int(&sc["input"], "startMs")?,
    );
    let mut clock = SweepClock::default();
    let mut calls = 0;
    for step in steps(sc)? {
        let now = start + int(step, "at")?;
        if let Some(older_than) = clock.tick(now, interval, ttl) {
            calls += 1;
            let expected = &step["sweep"];
            if older_than != int(expected, "olderThanMs")? || now != int(expected, "nowMs")? {
                return Err(format!("sweep at {now} cut off at {older_than}").into());
            }
        }
        if calls != int(step, "sweepCalls")? {
            return Err(format!("sweep count {calls} at {now}").into());
        }
    }
    Ok(())
}

/// The card read the original performs for a binding, mapped onto `works_open_card`. A card value of
/// `"throws"` is a failed read; `null` is a missing work item.
fn card_read(card: &Value, role: &str) -> Result<bool, Unreadable> {
    if card.as_str() == Some("throws") {
        return Err(Unreadable);
    }
    let facts = facts_from_card(card);
    works_open_card(facts, role)
}

fn facts_from_card(card: &Value) -> Option<CardFacts<'_>> {
    if card.is_null() {
        return None;
    }
    let stage_count = card["stages"].as_array().map_or(0, Vec::len);
    let phase = match &card["phase"] {
        Value::Null => None,
        phase if phase["kind"].as_str() == Some("working") => Some(Phase::Working {
            runner: match &phase["runner"] {
                Value::Object(runner) => Runner::Present {
                    context: runner.get("context").and_then(Value::as_str),
                },
                _ => Runner::Absent,
            },
        }),
        _ => Some(Phase::Other),
    };
    Some(CardFacts { stage_count, phase })
}

fn session_read(session: &Value) -> Result<Option<SessionFacts<'_>>, Unreadable> {
    match session {
        Value::Null => Ok(None),
        Value::String(_) => Err(Unreadable),
        session => Ok(Some(SessionFacts::Present {
            thread_id: session["threadId"].as_str().unwrap_or_default(),
            pending: session["pending"].as_bool().unwrap_or_default(),
            running: session["running"].as_bool().unwrap_or_default(),
        })),
    }
}

#[test]
fn keep_predicate_matches_original() -> TestResult {
    let capture: Value = serde_json::from_str(CAPTURE)?;
    let sc = scenario(&capture, "stale-binding keep")?;
    let bindings = sc["input"]["bindings"]
        .as_array()
        .ok_or("bindings missing")?;
    let expected = steps(sc)?[0]["keeps"].as_array().ok_or("keeps missing")?;
    if bindings.len() != expected.len() {
        return Err("binding and keep counts differ".into());
    }
    for (binding, want) in bindings.iter().zip(expected) {
        let name = text(binding, "name")?;
        if name != text(want, "name")? {
            return Err(format!("order mismatch at {name}").into());
        }
        let role = text(binding, "role")?;
        let thread = text(binding, "threadId")?;
        let kept = keep_binding(
            thread,
            || card_read(&binding["card"], role),
            || session_read(&binding["session"]),
        );
        if Some(kept) != want["kept"].as_bool() {
            return Err(format!("{name}: kept {kept}").into());
        }
    }
    Ok(())
}

#[test]
fn reconcile_throttle_matches_original() -> TestResult {
    let capture: Value = serde_json::from_str(CAPTURE)?;
    let sc = scenario(&capture, "tool-result reconcile")?;
    let (interval, start) = (
        int(&sc["input"], "intervalMs")?,
        int(&sc["input"], "startMs")?,
    );
    let mut clock = ReconcileClock::default();
    let mut calls = 0;
    for step in steps(sc)? {
        let now = start + int(step, "at")?;
        if clock.try_start(now, false, interval) {
            calls += 1;
        }
        if calls != int(step, "reconcileCalls")? {
            return Err(format!("reconcile count {calls} at {now}").into());
        }
    }
    Ok(())
}

#[test]
fn reconcile_in_flight_blocks_without_advancing_clock() -> TestResult {
    let mut clock = ReconcileClock::default();
    if !clock.try_start(0, false, 30_000) || clock.try_start(40_000, true, 30_000) {
        return Err("in-flight reconcile was not blocked".into());
    }
    if !clock.try_start(40_000, false, 30_000) {
        return Err("clock advanced while in flight".into());
    }
    Ok(())
}
