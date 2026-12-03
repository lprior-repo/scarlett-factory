//! Dismiss a persisted proposal without starting or resuming an agent run.

use std::collections::HashMap;
use std::sync::LazyLock;

use axum::Extension;
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_attention_receipts::project_exists;
use super::factory_audit_write;
use super::factory_decision_list::{
    DECISION_COLUMNS, Decision, ReadError, stored_projection_ready, work_roles,
};
use super::factory_projects::is_uuid;
use super::{ProjectReads, local_mutation_request, native_json, native_raw_json};

const LOCAL: &str = "local";
static DISMISS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "UPDATE factory_deferred_decisions SET status = 'dismissed', \
         updated_at = date_trunc('milliseconds', statement_timestamp()), \
         completed_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND status = 'proposed' \
         RETURNING {DECISION_COLUMNS}"
    )
});

#[derive(Deserialize)]
pub(super) struct DecisionPath {
    id: String,
    decision_id: String,
}

enum Refusal {
    MissingProject,
    InvalidDecision,
    NotProposed,
    NeedsMigration,
}

type Settlement = Result<(Decision, Vec<u8>), Refusal>;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<DecisionPath>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST
        || !local_mutation_request(&request)
        || !matches!(original, Original::Disabled)
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(path)) = path else {
        return original::proxy(State(original), request).await;
    };
    let (status, body) = match dismiss(&storage.pool, &path).await {
        Ok(Err(Refusal::MissingProject)) => {
            (StatusCode::NOT_FOUND, json!({"error":"Project not found"}))
        }
        Ok(Err(Refusal::InvalidDecision)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"invalid_decision_id"}),
        ),
        Ok(Err(Refusal::NotProposed)) => (
            StatusCode::CONFLICT,
            json!({"error":"decision_not_proposed"}),
        ),
        Ok(Err(Refusal::NeedsMigration)) => return original::proxy(State(original), request).await,
        Ok(Ok((decision, body))) => {
            let target = match decision.work_item_id.as_deref() {
                Some(id) => json!({"type":"work_item","id":id}),
                None => json!({"type":"rule_decision","id":decision.id}),
            };
            if let Err(error) = factory_audit_write::record(
                &storage.pool,
                factory_audit_write::Event {
                    org: LOCAL,
                    actor: LOCAL,
                    project: &path.id,
                    action: "factory.run.dismissed",
                    targets: json!([target]),
                    metadata: decision.audit_metadata(),
                },
                request.headers(),
            )
            .await
            {
                eprintln!("Native decision dismissal audit failed: {error}");
            }
            return native_raw_json(StatusCode::OK, body, request.headers());
        }
        Err(error) => {
            // Never replay a mutation after an ambiguous commit result.
            eprintln!("Native decision dismissal failed: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
            )
        }
    };
    native_json(status, body, request.headers())
}

async fn dismiss(pool: &PgPool, path: &DecisionPath) -> Result<Settlement, ReadError> {
    if !is_uuid(&path.id) {
        return Ok(Err(Refusal::MissingProject));
    }
    let mut tx = pool.begin().await?;
    if !project_exists(&mut tx, LOCAL, &path.id).await? {
        return Ok(Err(Refusal::MissingProject));
    }
    if !is_uuid(&path.decision_id) {
        return Ok(Err(Refusal::InvalidDecision));
    }
    if !stored_projection_ready(&mut tx, LOCAL, &path.id).await? {
        return Ok(Err(Refusal::NeedsMigration));
    }
    let Some(decision) = sqlx::query_as::<_, Decision>(&DISMISS)
        .bind(LOCAL)
        .bind(&path.id)
        .bind(&path.decision_id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Err(Refusal::NotProposed));
    };
    sqlx::query(
        "DELETE FROM factory_attention_receipts WHERE org_id = $1 AND factory_project_id = $2 \
         AND kind = 'automation-proposed' AND source_id = $3 AND occurrence = 0",
    )
    .bind(LOCAL)
    .bind(&path.id)
    .bind(&path.decision_id)
    .execute(&mut *tx)
    .await?;
    let roles = if decision.needs_work_role() {
        work_roles(&mut tx, LOCAL, &path.id).await?
    } else {
        HashMap::new()
    };
    let body = decision.action_response(&roles)?;
    tx.commit().await?;
    Ok(Ok((decision, body)))
}
