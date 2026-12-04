//! Route Again refiles only when the project's current intake-order rules find a placement.

use axum::extract::rejection::PathRejection;
use axum::extract::{Extension, Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_intake_bootstrap::ensure;
use super::factory_intake_dry_sample::decision_facts;
use super::factory_intake_order_compare::{match_order, no_match_reason, order_for};
use super::factory_intake_order_routes::{OrderError, routes, split_pending};
use super::factory_intake_order_store::read_order;
use super::factory_intake_registry::{RegisteredBoard, registry_snapshot};
use super::factory_intake_rules::project_not_found_body;
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{Original, ProjectReads, local_mutation_request, native_json, original};

const LOCAL: &str = "local";
type Refusal = (StatusCode, Value);

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    // The registry and rule reads can initialize storage. In comparison mode leave the whole
    // operation to the original, which also owns successful filing and dispatcher wakeups.
    if request.method() != Method::POST
        || !matches!(original, Original::Disabled)
        || !storage.native_features
        || !local_mutation_request(&request)
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path((project, decision))) = path else {
        return original::proxy(State(original), request).await;
    };
    match check(&storage.pool, &project, &decision).await {
        Ok(Some((status, body))) => native_json(status, body, request.headers()),
        Ok(None) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native Route Again failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            )
        }
    }
}

async fn check(pool: &PgPool, project: &str, id: &str) -> Result<Option<Refusal>, OrderError> {
    if !project_exists(pool, LOCAL, project).await? {
        return Ok(Some((StatusCode::NOT_FOUND, project_not_found_body())));
    }
    let Some((arrival, resolved)) = pending_arrival(pool, project, id).await? else {
        return Ok(Some((
            StatusCode::NOT_FOUND,
            json!({"error":"intake_decision_not_found"}),
        )));
    };
    if resolved {
        return Ok(Some((
            StatusCode::CONFLICT,
            json!({"error":"intake_decision_resolved","message":"This item has been filed since."}),
        )));
    }
    refusal_for_arrival(pool, project, &arrival).await
}

async fn pending_arrival(
    pool: &PgPool,
    project: &str,
    id: &str,
) -> Result<Option<(Value, bool)>, sqlx::Error> {
    if !is_uuid(id) {
        return Ok(None);
    }
    // SQL NULL and falsey JSON arrivals both count as missing to the original route.
    sqlx::query_as(
        "SELECT arrival, resolved_at IS NOT NULL FROM factory_intake_decisions
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::text::uuid
           AND outcome = 'not_routed' AND arrival::jsonb NOT IN ('null', 'false', '0', '\"\"')",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(id)
    .fetch_optional(pool)
    .await
}

async fn refusal_for_arrival(
    pool: &PgPool,
    project: &str,
    arrival: &Value,
) -> Result<Option<Refusal>, OrderError> {
    if split_pending(pool, LOCAL, project).await? {
        return Ok(None);
    }
    let snapshot = registry_snapshot(pool, LOCAL, project).await?;
    let keeps_review = snapshot.keeps_review_placements();
    let (names, boards): (Vec<_>, Vec<_>) = snapshot
        .compile()
        .into_iter()
        .map(|RegisteredBoard { name, arrival }| (name, arrival))
        .unzip();
    let keys: Vec<_> = boards.iter().map(|board| board.id.clone()).collect();
    let ((rules, order), facts) = tokio::try_join!(
        async {
            ensure(pool, LOCAL, project).await?;
            tokio::try_join!(routes(pool, LOCAL, project), async {
                Ok(read_order(pool, LOCAL, project, &keys).await?)
            })
        },
        async { Ok(decision_facts(pool, LOCAL, project, arrival, &boards, keeps_review).await?) },
    )?;
    // Unlike fresh ingress, Route Again must never use the route-list fallback.
    let mut saved = order.board_keys;
    saved.retain(|key| keys.contains(key));
    let order = order_for(&rules, &saved, &boards);
    if match_order(&rules, &order, &boards, &facts).is_some() {
        return Ok(None);
    }
    let checked: Vec<_> = order
        .iter()
        .filter_map(|key| {
            boards
                .iter()
                .zip(&names)
                .find_map(|(board, name)| (board.id == *key).then_some(name.as_str()))
        })
        .collect();
    Ok(Some((
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({"error":"intake_not_routed","message":no_match_reason(&checked)}),
    )))
}
