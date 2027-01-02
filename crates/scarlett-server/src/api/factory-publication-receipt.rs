use sqlx::{PgPool, Postgres, Transaction};

use scarlett_runtime::flow::store::effect_receipt::Effect;
use scarlett_runtime::run_start::checkout::lookup::{self, Seen};

use super::factory_run_outcome::AttemptIdentity;

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Finding {
    Published,
    Unproven,
    Retry,
}

#[derive(Clone, Debug)]
pub(super) struct Receipt {
    pub(super) run_id: String,
    pub(super) work_item_id: String,
    pub(super) role: String,
    pub(super) attempt: i64,
    pub(super) remote: String,
    pub(super) target: String,
    pub(super) revision: String,
    pub(super) tree: String,
    pub(super) effect: Effect,
}

pub(super) async fn seal(
    pool: &PgPool,
    attempt: &AttemptIdentity,
    effect: &Effect,
    tree: &str,
) -> Result<bool, Error> {
    let inserted = sqlx::query(
        "WITH claimed AS MATERIALIZED (
             SELECT p.id FROM factory_pending_starts p
             JOIN factory_open_runs r ON r.kickoff_id = $1
             WHERE p.id = $2::uuid AND p.org_id = $3 AND p.factory_project_id = $4
               AND p.binding_id = $5 AND p.attempts::bigint = $6
               AND p.claim_generation = $7 AND p.lease_owner = $8
               AND p.status = 'leased' AND p.lease_expires_at > clock_timestamp()
               AND r.binding_id = $5 AND r.org_id = $3 AND r.factory_project_id = $4
               AND r.owner_id = $8 AND r.ended_at IS NULL AND r.closed_at IS NULL
             FOR UPDATE OF p, r
         )
         INSERT INTO factory_publication_receipts
             (run_id, pending_start_id, binding_id, org_id, factory_project_id,
              lease_owner, attempt, claim_generation, repository_id, remote, target, revision, tree)
         SELECT $1, $2::uuid, $5, $3, $4, $8, $6, $7, $9, $10, $11, $12, $13
         FROM claimed
         ON CONFLICT (run_id) DO UPDATE SET run_id = EXCLUDED.run_id
         WHERE factory_publication_receipts.pending_start_id = EXCLUDED.pending_start_id
           AND factory_publication_receipts.binding_id = EXCLUDED.binding_id
           AND factory_publication_receipts.org_id = EXCLUDED.org_id
           AND factory_publication_receipts.factory_project_id = EXCLUDED.factory_project_id
           AND factory_publication_receipts.lease_owner = EXCLUDED.lease_owner
           AND factory_publication_receipts.attempt = EXCLUDED.attempt
           AND factory_publication_receipts.claim_generation = EXCLUDED.claim_generation
           AND factory_publication_receipts.repository_id IS NOT DISTINCT FROM EXCLUDED.repository_id
           AND factory_publication_receipts.remote = EXCLUDED.remote
           AND factory_publication_receipts.target = EXCLUDED.target
           AND factory_publication_receipts.revision = EXCLUDED.revision
           AND factory_publication_receipts.tree = EXCLUDED.tree",
    )
    .bind(&attempt.run_id)
    .bind(&attempt.pending_start_id)
    .bind(&attempt.org_id)
    .bind(&attempt.factory_project_id)
    .bind(&attempt.binding_id)
    .bind(attempt.attempt_ordinal)
    .bind(attempt.claim_generation)
    .bind(&attempt.lease_owner)
    .bind(&effect.repository_id)
    .bind(&effect.remote)
    .bind(&effect.target)
    .bind(&effect.revision)
    .bind(tree)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(inserted == 1)
}

pub(super) async fn load(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
    pending_start_id: &str,
    binding_id: &str,
    attempt: i64,
    owner: &str,
    generation: i64,
) -> Result<Option<Receipt>, Error> {
    let row = sqlx::query(
        "SELECT r.run_id, r.org_id, r.factory_project_id, o.work_item_id, o.role,
                r.attempt::bigint AS attempt, r.repository_id, r.remote, r.target,
                r.revision, r.tree
         FROM factory_publication_receipts r
         JOIN factory_open_runs o ON o.kickoff_id = r.run_id
         WHERE r.run_id = $1 AND r.pending_start_id = $2::uuid
           AND r.binding_id = $3 AND r.attempt::bigint = $4
           AND r.lease_owner = $5 AND r.claim_generation = $6
           AND o.owner_id = r.lease_owner AND o.binding_id = r.binding_id
           AND o.org_id = r.org_id AND o.factory_project_id = r.factory_project_id
         FOR UPDATE OF r, o",
    )
    .bind(run_id)
    .bind(pending_start_id)
    .bind(binding_id)
    .bind(attempt)
    .bind(owner)
    .bind(generation)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    use sqlx::Row;
    let receipt = Receipt {
        run_id: row.try_get("run_id")?,
        work_item_id: row.try_get("work_item_id")?,
        role: row.try_get("role")?,
        attempt: row.try_get("attempt")?,
        remote: row.try_get("remote")?,
        target: row.try_get("target")?,
        revision: row.try_get("revision")?,
        tree: row.try_get("tree")?,
        effect: Effect {
            org_id: row.try_get("org_id")?,
            project_id: row.try_get("factory_project_id")?,
            repository_id: row.try_get("repository_id")?,
            remote: row.try_get("remote")?,
            target: row.try_get("target")?,
            revision: row.try_get("revision")?,
        },
    };
    Ok(Some(receipt))
}

pub(super) type Probe = for<'a> fn(
    &'a Receipt,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Finding> + Send + 'a>>;

pub(super) fn probe(
    receipt: &Receipt,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Finding> + Send + '_>> {
    Box::pin(find(receipt))
}

async fn find(receipt: &Receipt) -> Finding {
    match lookup::find(&receipt.effect).await {
        Seen::Published => Finding::Published,
        Seen::Unproven => Finding::Unproven,
        Seen::Unreachable => Finding::Retry,
    }
}

pub(super) fn branch(target: &str) -> &str {
    target.strip_prefix("refs/heads/").unwrap_or(target)
}

#[cfg(test)]
#[path = "factory-publication-receipt-tests.rs"]
mod tests;
