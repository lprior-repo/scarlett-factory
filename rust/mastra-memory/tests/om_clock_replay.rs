//! Replays `parity/om/clock.json`, captured from the pinned `@mastra/memory` dist by `parity/om/gen_om_clock.mjs`
//! with `Date` frozen, against the clock-dependent `lastObservedAt` sites of `mastra_memory::om::buffering`:
//! `AsyncBufferObservationStrategy.process` and the resource-scope `wrapObservations` boundary.
use std::error::Error;

use mastra_memory::om::buffering::{
    async_buffer_last_observed_at_ms, resource_section_boundary_ms,
};
use serde_json::Value;

const CASES: &str = include_str!("../parity/om/clock.json");

fn created_ms(values: &[Value]) -> Vec<Option<i64>> {
    values.iter().map(Value::as_i64).collect()
}

#[test]
fn async_buffer_last_observed_at_matches_dist() -> Result<(), Box<dyn Error>> {
    let doc: Value = serde_json::from_str(CASES)?;
    let now_ms = doc["nowMs"].as_i64().ok_or("nowMs must be an integer")?;
    let cases = doc["process"]
        .as_array()
        .ok_or("process must be an array")?;
    if cases.is_empty() {
        return Err("no process cases captured".into());
    }
    for case in cases {
        let name = case["name"].as_str().ok_or("case needs a name")?;
        let input = &case["input"];
        let observations = input["observations"]
            .as_str()
            .ok_or("observations must be a string")?;
        let created = created_ms(
            input["createdMs"]
                .as_array()
                .ok_or("createdMs must be an array")?,
        );
        let want = case["lastObservedAtMs"]
            .as_i64()
            .ok_or("lastObservedAtMs must be an integer")?;
        let got = async_buffer_last_observed_at_ms(observations, &created, now_ms);
        if got != want {
            return Err(format!("{name}: rust={got} dist={want}").into());
        }
    }
    Ok(())
}

#[test]
fn resource_section_boundary_matches_dist() -> Result<(), Box<dyn Error>> {
    let doc: Value = serde_json::from_str(CASES)?;
    let now_ms = doc["nowMs"].as_i64().ok_or("nowMs must be an integer")?;
    let cases = doc["resourceBoundary"]
        .as_array()
        .ok_or("resourceBoundary must be an array")?;
    if cases.is_empty() {
        return Err("no boundary cases captured".into());
    }
    for case in cases {
        let name = case["name"].as_str().ok_or("case needs a name")?;
        let last_observed = case["input"]["lastObservedMs"].as_i64();
        let want = case["boundaryMs"]
            .as_i64()
            .ok_or("boundaryMs must be an integer")?;
        let got = resource_section_boundary_ms(last_observed, now_ms);
        if got != want {
            return Err(format!("{name}: rust={got} dist={want}").into());
        }
    }
    Ok(())
}
