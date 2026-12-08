//! Replays `fixtures/connect_events_capture.jsonl` (captured from the original JS under Node 20)
//! against `connect_events::is_platform_connect_event_source`.

use factory_reconcile::connect_events::{
    EventSourceValue, RouteMember, is_platform_connect_event_source,
};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/connect_events_capture.jsonl");

fn shape_of(input: &serde_json::Value) -> Result<EventSourceValue, Box<dyn Error>> {
    let kind = input
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing kind")?;
    match kind {
        "undefined" | "null" | "string" | "number" | "boolean" | "function" => {
            Ok(EventSourceValue::NotObject)
        }
        "array" => Ok(EventSourceValue::Object {
            connect_event_route: RouteMember::Absent,
        }),
        "object" => {
            let member = match input
                .get("connectEventRoute")
                .and_then(serde_json::Value::as_str)
            {
                Some("absent") | None => RouteMember::Absent,
                Some("function") => RouteMember::Function,
                Some("string" | "null") => RouteMember::Other,
                Some(other) => return Err(format!("unknown member {other}").into()),
            };
            Ok(EventSourceValue::Object {
                connect_event_route: member,
            })
        }
        other => Err(format!("unknown kind {other}").into()),
    }
}

#[test]
fn is_platform_connect_event_source_matches_js() -> TestResult {
    let mut checked = 0_usize;
    for line in FIXTURE.lines().filter(|line| !line.is_empty()) {
        let row: serde_json::Value = serde_json::from_str(line)?;
        let input = row.get("input").ok_or("missing input")?;
        let expected = row
            .get("output")
            .and_then(serde_json::Value::as_bool)
            .ok_or("missing output")?;
        assert_eq!(
            is_platform_connect_event_source(shape_of(input)?),
            expected,
            "input {input}"
        );
        checked += 1;
    }
    assert_eq!(checked, 11, "fixture rows");
    Ok(())
}
