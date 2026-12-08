//! Where an arrival lands under each intake evaluator: the route-list (first matching route of the
//! whole list) and intake order (boards in order, each board's own rules top to bottom), and the
//! trace the dry run and tester show. Port of `dist/boards/intake-routing.js`.

use serde::Serialize;
use serde_json::{Map, Value};

use factory_board_engine::card_facts::{CardFactsError, card_rule_facts};
use factory_board_engine::intake_routes::IntakeRoute;
use factory_board_engine::rule_eval::{FailedCondition, evaluate_rule_group, explain_rule_group};

use crate::board::Board;
use crate::intake_routing::{
    IntakeEvaluator, arrival_kind_failure, places_arrival, places_new_cards, route_name,
    source_kind,
};
use crate::landing::{landing_phase, placement_takes_card};
use crate::registry::{Registry, derive_intake_order, intake_target, reconcile_intake_order};

/// How many of a project's newest cards [`compare_intake_order`] reads.
pub const INTAKE_ORDER_SAMPLE: usize = 200;

/// Where intake sends one arrival.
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

/// The rule that took the arrival, as the trace names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Winner {
    pub board_key: String,
    pub route_id: String,
}

/// What a rule answered for one arrival.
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

/// One rule's answer in a trace. Intake rules name their landing phase; event rules do not.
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

/// One board's rules in intake order, as the trace walked them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardTrace {
    pub board_key: String,
    pub name: String,
    pub rules: Vec<RuleTrace>,
}

/// The resolution with the board-by-board trace that produced it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeTrace {
    pub resolution: Resolution,
    pub boards: Vec<BoardTrace>,
}

/// What both evaluators read for one arrival.
#[derive(Debug, Clone, Copy)]
pub struct IntakeQuery<'a> {
    pub routes: &'a [IntakeRoute],
    pub order: &'a [String],
    pub facts: &'a Map<String, Value>,
    pub registry: &'a Registry,
}

/// How the route-list evaluator's dry run compares with intake order over a project's cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub compared: usize,
    pub differing: usize,
    pub not_routed: usize,
}

/// The first enabled placing route, in list order, whose condition matches the arrival and whose
/// target can take it. Join routes never place here.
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

/// The route-list evaluator: the first matching route, else the project's fallback board in its
/// initial phase, else Not routed. The only place intake still names a default board.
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

/// The verdict of one rule for the arrival, in the order the rule is checked: disabled, then the
/// arrival's kind, then its condition, then whether its phase takes the card, then whether an
/// earlier rule already took it.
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

/// Asks boards in intake order, and inside each board its own rules top to bottom: the first
/// enabled placing rule that matches and whose phase can take the card decides. Filing stops at
/// the winner; `full` keeps asking every rule after it, so the dry run shows which rules matched
/// but lost. Both read the same verdicts, so what they show is what filing does.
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

/// Where intake sends an arrival, by the evaluator that decides the project's arrivals.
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

/// Runs both evaluators over `cards` (newest first) as if each arrived now, so an admin sees what
/// switching to intake order changes before switching.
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
