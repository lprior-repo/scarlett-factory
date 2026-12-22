use serde::Serialize;
use serde_json::{Map, Value};

use scarlett_core::board_engine::card_facts::{CardFactsError, card_rule_facts};
use scarlett_core::board_engine::intake_routes::IntakeRoute;
use scarlett_core::board_engine::rule_eval::{
    FailedCondition, evaluate_rule_group, explain_rule_group,
};

use crate::boards::board::Board;
use crate::boards::intake_routing::{
    IntakeEvaluator, arrival_kind_failure, places_arrival, places_new_cards, route_name,
    source_kind,
};
use crate::boards::landing::{landing_phase, placement_takes_card};
use crate::boards::registry::{
    Registry, derive_intake_order, intake_target, reconcile_intake_order,
};

pub const INTAKE_ORDER_SAMPLE: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Resolution {
    Placed {
        board: String,
        phase: String,
        #[serde(rename = "routeId")]
        route_id: Option<String>,
    },
    NotRouted {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Winner {
    pub board_key: String,
    pub route_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RuleOutcome {
    Disabled,
    Skipped { reason: String },
    NoMatch { failed: Vec<FailedCondition> },
    PhaseRefuses,
    Lost { to: Winner },
    Took,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleTrace {
    pub route_id: String,
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(flatten)]
    pub outcome: RuleOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardTrace {
    pub board_key: String,
    pub name: String,
    pub rules: Vec<RuleTrace>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeTrace {
    pub resolution: Resolution,
    pub boards: Vec<BoardTrace>,
}

#[derive(Debug, Clone, Copy)]
pub struct IntakeQuery<'a> {
    pub routes: &'a [IntakeRoute],
    pub order: &'a [String],
    pub facts: &'a Map<String, Value>,
    pub registry: &'a Registry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub compared: usize,
    pub differing: usize,
    pub not_routed: usize,
}

fn route_list_placement(
    routes: &[IntakeRoute],
    facts: &Map<String, Value>,
    registry: &Registry,
) -> Option<Resolution> {
    routes.iter().find_map(|route| {
        if !route.enabled || route.target.join_closed_issue || !places_arrival(route, facts) {
            return None;
        }
        if !evaluate_rule_group(route.when.as_ref(), facts) {
            return None;
        }
        let board = registry.get(&route.target.board_key)?;
        let phase = landing_phase(board, route.target.phase_key.as_deref());
        if !placement_takes_card(board, phase, source_kind(facts), false) {
            return None;
        }
        Some(Resolution::Placed {
            board: board.id().to_owned(),
            phase: phase.to_owned(),
            route_id: Some(route.id.clone()),
        })
    })
}

fn resolve_by_route_list(
    routes: &[IntakeRoute],
    facts: &Map<String, Value>,
    registry: &Registry,
) -> Resolution {
    if let Some(placed) = route_list_placement(routes, facts, registry) {
        return placed;
    }
    match intake_target(registry) {
        Some(board) => Resolution::Placed {
            board: board.id().to_owned(),
            phase: board.initial_phase().to_owned(),
            route_id: None,
        },
        None => Resolution::NotRouted {
            reason: "The project has no board to take it.".to_owned(),
        },
    }
}

fn rule_outcome(
    route: &IntakeRoute,
    board: &Board,
    phase: &str,
    facts: &Map<String, Value>,
    winner: Option<&Winner>,
) -> RuleOutcome {
    if !route.enabled {
        return RuleOutcome::Disabled;
    }
    if let Some(failed) = arrival_kind_failure(route, facts) {
        return RuleOutcome::NoMatch {
            failed: vec![failed],
        };
    }
    let explained = explain_rule_group(route.when.as_ref(), facts);
    if !explained.matched {
        return RuleOutcome::NoMatch {
            failed: explained.failed,
        };
    }
    if !placement_takes_card(board, phase, source_kind(facts), false) {
        return RuleOutcome::PhaseRefuses;
    }
    match winner {
        Some(winner) => RuleOutcome::Lost { to: winner.clone() },
        None => RuleOutcome::Took,
    }
}

pub fn trace_intake_order(query: &IntakeQuery<'_>, full: bool) -> IntakeTrace {
    let (routes, facts, registry) = (query.routes, query.facts, query.registry);
    let mut boards = Vec::new();
    let mut resolution: Option<Resolution> = None;
    let mut winner: Option<Winner> = None;
    let board_keys = registry.keys();
    let stored = if query.order.is_empty() {
        derive_intake_order(routes, board_keys)
    } else {
        query.order.to_vec()
    };
    'boards: for board_key in reconcile_intake_order(&stored, board_keys, routes) {
        let Some(board) = registry.get(&board_key) else {
            continue;
        };
        let mut rules = Vec::new();
        for route in routes.iter().filter(|route| {
            route.target.board_key == board_key
                && !route.target.join_closed_issue
                && places_new_cards(route)
        }) {
            let phase = landing_phase(board, route.target.phase_key.as_deref());
            let outcome = rule_outcome(route, board, phase, facts, winner.as_ref());
            let took = outcome == RuleOutcome::Took;
            rules.push(RuleTrace {
                route_id: route.id.clone(),
                name: route_name(route),
                phase: Some(phase.to_owned()),
                outcome,
            });
            if !took {
                continue;
            }
            winner = Some(Winner {
                board_key: board.id().to_owned(),
                route_id: route.id.clone(),
            });
            resolution = Some(Resolution::Placed {
                board: board.id().to_owned(),
                phase: phase.to_owned(),
                route_id: Some(route.id.clone()),
            });
            if !full {
                boards.push(BoardTrace {
                    board_key: board.id().to_owned(),
                    name: board.name().to_owned(),
                    rules,
                });
                break 'boards;
            }
        }
        boards.push(BoardTrace {
            board_key: board.id().to_owned(),
            name: board.name().to_owned(),
            rules,
        });
    }
    let resolution = resolution.unwrap_or_else(|| {
        let checked: Vec<&str> = boards
            .iter()
            .map(|board: &BoardTrace| board.name.as_str())
            .collect();
        Resolution::NotRouted {
            reason: if checked.is_empty() {
                "The project has no board to take it.".to_owned()
            } else {
                format!(
                    "No board's intake rules match it (checked {}).",
                    checked.join(", ")
                )
            },
        }
    });
    IntakeTrace { resolution, boards }
}

pub fn resolve_intake(evaluator: IntakeEvaluator, query: &IntakeQuery<'_>) -> Resolution {
    match evaluator {
        IntakeEvaluator::IntakeOrder => trace_intake_order(query, false).resolution,
        IntakeEvaluator::RouteList => {
            resolve_by_route_list(query.routes, query.facts, query.registry)
        }
    }
}

fn placed_on(resolution: &Resolution) -> Option<&str> {
    match resolution {
        Resolution::Placed { board, .. } => Some(board.as_str()),
        Resolution::NotRouted { .. } => None,
    }
}

pub fn compare_intake_order(
    routes: &[IntakeRoute],
    order: &[String],
    registry: &Registry,
    cards: &[Value],
) -> Result<Comparison, CardFactsError> {
    let sample = &cards[..cards.len().min(INTAKE_ORDER_SAMPLE)];
    let mut differing = 0;
    let mut not_routed = 0;
    for card in sample {
        let facts = card_rule_facts(card)?;
        let query = IntakeQuery {
            routes,
            order,
            facts: &facts,
            registry,
        };
        let old = resolve_by_route_list(routes, &facts, registry);
        let next = resolve_intake(IntakeEvaluator::IntakeOrder, &query);
        if matches!(next, Resolution::NotRouted { .. }) {
            not_routed += 1;
        }
        if placed_on(&old) != placed_on(&next) {
            differing += 1;
        }
    }
    Ok(Comparison {
        compared: sample.len(),
        differing,
        not_routed,
    })
}
