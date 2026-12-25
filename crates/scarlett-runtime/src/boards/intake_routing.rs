use serde::Serialize;
use serde_json::{Map, Value};

use scarlett_core::board_engine::board_events::{ArrivalKind, arrival_kinds};
use scarlett_core::board_engine::intake_routes::IntakeRoute;
use scarlett_core::board_engine::rule_eval::{Condition, FailedCondition};


pub const INTAKE_ROUTE_METADATA_KEY: &str = "intakeRouteId";

const SOURCE_KIND: &str = "source.kind";

pub fn route_name(route: &IntakeRoute) -> Option<String> {
    (!route.name.is_empty()).then(|| route.name.clone())
}

pub fn source_kind(facts: &Map<String, Value>) -> Option<&str> {
    facts.get(SOURCE_KIND).and_then(Value::as_str)
}

pub fn places_new_cards(route: &IntakeRoute) -> bool {
    !arrival_kinds(&route.on, route.pull_request_opened_moves_only).is_empty()
}

pub fn arrival_kind(facts: &Map<String, Value>) -> ArrivalKind {
    if source_kind(facts) == Some("pull_request") {
        ArrivalKind::PullRequest
    } else {
        ArrivalKind::Issue
    }
}

pub fn places_arrival(route: &IntakeRoute, facts: &Map<String, Value>) -> bool {
    arrival_kinds(&route.on, route.pull_request_opened_moves_only).contains(&arrival_kind(facts))
}

pub fn arrival_kind_failure(
    route: &IntakeRoute,
    facts: &Map<String, Value>,
) -> Option<FailedCondition> {
    if places_arrival(route, facts) {
        return None;
    }
    let (operator, value) = match arrival_kind(facts) {
        ArrivalKind::PullRequest => ("not_equals", "pull_request"),
        ArrivalKind::Issue => ("equals", "pull_request"),
    };
    Some(FailedCondition {
        condition: Condition {
            field: SOURCE_KIND.to_owned(),
            operator: operator.to_owned(),
            value: Some(Value::from(value)),
        },
        actual: facts.get(SOURCE_KIND).cloned().unwrap_or(Value::Null),
    })
}

pub fn placed_by_intake_route(item: &Value) -> bool {
    item.get("metadata")
        .and_then(|metadata| metadata.get(INTAKE_ROUTE_METADATA_KEY))
        .is_some_and(Value::is_string)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetProblem {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IntakeEvaluator {
    IntakeOrder,
    RouteList,
}
