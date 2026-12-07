#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_events.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`). Capture method: rust/MAP.md ("factory-slack").

use factory_slack::event::{
    ErrorDetails, Thrown, mute_command, pre_dispatch_error_details, raw_team_id, thread_branch,
    typed_text,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_events.jsonl");

fn thrown(value: &Value) -> Thrown {
    match value {
        Value::String(text) => Thrown::Text(text.clone()),
        Value::Object(object) => Thrown::Object {
            message: object
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned),
            cause: object.get("cause").map(|cause| Box::new(thrown(cause))),
        },
        _ => Thrown::Other,
    }
}

fn details_json(details: &ErrorDetails) -> Value {
    match &details.cause {
        Some(cause) => json!({ "message": details.message, "cause": { "message": cause } }),
        None => json!({ "message": details.message }),
    }
}

#[test]
fn events_fixtures_replay_against_original_js() {
    let mut replayed = 0;
    for line in FIXTURES.lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let input = &case["input"];
        let expected = &case["expected"];
        let text = input.get("text").and_then(Value::as_str);
        let raw_text = input.get("raw_text").and_then(Value::as_str);
        match case["fn"].as_str().unwrap() {
            "raw_team_id" => assert_eq!(
                json!(raw_team_id(&input["raw"])),
                *expected,
                "raw_team_id {input}"
            ),
            "typed_text" => assert_eq!(
                json!(typed_text(text.unwrap(), raw_text)),
                *expected,
                "typed_text {input}"
            ),
            "mute_command" => assert_eq!(
                json!(mute_command(text.unwrap(), raw_text)),
                *expected,
                "mute_command {input}"
            ),
            "thread_branch" => assert_eq!(
                json!(thread_branch(input["thread_id"].as_str().unwrap())),
                *expected,
                "thread_branch {input}"
            ),
            "pre_dispatch_error_details" => {
                let error = match input["kind"].as_str().unwrap() {
                    "error" => {
                        let mut object = json!({ "message": input["message"] });
                        if let Some(cause) = input.get("cause") {
                            object["cause"] = cause.clone();
                        }
                        thrown(&object)
                    }
                    "string" => thrown(&input["message"]),
                    "object" => thrown(&json!({ "message": input["message"] })),
                    _ => Thrown::Other,
                };
                assert_eq!(
                    details_json(&pre_dispatch_error_details(&error)),
                    *expected,
                    "pre_dispatch_error_details {input}"
                );
            }
            "early_typing_status" => {
                assert_eq!(json!(factory_slack::event::EARLY_TYPING_STATUS), *expected);
            }
            "muted_key" => assert_eq!(json!(factory_slack::event::MUTED_KEY), *expected),
            other => panic!("unknown fixture fn {other}"),
        }
        replayed += 1;
    }
    assert!(replayed > 0);
}
