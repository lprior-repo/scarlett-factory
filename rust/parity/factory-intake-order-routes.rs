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
use super::factory_legacy_reroute_store;
use super::factory_sandbox_env_read::project_exists;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
type Reply = (StatusCode, Value);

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
        Ok((status, body)) => native_json(status, body, request.headers()),
        Err(error) => {
            eprintln!("Native intake order read error: {error}");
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
        Ok((status, body)) => native_json(status, body, request.headers()),
        Err(error) if matches!(operation, Reroute::Apply) => {
            write_error("reroute", error, request.headers())
        }
        Err(error) => {
            eprintln!("Native intake reroute preview error: {error}");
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
    let dry_run = split_pending(pool, LOCAL, project).await?;
    for item in &plan.moves {
        route_ids.insert(item.route.as_str());
        if !item.can_move(&boards) {
            continue;
        }
        let did_move = if dry_run {
            factory_legacy_reroute_store::move_card(pool, LOCAL, LOCAL, item, feed).await?
        } else {
            factory_intake_reroute_store::move_card(
                pool,
                LOCAL,
                project,
                LOCAL,
                item,
                keeps_review,
                feed,
            )
            .await?
        };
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
        eprintln!("Native intake reroute audit failed: {error}");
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
        Err(error) => write_error("order update", error, &parts.headers),
    }
}

fn write_error(operation: &str, error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native intake {operation} error: {error}");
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
        eprintln!("Native intake order audit failed: {error}");
    }
}

fn not_found() -> Value {
    json!({"error":"Project not found"})
}

pub(super) async fn split_pending(
    _pool: &PgPool,
    _org: &str,
    _project: &str,
) -> Result<bool, sqlx::Error> {
    Ok(std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run"))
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
mod tests {
    use super::*;
    use crate::fresh_schema::tests::Lab;
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::any;
    use sqlx::types::Json;
    use tower::ServiceExt;

    const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
    const ITEM: &str = "33333333-3333-4333-8333-333333333333";

    const LEGACY_WORK_ITEMS_DDL: &str = "CREATE TABLE IF NOT EXISTS work_items (
        id uuid NOT NULL PRIMARY KEY,
        org_id text NOT NULL,
        factory_project_id text NOT NULL,
        board text,
        external_source jsonb,
        source_key text,
        claim_key text,
        parent_work_item_id text,
        title text NOT NULL,
        description text,
        stages jsonb NOT NULL,
        stage_history jsonb NOT NULL,
        sessions jsonb NOT NULL,
        metadata jsonb,
        triage_type text,
        autonomy_armed_at timestamp with time zone,
        plans_preapproved_at timestamp with time zone,
        accepted_at timestamp with time zone,
        comment_count integer DEFAULT 0 NOT NULL,
        feed_activity_at timestamp with time zone,
        revision integer DEFAULT 1 NOT NULL,
        created_by text NOT NULL,
        created_at timestamp with time zone NOT NULL,
        updated_by text NOT NULL,
        updated_at timestamp with time zone NOT NULL
    )";

    fn storage(pool: PgPool) -> Result<ProjectReads, Box<dyn std::error::Error>> {
        let sandbox_key = crate::units::SandboxEnvKey::from_config(
            "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
        )
        .ok_or("synthetic sandbox key")?;
        let readiness_pool = pool.clone();
        Ok(ProjectReads {
            pool,
            split_window: crate::units::SplitWindow::default(),
            integrations: &[],
            session_repository_registered: false,
            version_control_configured: false,
            #[cfg(target_os = "linux")]
            session_workspace_map: None,
            sessions: std::sync::Arc::new(dev::session_runtime::test_registry()),
            native_features: false,
            mcp_configuration: None,
            github_configured: false,
            dispatch_enabled: false,
            sandbox_env_key: sandbox_key.clone(),
            cold_model_catalog: false,
            bm25_search: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: Default::default(),
            gitlab: None,
            github_webhook_secret: String::new(),
            github_app: None,
            github_token: None,
            gitlab_webhook_secret: String::new(),
            integrations_readiness: crate::units::IntegrationReadiness::new(
                readiness_pool,
                sandbox_key,
            ),
            run_slots: factory_dispatcher::slots::SlotsLedger::new(),
            dispatch_limits: mastra_contracts::factory_dispatch_policy::DispatchLimits::new(
                Some(8.0),
                Some(2.0),
            ),
            vector_store: None,
        })
    }

    async fn request_reroute(
        app: &Router,
        project: &str,
        method: Method,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/web/factory/projects/{project}/intake-routes/reroute"))
            .header("host", "127.0.0.1")
            .body(Body::empty())?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn seed(pool: &PgPool) -> Result<(), Box<dyn std::error::Error>> {
        sqlx::raw_sql(LEGACY_WORK_ITEMS_DDL).execute(pool).await?;
        sqlx::query(
            "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
             VALUES ($1::uuid, 'local', 'factory', 'Reroute Parity', now(), now()) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_board_definition_versions \
                (id, org_id, factory_project_id, version, updated_at, seeded_boards, applied_migrations) \
             VALUES (gen_random_uuid(), 'local', $1, gen_random_uuid()::text, now(), '[\"work\"]', \
                '[\"work-phase-runners-v1\",\"self-review-switch-v1\",\"auto-run-switch-v1\",\"work-phase-outcomes-v1\"]') \
             ON CONFLICT (org_id, factory_project_id) DO NOTHING",
        )
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_boards \
                (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at) \
             VALUES (gen_random_uuid(), 'local', $1, 'work', 'Work', 0, 1, 'factory', now(), 'factory', now()), \
                    (gen_random_uuid(), 'local', $1, 'review', 'Code Review', 1, 1, 'factory', now(), 'factory', now()) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_board_phases \
                (id, org_id, factory_project_id, board_key, phase_key, position, name, kind) \
             VALUES (gen_random_uuid(), 'local', $1, 'work', 'intake', 0, 'Intake', 'resting'), \
                    (gen_random_uuid(), 'local', $1, 'review', 'intake', 0, 'Intake', 'resting') \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_intake_route_locks \
                (id, org_id, factory_project_id, locked_at, seeded_defaults) \
             VALUES (gen_random_uuid(), 'local', $1, now(), \
                '[\"outside-authors\",\"outside-author-pull-requests\",\"pull-requests\",\"closed-completed\",\"closed-canceled\",\"reopened\",\"pull-request-merged\",\"pull-request-closed\",\"pull-request-closed-issue\",\"pull-request-updated\",\"pull-request-review-requested\",\"linked-pull-request\",\"everything-else\"]') \
             ON CONFLICT (org_id, factory_project_id) DO NOTHING",
        )
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_intake_routes \
                (id, org_id, factory_project_id, name, enabled, position, when_condition, board_key, phase_key, on_events, join_closed_issue, opened_files_pull_requests, outsider_pull_requests_gated, move_to_board_key, revision, created_by, created_at, updated_by, updated_at) \
             VALUES ('44444444-4444-4444-8444-444444444444', 'local', $1, 'Intake issues go to Review', TRUE, 0, NULL, 'review', 'intake', '[\"work_item.opened\"]', FALSE, TRUE, FALSE, NULL, 1, 'factory', now(), 'factory', now()) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO work_items \
                (id, org_id, factory_project_id, board, external_source, title, stages, stage_history, sessions, revision, created_by, created_at, updated_by, updated_at) \
             VALUES ($1::uuid, 'local', $2, 'work', \
                '{\"type\":\"issue\",\"integrationId\":\"github\",\"url\":\"https://github.com/acme/repo/issues/1\"}', \
                'Reroute me to review', '[\"intake\"]', '[]', '{}', 1, 'factory', now(), 'factory', now()) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(ITEM)
        .bind(PROJECT)
        .execute(pool)
        .await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL, SCARLETT_PARITY_DISPOSABLE_DB=yes and MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run for a fresh disposable database"]
    async fn legacy_dry_run_apply_moves_card_once_and_stays_idempotent()
    -> Result<(), Box<dyn std::error::Error>> {
        let Some(lab) = Lab::open("reroute_dry_run_apply").await? else {
            return Ok(());
        };
        let pool = &lab.pool;
        let outcome: Result<(), Box<dyn std::error::Error>> = async {
            seed(pool).await?;
            let app = Router::new()
                .route(
                    "/web/factory/projects/{id}/intake-routes/reroute",
                    any(reroute),
                )
                .layer(Extension(storage(pool.clone())?))
                .layer(Extension(Arc::new(Feed::default())));

            let first = request_reroute(&app, PROJECT, Method::POST).await?;
            assert_eq!(first, json!({"moved": 1, "skipped": 0}));

            let moved: (Option<String>, i32, Json<Vec<String>>) = sqlx::query_as(
                "SELECT board, revision, stages FROM work_items \
                 WHERE org_id = 'local' AND id = $1::uuid",
            )
            .bind(ITEM)
            .fetch_one(pool)
            .await?;
            assert_eq!(moved.0.as_deref(), Some("review"));
            assert_eq!(moved.1, 2);
            assert_eq!(moved.2.0, vec!["intake".to_owned()]);

            let versions: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM factory_board_versions \
                 WHERE org_id = 'local' AND factory_project_id = $1",
            )
            .bind(PROJECT)
            .fetch_one(pool)
            .await?;
            assert_eq!(versions, 1);

            let second = request_reroute(&app, PROJECT, Method::POST).await?;
            assert_eq!(second, json!({"moved": 0, "skipped": 0}));

            let preview = request_reroute(&app, PROJECT, Method::GET).await?;
            assert_eq!(preview, json!({"total": 0, "moves": []}));

            let final_revision: i32 = sqlx::query_scalar(
                "SELECT revision FROM work_items WHERE org_id = 'local' AND id = $1::uuid",
            )
            .bind(ITEM)
            .fetch_one(pool)
            .await?;
            assert_eq!(final_revision, 2);
            Ok(())
        }
        .await;
        outcome?;
        lab.finish().await
    }
}
