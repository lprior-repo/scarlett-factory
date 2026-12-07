//! Replays `pubsub.jsonl` (the original `EventEmitterPubSub` delivery and
//! removal, captured from `@mastra/core`) and `run-audit.jsonl` (the
//! `factory.run.ended` usage records, captured from `session/run-audit.js`
//! driven through its exported observer).

mod common;

use std::error::Error;
use std::sync::{Arc, Mutex};

use common::{TestResult, ensure_eq, load_fixture};
use factory_stream::fanout::Fanout;
use factory_stream::run_audit::{end_is_recorded, run_usage, usage_counts};
use serde_json::{Value, json};

/// The record of `scenario` in a fixture written one scenario per record.
fn scenario_record(records: &[Value], scenario: &str) -> Result<Value, Box<dyn Error>> {
    records
        .iter()
        .find(|record| record["scenario"] == scenario)
        .cloned()
        .ok_or_else(|| format!("no record for scenario {scenario}").into())
}

type Log = Arc<Mutex<Vec<String>>>;

fn log_sink(
    log: Log,
    label: &'static str,
) -> impl Fn(&String) -> Result<(), String> + Send + Sync + 'static {
    move |payload: &String| {
        log.lock()
            .map_err(|error| error.to_string())?
            .push(format!("{label}{payload}"));
        Ok(())
    }
}

fn take(log: &Log) -> Result<Vec<String>, String> {
    let mut entries = log.lock().map_err(|error| error.to_string())?;
    Ok(std::mem::take(&mut *entries))
}

#[test]
fn fanout_delivers_in_order_and_stops_after_unsubscribe() -> TestResult {
    let records = load_fixture("pubsub.jsonl")?;
    let record = scenario_record(&records, "fanout_and_unsubscribe")?;
    let fanout: Fanout<String> = Fanout::new();
    let log = Log::default();
    fanout.subscribe("t", log_sink(Arc::clone(&log), "s1:"));
    let s2 = fanout.subscribe("t", log_sink(Arc::clone(&log), "s2:"));
    fanout.publish("t", &"e1".to_owned());
    fanout.unsubscribe("t", s2);
    fanout.publish("t", &"e2".to_owned());
    ensure_eq("deliveries", &json!(take(&log)?), &record["deliveries"])
}

#[test]
fn failing_subscribers_do_not_stop_fanout() -> TestResult {
    let records = load_fixture("pubsub.jsonl")?;
    let record = scenario_record(&records, "throwing_subscribers_do_not_stop_fanout")?;
    let fanout: Fanout<String> = Fanout::new();
    let log = Log::default();
    fanout.subscribe("t", |_: &String| Err("sync boom".to_owned()));
    fanout.subscribe("t", |_: &String| Err("async boom".to_owned()));
    fanout.subscribe("t", log_sink(Arc::clone(&log), ""));
    let failed: usize = ["a", "b"]
        .iter()
        .map(|payload| fanout.publish("t", &(*payload).to_owned()).failed)
        .sum();
    ensure_eq("deliveries", &json!(take(&log)?), &record["deliveries"])?;
    ensure_eq("logged", &json!(failed), &record["logged"])
}

#[test]
fn failing_subscriber_stays_until_unsubscribed() -> TestResult {
    let records = load_fixture("pubsub.jsonl")?;
    let retained = scenario_record(&records, "failing_subscriber_retained_until_unsubscribe")?;
    let after = scenario_record(&records, "after_unsubscribe_no_calls")?;
    let fanout: Fanout<String> = Fanout::new();
    let calls = Arc::new(Mutex::new(0_usize));
    let counter = Arc::clone(&calls);
    let dead = fanout.subscribe("t", move |_: &String| {
        *counter.lock().map_err(|error| error.to_string())? += 1;
        Err("gone".to_owned())
    });
    let mut failed = 0;
    for payload in ["p0", "p1", "p2"] {
        failed += fanout.publish("t", &payload.to_owned()).failed;
    }
    let seen = *calls.lock().map_err(|error| error.to_string())?;
    ensure_eq("calls", &json!(seen), &retained["calls"])?;
    ensure_eq("logged", &json!(failed), &retained["logged"])?;
    fanout.unsubscribe("t", dead);
    fanout.publish("t", &"after".to_owned());
    let seen = *calls.lock().map_err(|error| error.to_string())?;
    ensure_eq("calls after unsubscribe", &json!(seen), &after["calls"])
}

#[test]
fn topics_are_isolated_and_a_repeated_subscription_is_called_twice() -> TestResult {
    let records = load_fixture("pubsub.jsonl")?;
    let isolated = scenario_record(&records, "topics_isolated")?;
    let repeated = scenario_record(&records, "same_callback_twice_is_two_subscriptions")?;
    let fanout: Fanout<String> = Fanout::new();
    let log = Log::default();
    fanout.subscribe("a", log_sink(Arc::clone(&log), "a:"));
    fanout.subscribe("b", log_sink(Arc::clone(&log), "b:"));
    fanout.publish("a", &"x".to_owned());
    fanout.publish("b", &"y".to_owned());
    ensure_eq("topics", &json!(take(&log)?), &isolated["deliveries"])?;
    fanout.subscribe("t", log_sink(Arc::clone(&log), "cb:"));
    fanout.subscribe("t", log_sink(Arc::clone(&log), "cb:"));
    fanout.publish("t", &"dup".to_owned());
    ensure_eq("repeated", &json!(take(&log)?), &repeated["deliveries"])
}

/// `Value` with every number as an `f64`: factory-feed enables serde_json's
/// `arbitrary_precision`, which compares numbers by their text, not their value.
fn numeric(value: &Value) -> Value {
    match value {
        Value::Number(number) => json!(number.as_f64()),
        Value::Array(items) => Value::Array(items.iter().map(numeric).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, inner)| (key.clone(), numeric(inner)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[test]
fn run_end_usage_matches_the_original_audit_records() -> TestResult {
    let records = load_fixture("run-audit.jsonl")?;
    for record in &records {
        let scenario = record["scenario"].as_str().unwrap_or_default();
        let reason = record["reason"].as_str().unwrap_or_default();
        let steps: Vec<Vec<(String, f64)>> = record["steps"]
            .as_array()
            .map(|steps| steps.iter().map(usage_counts).collect())
            .unwrap_or_default();
        let ended = record["ended"].as_array().cloned().unwrap_or_default();
        if !end_is_recorded(reason) {
            ensure_eq(scenario, &ended.len(), &0)?;
            continue;
        }
        let entry: Value = match ended.as_slice() {
            [entry] => entry.clone(),
            _ => return Err(format!("{scenario}: expected one ended entry").into()),
        };
        ensure_eq(scenario, &entry["reason"], &json!(reason))?;
        ensure_eq(
            scenario,
            &numeric(&run_usage(&steps).to_json()),
            &numeric(&entry["usage"]),
        )?;
    }
    Ok(())
}
