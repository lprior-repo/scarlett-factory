use serde_json::{Map, Value, json};

use super::factory_intake_order_compare::{
    ArrivalBoard, ArrivalRule, PhaseKind, failed_conditions, placement_takes_for_card, tests_field,
};

#[derive(Clone, Copy)]
pub(super) struct MoveCard<'a> {
    pub facts: &'a Map<String, Value>,
    pub board_key: &'a str,
    pub stage: Option<&'a str>,
    pub carries_pull_request: bool,
}

pub(super) fn plan(
    routes: &[ArrivalRule],
    boards: &[ArrivalBoard],
    card: MoveCard<'_>,
    event: &Value,
    fallback: Option<&str>,
) -> Value {
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
    let Some(board) = boards.iter().find(|board| board.id == card.board_key) else {
        return result(
            "ignored",
            Value::Null,
            Value::Null,
            Some("The card's board isn't installed."),
            vec![],
        );
    };
    let finished =
        card.stage.and_then(|stage| board.phase_kinds.get(stage)) == Some(&PhaseKind::Terminal);
    if !event_moves_card(event_type, finished) {
        return result(
            "ignored",
            Value::Null,
            Value::Null,
            Some(if finished {
                "A finished card doesn't move on this event."
            } else {
                "Only a finished card moves on this event."
            }),
            vec![],
        );
    }
    if !routes.iter().any(|route| {
        route.target.board_key == board.id && route.on.iter().any(|name| name == event_type)
    }) {
        return result(
            "rule_default",
            Value::Null,
            fallback.map_or(Value::Null, |value| json!(value)),
            None,
            vec![],
        );
    }
    let mut facts = card.facts.clone();
    if let Some(stage) = card.stage {
        facts.insert("card.phase".to_owned(), Value::String(stage.to_owned()));
    }
    let pull_request = event_type.starts_with("pull_request.");
    if pull_request {
        replace_optional(
            &mut facts,
            "pullRequest.trusted",
            event.get("pullRequestTrusted"),
        );
    }
    [
        ("event.type", event.get("type")),
        ("event.reason", event.get("reason")),
        (
            "event.labels.added",
            event.get("labels").and_then(|v| v.get("added")),
        ),
        (
            "event.labels.removed",
            event.get("labels").and_then(|v| v.get("removed")),
        ),
        (
            "event.assignees.added",
            event.get("assignees").and_then(|v| v.get("added")),
        ),
        (
            "event.assignees.removed",
            event.get("assignees").and_then(|v| v.get("removed")),
        ),
    ]
    .into_iter()
    .for_each(|(key, value)| replace_optional(&mut facts, key, value));
    if let Some(closed) = event.get("closedIssue").filter(|value| !value.is_null()) {
        facts.insert("pullRequest.closesIssue".to_owned(), Value::Bool(true));
        if let Some(phase) = closed.get("phase").filter(|phase| !phase.is_null()) {
            facts.insert("closedIssue.phase".to_owned(), phase.clone());
        }
        if let Some(has_pr) = closed.get("hasPullRequest") {
            facts.insert("closedIssue.hasPullRequest".to_owned(), has_pr.clone());
        }
    }
    let mut rules = Vec::new();
    let mut winner: Option<(String, String, String)> = None;
    routes
        .iter()
        .filter(|route| route.on.iter().any(|name| name == event_type) && route.target.board_key == board.id)
        .for_each(|route| {
            let mut row = Map::new();
            row.insert("routeId".to_owned(), Value::String(route.id.clone()));
            row.insert("name".to_owned(), route.name.clone().map_or(Value::Null, Value::String));
            if !route.enabled {
                row.insert("outcome".to_owned(), Value::String("disabled".to_owned()));
            } else if untrusted_linked_pr(event_type, event, card.facts)
                && route.outsider_pull_requests_gated
                && !tests_field(route.when.as_ref(), "pullRequest.trusted")
            {
                row.insert("outcome".to_owned(), Value::String("skipped".to_owned()));
                row.insert("reason".to_owned(), Value::String("the pull request's author is an outsider, and this older rule skips outside authors' pull requests".to_owned()));
            } else if let Some(failed) = failed_conditions(route.when.as_ref(), &facts) {
                row.insert("outcome".to_owned(), Value::String("no_match".to_owned()));
                row.insert("failed".to_owned(), Value::Array(failed));
            } else {
                let target_key = route
                    .target
                    .move_to_board_key
                    .as_deref()
                    .unwrap_or(&board.id);
                let target = boards.iter().find(|entry| entry.id == target_key);
                let requested_phase = route.target.phase_key.as_deref();
                let phase = requested_phase
                    .or_else(|| target.map(|entry| entry.initial_phase.as_str()))
                    .unwrap_or("");
                let skip = match target {
                    None => Some(format!("board \"{target_key}\" is not installed")),
                    Some(target) if !target.phase_kinds.contains_key(phase) => {
                        Some(format!("board \"{}\" has no phase \"{phase}\"", target.id))
                    }
                    Some(target)
                        if !placement_takes_for_card(
                            target,
                            phase,
                            &facts,
                            card.carries_pull_request,
                        ) =>
                    {
                        Some(format!(
                            "phase \"{phase}\" on board \"{}\" can't hold this card",
                            target.id
                        ))
                    }
                    Some(_) => None,
                };
                if let Some(reason) = skip {
                    row.insert("outcome".to_owned(), Value::String("skipped".to_owned()));
                    row.insert("reason".to_owned(), Value::String(reason));
                } else if let Some((winning_board, _, winning_route)) = winner.as_ref() {
                    row.insert("outcome".to_owned(), Value::String("lost".to_owned()));
                    row.insert(
                        "to".to_owned(),
                        json!({"boardKey": winning_board, "routeId": winning_route}),
                    );
                } else {
                    winner = Some((target_key.to_owned(), phase.to_owned(), route.id.clone()));
                    row.insert("outcome".to_owned(), Value::String("took".to_owned()));
                }
            }
            rules.push(Value::Object(row));
        });
    if let Some((to_board, phase, route_id)) = winner {
        let crosses_board = to_board != board.id;
        if !crosses_board && pull_request && fallback == Some(phase.as_str()) {
            return result(
                "rule_default",
                Value::Null,
                fallback.map_or(Value::Null, |v| json!(v)),
                None,
                rules,
            );
        }
        if !crosses_board && card.stage == Some(phase.as_str()) {
            return result("stays", Value::Null, Value::Null, None, rules);
        }
        return result(
            "moves",
            json!({"boardKey":to_board,"phase":phase,"routeId":route_id}),
            Value::Null,
            None,
            rules,
        );
    }
    if pull_request && fallback.is_some() {
        return result(
            "rule_default",
            Value::Null,
            fallback.map_or(Value::Null, |v| json!(v)),
            None,
            rules,
        );
    }
    result("stays", Value::Null, Value::Null, None, rules)
}

fn result(
    outcome: &str,
    to: Value,
    phase: Value,
    reason: Option<&str>,
    rules: Vec<Value>,
) -> Value {
    json!({"outcome":outcome,"to":to,"phase":phase,"reason":reason,"rules":rules})
}

fn replace_optional(facts: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        facts.insert(key.to_owned(), value.clone());
    } else {
        facts.remove(key);
    }
}

fn event_moves_card(event_type: &str, finished: bool) -> bool {
    match event_type {
        "work_item.reopened" => finished,
        "work_item.closed" | "pull_request.merged" | "pull_request.closed" => !finished,
        _ => true,
    }
}

fn untrusted_linked_pr(event_type: &str, event: &Value, card_facts: &Map<String, Value>) -> bool {
    card_facts.get("source.kind").and_then(Value::as_str) != Some("pull_request")
        && event_type.starts_with("pull_request.")
        && !matches!(event_type, "pull_request.merged" | "pull_request.closed")
        && event.get("pullRequestTrusted") != Some(&Value::Bool(true))
}
