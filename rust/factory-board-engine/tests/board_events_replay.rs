//! Replays the factory-contract board-event helpers captured from the original (node 20).
//! Each captured row names its function; inputs are parsed into the typed Rust inputs and the
//! result is compared with the captured expectation as exact JSON.

use std::error::Error;

use factory_board_engine::board_events::{
    Change, PullRequestSource, RouteEvent, RuleGroup, UpdateEvent, arrival_kinds, author_trusted,
    close_reason, combine_changes, combine_updates, event_moves_card, event_rule_facts,
    list_change, route_events_problem, trusted_pull_request_source, update_event_facts,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/board_events.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArrivalInput {
    on: Vec<String>,
    pull_request_opened_moves_only: bool,
}

#[derive(Deserialize)]
struct AuthorInput {
    #[serde(default)]
    metadata: Option<Map<String, Value>>,
}

#[derive(Deserialize)]
struct CanceledInput {
    canceled: bool,
}

#[derive(Deserialize)]
struct ChangesInput {
    changes: Vec<Change>,
}

#[derive(Deserialize)]
struct EventsInput {
    events: Vec<UpdateEvent>,
}

#[derive(Deserialize)]
struct MovesInput {
    #[serde(rename = "type")]
    kind: String,
    finished: bool,
}

#[derive(Deserialize)]
struct RuleFactsInput {
    event: RouteEvent,
}

#[derive(Deserialize)]
struct ListChangeInput {
    before: Vec<String>,
    after: Vec<String>,
}

#[derive(Deserialize)]
struct RouteInput {
    on: Vec<String>,
    #[serde(default)]
    when: Option<RuleGroup>,
}

#[derive(Deserialize)]
struct TrustedSourceInput {
    #[serde(default)]
    metadata: Option<Map<String, Value>>,
    source: PullRequestSource,
}

#[derive(Deserialize)]
struct UpdateFactsInput {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    labels: Option<Change>,
    #[serde(default)]
    assignees: Option<Change>,
}

fn run(name: &str, function: &str, input: &Value) -> Result<Value, Box<dyn Error>> {
    let value = match function {
        "arrivalKinds" => {
            let i: ArrivalInput = serde_json::from_value(input.clone())?;
            serde_json::to_value(arrival_kinds(&i.on, i.pull_request_opened_moves_only))?
        }
        "authorTrusted" => {
            let i: AuthorInput = serde_json::from_value(input.clone())?;
            json!(author_trusted(i.metadata.as_ref()))
        }
        "closeReason" => {
            let i: CanceledInput = serde_json::from_value(input.clone())?;
            json!(close_reason(i.canceled))
        }
        "combineChanges" => {
            let i: ChangesInput = serde_json::from_value(input.clone())?;
            serde_json::to_value(combine_changes(&i.changes))?
        }
        "combineUpdates" => {
            let i: EventsInput = serde_json::from_value(input.clone())?;
            serde_json::to_value(combine_updates(&i.events))?
        }
        "eventMovesCard" => {
            let i: MovesInput = serde_json::from_value(input.clone())?;
            json!(event_moves_card(&i.kind, i.finished))
        }
        "eventRuleFacts" => {
            let i: RuleFactsInput = serde_json::from_value(input.clone())?;
            Value::Object(event_rule_facts(&i.event))
        }
        "listChange" => {
            let i: ListChangeInput = serde_json::from_value(input.clone())?;
            serde_json::to_value(list_change(&i.before, &i.after))?
        }
        "routeEventsProblem" => {
            let i: RouteInput = serde_json::from_value(input.clone())?;
            serde_json::to_value(route_events_problem(&i.on, i.when.as_ref()))?
        }
        "trustedPullRequestSource" => {
            let i: TrustedSourceInput = serde_json::from_value(input.clone())?;
            json!(trusted_pull_request_source(i.metadata.as_ref(), &i.source))
        }
        "updateEventFacts" => {
            let i: UpdateFactsInput = serde_json::from_value(input.clone())?;
            serde_json::to_value(update_event_facts(&i.kind, i.labels, i.assignees))?
        }
        other => return Err(format!("{name}: unknown function {other}").into()),
    };
    Ok(value)
}

#[test]
fn board_events_match_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let rows = fixture
        .get("boardEvents")
        .and_then(Value::as_array)
        .ok_or("boardEvents must be an array")?;
    for row in rows {
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .ok_or("missing name")?;
        let function = row.get("fn").and_then(Value::as_str).ok_or("missing fn")?;
        let input = row.get("input").ok_or("missing input")?;
        let expected = row.get("expect").ok_or("missing expect")?;
        let actual = run(name, function, input)?;
        assert_eq!(&actual, expected, "{name}");
    }
    Ok(())
}
