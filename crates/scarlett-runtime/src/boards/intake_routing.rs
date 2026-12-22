use serde::Serialize;
use serde_json::{Map, Value};

use scarlett_core::board_engine::board_events::{ArrivalKind, arrival_kinds};
use scarlett_core::board_engine::card_facts::{CardFactsError, card_rule_facts};
use scarlett_core::board_engine::factory_contract::{
    external_source_for_work_item, has_pull_request,
};
use scarlett_core::board_engine::intake_routes::IntakeRoute;
use scarlett_core::board_engine::rule_eval::{Condition, FailedCondition};

use crate::boards::board::Board;
use crate::boards::phase::PhaseKind;
use crate::boards::registry::Registry;
use crate::boards::semantics::is_terminal_work_item;

pub const INTAKE_ROUTE_METADATA_KEY: &str = "intakeRouteId";
pub const ROUTE_AGAIN_KEY_PREFIX: &str = "intake-route-again:";
pub const INTAKE_EVALUATOR_ENV: &str = "FACTORY_INTAKE_EVALUATOR";

const SOURCE_KIND: &str = "source.kind";

pub fn route_name(route: &IntakeRoute) -> Option<String> {
    (!route.name.is_empty()).then(|| route.name.clone())
}

fn truthy_key(key: Option<&str>) -> Option<&str> {
    key.filter(|key| !key.is_empty())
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

fn unknown_board(key: &str) -> TargetProblem {
    TargetProblem {
        code: "unknown_board",
        message: format!("Board \"{key}\" is not installed in this project."),
    }
}

fn unknown_phase(board: &Board, phase: &str) -> TargetProblem {
    TargetProblem {
        code: "unknown_phase",
        message: format!("Board \"{}\" has no phase \"{phase}\".", board.id()),
    }
}

pub fn intake_target_problem(registry: &Registry, route: &IntakeRoute) -> Option<TargetProblem> {
    let target = &route.target;
    let Some(owner) = registry.get(&target.board_key) else {
        return Some(unknown_board(&target.board_key));
    };
    let move_to = truthy_key(target.move_to_board_key.as_deref());
    if move_to.is_some() && (target.join_closed_issue || places_new_cards(route)) {
        return Some(TargetProblem {
            code: "move_on_arrival",
            message: "Only a route moving existing cards on later events can send them to another board: its `on` must not name an arrival event (`work_item.opened`, `pull_request.opened` or `work_item.created`).".to_owned(),
        });
    }
    let board = match move_to {
        Some(key) => match registry.get(key) {
            Some(board) => board,
            None => return Some(unknown_board(key)),
        },
        None => owner,
    };
    if target.join_closed_issue
        && route
            .on
            .iter()
            .any(|event| event != "pull_request.opened" && event != "work_item.created")
    {
        return Some(TargetProblem {
            code: "join_on_event",
            message: "A route that joins a pull request to the card of the issue it closes handles only pull requests arriving: its `on` must be `pull_request.opened` alone.".to_owned(),
        });
    }
    let phase = truthy_key(target.phase_key.as_deref())?;
    let kind = board.phase_kind(phase);
    if target.join_closed_issue {
        if kind == Some(PhaseKind::Terminal) {
            return Some(TargetProblem {
                code: "terminal_phase",
                message: format!(
                    "Phase \"{phase}\" on board \"{}\" is terminal; a card a pull request joins can't move there.",
                    board.id()
                ),
            });
        }
        return kind.is_none().then(|| unknown_phase(board, phase));
    }
    let Some(kind) = kind else {
        return Some(unknown_phase(board, phase));
    };
    if !places_new_cards(route) || kind != PhaseKind::Terminal {
        return None;
    }
    Some(TargetProblem {
        code: "terminal_phase",
        message: format!(
            "Phase \"{phase}\" on board \"{}\" is terminal; new cards can't land there.",
            board.id()
        ),
    })
}

pub fn closed_issue_rule_facts(closed_issue: Option<&Value>) -> Map<String, Value> {
    let mut facts = Map::new();
    let Some(closed) = closed_issue else {
        facts.insert("pullRequest.closesIssue".to_owned(), Value::Bool(false));
        return facts;
    };
    facts.insert("pullRequest.closesIssue".to_owned(), Value::Bool(true));
    facts.insert("item.hasIssue".to_owned(), Value::Bool(true));
    if let Some([only]) = closed
        .get("stages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    {
        facts.insert("closedIssue.phase".to_owned(), only.clone());
    }
    facts.insert(
        "closedIssue.hasPullRequest".to_owned(),
        Value::Bool(has_pull_request(closed)),
    );
    facts
}

pub fn arrival_rule_facts(
    decision: &Value,
    closed_issue: Option<&Value>,
    project_id: &str,
    registry: &Registry,
) -> Result<Map<String, Value>, CardFactsError> {
    let source = decision
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let source_key = decision
        .get("sourceKey")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let url = decision.get("url").and_then(Value::as_str);
    let mut item = Map::new();
    if let Some(title) = decision.get("title") {
        item.insert("title".to_owned(), title.clone());
    }
    let metadata = decision
        .get("metadata")
        .filter(|metadata| !metadata.is_null())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    item.insert("metadata".to_owned(), metadata);
    item.insert(
        "externalSource".to_owned(),
        external_source_for_work_item(source, source_key, url),
    );
    let mut facts = card_rule_facts(&Value::Object(item))?;
    let closes_issue = decision
        .get("closesIssue")
        .is_some_and(|issue| !issue.is_null());
    if !closes_issue {
        return Ok(facts);
    }
    let open = closed_issue.filter(|closed| {
        closed.get("factoryProjectId").and_then(Value::as_str) == Some(project_id)
            && !is_terminal_work_item(registry.boards(), closed)
    });
    facts.extend(closed_issue_rule_facts(open));
    Ok(facts)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IntakeEvaluator {
    IntakeOrder,
    RouteList,
}

pub fn intake_evaluator_from(value: Option<&str>) -> Option<IntakeEvaluator> {
    match value {
        Some("intake-order") => Some(IntakeEvaluator::IntakeOrder),
        Some("route-list") => Some(IntakeEvaluator::RouteList),
        _ => None,
    }
}

pub fn project_intake_evaluator(
    forced: Option<IntakeEvaluator>,
    stored: Option<IntakeEvaluator>,
) -> IntakeEvaluator {
    forced.or(stored).unwrap_or(IntakeEvaluator::RouteList)
}
