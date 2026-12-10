//! Replays `parity/om/tokens.json`, recorded from the bundled `tokenx` estimator in
//! `@mastra/memory`, against `mastra_memory::om::tokens::estimate_token_count`.
use std::error::Error;

use mastra_memory::om::tokens::estimate_token_count;
use serde_json::Value;

const CASES: &str = include_str!("../parity/om/tokens.json");

#[test]
fn estimate_matches_recorded_original() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(CASES)?;
    if cases.is_empty() {
        return Err("tokens.json has no cases".into());
    }
    for case in cases {
        let input = case["input"].as_str().ok_or("input must be a string")?;
        let expected = case["tokens"].as_u64().ok_or("tokens must be an integer")?;
        assert_eq!(estimate_token_count(input), expected, "input {input:?}");
    }
    Ok(())
}
