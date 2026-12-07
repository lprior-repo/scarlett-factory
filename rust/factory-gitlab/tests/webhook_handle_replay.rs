//! Replays `fixtures/webhook_handle.json`, captured from the original
//! `handleGitLabWebhook` (see `rust/MAP.md`, "factory-gitlab capture method").

use std::error::Error;

use factory_gitlab::webhook::{FactoryEventIngest, handle_gitlab_webhook};
use mastra_contracts::gitlab_webhook_request::{GitLabWebhookHeaders, ParsedGitLabWebhook};
use serde_json::{Map, Value};

#[derive(Default)]
struct Recorder {
    ingested: u64,
    fail_with: Option<String>,
}

impl FactoryEventIngest for Recorder {
    type Error = String;

    fn ingest(&mut self, _delivery: &ParsedGitLabWebhook) -> Result<(), String> {
        if let Some(message) = &self.fail_with {
            return Err(message.clone());
        }
        self.ingested += 1;
        Ok(())
    }
}

fn header<'a>(headers: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(Value::as_str)
}

#[test]
fn handle_fixtures_replay_original_outputs() -> Result<(), Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/webhook_handle.json"))?;
    let cases = fixture.as_array().ok_or("fixture is not an array")?;
    let mut checked = 0;

    for case in cases {
        let name = case["name"].as_str().ok_or("case name")?;
        let headers_map = case["headers"].as_object().ok_or("headers object")?;
        let secret = case["secret"].as_str().ok_or("secret")?;
        let body = case["body"].as_str().ok_or("body")?;
        let headers = GitLabWebhookHeaders {
            event: header(headers_map, "X-Gitlab-Event"),
            token: header(headers_map, "X-Gitlab-Token"),
            webhook_id: header(headers_map, "Webhook-Id"),
            idempotency_key: header(headers_map, "Idempotency-Key"),
            gitlab_webhook_uuid: header(headers_map, "X-Gitlab-Webhook-UUID"),
            gitlab_event_uuid: header(headers_map, "X-Gitlab-Event-UUID"),
            instance: header(headers_map, "X-Gitlab-Instance"),
        };
        let mut recorder = Recorder {
            fail_with: case["ingestFails"].as_str().map(str::to_owned),
            ..Recorder::default()
        };
        let has_ingester = case["ingester"].as_bool().ok_or("ingester flag")?;
        let result = handle_gitlab_webhook(
            secret,
            headers,
            body.as_bytes(),
            has_ingester.then_some(&mut recorder),
        );

        if let Some(expected_error) = case["expect"]["error"].as_str() {
            assert_eq!(result.err().as_deref(), Some(expected_error), "{name}");
        } else {
            let outcome = result.map_err(|error| format!("{name}: ingest error {error}"))?;
            let expected_status = case["expect"]["status"].as_u64().ok_or("status")?;
            assert_eq!(
                u64::from(outcome.status()),
                expected_status,
                "{name}: status"
            );
            assert_eq!(outcome.body(), case["expect"]["body"], "{name}: body");
        }
        let expected_ingested = case["ingested"].as_u64().ok_or("ingested count")?;
        assert_eq!(recorder.ingested, expected_ingested, "{name}: ingested");
        checked += 1;
    }
    assert_eq!(checked, cases.len());
    Ok(())
}
