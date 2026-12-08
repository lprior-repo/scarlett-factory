#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_channel_start.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`: `createChannelSessionStartHook`, owner and
//! skip decisions). Capture method: rust/MAP.md ("factory-slack").

use factory_slack::channel_start::{ModelContext, RunBinding, SourceSession, plan_channel_start};
use serde_json::{Value, json};

/// The scope the JS hook writes for a `hybrid` project. `effectiveModelScope`
/// returns `factory` only in the `run` context, so reading the scope back
/// asserts the context the port chose (`binding ? "run" : "session"`).
fn hybrid_scope(context: ModelContext) -> &'static str {
    match context {
        ModelContext::Run => "factory",
        ModelContext::Session => "user",
    }
}

const FIXTURES: &str = include_str!("fixtures/slack_channel_start.jsonl");

fn source_of(value: &Value) -> Option<SourceSession> {
    value.is_object().then(|| SourceSession {
        factory_project_id: value["factoryProjectId"].as_str().map(str::to_owned),
        org_id: value["orgId"].as_str().unwrap().to_owned(),
        user_id: value["userId"].as_str().unwrap().to_owned(),
    })
}

fn binding_of(value: &Value) -> Option<RunBinding> {
    value.is_object().then(|| RunBinding {
        factory_project_id: value["factoryProjectId"].as_str().map(str::to_owned),
    })
}

#[test]
fn channel_start_owner_matches_captured_js() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        let source = source_of(&input["source"]);
        let binding = binding_of(&input["binding"]);
        let actual = match plan_channel_start(
            input["projects"].as_bool().unwrap(),
            input["resourceId"].as_str().unwrap(),
            source.as_ref(),
            binding.as_ref(),
        ) {
            Ok(owner) => json!({
                "outcome": "owner",
                "factoryProjectId": owner.factory_project_id,
                "ownerUserId": owner.user_id,
                "orgId": owner.org_id,
                "factoryModelScope": hybrid_scope(owner.model_context),
            }),
            Err(_) => json!({ "outcome": "skip" }),
        };
        assert_eq!(actual, case["expected"], "case {name}");
        cases += 1;
    }
    assert_eq!(cases, 8);
}
