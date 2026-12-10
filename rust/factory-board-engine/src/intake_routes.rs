//! Intake route helpers (`@mastra/factory` factory-contract): which kinds of new card a route
//! files, and whether a board's intake list takes every new card that reaches it. Pure over the
//! route definition.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::Value;

use crate::board_events::{ArrivalKind, arrival_kinds};

/// A stored intake route, as the helpers read it.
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

/// Where a route files its cards.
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

/// A route's `when` group: an operator over its conditions.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RouteWhen {
    pub operator: String,
    pub conditions: Vec<RouteCondition>,
}

/// One condition of a route's `when`. A leaf that names a field and operator is `Field`; anything
/// else (a nested group, or a leaf missing a field or operator) is `Other`, which tests nothing the
/// helpers read.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum RouteCondition {
    Field(FieldCondition),
    Other(Value),
}

/// A leaf condition: `field operator value`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FieldCondition {
    pub field: String,
    pub operator: String,
    #[serde(default)]
    pub value: Value,
}

/// The kinds of new card a route takes whatever they are: every kind it handles when it has no
/// condition, or the one kind its condition names when that is all it tests (`source.kind equals
/// pull_request` on a pull request route, so as a card move it leaves issues' cards alone).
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

/// Whether a route files any kind of new card and is enabled, not joining closed issues.
pub fn places_arrivals(route: &IntakeRoute) -> bool {
    route.enabled
        && !arrival_kinds(&route.on, route.pull_request_opened_moves_only).is_empty()
        && !route.target.join_closed_issue
}

/// Whether the board's intake list takes every new card that reaches it: rules that test nothing
/// but the card's kind file both issues and pull requests, in one rule or two.
pub fn ends_in_catch_all(routes: &[IntakeRoute], board_key: &str) -> bool {
    let kinds: HashSet<ArrivalKind> = routes
        .iter()
        .filter(|route| route.target.board_key == board_key && places_arrivals(route))
        .flat_map(kinds_taken_whole)
        .collect();
    kinds.len() == 2
}
