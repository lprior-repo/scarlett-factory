//! Replays `parity/om/async_trigger.json`, captured from `BufferingCoordinator.shouldTriggerAsyncObservation`
//! in the pinned `@mastra/memory` dist by `parity/om/gen_om_async.mjs`, against
//! `mastra_memory::om::buffering::should_trigger_async_observation`.
//! A JSON `null` buffer is a disabled or absent `bufferTokens`; a JSON `null` threshold is no ramp.
use std::error::Error;

use mastra_memory::om::buffering::{TriggerInput, should_trigger_async_observation};
use serde_json::Value;

const CASES: &str = include_str!("../parity/om/async_trigger.json");

fn number(value: &Value) -> Result<f64, Box<dyn Error>> {
    value
        .as_f64()
        .ok_or_else(|| format!("expected a number, got {value}").into())
}

fn optional(value: &Value) -> Result<Option<f64>, Box<dyn Error>> {
    match value {
        Value::Null => Ok(None),
        other => Ok(Some(number(other)?)),
    }
}

#[test]
fn async_trigger_matches_dist() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(CASES)?;
    if cases.is_empty() {
        return Err("no trigger cases captured".into());
    }
    for case in &cases {
        let name = case["name"].as_str().ok_or("case needs a name")?;
        let input = &case["input"];
        let got = should_trigger_async_observation(TriggerInput {
            current_tokens: number(&input["currentTokens"])?,
            buffer_tokens: optional(&input["bufferTokens"])?,
            message_tokens_threshold: optional(&input["messageTokensThreshold"])?,
            db_boundary_tokens: number(&input["dbBoundaryTokens"])?,
            mem_boundary_tokens: number(&input["memBoundaryTokens"])?,
            in_flight: false,
        });
        let want = case["output"].as_bool().ok_or("output must be a bool")?;
        if got != want {
            return Err(format!("{name}: rust={got} dist={want}").into());
        }
    }
    Ok(())
}
