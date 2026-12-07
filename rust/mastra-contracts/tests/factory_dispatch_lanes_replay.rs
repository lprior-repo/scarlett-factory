//! Replays lane classifications captured from the original `dispatcher.js` filter predicates
//! (`parity/dispatch_lanes.json`) against `decision_lane`.

use mastra_contracts::factory_dispatch_policy::{DecisionLane, DecisionProvenance, decision_lane};
use serde_json::{Map, Value};
use std::error::Error;

const CAPTURE: &str = include_str!("../parity/dispatch_lanes.json");

fn provenance(actor: &Value, causal: &Value) -> DecisionProvenance {
    DecisionProvenance {
        github_actor: actor.get("type").and_then(Value::as_str) == Some("github"),
        human: actor.get("human").and_then(Value::as_bool) == Some(true),
        trusted: actor.get("trusted").and_then(Value::as_bool) == Some(true),
        factory_authored: actor.get("factoryAuthored").and_then(Value::as_bool) != Some(false),
        root_event: causal.as_array().is_some_and(Vec::is_empty),
    }
}

fn lane_name(lane: DecisionLane) -> &'static str {
    match lane {
        DecisionLane::Interactive => "interactive",
        DecisionLane::Automated => "automated",
        DecisionLane::Bookkeeping => "bookkeeping",
    }
}

#[test]
fn captured_original_lanes_match_contract_classification() -> Result<(), Box<dyn Error>> {
    let capture: Value = serde_json::from_str(CAPTURE)?;
    let cases = capture["cases"].as_array().ok_or("capture has no cases")?;
    if cases.is_empty() || capture["case_count"].as_u64() != Some(cases.len() as u64) {
        return Err("capture case_count must match a non-empty case list".into());
    }
    for (index, case) in cases.iter().enumerate() {
        let decision = &case["decision"];
        let decision_type = decision["type"].as_str().ok_or("decision has no type")?;
        let idle = decision["idleBehavior"].as_str();
        let actor = if case["actor"].is_null() {
            Value::Object(Map::new())
        } else {
            case["actor"].clone()
        };
        let got = decision_lane(
            decision_type,
            idle,
            &provenance(&actor, &case["causalChain"]),
        );
        let want = case["lane"].as_str().ok_or("case has no lane")?;
        if lane_name(got) != want {
            return Err(format!(
                "case {index}: decision {decision} actor {} causal {} classified {} but original is {want}",
                case["actor"],
                case["causalChain"],
                lane_name(got)
            )
            .into());
        }
    }
    Ok(())
}
