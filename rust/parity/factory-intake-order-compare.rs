use serde::{Deserialize, Deserializer, de::Error};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const SAMPLE_LIMIT: usize = 200;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum GroupOperator {
    And,
    Or,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RuleGroup {
    pub operator: GroupOperator,
    pub conditions: Vec<RuleMember>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum RuleMember {
    Group(Box<RuleGroup>),
    Condition(RuleCondition),
}

#[derive(Debug, Clone)]
pub struct RuleCondition {
    // The original explanation spreads the condition, including key order, before adding actual.
    raw: Map<String, Value>,
    operator: RuleOperator,
}

impl<'de> Deserialize<'de> for RuleCondition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Map::<String, Value>::deserialize(deserializer)?;
        if !raw.get("field").is_some_and(Value::is_string) {
            return Err(D::Error::custom("expected a condition field string"));
        }
        let operator = raw
            .get("operator")
            .ok_or_else(|| D::Error::missing_field("operator"))?;
        let operator = RuleOperator::deserialize(operator).map_err(D::Error::custom)?;
        Ok(Self { raw, operator })
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleOperator {
    Exists,
    NotExists,
    Equals,
    NotEquals,
    Contains,
    NotContains,
    In,
    NotIn,
    GreaterThan,
    LessThan,
    GreaterThanOrEqual,
    LessThanOrEqual,
}
/// Normalized installed route; the caller owns route retrieval and API authorization.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrivalRule {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub on: Vec<String>,
    #[serde(default)]
    pub pull_request_opened_moves_only: bool,
    #[serde(default)]
    pub outsider_pull_requests_gated: bool,
    #[serde(default)]
    pub when: Option<RuleGroup>,
    pub target: ArrivalTarget,
}

/// The route target fields used by arrival placement, including existing-card-only moves.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrivalTarget {
    pub board_key: String,
    #[serde(default)]
    pub phase_key: Option<String>,
    #[serde(default)]
    pub join_closed_issue: bool,
    #[serde(default)]
    pub move_to_board_key: Option<String>,
}

/// Ordered registry entry projected from board phase and pull-request-flow semantics.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrivalBoard {
    pub id: String,
    pub initial_phase: String,
    pub phase_kinds: BTreeMap<String, PhaseKind>,
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub pull_request_review: Option<String>,
    /// The phase `boardPhaseOutcomes` calls completed; `None` when the board has no terminal phase.
    #[serde(skip)]
    pub completed_phase: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PhaseKind {
    Working,
    Resting,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub compared: usize,
    pub differing: usize,
    pub not_routed: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placement<'a> {
    Board(&'a str),
    NotRouted,
}

/// Compare the old route-list fallback with the newest 200 precomputed card-fact maps.
pub(super) fn compare(
    routes: &[ArrivalRule],
    order: &[String],
    boards: &[ArrivalBoard],
    cards: &[Map<String, Value>],
) -> Comparison {
    let sample = &cards[..cards.len().min(SAMPLE_LIMIT)];
    let order = order_for(routes, order, boards);
    let (differing, not_routed) = sample
        .iter()
        .map(|card| {
            let old = resolve_route_list(routes, boards, card);
            let new = resolve_order(routes, &order, boards, card);
            (
                usize::from(old != new),
                usize::from(new == Placement::NotRouted),
            )
        })
        .fold((0, 0), |(different, missing), (change, absent)| {
            (different + change, missing + absent)
        });
    Comparison {
        compared: sample.len(),
        differing,
        not_routed,
    }
}

fn resolve_route_list<'a>(
    routes: &'a [ArrivalRule],
    boards: &'a [ArrivalBoard],
    facts: &Map<String, Value>,
) -> Placement<'a> {
    if let Some((_, board)) = match_route_list(routes, boards, facts) {
        return Placement::Board(&board.id);
    }
    boards
        .iter()
        .find(|board| board.id == "work")
        .or_else(|| boards.first())
        .map_or(Placement::NotRouted, |board| Placement::Board(&board.id))
}

/// An explicit route-list match, without the default board used for new arrivals.
pub(super) fn match_route_list<'a>(
    routes: &'a [ArrivalRule],
    boards: &'a [ArrivalBoard],
    facts: &Map<String, Value>,
) -> Option<(&'a ArrivalRule, &'a ArrivalBoard)> {
    routes
        .iter()
        .filter(|route| allows_arrival(route, facts))
        .find_map(|route| {
            let board = boards
                .iter()
                .find(|board| board.id == route.target.board_key)?;
            takes_arrival(board, route, facts).then_some((route, board))
        })
}

fn resolve_order<'a>(
    routes: &'a [ArrivalRule],
    order: &[&str],
    boards: &'a [ArrivalBoard],
    facts: &Map<String, Value>,
) -> Placement<'a> {
    match_order(routes, order, boards, facts).map_or(Placement::NotRouted, |(_, board)| {
        Placement::Board(&board.id)
    })
}

pub(super) fn match_order<'a>(
    routes: &'a [ArrivalRule],
    order: &[&str],
    boards: &'a [ArrivalBoard],
    facts: &Map<String, Value>,
) -> Option<(&'a ArrivalRule, &'a ArrivalBoard)> {
    order
        .iter()
        .filter_map(|key| boards.iter().find(|board| board.id.as_str() == *key))
        .find_map(|board| {
            let route = routes.iter().find(|route| {
                route.target.board_key == board.id
                    && allows_arrival(route, facts)
                    && takes_arrival(board, route, facts)
            })?;
            Some((route, board))
        })
}

pub(super) fn order_for<'a>(
    routes: &'a [ArrivalRule],
    order: &[String],
    boards: &'a [ArrivalBoard],
) -> Vec<&'a str> {
    if order.is_empty() {
        derive_order(routes, boards)
    } else {
        reconcile_order(order, routes, boards)
    }
}

pub(super) fn no_match_reason(checked: &[&str]) -> String {
    if checked.is_empty() {
        "The project has no board to take it.".into()
    } else {
        format!(
            "No board's intake rules match it (checked {}).",
            checked.join(", ")
        )
    }
}

fn derive_order<'a>(routes: &'a [ArrivalRule], boards: &'a [ArrivalBoard]) -> Vec<&'a str> {
    let keys = routes
        .iter()
        .filter(|route| route.enabled && !route.target.join_closed_issue && places_new(route))
        .map(|route| route.target.board_key.as_str())
        .filter(|key| boards.iter().any(|board| board.id == *key))
        .fold(Vec::new(), |mut acc, key| {
            if !acc.contains(&key) {
                acc.push(key);
            }
            acc
        });
    boards
        .iter()
        .map(|board| board.id.as_str())
        .fold(keys, |mut acc, key| {
            if !acc.contains(&key) {
                acc.push(key);
            }
            acc
        })
}

fn reconcile_order<'a>(
    order: &[String],
    routes: &'a [ArrivalRule],
    boards: &'a [ArrivalBoard],
) -> Vec<&'a str> {
    let stored = order.iter().filter_map(|key| {
        boards
            .iter()
            .find(|board| board.id == *key)
            .map(|board| board.id.as_str())
    });
    let keys = stored.fold(Vec::new(), |mut acc, key| {
        if !acc.contains(&key) {
            acc.push(key);
        }
        acc
    });
    let missing = boards
        .iter()
        .map(|board| board.id.as_str())
        .filter(|key| !keys.contains(key))
        .collect::<Vec<_>>();
    missing.into_iter().fold(keys, |mut acc, key| {
        let insertion = acc
            .iter()
            .position(|current| board_has_catch_all(routes, current))
            .map_or(acc.len(), |index| index);
        acc.insert(insertion, key);
        acc
    })
}

fn board_has_catch_all(routes: &[ArrivalRule], board: &str) -> bool {
    let kinds = routes
        .iter()
        .filter(|route| {
            route.target.board_key == board
                && route.enabled
                && !route.target.join_closed_issue
                && places_new(route)
        })
        .flat_map(route_kinds_taken_whole)
        .collect::<Vec<_>>();
    kinds.contains(&"issue") && kinds.contains(&"pull_request")
}

fn route_kinds_taken_whole(route: &ArrivalRule) -> Vec<&'static str> {
    let Some(group) = route.when.as_ref() else {
        return arrival_kinds(route);
    };
    if !matches!(group.operator, GroupOperator::And) {
        return Vec::new();
    }
    let [RuleMember::Condition(condition)] = group.conditions.as_slice() else {
        return Vec::new();
    };
    if condition.raw["field"] != "source.kind"
        || !matches!(condition.operator, RuleOperator::Equals)
    {
        return Vec::new();
    }
    let Some(expected) = condition.raw.get("value").and_then(Value::as_str) else {
        return Vec::new();
    };
    arrival_kinds(route)
        .into_iter()
        .filter(|kind| *kind == expected)
        .collect()
}

pub(super) fn allows_arrival(route: &ArrivalRule, facts: &Map<String, Value>) -> bool {
    route.enabled
        && !route.target.join_closed_issue
        && places_arrival(route, arrival_kind(facts))
        && matches_group(route.when.as_ref(), facts)
}

fn takes_arrival(board: &ArrivalBoard, route: &ArrivalRule, facts: &Map<String, Value>) -> bool {
    placement_takes(
        board,
        landing_phase(board, route.target.phase_key.as_deref()),
        facts,
    )
}

pub(super) fn places_new(route: &ArrivalRule) -> bool {
    route
        .on
        .iter()
        .any(|event| event == "work_item.opened" || event == "work_item.created")
        || (route.on.iter().any(|event| event == "pull_request.opened")
            && !route.pull_request_opened_moves_only)
}

pub(super) fn arrival_kind_failure(
    route: &ArrivalRule,
    facts: &Map<String, Value>,
) -> Option<Value> {
    let kind = arrival_kind(facts);
    (!places_arrival(route, kind)).then(|| {
        let operator = if kind == "pull_request" { "not_equals" } else { "equals" };
        json!({"field":"source.kind","operator":operator,"value":"pull_request","actual":facts.get("source.kind")})
    })
}
fn places_arrival(route: &ArrivalRule, kind: &str) -> bool {
    match kind {
        "issue" => route
            .on
            .iter()
            .any(|event| event == "work_item.opened" || event == "work_item.created"),
        "pull_request" => route.on.iter().any(|event| {
            event == "work_item.created"
                || (event == "pull_request.opened" && !route.pull_request_opened_moves_only)
        }),
        _ => false,
    }
}

fn arrival_kinds(route: &ArrivalRule) -> Vec<&'static str> {
    [
        (
            route
                .on
                .iter()
                .any(|event| event == "work_item.opened" || event == "work_item.created"),
            "issue",
        ),
        (
            route.on.iter().any(|event| {
                event == "work_item.created"
                    || (event == "pull_request.opened" && !route.pull_request_opened_moves_only)
            }),
            "pull_request",
        ),
    ]
    .into_iter()
    .filter_map(|(condition, kind)| condition.then_some(kind))
    .collect()
}

fn arrival_kind(facts: &Map<String, Value>) -> &'static str {
    if facts.get("source.kind").and_then(Value::as_str) == Some("pull_request") {
        "pull_request"
    } else {
        "issue"
    }
}

pub(super) fn landing_phase<'a>(board: &'a ArrivalBoard, phase: Option<&'a str>) -> &'a str {
    phase
        .filter(|key| {
            board
                .phase_kinds
                .get(*key)
                .is_some_and(|kind| *kind != PhaseKind::Terminal)
        })
        .map_or(&board.initial_phase, |key| key)
}

pub(super) fn placement_takes(
    board: &ArrivalBoard,
    phase: &str,
    facts: &Map<String, Value>,
) -> bool {
    placement_takes_for_card(board, phase, facts, false)
}

pub(super) fn placement_takes_for_card(
    board: &ArrivalBoard,
    phase: &str,
    facts: &Map<String, Value>,
    carries_pull_request: bool,
) -> bool {
    let Some(review) = board.pull_request_review.as_deref() else {
        return true;
    };
    if facts.get("source.kind").and_then(Value::as_str) == Some("pull_request") {
        phase == review || board.phase_kinds.get(phase) != Some(&PhaseKind::Working)
    } else if board.build.is_none() {
        false
    } else {
        phase != review || carries_pull_request
    }
}

fn matches_group(group: Option<&RuleGroup>, facts: &Map<String, Value>) -> bool {
    let Some(group) = group else {
        return true;
    };
    match group.operator {
        GroupOperator::And => group
            .conditions
            .iter()
            .all(|member| matches_member(member, facts)),
        GroupOperator::Or => group
            .conditions
            .iter()
            .any(|member| matches_member(member, facts)),
    }
}

pub(super) fn tests_field(group: Option<&RuleGroup>, field: &str) -> bool {
    group.is_some_and(|group| {
        group.conditions.iter().any(|member| match member {
            RuleMember::Group(group) => tests_field(Some(group), field),
            RuleMember::Condition(condition) => condition.raw["field"] == field,
        })
    })
}

pub(super) fn failed_conditions(
    group: Option<&RuleGroup>,
    facts: &Map<String, Value>,
) -> Option<Vec<Value>> {
    let group = group.filter(|group| !matches_group(Some(group), facts))?;
    let mut failed = Vec::new();
    collect_failures(group, facts, &mut failed);
    Some(failed)
}

fn collect_failures(group: &RuleGroup, facts: &Map<String, Value>, failed: &mut Vec<Value>) {
    for member in &group.conditions {
        match member {
            RuleMember::Group(group) if !matches_group(Some(group), facts) => {
                collect_failures(group, facts, failed);
            }
            RuleMember::Condition(condition) if !matches_condition(condition, facts) => {
                let mut failure = condition.raw.clone();
                failure.insert("actual".into(), json!(condition_fact(condition, facts)));
                failed.push(Value::Object(failure));
            }
            _ => {}
        }
    }
}

fn matches_member(member: &RuleMember, facts: &Map<String, Value>) -> bool {
    match member {
        RuleMember::Group(group) => matches_group(Some(group), facts),
        RuleMember::Condition(condition) => matches_condition(condition, facts),
    }
}

fn condition_fact<'a>(
    condition: &RuleCondition,
    facts: &'a Map<String, Value>,
) -> Option<&'a Value> {
    let field = condition.raw["field"].as_str()?;
    facts.get(if field == "author.trusted" {
        "item.trusted"
    } else {
        field
    })
}

fn matches_condition(condition: &RuleCondition, facts: &Map<String, Value>) -> bool {
    let actual = condition_fact(condition, facts);
    let present = actual
        .is_some_and(|value| !value.is_null() && !value.as_array().is_some_and(Vec::is_empty));
    let expected = condition.raw.get("value");
    match condition.operator {
        RuleOperator::Exists => present,
        RuleOperator::NotExists => !present,
        RuleOperator::Equals => {
            present
                && actual
                    .zip(expected)
                    .is_some_and(|(a, e)| matches_value(a, e))
        }
        RuleOperator::NotEquals => {
            !present
                || actual
                    .zip(expected)
                    .is_none_or(|(a, e)| !matches_value(a, e))
        }
        RuleOperator::Contains => {
            present
                && actual
                    .zip(expected)
                    .is_some_and(|(a, e)| contains_value(a, e))
        }
        RuleOperator::NotContains => {
            !present
                || actual
                    .zip(expected)
                    .is_none_or(|(a, e)| !contains_value(a, e))
        }
        RuleOperator::In => {
            present
                && expected.and_then(Value::as_array).is_some_and(|values| {
                    values
                        .iter()
                        .any(|value| actual.is_some_and(|a| matches_value(a, value)))
                })
        }
        RuleOperator::NotIn => {
            !present
                || expected.and_then(Value::as_array).is_none_or(|values| {
                    values
                        .iter()
                        .all(|value| actual.is_none_or(|a| !matches_value(a, value)))
                })
        }
        RuleOperator::GreaterThan => compare_number(actual, expected, |a, b| a > b),
        RuleOperator::LessThan => compare_number(actual, expected, |a, b| a < b),
        RuleOperator::GreaterThanOrEqual => compare_number(actual, expected, |a, b| a >= b),
        RuleOperator::LessThanOrEqual => compare_number(actual, expected, |a, b| a <= b),
    }
}

fn matches_value(actual: &Value, expected: &Value) -> bool {
    actual.as_array().map_or_else(
        || equivalent(actual, expected),
        |values| values.iter().any(|value| equivalent(value, expected)),
    )
}

fn equivalent(left: &Value, right: &Value) -> bool {
    match (left.as_str(), right.as_str()) {
        (Some(a), Some(b)) => js_trim(a).to_lowercase() == js_trim(b).to_lowercase(),
        _ => left == right,
    }
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(|character: char| {
        matches!(character,
            '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}'
            | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}'
            | '\u{205f}' | '\u{3000}' | '\u{feff}'
        )
    })
}

fn contains_value(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Array(values), _) => values.iter().any(|value| equivalent(value, expected)),
        (Value::String(actual), Value::String(expected)) => {
            actual.to_lowercase().contains(&expected.to_lowercase())
        }
        _ => false,
    }
}

fn compare_number(
    actual: Option<&Value>,
    expected: Option<&Value>,
    compare: impl FnOnce(f64, f64) -> bool,
) -> bool {
    actual
        .and_then(Value::as_f64)
        .zip(expected.and_then(Value::as_f64))
        .is_some_and(|(left, right)| compare(left, right))
}
