//! Where a status event moves a card that is already on a board: the trace the tester shows, and
//! the plan the dispatcher files by. Port of `traceEventRoute`, `resolveEventRoute` and
//! `planEventMove` in `dist/boards/intake-routing.js`.

use serde::Serialize;
use serde_json::{Map, Value};

use factory_board_engine::board_events::{RouteEvent, event_moves_card, event_rule_facts};
use factory_board_engine::card_facts::{CardFactsError, card_rule_facts};
use factory_board_engine::event_routing::{
    is_pull_request_event, routes_handle_event, untrusted_linked_pull_request_event,
};
use factory_board_engine::factory_contract::has_pull_request;
use factory_board_engine::intake_routes::IntakeRoute;
use factory_board_engine::rule_eval::{FailedCondition, explain_rule_group, tests_field};

use crate::board::Board;
use crate::intake_order::Winner;
use crate::intake_routing::{route_name, source_kind};
use crate::landing::placement_takes_card;
use crate::registry::Registry;
use crate::semantics::board_for_work_item;

/// A status event with the facts the dispatcher reads alongside it: the pull request's trust, and
/// the issue it closes as it stands now.
#[derive(Debug, Clone, PartialEq)]
pub struct EventInput {
    pub event: RouteEvent,
    pub pull_request_trusted: Option<bool>,
    pub closed_issue: Option<ClosedIssue>,
}

/// The issue a pull request closes, as it stands now.
#[derive(Debug, Clone, PartialEq)]
pub struct ClosedIssue {
    pub phase: Option<String>,
    pub has_pull_request: bool,
}

/// What the trace walks: the card's board, the registry its targets resolve in, and the routes.
#[derive(Debug, Clone, Copy)]
pub struct EventRouting<'a> {
    pub routes: &'a [IntakeRoute],
    pub registry: &'a Registry,
    pub board: &'a Board,
    pub carries_pull_request: bool,
}

/// A matching rule whose target can't take the card, reported before a move is decided.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSkip {
    pub route_id: String,
    pub board_key: String,
    pub reason: String,
}

/// What a rule answered for one event.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum EventOutcome {
    Disabled,
    Skipped { reason: String },
    NoMatch { failed: Vec<FailedCondition> },
    Lost { to: Winner },
    Took,
}

/// One rule's answer in an event trace.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventRuleTrace {
    pub route_id: String,
    pub name: Option<String>,
    #[serde(flatten)]
    pub outcome: EventOutcome,
}

/// The move a rule chose: the board and phase the card lands in, and the rule that chose it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventMove {
    pub board: String,
    pub phase: String,
    pub route_id: String,
}

/// The move, if any, and every rule's answer that led there.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventTrace {
    #[serde(rename = "move", skip_serializing_if = "Option::is_none")]
    pub moved: Option<EventMove>,
    pub rules: Vec<EventRuleTrace>,
}

/// The stage the card's fallback (its pre-route stage) names, if the card has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    pub stage: Option<String>,
}

/// What the dispatcher does with a status event on a card.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum EventPlan {
    Ignored {
        reason: String,
        rules: Vec<EventRuleTrace>,
    },
    RuleDefault {
        phase: Option<String>,
        rules: Vec<EventRuleTrace>,
    },
    Stays {
        rules: Vec<EventRuleTrace>,
    },
    Moves {
        #[serde(rename = "move")]
        moved: EventMove,
        rules: Vec<EventRuleTrace>,
    },
}

fn event_rule(route: &IntakeRoute, outcome: EventOutcome) -> EventRuleTrace {
    EventRuleTrace {
        route_id: route.id.clone(),
        name: route_name(route),
        outcome,
    }
}

/// The target board and phase of a route, or why the target can't take the card. A route without
/// a phase lands on the target board's first phase.
fn landing<'a>(
    ctx: &EventRouting<'a>,
    route: &'a IntakeRoute,
    target_key: &str,
    facts: &Map<String, Value>,
) -> Result<(&'a Board, &'a str), String> {
    let target: &'a Board = if target_key == ctx.board.id() {
        ctx.board
    } else {
        ctx.registry
            .get(target_key)
            .ok_or_else(|| format!("board \"{target_key}\" is not installed"))?
    };
    let phase = route
        .target
        .phase_key
        .as_deref()
        .unwrap_or(target.initial_phase());
    if target.phase_kind(phase).is_none() {
        return Err(format!(
            "board \"{}\" has no phase \"{phase}\"",
            target.id()
        ));
    }
    if !placement_takes_card(target, phase, source_kind(facts), ctx.carries_pull_request) {
        return Err(format!(
            "phase \"{phase}\" on board \"{}\" can't hold this card",
            target.id()
        ));
    }
    Ok((target, phase))
}

/// Every rule on the card's board whose `on` names the event, top to bottom. The first enabled rule
/// whose condition matches and whose target can hold the card moves it; a rule whose target can't
/// is reported as skipped. `full` keeps asking after the winner, so the tester shows what it beat.
pub fn trace_event_route(
    ctx: &EventRouting<'_>,
    input: &EventInput,
    card_facts: &Map<String, Value>,
    full: bool,
    skipped: &mut Vec<EventSkip>,
) -> EventTrace {
    let kind = input.event.kind.as_str();
    let mut facts = card_facts.clone();
    let working_trusted = facts.remove("pullRequest.trusted");
    let trusted = if is_pull_request_event(kind) {
        input.pull_request_trusted.map(Value::Bool)
    } else {
        working_trusted
    };
    if let Some(trusted) = trusted {
        facts.insert("pullRequest.trusted".to_owned(), trusted);
    }
    facts.extend(event_rule_facts(&input.event));
    if let Some(closed) = &input.closed_issue {
        facts.insert("pullRequest.closesIssue".to_owned(), Value::Bool(true));
        if let Some(phase) = &closed.phase {
            facts.insert("closedIssue.phase".to_owned(), Value::String(phase.clone()));
        }
        facts.insert(
            "closedIssue.hasPullRequest".to_owned(),
            Value::Bool(closed.has_pull_request),
        );
    }
    let untrusted_linked = untrusted_linked_pull_request_event(
        kind,
        source_kind(card_facts),
        input.pull_request_trusted,
    );
    let mut rules = Vec::new();
    let mut moved: Option<EventMove> = None;
    for route in ctx.routes {
        if route.target.board_key != ctx.board.id() || !route.on.iter().any(|on| on == kind) {
            continue;
        }
        if !route.enabled {
            rules.push(event_rule(route, EventOutcome::Disabled));
            continue;
        }
        if untrusted_linked
            && route.outsider_pull_request_gated
            && !tests_field(route.when.as_ref(), "pullRequest.trusted")
        {
            rules.push(event_rule(
                route,
                EventOutcome::Skipped {
                    reason: "the pull request's author is an outsider, and this older rule skips outside authors' pull requests".to_owned(),
                },
            ));
            continue;
        }
        let explained = explain_rule_group(route.when.as_ref(), &facts);
        if !explained.matched {
            rules.push(event_rule(
                route,
                EventOutcome::NoMatch {
                    failed: explained.failed,
                },
            ));
            continue;
        }
        let target_key = route
            .target
            .move_to_board_key
            .as_deref()
            .unwrap_or(ctx.board.id());
        let (target, phase) = match landing(ctx, route, target_key, &facts) {
            Ok(landed) => landed,
            Err(reason) => {
                if moved.is_none() {
                    skipped.push(EventSkip {
                        route_id: route.id.clone(),
                        board_key: target_key.to_owned(),
                        reason: reason.clone(),
                    });
                }
                rules.push(event_rule(route, EventOutcome::Skipped { reason }));
                continue;
            }
        };
        if let Some(winner) = &moved {
            rules.push(event_rule(
                route,
                EventOutcome::Lost {
                    to: Winner {
                        board_key: winner.board.clone(),
                        route_id: winner.route_id.clone(),
                    },
                },
            ));
            continue;
        }
        moved = Some(EventMove {
            board: target.id().to_owned(),
            phase: phase.to_owned(),
            route_id: route.id.clone(),
        });
        rules.push(event_rule(route, EventOutcome::Took));
        if !full {
            break;
        }
    }
    EventTrace { moved, rules }
}

/// Where a status event moves an existing card, by [`trace_event_route`]; `None` leaves it where
/// it is.
pub fn resolve_event_route(
    ctx: &EventRouting<'_>,
    input: &EventInput,
    card_facts: &Map<String, Value>,
) -> Option<EventMove> {
    trace_event_route(ctx, input, card_facts, false, &mut Vec::new()).moved
}

/// The stage a work item sits in, when it sits in exactly one.
fn single_stage(item: &Value) -> Option<&str> {
    match item
        .get("stages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    {
        Some([stage]) => stage.as_str(),
        _ => None,
    }
}

/// Decides a status event on a card the way the dispatcher files it. The tester replays events
/// through it too. `skipped` collects the rules whose targets can't take the card.
pub fn plan_event_move(
    routes: &[IntakeRoute],
    input: &EventInput,
    item: &Value,
    registry: &Registry,
    fallback: Option<&Fallback>,
    full: bool,
    skipped: &mut Vec<EventSkip>,
) -> Result<EventPlan, CardFactsError> {
    let kind = input.event.kind.as_str();
    let Some(board) = registry.get(&board_for_work_item(item)) else {
        return Ok(EventPlan::Ignored {
            reason: "The card's board isn't installed.".to_owned(),
            rules: Vec::new(),
        });
    };
    let stage = single_stage(item);
    let finished = stage.is_some_and(|stage| board.is_terminal(stage));
    if !event_moves_card(kind, finished) {
        return Ok(EventPlan::Ignored {
            reason: if finished {
                "A finished card doesn't move on this event.".to_owned()
            } else {
                "Only a finished card moves on this event.".to_owned()
            },
            rules: Vec::new(),
        });
    }
    let rule_default = |rules| EventPlan::RuleDefault {
        phase: fallback.and_then(|fallback| fallback.stage.clone()),
        rules,
    };
    if !routes_handle_event(routes, kind, board.id()) {
        return Ok(rule_default(Vec::new()));
    }
    let mut facts = card_rule_facts(item)?;
    if let Some(stage) = stage {
        facts.insert("card.phase".to_owned(), Value::String(stage.to_owned()));
    }
    let ctx = EventRouting {
        routes,
        registry,
        board,
        carries_pull_request: has_pull_request(item),
    };
    let trace = trace_event_route(&ctx, input, &facts, full, skipped);
    let Some(moved) = trace.moved else {
        return Ok(if fallback.is_some() && is_pull_request_event(kind) {
            rule_default(trace.rules)
        } else {
            EventPlan::Stays { rules: trace.rules }
        });
    };
    let crosses_boards = moved.board != board.id();
    let fallback_phase = fallback.and_then(|fallback| fallback.stage.as_deref());
    if !crosses_boards
        && fallback.is_some()
        && is_pull_request_event(kind)
        && Some(moved.phase.as_str()) == fallback_phase
    {
        return Ok(rule_default(trace.rules));
    }
    if !crosses_boards && stage == Some(moved.phase.as_str()) {
        return Ok(EventPlan::Stays { rules: trace.rules });
    }
    Ok(EventPlan::Moves {
        moved,
        rules: trace.rules,
    })
}
