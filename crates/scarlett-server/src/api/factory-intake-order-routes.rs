use std::collections::HashMap;
use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::factory_audit_write;
use super::factory_boards::current_rule_group;
use super::factory_feed_events::Feed;
use super::factory_intake_bootstrap::ensure;
use super::factory_intake_order_compare::{
    ArrivalRule, ArrivalTarget, compare, match_order, match_route_list, order_for,
};
use super::factory_intake_order_input::{OrderEdit, parse};
use super::factory_intake_order_store::{
    forced_evaluator, read_order, set_evaluator, set_order, uses_intake_order,
};
use super::factory_intake_registry::{RegisteredBoard, registry, registry_snapshot};
use super::factory_intake_reroute_store::{self, PlannedMove};
use super::factory_intake_sample::{SampleError, sample, untouched_cards};
use super::factory_sandbox_env_read::project_exists;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
type Reply = (StatusCode, Value);

fn order_response((status, body): Reply, headers: &HeaderMap) -> Response {
    native_json(status, body, headers)
}

#[derive(Debug, thiserror::Error)]
pub(super) enum OrderError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Registry(#[from] super::factory_intake_registry::RegistryError),
    #[error(transparent)]
    Sample(#[from] SampleError),
    #[error("cannot read a stored intake rule: {0}")]
    RuleShape(String),
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() == Method::PUT {
        return update(storage, path, request).await;
    }
    let Ok(Path(project)) = path else {
        return native_json(StatusCode::NOT_FOUND, not_found(), request.headers());
    };
    match get(&storage.pool, LOCAL, &project).await {
        Ok(reply) => order_response(reply, request.headers()),
        Err(error) => {
            tracing::error!("Native intake order read error: {error}");
            write_error("intake order read", error, request.headers())
        }
    }
}

#[derive(Clone, Copy)]
enum Reroute {
    Preview,
    Apply,
}

struct ReroutePlan {
    total: usize,
    groups: Vec<Value>,
    moves: Vec<PlannedMove>,
}

pub(super) async fn reroute(
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let operation = match *request.method() {
        Method::GET => Reroute::Preview,
        Method::POST => Reroute::Apply,
        _ => return native_json(StatusCode::NOT_FOUND, not_found(), request.headers()),
    };
    let Ok(Path(project)) = path else {
        return native_json(StatusCode::NOT_FOUND, not_found(), request.headers());
    };
    match reroute_inner(&storage.pool, &project, operation, &feed, request.headers()).await {
        Ok(reply) => order_response(reply, request.headers()),
        Err(error) if matches!(operation, Reroute::Apply) => {
            write_error("reroute", error, request.headers())
        }
        Err(error) => {
            tracing::error!("Native intake reroute preview error: {error}");
            write_error("reroute preview", error, request.headers())
        }
    }
}

async fn reroute_inner(
    pool: &PgPool,
    project: &str,
    operation: Reroute,
    feed: &Feed,
    headers: &HeaderMap,
) -> Result<Reply, OrderError> {
    if !project_exists(pool, LOCAL, project).await? {
        return Ok((StatusCode::NOT_FOUND, not_found()));
    }
    let plan = plan_reroute(pool, LOCAL, project, operation).await?;
    let body = match operation {
        Reroute::Preview => json!({"total":plan.total,"moves":plan.groups}),
        Reroute::Apply => apply_reroute(pool, project, plan, feed, headers).await?,
    };
    Ok((StatusCode::OK, body))
}

async fn apply_reroute(
    pool: &PgPool,
    project: &str,
    plan: ReroutePlan,
    feed: &Feed,
    headers: &HeaderMap,
) -> Result<Value, OrderError> {
    let snapshot = registry_snapshot(pool, LOCAL, project).await?;
    let keeps_review = snapshot.keeps_review_placements();
    let boards = snapshot.compile();
    let mut moved = 0;
    let mut route_ids = IndexSet::new();
    for item in &plan.moves {
        route_ids.insert(item.route.as_str());
        if !item.can_move(&boards) {
            continue;
        }
        let did_move = factory_intake_reroute_store::move_card(
            pool,
            LOCAL,
            project,
            LOCAL,
            item,
            keeps_review,
            feed,
        )
        .await?;
        if did_move {
            moved += 1;
        }
    }
    let skipped = plan.total - moved;
    let event = factory_audit_write::Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action: "factory.intake_route.rerouted",
        targets: json!(
            route_ids
                .into_iter()
                .map(|id| json!({"type":"intake_route","id":id}))
                .collect::<Vec<_>>()
        ),
        metadata: json!({"moved":moved,"skipped":skipped,"moves":plan.groups}),
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        tracing::error!("Native intake reroute audit failed: {error}");
    }
    Ok(json!({"moved":moved,"skipped":skipped}))
}

async fn update(
    storage: ProjectReads,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
        return native_json(StatusCode::NOT_FOUND, not_found(), request.headers());
    };
    let pool = &storage.pool;
    match project_exists(pool, LOCAL, &project).await {
        Ok(true) => {}
        Ok(false) => return native_json(StatusCode::NOT_FOUND, not_found(), request.headers()),
        Err(error) => return write_error("order update", error, request.headers()),
    }
    let (parts, body) = request.into_parts();
    let reply = |status, body| order_response((status, body), &parts.headers);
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
            let (status, body) = invalid_edit_response(message);
            return reply(status, body);
        }
    };
    match apply(pool, &project, edit, &parts.headers).await {
        Ok((status, body)) => reply(status, body),
        Err(error) => write_error("order update", error, &parts.headers),
    }
}

fn invalid_edit_response(message: String) -> Reply {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({"error":"invalid_request","message":message}),
    )
}

fn write_error(operation: &str, error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!("Native intake {operation} error: {error}");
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
    get(pool, LOCAL, project).await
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
        tracing::error!("Native intake order audit failed: {error}");
    }
}

fn not_found() -> Value {
    json!({"error":"Project not found"})
}

async fn plan_reroute(
    pool: &PgPool,
    org: &str,
    project: &str,
    operation: Reroute,
) -> Result<ReroutePlan, OrderError> {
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
    let mut moves = Vec::new();
    untouched_cards(pool, org, project, &boards, keeps_review, |card, facts| {
        let match_result = match order.as_deref() {
            Some(order) => match_order(&routes, order, &boards, &facts),
            None => match_route_list(&routes, &boards, &facts),
        };
        if let Some((route, target)) = match_result.filter(|(_, to)| to.id != card.current.id) {
            *counts.entry((&card.current.id, &target.id)).or_default() += 1;
            total += 1;
            if matches!(operation, Reroute::Apply) {
                moves.push(PlannedMove::new(card, target, &route.id)?);
            }
        }
        Ok(())
    })
    .await?;
    let groups = counts
        .into_iter()
        .map(|((from, to), count)| json!({"fromBoard":from,"toBoard":to,"count":count}))
        .collect();
    Ok(ReroutePlan {
        total,
        groups,
        moves,
    })
}

async fn get(pool: &PgPool, org: &str, project: &str) -> Result<Reply, OrderError> {
    if !project_exists(pool, org, project).await? {
        return Ok((StatusCode::NOT_FOUND, not_found()));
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
    Ok((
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
    ))
}

pub(super) async fn routes(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Vec<ArrivalRule>, OrderError> {
    let rows = sqlx::query(
        "SELECT id::text AS id, name, enabled, board_key, phase_key, join_closed_issue, \
            on_events, opened_files_pull_requests, when_condition, outsider_pull_requests_gated, move_to_board_key \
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
                id: row.try_get("id")?,
                name: row.try_get("name")?,
                enabled: row.try_get("enabled")?,
                pull_request_opened_moves_only: !opened_files
                    && on.iter().any(|e| e == "pull_request.opened"),
                outsider_pull_requests_gated: row
                    .try_get::<Option<bool>, _>("outsider_pull_requests_gated")?
                    != Some(false),
                on,
                when,
                target: ArrivalTarget {
                    board_key: row.try_get("board_key")?,
                    phase_key: row.try_get("phase_key")?,
                    join_closed_issue: row.try_get::<Option<bool>, _>("join_closed_issue")?
                        == Some(true),
                    move_to_board_key: row.try_get("move_to_board_key")?,
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod mounted_reroute {
    use std::error::Error;
    use std::time::Duration;

    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode};
    use replay_db_rs::{ReplayDb, ToolPaths};
    use serde_json::{Value, json};
    use tower::ServiceExt as _;

    const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
    const ITEM: &str = "33333333-3333-4333-8333-333333333333";

    async fn request_reroute(app: &Router, method: Method) -> Result<Value, Box<dyn Error>> {
        let request = Request::builder()
            .method(method)
            .uri(format!(
                "/web/factory/projects/{PROJECT}/intake-routes/reroute"
            ))
            .header("origin", "http://localhost")
            .header("host", "localhost")
            .body(Body::empty())?;
        let response =
            tokio::time::timeout(Duration::from_secs(5), app.clone().oneshot(request)).await??;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        Ok(serde_json::from_slice(&bytes)?)
    }

    #[tokio::test]
    async fn mounted_native_reroute_moves_older_seed_card_after_startup_split()
    -> Result<(), Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let mut storage =
            crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
                &db.url(),
            );
        storage.native_features = true;
        let pool = storage.pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::raw_sql(include_str!(
            "../../tests/fixtures/factory-intake-order-older-seed.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::query(
            "UPDATE work_items SET external_source = external_source || '{\"externalId\":\"1\"}'::jsonb \
             WHERE id = $1::uuid",
        )
        .bind(ITEM)
        .execute(&pool)
        .await?;
        assert_eq!(
            crate::units::complete_older_split(&pool, &storage.split_window).await?,
            1
        );
        let runtime =
            crate::units::DispatchRuntime::new(pool.clone(), tokio::sync::watch::channel(false).1);
        let app = crate::units::router(
            storage,
            Default::default(),
            Default::default(),
            crate::units::Original::Disabled,
            runtime,
        );

        let split_source: (String, String) = sqlx::query_as(
            "SELECT work_item_id, external_id FROM factory_work_item_sources \
             WHERE org_id = 'local' AND factory_project_id = $1",
        )
        .bind(PROJECT)
        .fetch_one(&pool)
        .await?;
        assert_eq!(split_source.1, "issue:1");
        let work_item_id = split_source.0;
        let initial: (Option<String>, i32, sqlx::types::Json<Vec<String>>) = sqlx::query_as(
            "SELECT board, revision, stages FROM factory_board_items \
             WHERE org_id = 'local' AND factory_project_id = $1 AND work_item_id = $2",
        )
        .bind(PROJECT)
        .bind(&work_item_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(initial.0.as_deref(), Some("work"));
        assert_eq!(initial.1, 1);
        assert_eq!(initial.2.0, ["intake"]);

        let preview = request_reroute(&app, Method::GET).await?;
        assert_eq!(
            preview,
            json!({"total":1,"moves":[{"fromBoard":"work","toBoard":"review","count":1}]})
        );
        let applied = request_reroute(&app, Method::POST).await?;
        assert_eq!(applied, json!({"moved":1,"skipped":0}));

        let moved: (Option<String>, i32, sqlx::types::Json<Vec<String>>) = sqlx::query_as(
            "SELECT board, revision, stages FROM factory_board_items \
             WHERE org_id = 'local' AND factory_project_id = $1 AND work_item_id = $2",
        )
        .bind(PROJECT)
        .bind(&work_item_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(moved.0.as_deref(), Some("review"));
        assert_eq!(moved.1, 2);
        assert_eq!(moved.2.0, ["intake"]);
        let older_data: (Option<String>, i32, sqlx::types::Json<Vec<String>>) =
            sqlx::query_as("SELECT board, revision, stages FROM work_items WHERE id = $1::uuid")
                .bind(ITEM)
                .fetch_one(&pool)
                .await?;
        assert_eq!(older_data.0.as_deref(), Some("work"));
        assert_eq!(older_data.1, 1);
        assert_eq!(older_data.2.0, ["intake"]);

        let applied_again = request_reroute(&app, Method::POST).await?;
        assert_eq!(applied_again, json!({"moved":0,"skipped":0}));
        let preview_again = request_reroute(&app, Method::GET).await?;
        assert_eq!(preview_again, json!({"total":0,"moves":[]}));
        let final_revision: i32 = sqlx::query_scalar(
            "SELECT revision FROM factory_board_items \
             WHERE org_id = 'local' AND factory_project_id = $1 AND work_item_id = $2",
        )
        .bind(PROJECT)
        .bind(&work_item_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(final_revision, 2);
        Ok(())
    }
}

#[cfg(test)]
mod intake_order_validation {
    use super::{invalid_edit_response, parse};
    use axum::http::StatusCode;
    use serde_json::json;

    #[test]
    fn invalid_edit_uses_contract_error_code() {
        let Err(message) = parse(&json!({})) else {
            panic!("empty intake-order edit should be rejected");
        };
        let (status, body) = invalid_edit_response(message);
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body,
            json!({
                "error":"invalid_request",
                "message":"Name the boardKeys, the evaluator, or both."
            })
        );
    }
}
