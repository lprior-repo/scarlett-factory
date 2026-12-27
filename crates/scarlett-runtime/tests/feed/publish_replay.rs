#[path = "common/mod.rs"]
mod common;

use common::TestResult;
use common::ensure_eq;
use common::load;
use common::raw_event;
use common::str_field;
use scarlett_runtime::feed::broker::Broker;
use scarlett_runtime::feed::dispatch_wake::publish_dispatch_wake;
use scarlett_runtime::feed::dispatch_wake::subscribe_dispatch_wakes;
use scarlett_runtime::feed::memory_broker::MemoryBroker;
use serde_json::Value;
use serde_json::json;

fn publish_dispatch_input(input: &Value, broker: &MemoryBroker) -> TestResult {
    match input.get("via").and_then(Value::as_str) {
        Some("publishDispatchWake") => publish_dispatch_wake(broker, str_field(input, "origin")?)?,
        Some(other) => return Err(format!("unknown dispatch via {other}").into()),
        None => broker.publish(str_field(input, "topic")?, raw_event(&input["raw"])?)?,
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
