//! Local intake dry run: overlay an unsaved draft, then trace without filing anything.

use std::collections::{HashMap, HashSet};

use axum::extract::rejection::PathRejection;
use axum::extract::{Extension, Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use chrono::{SubsecRound, TimeDelta, Utc};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_intake_bootstrap::ensure;
use super::factory_intake_dry_sample::{self, Item};
use super::factory_intake_order_compare::{
    ArrivalBoard, ArrivalRule, ArrivalTarget, allows_arrival, landing_phase, order_for,
    placement_takes, places_new,
};
use super::factory_intake_order_routes::{OrderError, routes, split_pending};
use super::factory_intake_order_store::{forced_evaluator, read_order};
use super::factory_intake_registry::{RegisteredBoard, registry_snapshot};
use super::factory_intake_route_edit::{Refusal, read_body};
use super::factory_intake_route_edit_input::{Draft, DraftBoard, parse_draft};
use super::factory_intake_rules::{DEFAULT_ROUTE_EVENTS, project_not_found_body, target_problem};
use super::factory_sandbox_env_read::project_exists;
use super::{Original, ProjectReads, local_mutation_request, native_json, original};

const LOCAL: &str = "local";

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST
        || !matches!(original, Original::Disabled)
        || !storage.native_features
        || !local_mutation_request(&request)
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        return original::proxy(State(original), request).await;
    };
    let pool = &storage.pool;
    match project_exists(pool, LOCAL, &project).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                project_not_found_body(),
                request.headers(),
            );
        }
        Err(error) => return internal(error, request.headers()),
    }
    match split_pending(pool, LOCAL, &project).await {
        Ok(false) => {}
        Ok(true) => return original::proxy(State(original), request).await,
        Err(error) => return internal(error, request.headers()),
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let body = match read_body(body).await {
        Ok(body) => body,
        Err(error) => return error.response(headers),
    };
    let draft = match parse_draft(&body) {
        Ok(draft) => draft,
        Err(message) => return Refusal::invalid(message).response(headers),
    };
    match run(pool, &project, draft).await {
        Ok(Ok(body)) => native_json(StatusCode::OK, body, headers),
        Ok(Err(refused)) => native_json(StatusCode::UNPROCESSABLE_ENTITY, refused, headers),
        Err(error) => internal(error, headers),
    }
}

fn internal(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native intake dry run failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}

async fn run(
    pool: &PgPool,
    project: &str,
    draft: Draft<'_>,
) -> Result<Result<Value, Value>, OrderError> {
    let snapshot = registry_snapshot(pool, LOCAL, project).await?;
    let keeps_review = snapshot.keeps_review_placements();
    let (names, boards): (Vec<_>, Vec<_>) = snapshot
        .compile()
        .into_iter()
        .map(|RegisteredBoard { name, arrival }| (name, arrival))
        .unzip();
    let keys: Vec<_> = boards.iter().map(|board| board.id.clone()).collect();
    ensure(pool, LOCAL, project).await?;
    let since = (Utc::now() - TimeDelta::days(30)).trunc_subsecs(3);
    let (saved, order, items, filed) = tokio::try_join!(
        routes(pool, LOCAL, project),
        async { Ok(read_order(pool, LOCAL, project, &keys).await?) },
        async {
            Ok(
                factory_intake_dry_sample::sample(pool, LOCAL, project, &boards, keeps_review)
                    .await?,
            )
        },
        async { Ok(factory_intake_dry_sample::filed(pool, LOCAL, project, since).await?) },
    )?;
    let evaluator = forced_evaluator()
        .or(order.project_evaluator.as_deref())
        .unwrap_or("route-list");
    let mut stored_keys = order.board_keys;
    stored_keys.retain(|key| boards.iter().any(|board| &board.id == key));
    let is_draft = draft.boards.is_some() || draft.order.is_some();
    let baseline = Routing::new(&saved, &stored_keys, &boards, &names);
    if !is_draft {
        return Ok(Ok(project_report(
            &baseline, None, &items, &filed, evaluator,
        )));
    }
    let drafted = match apply_draft(&saved, &boards, draft) {
        Ok(drafted) => drafted,
        Err(error) => return Ok(Err(error)),
    };
    let active = Routing::new(
        drafted.routes.as_deref().unwrap_or(&saved),
        drafted.keys.as_deref().unwrap_or(&stored_keys),
        &boards,
        &names,
    );
    Ok(Ok(project_report(
        &active,
        Some(&baseline),
        &items,
        &filed,
        evaluator,
    )))
}

pub(super) struct DraftedRouting {
    pub(super) routes: Option<Vec<ArrivalRule>>,
    pub(super) keys: Option<Vec<String>>,
}

pub(super) fn apply_draft(
    saved: &[ArrivalRule],
    boards: &[ArrivalBoard],
    draft: Draft<'_>,
) -> Result<DraftedRouting, Value> {
    let registry: HashMap<_, _> = boards
        .iter()
        .map(|board| (board.id.as_str(), board))
        .collect();
    let routes = draft
        .boards
        .filter(|changes| !changes.is_empty())
        .map(|changes| overlay(saved, changes, &registry))
        .transpose()?;
    let keys = if let Some(keys) = draft.order {
        if keys.len() != boards.len() || keys.iter().any(|key| !registry.contains_key(key)) {
            return Err(refused(
                "intake_order_set_mismatch",
                "The intake order must list every board of the project exactly once; reload the boards and try again.",
            ));
        }
        Some(keys.into_iter().map(str::to_owned).collect())
    } else {
        None
    };
    Ok(DraftedRouting { routes, keys })
}

fn overlay(
    saved: &[ArrivalRule],
    changes: Vec<DraftBoard<'_>>,
    registry: &HashMap<&str, &ArrivalBoard>,
) -> Result<Vec<ArrivalRule>, Value> {
    let replaced: HashSet<_> = changes.iter().map(|board| board.key).collect();
    let saved_gated: HashSet<_> = saved
        .iter()
        .filter(|rule| rule.outsider_pull_requests_gated)
        .map(|rule| rule.id.as_str())
        .collect();
    let mut routes: Vec<_> = saved
        .iter()
        .filter(|route| !replaced.contains(route.target.board_key.as_str()))
        .cloned()
        .collect();
    for board in changes {
        if !registry.contains_key(board.key) {
            return Err(refused(
                "intake_board_not_found",
                format!("No board \"{}\" in this project.", board.key),
            ));
        }
        for (index, draft) in board.rules.into_iter().enumerate() {
            let on = draft.on.as_deref().unwrap_or(DEFAULT_ROUTE_EVENTS);
            if let Some((code, message)) =
                target_problem(|key| registry.get(key).copied(), draft.target, on, false)
            {
                return Err(refused(code, message));
            }
            let when = draft
                .when
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|error| refused("invalid_intake_route", error.to_string()))?;
            routes.push(ArrivalRule {
                id: draft
                    .id
                    .map_or_else(|| format!("draft:{}:{index}", board.key), str::to_owned),
                name: Some(draft.name.to_owned()),
                enabled: draft.enabled,
                when,
                on: on.iter().map(|event| (*event).to_owned()).collect(),
                pull_request_opened_moves_only: false,
                outsider_pull_requests_gated: draft.id.is_some_and(|id| saved_gated.contains(id)),
                target: ArrivalTarget {
                    board_key: board.key.to_owned(),
                    phase_key: draft.target.phase.map(str::to_owned),
                    join_closed_issue: draft.target.join,
                    move_to_board_key: draft.target.move_to.map(str::to_owned),
                },
            });
        }
    }
    let mut ids = HashSet::with_capacity(routes.len());
    if !routes.iter().all(|route| ids.insert(&route.id)) {
        return Err(refused(
            "intake_draft_rule_id_repeated",
            "Two rules share an id; give each drafted rule its own id, or none.",
        ));
    }
    Ok(routes)
}

fn refused(code: &str, message: impl AsRef<str>) -> Value {
    json!({"error":code,"message":message.as_ref()})
}

struct Routing<'a>(Vec<Board<'a>>);

struct Board<'a> {
    board: &'a ArrivalBoard,
    name: &'a str,
    rules: Vec<Rule<'a>>,
}

struct Rule<'a> {
    route: &'a ArrivalRule,
    phase: &'a str,
}

impl<'a> Routing<'a> {
    fn new(
        routes: &'a [ArrivalRule],
        order: &[String],
        boards: &'a [ArrivalBoard],
        names: &'a [String],
    ) -> Self {
        let mut lookup: HashMap<_, _> = boards
            .iter()
            .zip(names)
            .map(|(board, name)| {
                (
                    board.id.as_str(),
                    Board {
                        board,
                        name,
                        rules: Vec::new(),
                    },
                )
            })
            .collect();
        for route in routes
            .iter()
            .filter(|route| !route.target.join_closed_issue && places_new(route))
        {
            if let Some(board) = lookup.get_mut(route.target.board_key.as_str()) {
                board.rules.push(Rule {
                    route,
                    phase: landing_phase(board.board, route.target.phase_key.as_deref()),
                });
            }
        }
        Self(
            order_for(routes, order, boards)
                .into_iter()
                .filter_map(|key| lookup.remove(key))
                .collect(),
        )
    }

    fn matches<'b>(
        &'b self,
        facts: &'b Map<String, Value>,
    ) -> impl Iterator<Item = (usize, usize, Placement<'a>)> + 'b {
        self.0.iter().enumerate().flat_map(move |(board_i, board)| {
            board
                .rules
                .iter()
                .enumerate()
                .filter_map(move |(rule_i, rule)| {
                    (allows_arrival(rule.route, facts)
                        && placement_takes(board.board, rule.phase, facts))
                    .then_some((
                        board_i,
                        rule_i,
                        Placement {
                            board_key: &board.board.id,
                            route_id: &rule.route.id,
                            phase: rule.phase,
                        },
                    ))
                })
        })
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct Placement<'a> {
    board_key: &'a str,
    route_id: &'a str,
    phase: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoardResult<'a> {
    board_key: &'a str,
    name: &'a str,
    takes: Vec<&'a str>,
    lost_to: Vec<KeyGroup<'a>>,
    rules: Vec<RuleResult<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RuleResult<'a> {
    route_id: &'a str,
    name: Option<&'a str>,
    enabled: bool,
    takes: Vec<&'a str>,
    lost: Vec<KeyGroup<'a>>,
    filed: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KeyGroup<'a> {
    board_key: &'a str,
    keys: Vec<&'a str>,
}

fn record_loss<'a>(groups: &mut Vec<KeyGroup<'a>>, winner: &'a str, item: &'a str) {
    if let Some(group) = groups.iter_mut().find(|group| group.board_key == winner) {
        group.keys.push(item);
    } else {
        groups.push(KeyGroup {
            board_key: winner,
            keys: vec![item],
        });
    }
}

fn project_report(
    active: &Routing<'_>,
    baseline: Option<&Routing<'_>>,
    items: &[Item],
    filed: &HashMap<String, i64>,
    evaluator: &str,
) -> Value {
    let mut boards: Vec<_> = active
        .0
        .iter()
        .map(|board| BoardResult {
            board_key: &board.board.id,
            name: board.name,
            takes: Vec::new(),
            lost_to: Vec::new(),
            rules: board
                .rules
                .iter()
                .map(|rule| RuleResult {
                    route_id: &rule.route.id,
                    name: rule.route.name.as_deref(),
                    enabled: rule.route.enabled,
                    takes: Vec::new(),
                    lost: Vec::new(),
                    filed: filed.get(&rule.route.id).copied().unwrap_or(0),
                })
                .collect(),
        })
        .collect();
    let mut changed = 0;
    let mut not_routed = Vec::new();
    let decided: Vec<_> = items
        .iter()
        .map(|item| {
            let mut matches = active.matches(&item.facts);
            let winner = matches.next();
            let mut matched = Vec::new();
            if let Some((board_i, rule_i, placement)) = winner {
                matched.push(json!({"boardKey":placement.board_key,"routeId":placement.route_id}));
                if let Some(board) = boards.get_mut(board_i) {
                    board.takes.push(&item.key);
                    if let Some(rule) = board.rules.get_mut(rule_i) {
                        rule.takes.push(&item.key);
                    }
                }
                let mut last_board_loss = None;
                for (from_i, rule_i, loss) in matches {
                    matched.push(json!({"boardKey":loss.board_key,"routeId":loss.route_id}));
                    if let Some(board) = boards.get_mut(from_i) {
                        if from_i != board_i && last_board_loss != Some(from_i) {
                            record_loss(&mut board.lost_to, placement.board_key, &item.key);
                            last_board_loss = Some(from_i);
                        }
                        if let Some(rule) = board.rules.get_mut(rule_i) {
                            record_loss(&mut rule.lost, placement.board_key, &item.key);
                        }
                    }
                }
            } else {
                not_routed.push(&item.key);
            }
            let placement = winner.map(|(_, _, placement)| placement);
            let mut entry = json!({
                "key":item.key,"id":item.id,"kind":item.kind,"title":item.title,"url":item.url,
                "placement":placement,"matched":matched,
            });
            if let Some(baseline) = baseline {
                let before = baseline
                    .matches(&item.facts)
                    .next()
                    .map(|(_, _, placement)| placement);
                changed += usize::from(match (before, placement) {
                    (Some(before), Some(after)) => {
                        before.board_key != after.board_key || before.phase != after.phase
                    }
                    (None, None) => false,
                    _ => true,
                });
                entry["before"] = json!(before);
            }
            entry
        })
        .collect();
    let mut response = json!({"sampled":items.len(),"boards":boards,"notRouted":not_routed});
    if baseline.is_some() {
        response["changed"] = json!(changed);
    }
    response["items"] = json!(decided);
    response["evaluator"] = json!(evaluator);
    response["canEdit"] = json!(true);
    response
}
