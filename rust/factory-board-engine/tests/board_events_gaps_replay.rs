//! Replays two board-event gaps captured from the original (node 20): an explicit `null`
//! `pullRequest` on an update event counts as present, and a pull request source's external id is
//! rendered as a JavaScript template literal renders any JSON value.

use std::error::Error;

use factory_board_engine::board_events::{
    PullRequestSource, UpdateEvent, combine_updates, pull_request_trust_key,
    trusted_pull_request_source,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/board_events_gaps.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    combine_updates: Vec<CombineRow>,
    pull_request_trust_key: Vec<KeyRow>,
}

#[derive(Deserialize)]
struct CombineRow {
    name: String,
    events: Vec<UpdateEvent>,
    expect: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyRow {
    name: String,
    source: PullRequestSource,
    key: String,
    trusted_when_listed: bool,
    trusted_when_other_listed: bool,
}

fn fixture() -> Result<Fixture, Box<dyn Error>> {
    Ok(serde_json::from_str(FIXTURE)?)
}

#[test]
fn combine_updates_keeps_explicit_null_pull_request() -> TestResult {
    for row in fixture()?.combine_updates {
        let actual = serde_json::to_value(combine_updates(&row.events))?;
        if actual != row.expect {
            return Err(format!("{}: got {actual}, expected {}", row.name, row.expect).into());
        }
    }
    Ok(())
}

#[test]
fn trust_key_renders_external_id_as_javascript_does() -> TestResult {
    for row in fixture()?.pull_request_trust_key {
        let key = pull_request_trust_key(&row.source);
        if key != row.key {
            return Err(format!("{}: key {key:?}, expected {:?}", row.name, row.key).into());
        }
        let listed: Map<String, Value> = json!({ "untrustedPullRequests": [row.key] })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let other: Map<String, Value> = json!({ "untrustedPullRequests": ["github:other"] })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let trusted_listed = trusted_pull_request_source(Some(&listed), &row.source);
        let trusted_other = trusted_pull_request_source(Some(&other), &row.source);
        if trusted_listed != row.trusted_when_listed
            || trusted_other != row.trusted_when_other_listed
        {
            return Err(format!("{}: trust verdict mismatch", row.name).into());
        }
    }
    Ok(())
}
