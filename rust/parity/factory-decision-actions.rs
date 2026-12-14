use std::collections::HashMap;
use std::sync::LazyLock;

use axum::Extension;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use sqlx::{PgConnection, PgPool};

use super::factory_attention_receipts::project_exists;
use super::factory_audit_write;
use super::factory_decision_list::{
    DECISION_COLUMNS, DECISION_LIST_COLUMNS, Decision, ReadError, stored_projection_ready,
    work_roles,
};
use super::factory_decision_retry::{self, RetryRefusal};
use super::factory_projects::is_uuid;
use super::{ProjectReads, native_json, native_raw_json};

const LOCAL: &str = "local";
pub(super) static APPROVE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "UPDATE factory_deferred_decisions SET status = 'pending', attempts = 0, \
         available_at = date_trunc('milliseconds', statement_timestamp()), \
         approved_at = date_trunc('milliseconds', statement_timestamp()), approved_by = $1, \
         updated_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND status = 'proposed' \
         RETURNING {DECISION_COLUMNS}"
    )
});
static DISMISS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "UPDATE factory_deferred_decisions SET status = 'dismissed', \
         updated_at = date_trunc('milliseconds', statement_timestamp()), \
         completed_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND status = 'proposed' \
         RETURNING {DECISION_COLUMNS}"
    )
});

#[derive(Clone, Copy)]
pub(super) enum Action {
    Approve,
    Dismiss,
    Retry,
}

impl Action {
    fn audit_action(self) -> Option<&'static str> {
        match self {
            Self::Approve => Some("factory.run.approved"),
            Self::Dismiss => Some("factory.run.dismissed"),
            Self::Retry => None,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct DecisionPath {
    pub(super) id: String,
    pub(super) decision_id: String,
}

enum Refusal {
    MissingProject,
    InvalidDecision,
    NotApplicable,
    NeedsMigration,
}

type Settlement = Result<(Decision, Vec<u8>), Refusal>;

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(action): Extension<Action>,
    path: Result<Path<DecisionPath>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(path)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
            request.headers(),
        );
    };
    let (status, body) = match settle(&storage.pool, &path, action).await {
        Ok(Err(Refusal::MissingProject)) => {
            (StatusCode::NOT_FOUND, json!({"error":"Project not found"}))
        }
        Ok(Err(Refusal::InvalidDecision)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"invalid_decision_id"}),
        ),
        Ok(Err(Refusal::NotApplicable)) => {
            let code = match action {
                Action::Approve | Action::Dismiss => "decision_not_proposed",
                Action::Retry => "decision_not_retryable",
            };
            (StatusCode::CONFLICT, json!({"error": code}))
        }
        Ok(Err(Refusal::NeedsMigration)) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            );
        }
        Ok(Ok((decision, body))) => {
            if let Some(event) = action.audit_action() {
                record_consent(&storage.pool, &path.id, &decision, event, request.headers()).await;
            }
            return native_raw_json(StatusCode::OK, body, request.headers());
        }
        Err(error) => {
            eprintln!("Native decision action failed: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
            )
        }
    };
    native_json(status, body, request.headers())
}

async fn record_consent(
    pool: &PgPool,
    project: &str,
    decision: &Decision,
    action: &str,
    headers: &HeaderMap,
) {
    let target = match decision.work_item_id.as_deref() {
        Some(id) => json!({"type":"work_item","id":id}),
        None => json!({"type":"rule_decision","id":decision.id}),
    };
    if let Err(error) = factory_audit_write::record(
        pool,
        factory_audit_write::Event {
            org: LOCAL,
            actor: LOCAL,
            project,
            action,
            targets: json!([target]),
            metadata: decision.audit_metadata(),
        },
        headers,
    )
    .await
    {
        eprintln!("Native decision consent audit failed: {error}");
    }
}

async fn settle(
    pool: &PgPool,
    path: &DecisionPath,
    action: Action,
) -> Result<Settlement, ReadError> {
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
    let decision = match action {
        Action::Approve | Action::Dismiss => {
            if !stored_projection_ready(&mut tx, LOCAL, &path.id).await? {
                return Ok(Err(Refusal::NeedsMigration));
            }
            let statement = if matches!(action, Action::Approve) {
                &*APPROVE
            } else {
                &*DISMISS
            };
            let Some(decision) =
                settle_proposal(&mut tx, path, statement, matches!(action, Action::Approve))
                    .await?
            else {
                return Ok(Err(Refusal::NotApplicable));
            };
            if matches!(action, Action::Approve)
                && let Some(card_id) = decision.work_item_id.as_deref()
                && !arm_card(&mut tx, card_id, &decision).await?
            {
                tx.rollback().await?;
                return Ok(Err(Refusal::NeedsMigration));
            }
            decision
        }
        Action::Retry => {
            match factory_decision_retry::retry(&mut tx, LOCAL, &path.id, &path.decision_id).await?
            {
                Ok(decision) => decision,
                Err(RetryRefusal::NotRetryable) => return Ok(Err(Refusal::NotApplicable)),
                Err(RetryRefusal::NeedsMigration) => return Ok(Err(Refusal::NeedsMigration)),
            }
        }
    };
    let roles = if decision.needs_work_role() {
        work_roles(&mut tx, LOCAL, &path.id).await?
    } else {
        HashMap::new()
    };
    let body = decision.action_response(&roles)?;
    tx.commit().await?;
    Ok(Ok((decision, body)))
}

pub(super) async fn settle_proposal(
    connection: &mut PgConnection,
    path: &DecisionPath,
    statement: &str,
    approve: bool,
) -> Result<Option<Decision>, sqlx::Error> {
    let mut decision = sqlx::query_as::<_, Decision>(statement)
        .bind(LOCAL)
        .bind(&path.id)
        .bind(&path.decision_id)
        .fetch_optional(&mut *connection)
        .await?;
    if decision.is_none() {
        let approval_revision_is_current = if approve {
            matches!(
                sqlx::query_as::<_, (i32, i32)>(
                    "SELECT b.revision,r.tracking_revision FROM factory_deferred_decisions d \
                     JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id AND r.org_id=d.org_id \
                       AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
                       AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
                     JOIN factory_board_items b ON b.id=d.work_item_id::uuid AND b.org_id=d.org_id \
                       AND b.factory_project_id=d.factory_project_id \
                     WHERE d.org_id=$1 AND d.factory_project_id=$2 AND d.id=$3::uuid \
                       AND d.status='succeeded' AND r.status='proposed' FOR UPDATE OF b",
                )
                .bind(LOCAL)
                .bind(&path.id)
                .bind(&path.decision_id)
                .fetch_optional(&mut *connection)
                .await?,
                Some((board_revision, tracking_revision)) if board_revision == tracking_revision
            )
        } else {
            true
        };
        if !approval_revision_is_current {
            return Ok(None);
        }
        let updated = sqlx::query(
            "UPDATE factory_gitlab_authoring_retries r SET \
                status=CASE WHEN $4::bool THEN 'pending' ELSE 'dismissed' END, \
                attempts=CASE WHEN $4::bool THEN 0 ELSE r.attempts END, \
                available_at=CASE WHEN $4::bool THEN date_trunc('milliseconds',statement_timestamp()) ELSE r.available_at END, \
                approved_at=CASE WHEN $4::bool THEN date_trunc('milliseconds',statement_timestamp()) ELSE r.approved_at END, \
                approved_by=CASE WHEN $4::bool THEN $1 ELSE r.approved_by END, \
                lease_owner=NULL,lease_expires_at=NULL,completed_at=CASE WHEN $4::bool THEN NULL ELSE date_trunc('milliseconds',statement_timestamp()) END, \
                updated_at=date_trunc('milliseconds',statement_timestamp()) \
             FROM factory_deferred_decisions d WHERE r.decision_id=d.id AND r.org_id=d.org_id \
               AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
               AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
               AND d.org_id=$1 AND d.factory_project_id=$2 AND d.id=$3::uuid AND d.status='succeeded' \
               AND r.status='proposed' AND (NOT $4::bool OR EXISTS (SELECT FROM factory_board_items b \
                 WHERE b.org_id=d.org_id AND b.factory_project_id=d.factory_project_id \
                   AND b.id=d.work_item_id::uuid AND b.revision=r.tracking_revision))",
        )
        .bind(LOCAL)
        .bind(&path.id)
        .bind(&path.decision_id)
        .bind(approve)
        .execute(&mut *connection)
        .await?;
        if updated.rows_affected() == 1 {
            let sql = format!(
                "SELECT {DECISION_LIST_COLUMNS} FROM factory_deferred_decisions d \
                 LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id AND r.org_id=d.org_id \
                   AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
                   AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
                 WHERE d.org_id=$1 AND d.factory_project_id=$2 AND d.id=$3::uuid"
            );
            decision = sqlx::query_as::<_, Decision>(&sql)
                .bind(LOCAL)
                .bind(&path.id)
                .bind(&path.decision_id)
                .fetch_optional(&mut *connection)
                .await?;
        }
    }
    if decision.is_some() {
        sqlx::query(
            "DELETE FROM factory_attention_receipts WHERE org_id = $1 AND factory_project_id = $2 \
             AND kind = 'automation-proposed' AND source_id = $3 AND occurrence = 0",
        )
        .bind(LOCAL)
        .bind(&path.id)
        .bind(&path.decision_id)
        .execute(connection)
        .await?;
    }
    Ok(decision)
}

pub(super) async fn arm_card(
    connection: &mut PgConnection,
    card_id: &str,
    decision: &Decision,
) -> Result<bool, sqlx::Error> {
    let card = sqlx::query_as::<_, (bool, bool, bool, i32)>(
        "SELECT b.autonomy_armed_at IS NOT NULL, w.id IS NOT NULL, \
         (b.board IS NOT NULL AND b.board <> 'review'), b.revision \
         FROM factory_board_items b LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
         WHERE b.org_id = $1 AND b.id = $2::uuid FOR UPDATE OF b",
    )
    .bind(LOCAL)
    .bind(card_id)
    .fetch_optional(&mut *connection)
    .await?;
    let Some((armed, has_work, persisted_board, revision)) = card else {
        return Ok(true);
    };
    if decision
        .gitlab_tracking_revision
        .is_some_and(|expected| expected != revision)
    {
        return Ok(false);
    }
    if !has_work {
        return Ok(false);
    }
    if !armed {
        if !persisted_board {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE factory_board_items SET autonomy_armed_at = $3, \
             changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
               date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
             WHERE org_id = $1 AND id = $2::uuid",
        )
        .bind(LOCAL)
        .bind(card_id)
        .bind(decision.updated_at)
        .execute(connection)
        .await?;
    }
    Ok(true)
}
