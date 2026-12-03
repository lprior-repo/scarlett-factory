//! Local, read-only intake test with arrival and recent card-event traces.
use axum::extract::rejection::PathRejection;
use axum::extract::{Extension, Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::factory_intake_bootstrap::ensure;
use super::factory_intake_dry_run::apply_draft;
use super::factory_intake_order_compare::{
    ArrivalBoard, ArrivalRule, arrival_kind_failure, failed_conditions, landing_phase, order_for,
    placement_takes, places_new,
};
use super::factory_intake_order_routes::{OrderError, routes, split_pending};
use super::factory_intake_order_store::{forced_evaluator, read_order};
use super::factory_intake_registry::{RegisteredBoard, registry_snapshot};
use super::factory_intake_route_edit::{Refusal, read_body};
use super::factory_intake_route_edit_input::{Test, parse_test};
use super::factory_intake_rules::project_not_found_body;
use super::factory_intake_test_history::{ReplayOutcome, events};
use super::factory_intake_test_item::{Catalog, Item, resolve};
use super::factory_intake_test_move::{MoveCard, plan};
use super::factory_sandbox_env_read::project_exists;
use super::{Original, ProjectReads, local_mutation_request, native_json, original};

const LOCAL: &str = "local";
type Reply = (StatusCode, Value);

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
    let query = match parse_test(&body) {
        Ok(query) => query,
        Err(message) => return Refusal::invalid(message).response(headers),
    };
    match run(&storage, &project, query).await {
        Ok((status, body)) => native_json(status, body, headers),
        Err(error) => internal(error, headers),
    }
}

fn internal(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native intake test failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}

async fn run(storage: &ProjectReads, project: &str, query: Test<'_>) -> Result<Reply, OrderError> {
    let pool = &storage.pool;
    let snapshot = registry_snapshot(pool, LOCAL, project).await?;
    let keeps_review = snapshot.keeps_review_placements();
    let (names, boards): (Vec<_>, Vec<_>) = snapshot
        .compile()
        .into_iter()
        .map(|RegisteredBoard { name, arrival }| (name, arrival))
        .unzip();
    let keys: Vec<_> = boards.iter().map(|board| board.id.clone()).collect();
    ensure(pool, LOCAL, project).await?;
    let (saved, order) = tokio::try_join!(routes(pool, LOCAL, project), async {
        Ok(read_order(pool, LOCAL, project, &keys).await?)
    })?;
    let drafted = match apply_draft(&saved, &boards, query.draft) {
        Ok(drafted) => drafted,
        Err(body) => return Ok((StatusCode::UNPROCESSABLE_ENTITY, body)),
    };
    let routes = drafted.routes.as_deref().unwrap_or(&saved);
    let mut stored_keys = order.board_keys;
    stored_keys.retain(|key| keys.contains(key));
    let active_keys = drafted.keys.as_deref().unwrap_or(&stored_keys);
    let item = match resolve(
        pool,
        LOCAL,
        project,
        Catalog {
            boards: &boards,
            keeps_review,
            integrations: storage.integrations,
        },
        query.item,
        query.event.is_some(),
    )
    .await?
    {
        Ok(item) => item,
        Err((status, code, message)) => {
            return Ok((status, json!({"error":code,"message":message})));
        }
    };
    let replay = if item.current.is_some() {
        events(pool, LOCAL, project, &item.id).await?
    } else {
        Vec::new()
    };
    let (placement, reason, trace) =
        trace_arrival(routes, active_keys, &boards, &names, &item.facts);
    let evaluator = forced_evaluator()
        .or(order.project_evaluator.as_deref())
        .unwrap_or("route-list");
    let (current, moves) = if let Some(current) = &item.current {
        let card = MoveCard {
            facts: &item.facts,
            board_key: &current.board,
            stage: current.phase.as_deref(),
            carries_pull_request: current.carries_pull_request,
        };
        let movements =
            |event: &Value, fallback: Option<&str>| plan(routes, &boards, card, event, fallback);
        let mut moves = Vec::with_capacity(replay.len() + usize::from(query.event.is_some()));
        if let Some(event) = query.event {
            let result = movements(&event, None);
            moves.push(MoveOutput {
                decision_id: None,
                at: None,
                event,
                result,
            });
        }
        for entry in replay {
            let result = match entry.outcome {
                ReplayOutcome::Plan => movements(&entry.event, entry.fallback.as_deref()),
                ReplayOutcome::Unknown => unplanned(
                    "unknown",
                    "Part of the burst it folds is older than the 200 decisions read, so where it lands isn't known.",
                ),
                ReplayOutcome::NetsOut => unplanned(
                    "ignored",
                    "Its labels and assignees end where they started, so it moves nothing.",
                ),
            };
            moves.push(MoveOutput {
                decision_id: Some(entry.decision_id),
                at: Some(entry.at),
                event: entry.event,
                result,
            });
        }
        (
            json!({"boardKey":current.board,"phase":current.phase,"routeId":current.route}),
            moves,
        )
    } else {
        (Value::Null, Vec::new())
    };
    let Item { id, title, url, .. } = item;
    Ok((
        StatusCode::OK,
        json!({
            "item":{"title":title,"url":url,"kind":if current.is_null() { "not_routed" } else { "card" },"id":id},
            "current":current,"moves":moves,"placement":placement,"reason":reason,"note":null,
            "boards":trace,"evaluator":evaluator,
        }),
    ))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MoveOutput {
    decision_id: Option<String>,
    at: Option<String>,
    event: Value,
    #[serde(flatten)]
    result: Value,
}

fn unplanned(outcome: &str, reason: &str) -> Value {
    json!({"outcome":outcome,"to":null,"phase":null,"reason":reason,"rules":[]})
}

fn trace_arrival(
    routes: &[ArrivalRule],
    keys: &[String],
    boards: &[ArrivalBoard],
    names: &[String],
    facts: &Map<String, Value>,
) -> (Value, Option<String>, Vec<Value>) {
    let order = order_for(routes, keys, boards);
    let mut traces = Vec::with_capacity(order.len());
    let mut checked = Vec::with_capacity(order.len());
    let mut placement = Value::Null;
    let mut winner: Option<(&str, &str)> = None;
    for key in order {
        let Some((board, name)) = boards.iter().zip(names).find(|(board, _)| board.id == key)
        else {
            continue;
        };
        checked.push(name.as_str());
        let mut rules = Vec::new();
        for route in routes.iter().filter(|route| {
            route.target.board_key == key && !route.target.join_closed_issue && places_new(route)
        }) {
            let phase = landing_phase(board, route.target.phase_key.as_deref());
            let (outcome, detail) = if !route.enabled {
                ("disabled", None)
            } else if let Some(failure) = arrival_kind_failure(route, facts) {
                ("no_match", Some(("failed", json!([failure]))))
            } else if let Some(failed) = failed_conditions(route.when.as_ref(), facts) {
                ("no_match", Some(("failed", json!(failed))))
            } else if !placement_takes(board, phase, facts) {
                ("phase_refuses", None)
            } else if let Some((board_key, route_id)) = winner {
                (
                    "lost",
                    Some(("to", json!({"boardKey":board_key,"routeId":route_id}))),
                )
            } else {
                winner = Some((key, &route.id));
                placement = json!({"boardKey":key,"routeId":route.id,"phase":phase});
                ("took", None)
            };
            let mut rule =
                json!({"routeId":route.id,"name":route.name,"phase":phase,"outcome":outcome});
            if let Some((field, value)) = detail {
                rule[field] = value;
            }
            rules.push(rule);
        }
        traces.push(json!({"boardKey":key,"name":name,"rules":rules}));
    }
    let reason = winner.is_none().then(|| {
        if checked.is_empty() {
            "The project has no board to take it.".into()
        } else {
            format!(
                "No board's intake rules match it (checked {}).",
                checked.join(", ")
            )
        }
    });
    (placement, reason, traces)
}
