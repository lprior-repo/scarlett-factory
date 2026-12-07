//! Replays `fixtures/classify.json`, captured from the original
//! `webhook-dispatch.js` (`gitlabWebhookHost`, `classifyGitLabWebhook`) by
//! calling the functions directly (see `rust/MAP.md`, "factory-gitlab capture
//! method").

use factory_gitlab::webhook_classify::{classify_gitlab_webhook, gitlab_webhook_host};
use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde::Deserialize;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/classify.json");

#[derive(Deserialize)]
struct Fixture {
    classify: Vec<ClassifyCase>,
    host: Vec<HostCase>,
}

#[derive(Deserialize)]
struct ClassifyCase {
    name: String,
    input: Input,
    output: Option<Value>,
}

#[derive(Deserialize)]
struct HostCase {
    name: String,
    input: Input,
    output: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    event: String,
    delivery_id: String,
    instance_host: Option<String>,
    payload: Value,
}

impl Input {
    fn parsed(self) -> ParsedGitLabWebhook {
        ParsedGitLabWebhook {
            event: self.event,
            delivery_id: self.delivery_id,
            instance_host: self.instance_host,
            payload: self.payload,
        }
    }
}

fn fixture() -> Result<Fixture, serde_json::Error> {
    serde_json::from_str(FIXTURE)
}

#[test]
fn classify_matches_original_for_every_case() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture()?;
    assert_eq!(fixture.classify.len(), 29);
    for case in fixture.classify {
        let observed = classify_gitlab_webhook(&case.input.parsed())
            .map(serde_json::to_value)
            .transpose()?;
        assert_eq!(
            observed, case.output,
            "case {}: classify mismatch",
            case.name
        );
    }
    Ok(())
}

#[test]
fn host_matches_original_for_every_case() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture()?;
    assert_eq!(fixture.host.len(), 5);
    for case in fixture.host {
        let observed = gitlab_webhook_host(&case.input.parsed());
        assert_eq!(observed, case.output, "case {}: host mismatch", case.name);
    }
    Ok(())
}
