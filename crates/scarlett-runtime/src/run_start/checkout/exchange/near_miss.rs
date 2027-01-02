use std::time::Duration;

use super::{Checkout, VerificationRequest};

pub(super) fn valid_clause(clause: &str) -> bool {
    (1..=64).contains(&clause.len())
        && clause
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

pub(super) async fn record(
    checkout: &Checkout,
    request: &VerificationRequest,
    clause: &str,
    deadline: tokio::time::Instant,
) -> Result<(), String> {
    if !valid_clause(clause) {
        return Err("The independent verifier returned an invalid holdout clause".into());
    }
    let lease = checkout
        .publication_lease()
        .ok_or("Missing publication lease for holdout rejection")?;
    let result = sqlx::query_scalar::<_, bool>(
        "WITH current_lease AS (
            SELECT id, claim_generation, lease_owner FROM factory_pending_starts
            WHERE id = $5::uuid AND org_id = $6 AND factory_project_id = $7
              AND claim_generation = $8 AND lease_owner = $9
              AND status = 'leased' AND lease_expires_at > clock_timestamp()
            FOR UPDATE
         ), recorded AS (
         INSERT INTO factory_verification_rejections
           (id, category, code, message, task_id, generation, worker_id, tree, clause, created_at)
         SELECT $1::uuid, 'verification', 'holdout_failed', $2,
                id, claim_generation, lease_owner, $3, $4, clock_timestamp()
         FROM current_lease
         ON CONFLICT (task_id, generation, tree, clause) WHERE code = 'holdout_failed'
         DO NOTHING RETURNING id)
         SELECT EXISTS (SELECT 1 FROM current_lease)",
    )
    .bind(uuid::Uuid::parse_str(&request.request_id).map_err(|_| "Invalid verification request")?)
    .bind(crate::artifacts::rejection::RejectionCode::HoldoutFailed.safe_message())
    .bind(&request.tree)
    .bind(clause)
    .bind(uuid::Uuid::parse_str(&request.task_id).map_err(|_| "Invalid publication task")?)
    .bind(&checkout.mapping.org_id)
    .bind(&checkout.mapping.factory_project_id)
    .bind(i64::try_from(request.generation).map_err(|_| "Invalid publication generation")?)
    .bind(&request.worker_id)
    .fetch_one(&lease.pool);
    let deadline = deadline.min(tokio::time::Instant::now() + Duration::from_secs(2));
    match tokio::time::timeout_at(deadline, result).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err("The publication lease is no longer active".into()),
        _ => Err("Unable to record the independent verifier's holdout rejection".into()),
    }
}
