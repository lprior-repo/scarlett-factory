//! Scarlett's local Factory intake order and reroute preview.

use std::collections::HashMap;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use indexmap::IndexMap;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::factory_audit_write;
use super::factory_boards::current_rule_group;
use super::factory_intake_bootstrap::ensure;
use super::factory_intake_order_compare::{
    ArrivalRule, ArrivalTarget, compare, match_order, match_route_list, order_for,
};
use super::factory_intake_order_input::{OrderEdit, parse};
use super::factory_intake_order_store::{
    forced_evaluator, read_order, set_evaluator, set_order, uses_intake_order,
};
use super::factory_intake_registry::{RegisteredBoard, registry, registry_snapshot};
use super::factory_intake_sample::{SampleError, sample, untouched_cards};
use super::factory_metrics_storage::split_migration_pending;
use super::factory_sandbox_env_read::project_exists;
use super::{
    Original, ProjectReads, local_mutation_request, native_json, original, plain_loopback_request,
};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
type Reply = (StatusCode, Value);

#[derive(Debug, thiserror::Error)]
enum OrderError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Registry(#[from] super::factory_intake_registry::RegistryError),
    #[error(transparent)]
    Sample(#[from] SampleError),
    #[error("cannot read a stored intake rule: {0}")]
    RuleShape(String),
    #[error("intake order became unavailable after updating it")]
    Unavailable,
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() == Method::PUT {
        return update(original, storage, path, request).await;
    }
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        return original::proxy(State(original), request).await;
    };
    match get(&storage.pool, LOCAL, &project).await {
        Ok(Some((status, body))) => native_json(status, body, request.headers()),
        Ok(None) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native intake order read error: {error}");
            original::proxy(State(original), request).await
        }
    }
}

pub(super) async fn reroute(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        return original::proxy(State(original), request).await;
    };
    match preview(&storage.pool, LOCAL, &project).await {
        Ok(Some((status, body))) => native_json(status, body, request.headers()),
        Ok(None) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native intake reroute preview error: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn update(
    original: Original,
    storage: ProjectReads,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if !storage.native_features
        || !matches!(original, Original::Disabled)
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
        Ok(false) => return native_json(StatusCode::NOT_FOUND, not_found(), request.headers()),
        Err(error) => return write_error(error, request.headers()),
    }
    match split_pending(pool, LOCAL, &project).await {
        Ok(false) => {}
        Ok(true) => return original::proxy(State(original), request).await,
        Err(error) => return write_error(error, request.headers()),
    }
    let (parts, body) = request.into_parts();
    let reply = |status, body| native_json(status, body, &parts.headers);
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let Ok(value) = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) else {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_request","message":"Invalid JSON body."}),
        );
    };
    let edit = match parse(&value) {
        Ok(edit) => edit,
        Err(message) => {
            return reply(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"error":"invalid_intake_route","message":message}),
            );
        }
    };
    match apply(pool, &project, edit, &parts.headers).await {
        Ok((status, body)) => reply(status, body),
        Err(error) => write_error(error, &parts.headers),
    }
}

fn write_error(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native intake order update error: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}

async fn apply(
    pool: &PgPool,
    project: &str,
    edit: OrderEdit<'_>,
    headers: &HeaderMap,
) -> Result<Reply, OrderError> {
    let registered = registry(pool, LOCAL, project).await?;
    ensure(pool, LOCAL, project).await?;
    if let Some(keys) = edit.board_keys {
        let available: Vec<_> = registered
            .into_iter()
            .map(|board| board.arrival.id)
            .collect();
        let before = read_order(pool, LOCAL, project, &available).await?;
        if !set_order(pool, LOCAL, project, &keys, &available).await? {
            return Ok((
                StatusCode::CONFLICT,
                json!({
                    "error":"intake_order_set_mismatch",
                    "message":"The intake order must list every board of the project exactly once; reload the boards and try again.",
                }),
            ));
        }
        audit(
            pool,
            project,
            "factory.intake_order.updated",
            json!({"before":before.board_keys,"after":keys}),
            headers,
        )
        .await;
    }
    if let Some(evaluator) = edit.evaluator {
        let before = set_evaluator(pool, LOCAL, project, evaluator).await?;
        if before.as_deref() != Some(evaluator) {
            audit(
                pool,
                project,
                "factory.intake_order.evaluator_updated",
                json!({"before":before,"after":evaluator}),
                headers,
            )
            .await;
        }
    }
    get(pool, LOCAL, project)
        .await?
        .ok_or(OrderError::Unavailable)
}

async fn audit(pool: &PgPool, project: &str, action: &str, metadata: Value, headers: &HeaderMap) {
    let event = factory_audit_write::Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action,
        targets: json!([{"type":"factory_project","id":project}]),
        metadata,
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native intake order audit failed: {error}");
    }
}

fn not_found() -> Value {
    json!({"error":"Project not found"})
}

pub(super) async fn split_pending(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<bool, sqlx::Error> {
    Ok(
        std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
            || split_migration_pending(pool, org, project).await?,
    )
}

async fn preview(pool: &PgPool, org: &str, project: &str) -> Result<Option<Reply>, OrderError> {
    if !project_exists(pool, org, project).await? {
        return Ok(Some((StatusCode::NOT_FOUND, not_found())));
    }
    if split_pending(pool, org, project).await? {
        return Ok(None);
    }
    let snapshot = registry_snapshot(pool, org, project).await?;
    let keeps_review = snapshot.keeps_review_placements();
    let boards: Vec<_> = snapshot
        .compile()
        .into_iter()
        .map(|board| board.arrival)
        .collect();
    ensure(pool, org, project).await?;
    let routes = routes(pool, org, project).await?;
    let order = if uses_intake_order(pool, org, project).await? {
        let keys = boards
            .iter()
            .map(|board| board.id.clone())
            .collect::<Vec<_>>();
        let mut stored = read_order(pool, org, project, &keys).await?.board_keys;
        stored.retain(|key| keys.contains(key));
        Some(order_for(&routes, &stored, &boards))
    } else {
        None
    };
    let mut counts = IndexMap::<(&str, &str), usize>::new();
    let mut total = 0;
    untouched_cards(pool, org, project, &boards, keeps_review, |from, facts| {
        let destination = match order.as_deref() {
            Some(order) => match_order(&routes, order, &boards, &facts),
            None => match_route_list(&routes, &boards, &facts),
        };
        if let Some(to) = destination.filter(|to| *to != from) {
            *counts.entry((from, to)).or_default() += 1;
            total += 1;
        }
    })
    .await?;
    let moves = counts
        .into_iter()
        .map(|((from, to), count)| json!({"fromBoard":from,"toBoard":to,"count":count}))
        .collect::<Vec<_>>();
    Ok(Some((StatusCode::OK, json!({"total":total,"moves":moves}))))
}

async fn get(pool: &PgPool, org: &str, project: &str) -> Result<Option<Reply>, OrderError> {
    if !project_exists(pool, org, project).await? {
        return Ok(Some((StatusCode::NOT_FOUND, not_found())));
    }
    // listShared is a split-table read. The original process still owns any in-flight legacy
    // card copying and its dry-run mode; do not silently compare against an incomplete sample.
    if split_pending(pool, org, project).await? {
        return Ok(None);
    }
    let registry = registry(pool, org, project).await?;
    let board_keys: Vec<_> = registry
        .iter()
        .map(|board| board.arrival.id.clone())
        .collect();
    ensure(pool, org, project).await?;
    let (stored, routes, cards) = tokio::try_join!(
        async { Ok::<_, OrderError>(read_order(pool, org, project, &board_keys).await?) },
        routes(pool, org, project),
        async { Ok(sample(pool, org, project).await?) },
    )?;
    let (names, boards): (Vec<_>, Vec<_>) = registry
        .into_iter()
        .map(|RegisteredBoard { name, arrival }| (name, arrival))
        .unzip();
    let by_key: HashMap<&str, &str> = boards
        .iter()
        .zip(&names)
        .map(|(board, name)| (board.id.as_str(), name.as_str()))
        .collect();
    let mut order = stored.board_keys;
    order.retain(|key| by_key.contains_key(key.as_str()));
    for key in board_keys {
        if !order.contains(&key) {
            order.push(key);
        }
    }
    let board_names: Vec<_> = order
        .iter()
        .filter_map(|key| {
            by_key
                .get(key.as_str())
                .map(|name| json!({"boardKey":key,"name":name}))
        })
        .collect();
    let (evaluator, source) = if let Some(forced) = forced_evaluator() {
        (forced, "env")
    } else if let Some(project_evaluator) = stored.project_evaluator.as_deref() {
        (
            project_evaluator,
            if project_evaluator.is_empty() {
                "legacy"
            } else {
                "project"
            },
        )
    } else {
        ("route-list", "legacy")
    };
    Ok(Some((
        StatusCode::OK,
        json!({
            "boards": board_names,
            "origin": stored.origin,
            "evaluator": evaluator,
            "evaluatorSource": source,
            "projectEvaluator": stored.project_evaluator,
            "comparison": compare(&routes, &order, &boards, &cards),
            "canEdit": true,
        }),
    )))
}

async fn routes(pool: &PgPool, org: &str, project: &str) -> Result<Vec<ArrivalRule>, OrderError> {
    let rows = sqlx::query(
        "SELECT enabled, board_key, phase_key, join_closed_issue, \
            on_events, opened_files_pull_requests, when_condition \
        FROM factory_intake_routes WHERE org_id = $1 AND factory_project_id = $2 ORDER BY position",
    )
    .bind(org)
    .bind(project)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            let on = row
                .try_get::<Option<sqlx::types::Json<Vec<String>>>, _>("on_events")?
                .map_or_else(|| vec!["work_item.created".to_owned()], |events| events.0);
            let opened_files =
                row.try_get::<Option<bool>, _>("opened_files_pull_requests")? == Some(true);
            let raw_when: Option<Value> = row.try_get("when_condition")?;
            let when = raw_when
                .filter(|condition| !condition.is_null())
                .map(|when| {
                    let condition = current_rule_group(when).map_err(OrderError::RuleShape)?;
                    serde_json::from_value(condition)
                        .map_err(|error| OrderError::RuleShape(error.to_string()))
                })
                .transpose()?;
            Ok(ArrivalRule {
                enabled: row.try_get("enabled")?,
                pull_request_opened_moves_only: !opened_files
                    && on.iter().any(|e| e == "pull_request.opened"),
                on,
                when,
                target: ArrivalTarget {
                    board_key: row.try_get("board_key")?,
                    phase_key: row.try_get("phase_key")?,
                    join_closed_issue: row.try_get::<Option<bool>, _>("join_closed_issue")?
                        == Some(true),
                },
            })
        })
        .collect()
}
