use std::sync::LazyLock;

use sqlx::PgConnection;

use super::factory_decision_list::{
    DECISION_COLUMNS, DECISION_LIST_COLUMNS, Decision, ReadError, retry_phase_overtaken,
};

static LOCK_DECISION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {DECISION_LIST_COLUMNS} FROM factory_deferred_decisions d \
         LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id AND r.org_id=d.org_id \
           AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
           AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
         WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.id = $3::uuid FOR UPDATE OF d"
    )
});

static RETRY_DECISION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "UPDATE factory_deferred_decisions SET status = 'retry', attempts = 0, \
         delivery_generation = COALESCE(delivery_generation, 0) + 1, \
         available_at = date_trunc('milliseconds', statement_timestamp()), lease_owner = NULL, \
         lease_expires_at = NULL, last_error = NULL, failure_code = NULL, completed_at = NULL, \
         updated_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND status = 'failed' \
         RETURNING {DECISION_COLUMNS}"
    )
});

const DELETE_FAILURE_RECEIPTS: &str = "DELETE FROM factory_attention_receipts \
    WHERE org_id = $1 AND factory_project_id = $2 AND kind = 'automation-failed' \
    AND source_id = $3 AND occurrence = $4";
const RETRY_SIDECAR: &str = "UPDATE factory_gitlab_authoring_retries r SET status='retry', attempts=0, \
    delivery_generation=r.delivery_generation+1, available_at=date_trunc('milliseconds',statement_timestamp()), \
    lease_owner=NULL, lease_expires_at=NULL, last_error=NULL, failure_code=NULL, completed_at=NULL, \
    updated_at=date_trunc('milliseconds',statement_timestamp()) FROM factory_deferred_decisions d \
    WHERE r.decision_id=d.id AND r.org_id=d.org_id AND r.factory_project_id=d.factory_project_id \
      AND r.evaluation_id=d.evaluation_id AND r.work_item_id=d.work_item_id \
      AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
      AND d.org_id=$1 AND d.factory_project_id=$2 AND d.id=$3::uuid AND d.status='succeeded' \
      AND r.status='failed'";
static RELOAD_DECISION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {DECISION_LIST_COLUMNS} FROM factory_deferred_decisions d \
         LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id AND r.org_id=d.org_id \
           AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
           AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
         WHERE d.org_id=$1 AND d.factory_project_id=$2 AND d.id=$3::uuid"
    )
});

pub(super) enum RetryRefusal {
    NotRetryable,
    NeedsMigration,
}

pub(super) async fn retry(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    decision_id: &str,
) -> Result<Result<Decision, RetryRefusal>, ReadError> {
    let Some(current) = sqlx::query_as::<_, Decision>(&LOCK_DECISION)
        .bind(org)
        .bind(project)
        .bind(decision_id)
        .fetch_optional(&mut *connection)
        .await?
    else {
        return Ok(Err(RetryRefusal::NotRetryable));
    };
    if !current.retryable_failure() {
        return Ok(Err(RetryRefusal::NotRetryable));
    }
    match retry_phase_overtaken(connection, org, project, &current).await? {
        None => return Ok(Err(RetryRefusal::NeedsMigration)),
        Some(true) => return Ok(Err(RetryRefusal::NotRetryable)),
        Some(false) => {}
    }
    let updated = if current.status() == "failed" {
        let result = sqlx::query(RETRY_SIDECAR)
            .bind(org)
            .bind(project)
            .bind(decision_id)
            .execute(&mut *connection)
            .await?;
        if result.rows_affected() == 1 {
            sqlx::query_as::<_, Decision>(&RELOAD_DECISION)
                .bind(org)
                .bind(project)
                .bind(decision_id)
                .fetch_optional(&mut *connection)
                .await?
        } else {
            sqlx::query_as::<_, Decision>(&RETRY_DECISION)
                .bind(org)
                .bind(project)
                .bind(decision_id)
                .fetch_optional(&mut *connection)
                .await?
        }
    } else {
        sqlx::query_as::<_, Decision>(&RETRY_DECISION)
            .bind(org)
            .bind(project)
            .bind(decision_id)
            .fetch_optional(&mut *connection)
            .await?
    };
    let Some(updated) = updated else {
        return Ok(Err(RetryRefusal::NotRetryable));
    };
    sqlx::query(DELETE_FAILURE_RECEIPTS)
        .bind(org)
        .bind(project)
        .bind(decision_id)
        .bind(updated.failure_occurrence)
        .execute(&mut *connection)
        .await?;
    Ok(Ok(updated))
}
