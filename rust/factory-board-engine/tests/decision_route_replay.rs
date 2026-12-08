//! Replays `rust/parity/dispatcher-oracle/decision-route.mjs`, which executes the shipped `isUpdateEvent`,
//! against the update-event classification `decision_route` uses. Also pins the depth cap and the branch
//! selection of `executeDecision`'s switch as transcribed in `dist/rules/dispatcher.js`.

use std::error::Error;

use factory_board_engine::decision_route::{
    ChainLink, DecisionRoute, DecisionShape, MAX_CAUSAL_DEPTH, decision_route, extend_causal_chain,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/decision_route.jsonl");

#[test]
fn update_event_routing_matches_shipped_is_update_event() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let record: Value = serde_json::from_str(line)?;
        let event_type = record["eventType"].as_str().ok_or("eventType")?;
        let want_fold = record["isUpdateEvent"].as_bool().ok_or("isUpdateEvent")?;
        let route = decision_route(DecisionShape::RouteEvent { event_type });
        let expected = if want_fold {
            DecisionRoute::FoldUpdatesThenRoute
        } else {
            DecisionRoute::RouteEvent
        };
        assert_eq!(route, expected, "{record}");
        graded += 1;
    }
    assert_eq!(graded, 10);
    Ok(())
}

#[test]
fn transition_selects_event_routing_only_when_event_present() {
    assert_eq!(
        decision_route(DecisionShape::Transition {
            event_type: Some("issue.labeled")
        }),
        DecisionRoute::RouteTransitionEvent,
    );
    assert_eq!(
        decision_route(DecisionShape::Transition { event_type: None }),
        DecisionRoute::ApplyTransition,
    );
}

#[test]
fn types_without_a_switch_case_select_nothing() {
    assert_eq!(
        decision_route(DecisionShape::Unhandled),
        DecisionRoute::Unhandled
    );
    assert_eq!(
        decision_route(DecisionShape::UpsertLinkedWorkItem),
        DecisionRoute::UpsertLinkedItem,
    );
    assert_eq!(
        decision_route(DecisionShape::InvokeSkill),
        DecisionRoute::InvokeSkill
    );
}

fn chain_of(length: usize) -> Vec<ChainLink> {
    (0..length)
        .map(|index| ChainLink {
            ingress_id: format!("ingress-{index}"),
            decision_type: "routeEvent".to_owned(),
        })
        .collect()
}

#[test]
fn causal_chain_extends_up_to_the_depth_cap_and_refuses_beyond() -> TestResult {
    assert_eq!(MAX_CAUSAL_DEPTH, 8);
    let full = extend_causal_chain(&chain_of(MAX_CAUSAL_DEPTH - 1), "ingress-x", "transition")?;
    assert_eq!(full.len(), MAX_CAUSAL_DEPTH);
    assert_eq!(
        serde_json::to_value(full.last().ok_or("last")?)?,
        json!({"ingressId": "ingress-x", "decisionType": "transition"}),
    );
    assert!(extend_causal_chain(&chain_of(MAX_CAUSAL_DEPTH), "ingress-x", "transition").is_err());
    Ok(())
}
