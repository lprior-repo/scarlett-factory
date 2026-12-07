#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_thread_id.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`: `createChannelThreadIdResolver`).
//! Capture method: rust/MAP.md ("factory-slack").

use factory_slack::slack_channel::{ChannelResource, resolve_channel_thread_id};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/slack_thread_id.jsonl");

#[test]
fn channel_thread_id_matches_original() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let started = case["input"]["started"].as_str().map(str::to_owned);
        let default_thread_id = case["input"]["defaultThreadId"].as_str().unwrap();
        let expected = case["expected"]["threadId"].as_str().unwrap();

        let resource = ChannelResource {
            resource_id: "channel:unused".to_owned(),
            started_session: started,
        };
        assert_eq!(
            resolve_channel_thread_id(&resource, default_thread_id),
            expected,
            "{name}"
        );
        cases += 1;
    }
    assert_eq!(cases, 4, "fixture row count changed");
}
