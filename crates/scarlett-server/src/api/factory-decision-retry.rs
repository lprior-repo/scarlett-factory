use std::sync::LazyLock;

use sqlx::PgConnection;

use super::factory_decision_actions::Refusal;
use super::factory_decision_list::{DECISION_COLUMNS, Decision, ReadError, retry_phase_overtaken};

static LOCK_DECISION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {DECISION_COLUMNS} FROM factory_deferred_decisions \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid FOR UPDATE"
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

pub(super) async fn retry(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    decision_id: &str,
    funding_policy_configured: bool,
) -> Result<Result<Decision, Refusal>, ReadError> {
    let Some(current) = sqlx::query_as::<_, Decision>(&LOCK_DECISION)
        .bind(org)
        .bind(project)
        .bind(decision_id)
        .fetch_optional(&mut *connection)
        .await?
    else {
        return Ok(Err(Refusal::NotApplicable));
    };
    if !current.retryable_failure() {
        return Ok(Err(Refusal::NotApplicable));
    }
    if !funding_policy_configured && current.requires_work_item_funding() {
        return Ok(Err(Refusal::SpendingPolicyRequired));
    }
    match retry_phase_overtaken(connection, org, project, &current).await? {
        None => return Ok(Err(Refusal::NeedsMigration)),
        Some(true) => return Ok(Err(Refusal::NotApplicable)),
        Some(false) => {}
    }
    let Some(updated) = sqlx::query_as::<_, Decision>(&RETRY_DECISION)
        .bind(org)
        .bind(project)
        .bind(decision_id)
        .fetch_optional(&mut *connection)
        .await?
    else {
        return Ok(Err(Refusal::NotApplicable));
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
