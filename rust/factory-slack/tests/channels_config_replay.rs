#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_channels_config.jsonl`, captured from
//! `createSlackChannelsConfig` in the original JS (adapter option defaults).
//! Capture method: rust/MAP.md ("factory-slack").

use factory_slack::channels_config::resolve_slack_options;
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/slack_channels_config.jsonl");

/// Stand-ins for the run error card; the replay only tells them apart.
const DEFAULT_CARD: &str = "default-card";
const CUSTOM_CARD: &str = "custom-card";

#[test]
fn channels_config_defaults_match_original() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        let expected = &case["expected"];

        let streaming = input["adapterOptions"]
            .get("streaming")
            .and_then(Value::as_bool);
        let custom = input["adapterOptions"]
            .get("formatError")
            .map(|_| CUSTOM_CARD);
        let resolved = resolve_slack_options(streaming, custom, DEFAULT_CARD);

        assert_eq!(
            resolved.streaming,
            expected["streaming"].as_bool().unwrap(),
            "{name}: streaming"
        );
        let want_card = if expected["formatErrorIsCustom"].as_bool().unwrap() {
            CUSTOM_CARD
        } else {
            DEFAULT_CARD
        };
        assert_eq!(resolved.format_error, want_card, "{name}: formatError");
        cases += 1;
    }
    assert_eq!(cases, 9, "fixture row count changed");
}
