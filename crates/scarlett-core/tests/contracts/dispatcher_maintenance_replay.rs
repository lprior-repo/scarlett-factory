use scarlett_core::contracts::factory_dispatch_maintenance::{
    CardFacts, Phase, ReconcileClock, Runner, SessionFacts, SweepClock, Unreadable, keep_binding,
    works_open_card,
};
use serde_json::Value;
use std::error::Error;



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
