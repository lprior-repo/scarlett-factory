//! Replays `fixtures/event_emitter_leases_capture.json` (captured from the original JS
//! `EventEmitterPubSub` lease methods under a virtual `Date.now`) against
//! `event_emitter_leases::EventEmitterLeaseProvider`. Each scenario gets a fresh set of providers,
//! one per `instance` index, all reading one virtual clock that each step sets to its `at`.
//!
//! The trait returns `acquired`/renewed booleans and `()` for release, so the original's `owner`
//! field on acquire results is not compared; acquire outcomes are checked through `acquired`.

use factory_reconcile::event_emitter_leases::EventEmitterLeaseProvider;
use factory_reconcile::issue_reconcile_worker::LeaseProvider;
use serde_json::Value;
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/event_emitter_leases_capture.json");

fn instance_count(steps: &[Value]) -> usize {
    steps
        .iter()
        .filter_map(|step| step.get("instance").and_then(Value::as_u64))
        .max()
        .map_or(1, |max| max as usize + 1)
}

fn providers(clock: &Arc<AtomicU64>, count: usize) -> Vec<EventEmitterLeaseProvider> {
    (0..count)
        .map(|_| {
            let clock = Arc::clone(clock);
            EventEmitterLeaseProvider::with_clock(move || clock.load(Ordering::SeqCst) as f64)
        })
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn native_leases_match_the_original_pubsub() -> TestResult {
    let scenarios: Vec<Value> = serde_json::from_str(FIXTURE)?;
    for scenario in &scenarios {
        let name = scenario["name"].as_str().ok_or("scenario name")?;
        let steps = scenario["steps"].as_array().ok_or("scenario steps")?;
        let clock = Arc::new(AtomicU64::new(0));
        let pubsubs = providers(&clock, instance_count(steps));

        for (index, step) in steps.iter().enumerate() {
            let at = step["at"].as_u64().ok_or("step at")?;
            clock.store(at, Ordering::SeqCst);
            let instance = step.get("instance").and_then(Value::as_u64).unwrap_or(0) as usize;
            let provider = pubsubs.get(instance).ok_or("step instance")?;
            let key = step["key"].as_str().ok_or("step key")?;
            let owner = step["owner"].as_str().ok_or("step owner")?;
            let expected = &step["result"];
            let label = format!("{name} step {index}");

            match step["op"].as_str().ok_or("step op")? {
                "acquire" => {
                    let ttl = step["ttl_ms"].as_f64().ok_or("step ttl_ms")?;
                    let acquired = provider.acquire_lease(key, owner, ttl).await?;
                    assert_eq!(Value::Bool(acquired), expected["acquired"], "{label}");
                }
                "renew" => {
                    let ttl = step["ttl_ms"].as_f64().ok_or("step ttl_ms")?;
                    let renewed = provider.renew_lease(key, owner, ttl).await?;
                    assert_eq!(Value::Bool(renewed), *expected, "{label}");
                }
                "release" => {
                    provider.release_lease(key, owner).await?;
                    assert_eq!(Value::Null, *expected, "{label}");
                }
                other => return Err(format!("unknown op {other}").into()),
            }
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn clones_share_one_lease_table() -> TestResult {
    let clock = Arc::new(AtomicU64::new(0));
    let worker = providers(&clock, 1).remove(0);
    let handed_out = worker.clone();

    assert!(worker.acquire_lease("k", "A", 1000.0).await?);
    assert!(!handed_out.acquire_lease("k", "B", 1000.0).await?);
    assert!(handed_out.renew_lease("k", "A", 1000.0).await?);
    Ok(())
}
