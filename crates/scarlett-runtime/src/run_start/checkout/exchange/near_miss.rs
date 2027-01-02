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
    let request_id = uuid::Uuid::parse_str(&request.request_id).map_err(|_| "Invalid verification request")?;
    let task_id = uuid::Uuid::parse_str(&request.task_id).map_err(|_| "Invalid publication task")?;
    let generation = i64::try_from(request.generation).map_err(|_| "Invalid publication generation")?;
    let result = async {
    let mut tx = lease.pool.begin().await?;
    let (active, inserted) = sqlx::query_as::<_, (bool, bool)>(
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
         SELECT EXISTS (SELECT 1 FROM current_lease), EXISTS (SELECT 1 FROM recorded)",
    )
    .bind(request_id)
    .bind(crate::artifacts::rejection::RejectionCode::HoldoutFailed.safe_message())
    .bind(&request.tree)
    .bind(clause)
    .bind(task_id)
    .bind(&checkout.mapping.org_id)
    .bind(&checkout.mapping.factory_project_id)
    .bind(generation)
    .bind(&request.worker_id)
    .fetch_one(&mut *tx).await?;
    if active && inserted {
        let (parent, board) = sqlx::query_as::<_, (String, String)>("SELECT b.id::text, COALESCE(b.board,'work') FROM factory_pending_starts p JOIN factory_run_bindings r ON r.org_id=p.org_id AND r.factory_project_id=p.factory_project_id AND r.id::text=p.binding_id JOIN factory_board_items b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id AND b.id::text=r.work_item_id WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.id=$3::uuid")
            .bind(&checkout.mapping.org_id).bind(&checkout.mapping.factory_project_id).bind(task_id)
            .fetch_one(&mut *tx).await?;
        let initial: String = sqlx::query_scalar("SELECT phase_key FROM board_phases WHERE org_id=$1 AND factory_project_id=$2 AND board_key=$3 ORDER BY position LIMIT 1")
            .bind(&checkout.mapping.org_id).bind(&checkout.mapping.factory_project_id).bind(board).fetch_one(&mut *tx).await?;
        {
            let discovery = crate::pg::factory_review_verdict::ReviewDiscovery {
                kind: crate::pg::factory_review_verdict::DiscoveryKind::HoldoutFailure,
                title: format!("Verifier rejected clause {clause}"),
                evidence: format!("Independent holdout failed for clause {clause} at tree {}", request.tree),
            };
            crate::pg::factory_review_verdict::discoveries::file(&mut tx, &checkout.mapping.org_id, &checkout.mapping.factory_project_id, &parent, &request.tree, &initial, &[discovery]).await?;
        }
    }
    tx.commit().await?;
    Ok::<bool, sqlx::Error>(active)
    };
    let deadline = deadline.min(tokio::time::Instant::now() + Duration::from_secs(2));
    match tokio::time::timeout_at(deadline, result).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err("The publication lease is no longer active".into()),
        _ => Err("Unable to record the independent verifier's holdout rejection".into()),
    }
}
