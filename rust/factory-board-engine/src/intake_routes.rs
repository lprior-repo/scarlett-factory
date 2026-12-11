use std::collections::HashSet;

use serde::Deserialize;
use serde_json::Value;

use crate::board_events::{ArrivalKind, arrival_kinds};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeRoute {
    pub enabled: bool,
    pub on: Vec<String>,
    #[serde(default)]
    pub pull_request_opened_moves_only: bool,
    #[serde(default)]
    pub when: Option<RouteWhen>,
    pub target: RouteTarget,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteTarget {
    pub board_key: String,
    /// The phase a routed card lands in; unset lands it in the board's first phase.
    #[serde(default)]
    pub phase_key: Option<String>,
    #[serde(default)]
    pub join_closed_issue: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RouteWhen {
    pub operator: String,
    pub conditions: Vec<RouteCondition>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum RouteCondition {
    Field(FieldCondition),
    Other(Value),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FieldCondition {
    pub field: String,
    pub operator: String,
    #[serde(default)]
    pub value: Value,
}

pub fn kinds_taken_whole(route: &IntakeRoute) -> Vec<ArrivalKind> {
    let kinds = arrival_kinds(&route.on, route.pull_request_opened_moves_only);
    let Some(when) = &route.when else {
        return kinds;
    };
    if when.operator != "AND" {
        return Vec::new();
    }
    let [RouteCondition::Field(only)] = when.conditions.as_slice() else {
        return Vec::new();
    };
    if only.field != "source.kind" || only.operator != "equals" {
        return Vec::new();
    }
    kinds
        .into_iter()
        .filter(|kind| only.value.as_str() == Some(kind.as_str()))
        .collect()
}

pub fn places_arrivals(route: &IntakeRoute) -> bool {
    route.enabled
        && !arrival_kinds(&route.on, route.pull_request_opened_moves_only).is_empty()
        && !route.target.join_closed_issue
}

pub fn ends_in_catch_all(routes: &[IntakeRoute], board_key: &str) -> bool {
    let kinds: HashSet<ArrivalKind> = routes
        .iter()
        .filter(|route| route.target.board_key == board_key && places_arrivals(route))
        .flat_map(kinds_taken_whole)
        .collect();
    kinds.len() == 2
}
