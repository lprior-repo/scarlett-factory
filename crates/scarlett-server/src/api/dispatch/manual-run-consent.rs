use sqlx::{PgConnection, PgPool};

pub(super) async fn attach_prepared_revision(
    tx: &mut PgConnection,
    org: &str,
    project: &str,
    kickoff_key: &str,
    card_id: &str,
    previous: i64,
    prepared: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE factory_manual_run_consents c SET prepared_revision = $5 \
         FROM factory_deferred_decisions d WHERE d.org_id = $6 \
           AND d.factory_project_id = $1 AND d.work_item_id = $3 \
           AND c.org_id = d.org_id AND c.factory_project_id = d.factory_project_id \
           AND c.decision_id = d.id AND c.delivery_generation = COALESCE(d.delivery_generation, 0) \
           AND $2 = 'decision:' || d.id::text || ':' || c.delivery_generation::text \
           AND c.authorized_revision = $4 AND c.prepared_revision IS NULL AND c.consumed_at IS NULL",
    )
    .bind(project)
    .bind(kickoff_key)
    .bind(card_id)
    .bind(previous)
    .bind(prepared)
    .bind(org)
    .execute(tx)
    .await?;
    Ok(())
}

/// Fails as `consume` would, without spending the consent.
pub(super) async fn check(
    pool: &PgPool,
    attempt: &super::run_outcome::AttemptIdentity,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    claim(&mut tx, attempt).await?;
    tx.rollback().await
}

pub(super) async fn consume(
    pool: &PgPool,
    attempt: &super::run_outcome::AttemptIdentity,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    claim(&mut tx, attempt).await?;
    tx.commit().await
}

const CLAIM_SQL: &str = "WITH locked_board AS MATERIALIZED ( \
         SELECT b.id, c.decision_id, c.delivery_generation FROM factory_board_items b \
         JOIN factory_deferred_decisions d ON d.work_item_id = b.id::text \
           AND d.org_id = b.org_id AND d.factory_project_id = b.factory_project_id \
         JOIN factory_manual_run_consents c ON c.decision_id = d.id \
           AND c.org_id = d.org_id AND c.factory_project_id = d.factory_project_id \
           AND c.delivery_generation = COALESCE(d.delivery_generation, 0) \
         JOIN factory_pending_starts s ON s.id = $1::uuid \
           AND s.org_id = d.org_id AND s.factory_project_id = d.factory_project_id \
           AND s.kickoff_key = 'decision:' || d.id::text || ':' || c.delivery_generation::text \
         WHERE c.org_id = $2 AND c.factory_project_id = $3 AND c.consumed_at IS NULL \
           AND b.id = $4::text::uuid \
           AND b.revision = COALESCE(c.prepared_revision, c.authorized_revision) \
           AND b.autonomy_armed_at IS NOT NULL \
         FOR UPDATE OF b) \
         UPDATE factory_manual_run_consents c SET consumed_at = clock_timestamp(), \
         consumed_pending_start_id = s.id \
         FROM factory_deferred_decisions d JOIN factory_pending_starts s \
           ON s.id = $1::uuid AND s.org_id = d.org_id AND s.factory_project_id = d.factory_project_id \
           AND s.kickoff_key = 'decision:' || d.id::text || ':' || COALESCE(d.delivery_generation, 0)::text, \
           locked_board board \
         WHERE c.org_id = $2 AND c.factory_project_id = $3 AND c.decision_id = d.id \
           AND c.delivery_generation = COALESCE(d.delivery_generation, 0) AND c.consumed_at IS NULL \
           AND d.approved_by IS NOT NULL AND c.actor_id = d.approved_by \
           AND d.status IN ('pending', 'retry', 'leased') \
           AND d.work_item_id = $4::text \
           AND d.decision->>'type' IN ('invokeSkill', 'sendMessage') \
           AND board.id = $4::text::uuid AND board.decision_id = c.decision_id \
           AND board.delivery_generation = c.delivery_generation \
           AND s.status = 'leased' AND s.attempts = $5 \
           AND s.lease_owner = $6 AND s.claim_generation = $9 \
           AND s.lease_expires_at > clock_timestamp() \
           AND s.org_id = $2 AND s.factory_project_id = $3 \
           AND $7 = 'factory-kickoff:' || s.id::text || ':' || s.attempts::text \
           AND EXISTS (SELECT 1 FROM factory_open_runs r \
             JOIN factory_run_bindings b ON b.id::text = r.binding_id AND b.org_id = r.org_id \
               AND b.factory_project_id = r.factory_project_id AND b.work_item_id = r.work_item_id \
             WHERE r.kickoff_id = $7 AND r.binding_id = s.binding_id \
               AND r.org_id = s.org_id AND r.factory_project_id = s.factory_project_id \
               AND r.work_item_id = $4::text AND r.session_id = $10 AND r.thread_id = $11 \
               AND r.owner_id = s.lease_owner AND r.end_reason IS NULL \
               AND b.status = 'active' AND b.role = $12 AND b.session_id = $10 \
               AND b.thread_id = $11 AND b.resource_id = $13) \
           AND s.binding_id = $8 \
         RETURNING c.decision_id";

async fn claim(
    tx: &mut PgConnection,
    attempt: &super::run_outcome::AttemptIdentity,
) -> Result<(), sqlx::Error> {
    let claimed = sqlx::query(CLAIM_SQL)
        .bind(&attempt.pending_start_id)
        .bind(&attempt.org_id)
        .bind(&attempt.factory_project_id)
        .bind(&attempt.work_item_id)
        .bind(attempt.attempt_ordinal)
        .bind(&attempt.lease_owner)
        .bind(&attempt.run_id)
        .bind(&attempt.binding_id)
        .bind(attempt.claim_generation)
        .bind(&attempt.session_id)
        .bind(&attempt.thread_id)
        .bind(&attempt.role)
        .bind(&attempt.resource_id)
        .execute(tx)
        .await?;
    if claimed.rows_affected() != 1 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}
