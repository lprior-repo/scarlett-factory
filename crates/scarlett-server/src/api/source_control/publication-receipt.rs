use sqlx::{PgPool, Postgres, Transaction};
use std::future::Future;
use std::pin::Pin;

use scarlett_runtime::flow::store::effect_receipt::Effect;
use scarlett_runtime::run_start::checkout::SealedPublication;
use scarlett_runtime::run_start::checkout::lookup::{self, Recovery};

use super::run_outcome::AttemptIdentity;

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Finding {
    Published,
    Finish,
    Conflict,
    Retry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Receipt {
    pub(super) effect: Effect,
    pub(super) tree: String,
    pub(super) parent: String,
    pub(super) protected_effect_id: Option<String>,
    pub(super) verifier_enrollment: Option<uuid::Uuid>,
    pub(super) objects: Vec<u8>,
}

pub(super) async fn seal(
    pool: &PgPool,
    attempt: &AttemptIdentity,
    sealed: &SealedPublication,
) -> Result<bool, Error> {
    let mut tx = scarlett_runtime::pg::factory_dispatch_leases::begin_claim_transaction(pool).await?;
    if !scarlett_runtime::pg::worker_keys::lock_active_enrollment(
        &mut tx, &attempt.factory_project_id, sealed.verifier_enrollment,
    ).await? {
        return Ok(false);
    }
    let effect = &sealed.effect;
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
              lease_owner, attempt, claim_generation, repository_id, remote, target, revision, tree,
              protected_effect_id, parent, objects, verifier_enrollment, trial_verification)
         SELECT $1, $2::uuid, $5, $3, $4, $8, $6, $7, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18
         FROM claimed
         ON CONFLICT (run_id) DO UPDATE
         SET parent = CASE WHEN factory_publication_receipts.parent IS NULL
                           THEN EXCLUDED.parent ELSE factory_publication_receipts.parent END,
             objects = CASE WHEN factory_publication_receipts.objects IS NULL
                            THEN EXCLUDED.objects ELSE factory_publication_receipts.objects END,
             verifier_enrollment = EXCLUDED.verifier_enrollment,
             trial_verification = COALESCE(factory_publication_receipts.trial_verification, EXCLUDED.trial_verification)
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
           AND factory_publication_receipts.tree = EXCLUDED.tree
           AND factory_publication_receipts.protected_effect_id
               IS NOT DISTINCT FROM EXCLUDED.protected_effect_id
           AND (factory_publication_receipts.parent IS NOT DISTINCT FROM EXCLUDED.parent
                OR factory_publication_receipts.parent IS NULL)
           AND (factory_publication_receipts.objects IS NOT DISTINCT FROM EXCLUDED.objects
                OR factory_publication_receipts.objects IS NULL)
           AND (factory_publication_receipts.verifier_enrollment IS NULL OR
                factory_publication_receipts.verifier_enrollment = EXCLUDED.verifier_enrollment)
           AND (factory_publication_receipts.trial_verification IS NULL OR
                factory_publication_receipts.trial_verification = EXCLUDED.trial_verification)
           AND (factory_publication_receipts.verifier_enrollment IS NULL
               OR (factory_publication_receipts.trial_verification IS NULL AND EXCLUDED.trial_verification IS NOT NULL)
               OR (factory_publication_receipts.parent IS NULL AND EXCLUDED.parent IS NOT NULL)
                OR (factory_publication_receipts.objects IS NULL
                    AND EXCLUDED.objects IS NOT NULL))",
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
    .bind(&sealed.tree)
    .bind(&sealed.protected_effect_id)
    .bind(&sealed.parent)
    .bind(&sealed.objects)
    .bind(sealed.verifier_enrollment)
    .bind(sealed.trial_verification.as_ref())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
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
        "SELECT r.org_id, r.factory_project_id, r.repository_id, r.remote, r.target,
                r.revision, r.tree, r.protected_effect_id, r.verifier_enrollment,
                COALESCE(r.parent, '') AS parent, COALESCE(r.objects, ''::bytea) AS objects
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
        tree: row.try_get("tree")?,
        parent: row.try_get("parent")?,
        protected_effect_id: row.try_get("protected_effect_id")?,
        verifier_enrollment: row.try_get("verifier_enrollment")?,
        objects: row.try_get("objects")?,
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

pub(super) type Probe =
    for<'a> fn(&'a Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + 'a>>;

pub(super) type Finish =
    for<'a> fn(&'a Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + 'a>>;

pub(super) fn probe(receipt: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(find(receipt))
}

pub(super) fn finish(receipt: &Receipt) -> Pin<Box<dyn Future<Output = Finding> + Send + '_>> {
    Box::pin(deliver(receipt))
}

fn map(finding: Recovery) -> Finding {
    match finding {
        Recovery::Published => Finding::Published,
        Recovery::Finish => Finding::Finish,
        Recovery::Conflict => Finding::Conflict,
        Recovery::Unreachable => Finding::Retry,
    }
}

async fn find(receipt: &Receipt) -> Finding {
    map(
        lookup::inspect(
            &receipt.effect,
            &receipt.parent,
            receipt.protected_effect_id.is_some(),
            &receipt.objects,
        )
        .await,
    )
}

async fn deliver(receipt: &Receipt) -> Finding {
    map(
        lookup::finish(
            &receipt.effect,
            &receipt.parent,
            receipt.protected_effect_id.is_some(),
            &receipt.objects,
        )
        .await,
    )
}

pub(super) fn branch(target: &str) -> &str {
    target.strip_prefix("refs/heads/").unwrap_or(target)
}
