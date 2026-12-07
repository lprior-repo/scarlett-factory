#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Pins the Rust dispatch defaults to `FACTORY_DISPATCH_CONSTANTS` exported by the original
//! `dist/rules/dispatcher.js` (`parity/dispatch_constants.json`, captured under Node 20 by a
//! throwaway script in `/tmp`, not kept).

use mastra_contracts::factory_dispatch_policy::{
    BATCH_SIZE, DEFAULT_MAX_IN_FLIGHT, LEASE_MS, POLL_MS, max_in_flight,
};
use serde_json::Value;

const CAPTURE: &str = include_str!("../parity/dispatch_constants.json");

#[test]
fn defaults_match_original_dispatcher_constants() {
    let capture: Value = serde_json::from_str(CAPTURE).unwrap();
    let constants = &capture["constants"];
    assert_eq!(
        DEFAULT_MAX_IN_FLIGHT as u64,
        constants["maxInFlight"].as_u64().unwrap()
    );
    assert_eq!(BATCH_SIZE as u64, constants["batchSize"].as_u64().unwrap());
    assert_eq!(LEASE_MS, constants["leaseMs"].as_i64().unwrap());
    assert_eq!(POLL_MS, constants["pollMs"].as_i64().unwrap());
    assert_eq!(
        max_in_flight(None) as u64,
        constants["maxInFlight"].as_u64().unwrap()
    );
}
