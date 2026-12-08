//! Replays `rust/parity/dispatcher-oracle/requested-decision.mjs` output, captured by running the shipped
//! `validateFactoryRuleDecision`, against `RequestedDecision`. Every accepted decision must deserialize
//! into the type and serialize back to the same JSON value, so absent keys stay absent and `url` stays
//! `null`.

use std::error::Error;

use factory_board_engine::requested_decision::RequestedDecision;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/requested_decision.jsonl");

#[test]
fn accepted_decisions_round_trip_through_requested_decision() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let record: Value = serde_json::from_str(line)?;
        let name = record["name"].as_str().ok_or("name")?;
        let output = &record["output"];
        let decision: RequestedDecision =
            serde_json::from_value(output.clone()).map_err(|error| format!("{name}: {error}"))?;
        assert_eq!(serde_json::to_value(&decision)?, *output, "{name}");
        graded += 1;
    }
    assert_eq!(graded, 11);
    Ok(())
}

#[test]
fn optional_keys_absent_in_shipped_object_stay_absent() -> TestResult {
    let record: Value = serde_json::from_str(
        FIXTURE
            .lines()
            .find(|line| line.contains("\"issue minimal\""))
            .ok_or("issue minimal")?,
    )?;
    let decision: RequestedDecision = serde_json::from_value(record["output"].clone())?;
    let value = serde_json::to_value(&decision)?;
    let object = value.as_object().ok_or("object")?;
    assert!(!object.contains_key("description"));
    assert!(!object.contains_key("skipRules"));
    assert!(!object.contains_key("attachTo"));
    assert!(!object.contains_key("closesIssue"));
    Ok(())
}

#[test]
fn structurally_invalid_decisions_are_rejected() -> TestResult {
    let record: Value = serde_json::from_str(
        FIXTURE
            .lines()
            .find(|line| line.contains("\"issue minimal\""))
            .ok_or("issue minimal")?,
    )?;
    let valid = record["output"].clone();

    let mut missing_url = valid.clone();
    missing_url.as_object_mut().ok_or("object")?.remove("url");
    assert!(serde_json::from_value::<RequestedDecision>(missing_url).is_err());

    let mut unknown_source = valid.clone();
    unknown_source["source"] = Value::from("trello-card");
    assert!(serde_json::from_value::<RequestedDecision>(unknown_source).is_err());

    let mut wrong_type = valid.clone();
    wrong_type["type"] = Value::from("upsertLinkedItem");
    assert!(serde_json::from_value::<RequestedDecision>(wrong_type).is_err());
    Ok(())
}
