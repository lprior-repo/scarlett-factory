//! Replays `publish_side.jsonl` (envelopes and fire-and-forget failures),
//! `board_changes.jsonl` and `dispatch_wake.jsonl` against the in-memory broker.

mod common;

use common::{TestResult, ensure_eq, load, raw_event, scope_of, str_field};
use factory_feed::board_changes::{
    PUBLISH_WARNING as BOARD_WARNING, publish_board_change, subscribe_board_changes,
};
use factory_feed::broker::{Broker, BrokerError};
use factory_feed::dispatch_wake::{
    PUBLISH_WARNING as DISPATCH_WARNING, publish_dispatch_wake, subscribe_dispatch_wakes,
};
use factory_feed::event::Event;
use factory_feed::feed::{MOVE_WARNING, TOUCH_WARNING, announce_move, touch_feed};
use factory_feed::memory_broker::MemoryBroker;
use factory_feed::topic::{BOARD_CHANGES_TOPIC, DISPATCH_WAKE_TOPIC, Scope, feed_topic};
use serde_json::{Map, Value, json};

/// The wire envelope the original publishes: `topic`, `type`, and the
/// optional `runId` and `data`, each present only when the event has it.
fn envelope(topic: &str, event: &Event) -> Value {
    let mut map = Map::new();
    map.insert("topic".to_owned(), json!(topic));
    map.insert("type".to_owned(), json!(event.event_type));
    if let Some(run_id) = &event.run_id {
        map.insert("runId".to_owned(), json!(run_id));
    }
    if let Some(data) = &event.data {
        map.insert("data".to_owned(), data.clone());
    }
    Value::Object(map)
}

fn scope_json(scope: &Scope) -> Value {
    json!({ "orgId": scope.org_id, "factoryProjectId": scope.factory_project_id })
}

/// A recorded failed publish as the caller logs it: the warning line and the
/// details the original attaches (`factoryProjectId` when there is a project).
fn failure(message: &str, project: Option<&str>, error: &BrokerError) -> Value {
    let mut details = Map::new();
    if let Some(project) = project {
        details.insert("factoryProjectId".to_owned(), json!(project));
    }
    details.insert("error".to_owned(), json!(error.to_string()));
    json!({ "message": message, "details": Value::Object(details) })
}

fn publish_board_input(input: &Value, broker: &MemoryBroker) -> TestResult {
    match input.get("via").and_then(Value::as_str) {
        Some("publishBoardChange") => publish_board_change(
            broker,
            str_field(input, "origin")?,
            &scope_of(&input["scope"])?,
        )?,
        Some(other) => return Err(format!("unknown board via {other}").into()),
        None => broker.publish(str_field(input, "topic")?, raw_event(&input["raw"])?)?,
    }
    Ok(())
}

fn publish_dispatch_input(input: &Value, broker: &MemoryBroker) -> TestResult {
    match input.get("via").and_then(Value::as_str) {
        Some("publishDispatchWake") => publish_dispatch_wake(broker, str_field(input, "origin")?)?,
        Some(other) => return Err(format!("unknown dispatch via {other}").into()),
        None => broker.publish(str_field(input, "topic")?, raw_event(&input["raw"])?)?,
    }
    Ok(())
}

fn records_of_kind(records: &[Value], kind: &str) -> Vec<Value> {
    records
        .iter()
        .filter(|record| record.get("kind").and_then(Value::as_str) == Some(kind))
        .cloned()
        .collect()
}

#[test]
fn publish_envelopes_replay_exactly() -> TestResult {
    let records = records_of_kind(&load("publish_side.jsonl")?, "envelope");
    if records.is_empty() {
        return Err("publish_side.jsonl has no envelope record".into());
    }
    for record in &records {
        let name = str_field(record, "name")?;
        let broker = MemoryBroker::new();
        let inputs = record["inputs"].as_array().ok_or("no inputs")?;
        let first_scope = scope_of(&inputs[0]["scope"])?;
        let feed = feed_topic(&first_scope.org_id, &first_scope.factory_project_id);
        let feed_sub = broker.subscribe(&feed)?;
        let board_sub = broker.subscribe(BOARD_CHANGES_TOPIC)?;
        let dispatch_sub = broker.subscribe(DISPATCH_WAKE_TOPIC)?;

        let mut envelopes = Vec::new();
        for input in inputs {
            match str_field(input, "via")? {
                "touchFeed" => touch_feed(&broker, &scope_of(&input["scope"])?)?,
                "announceMove" => {
                    announce_move(&broker, &scope_of(&input["scope"])?, input["move"].clone())?
                }
                "publishBoardChange" => publish_board_change(
                    &broker,
                    str_field(input, "origin")?,
                    &scope_of(&input["scope"])?,
                )?,
                "publishDispatchWake" => {
                    publish_dispatch_wake(&broker, str_field(input, "origin")?)?
                }
                other => return Err(format!("unknown envelope via {other}").into()),
            }
            // Each input publishes to one topic, so draining every subscription
            // after it keeps the cross-topic publish order.
            for event in feed_sub.drain() {
                envelopes.push(envelope(&feed, &event));
            }
            for event in board_sub.drain() {
                envelopes.push(envelope(BOARD_CHANGES_TOPIC, &event));
            }
            for event in dispatch_sub.drain() {
                envelopes.push(envelope(DISPATCH_WAKE_TOPIC, &event));
            }
        }
        ensure_eq(
            &format!("{name} topics"),
            &json!({ "feed": feed, "boardChanges": BOARD_CHANGES_TOPIC, "dispatch": DISPATCH_WAKE_TOPIC }),
            &record["topics"],
        )?;
        ensure_eq(name, &Value::Array(envelopes), &record["expected"])?;
    }
    Ok(())
}

#[test]
fn publish_failures_return_errors_for_the_caller_to_log() -> TestResult {
    let records = records_of_kind(&load("publish_side.jsonl")?, "publish_failure");
    if records.is_empty() {
        return Err("publish_side.jsonl has no publish_failure record".into());
    }
    for record in &records {
        let name = str_field(record, "name")?;
        let broker = MemoryBroker::new();
        broker.set_publish_failure(Some("broker down"));
        let mut warnings = Vec::new();
        for input in record["inputs"].as_array().ok_or("no inputs")? {
            let warning = match str_field(input, "via")? {
                "touchFeed" => {
                    let scope = scope_of(&input["scope"])?;
                    touch_feed(&broker, &scope).err().map(|error| {
                        failure(TOUCH_WARNING, Some(&scope.factory_project_id), &error)
                    })
                }
                "announceMove" => {
                    let scope = scope_of(&input["scope"])?;
                    announce_move(&broker, &scope, input["move"].clone())
                        .err()
                        .map(|error| failure(MOVE_WARNING, Some(&scope.factory_project_id), &error))
                }
                "publishBoardChange" => {
                    let scope = scope_of(&input["scope"])?;
                    publish_board_change(&broker, str_field(input, "origin")?, &scope)
                        .err()
                        .map(|error| {
                            failure(BOARD_WARNING, Some(&scope.factory_project_id), &error)
                        })
                }
                "publishDispatchWake" => {
                    publish_dispatch_wake(&broker, str_field(input, "origin")?)
                        .err()
                        .map(|error| failure(DISPATCH_WARNING, None, &error))
                }
                other => return Err(format!("unknown failure via {other}").into()),
            };
            warnings.extend(warning);
        }
        // Every publish fails and is returned, never raised past the caller.
        ensure_eq(
            name,
            &json!({ "threw": false, "warnings": warnings }),
            &record["expected"],
        )?;
    }
    Ok(())
}

#[test]
fn board_change_fixtures_replay_exactly() -> TestResult {
    let records = load("board_changes.jsonl")?;
    if records.is_empty() {
        return Err("board_changes.jsonl has no records".into());
    }
    for record in &records {
        let name = str_field(record, "name")?;
        let broker = MemoryBroker::new();
        let subscription = subscribe_board_changes(&broker, str_field(record, "origin")?)?;
        publish_board_input(&record["input"], &broker)?;
        let changed: Vec<Value> = subscription.drain().iter().map(scope_json).collect();
        ensure_eq(
            name,
            &json!({ "changed": changed, "warnings": [] }),
            &record["expected"],
        )?;
    }
    Ok(())
}

#[test]
fn dispatch_wake_fixtures_replay_exactly() -> TestResult {
    let records = load("dispatch_wake.jsonl")?;
    if records.is_empty() {
        return Err("dispatch_wake.jsonl has no records".into());
    }
    for record in &records {
        let name = str_field(record, "name")?;
        let broker = MemoryBroker::new();
        let subscription = subscribe_dispatch_wakes(&broker, str_field(record, "origin")?)?;
        publish_dispatch_input(&record["input"], &broker)?;
        ensure_eq(
            name,
            &json!({ "wakes": subscription.drain_wakes(), "warnings": [] }),
            &record["expected"],
        )?;
    }
    Ok(())
}
