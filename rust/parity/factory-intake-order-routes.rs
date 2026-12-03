//! Scarlett's local `GET /web/factory/projects/:id/intake-order` contract.

use std::collections::HashMap;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::factory_boards::current_rule_group;
use super::factory_intake_bootstrap::ensure;
use super::factory_intake_order_compare::{ArrivalRule, ArrivalTarget, compare};
use super::factory_intake_order_store::read_order;
use super::factory_intake_registry::{RegisteredBoard, registry};
use super::factory_intake_sample::{SampleError, sample};
use super::factory_metrics_storage::split_migration_pending;
use super::factory_sandbox_env_read::project_exists;
use super::{Original, ProjectReads, native_json, original, plain_loopback_request};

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
}

pub(super) async fn read(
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
    match get(&storage.pool, "local", &project).await {
        Ok(Some((status, body))) => native_json(status, body, request.headers()),
        Ok(None) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native intake order read error: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn get(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Option<(StatusCode, Value)>, OrderError> {
    if !project_exists(pool, org, project).await? {
        return Ok(Some((
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
        )));
    }
    // listShared is a split-table read. The original process still owns any in-flight legacy
    // card copying and its dry-run mode; do not silently compare against an incomplete sample.
    if std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
        || split_migration_pending(pool, org, project).await?
    {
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
    let forced = match std::env::var("FACTORY_INTAKE_EVALUATOR").as_deref() {
        Ok("route-list") => Some("route-list"),
        Ok("intake-order") => Some("intake-order"),
        _ => None,
    };
    let (evaluator, source) = if let Some(forced) = forced {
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
