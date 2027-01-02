use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::codec::{pack, unpack};
use super::types::StepKey;
use crate::run_start::checkout::SealedPublication;

const LOOKUP_GRACE_SECS: f64 = 60.0;

#[derive(Clone, Debug, PartialEq, Eq, FromRow)]
pub struct Effect {
    pub org_id: String,
    pub project_id: String,
    pub repository_id: Option<String>,
    pub remote: String,
    pub target: String,
    pub revision: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Claimed<'a> {
    pub key: StepKey,
    pub claim_no: i64,
    pub owner: &'a str,
}

#[derive(Debug, FromRow)]
pub(crate) struct Open {
    run_id: Uuid,
    execution: i32,
    firing: i64,
    attempt: i32,
    claim_no: i64,
    #[sqlx(flatten)]
    pub effect: Effect,
    pub parent: String,
    pub verifier_enrollment: Option<Uuid>,
    pub objects: Vec<u8>,
}

impl Open {
    pub const fn key(&self) -> StepKey {
        StepKey {
            run_id: self.run_id,
            execution: self.execution,
            firing: self.firing,
            attempt: self.attempt,
        }
    }
}

pub(crate) enum Finding<'a> {
    Recorded(&'a str),
    Unreachable,
}

pub async fn seal(
    pool: &PgPool,
    claim: Claimed<'_>,
    sealed: &SealedPublication,
) -> Result<bool, sqlx::Error> {
    let effect = &sealed.effect;
    let mut tx = crate::pg::factory_dispatch_leases::begin_claim_transaction(pool).await?;
    if !crate::pg::worker_keys::lock_active_enrollment(
        &mut tx, &effect.project_id, sealed.verifier_enrollment,
    ).await? {
        return Ok(false);
    }
    let inserted = sqlx::query(
        "WITH claimed AS MATERIALIZED (
             SELECT run_id, execution, firing, attempt, claim_no, claim_until FROM flow.step
             WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND claim_no=$5
               AND claimed_by=$6 AND repeat='never' AND state='running' AND signal IS NULL
             FOR UPDATE
         )
         INSERT INTO flow.effect_receipt
             (run_id, execution, firing, attempt, claim_no,
              org_id, project_id, repository_id, remote, target, revision, parent, objects,
              verifier_enrollment)
         SELECT run_id, execution, firing, attempt, claim_no,
                $7, $8, $9, $10, $11, $12, $13, $14, $15
         FROM claimed WHERE claim_until > clock_timestamp()
         ON CONFLICT (run_id, execution, firing, attempt, claim_no) DO UPDATE
         SET parent = CASE WHEN flow.effect_receipt.parent IS NULL
                           THEN EXCLUDED.parent ELSE flow.effect_receipt.parent END,
             objects = CASE WHEN flow.effect_receipt.objects IS NULL
                            THEN EXCLUDED.objects ELSE flow.effect_receipt.objects END,
             verifier_enrollment = EXCLUDED.verifier_enrollment
         WHERE flow.effect_receipt.org_id = EXCLUDED.org_id
          AND flow.effect_receipt.project_id = EXCLUDED.project_id
          AND flow.effect_receipt.repository_id IS NOT DISTINCT FROM EXCLUDED.repository_id
          AND flow.effect_receipt.remote = EXCLUDED.remote
          AND flow.effect_receipt.target = EXCLUDED.target
          AND flow.effect_receipt.revision = EXCLUDED.revision
          AND flow.effect_receipt.outcome IS NULL
          AND flow.effect_receipt.checked_at IS NULL
          AND (flow.effect_receipt.parent IS NOT DISTINCT FROM EXCLUDED.parent
               OR flow.effect_receipt.parent IS NULL)
          AND (flow.effect_receipt.objects IS NOT DISTINCT FROM EXCLUDED.objects
               OR flow.effect_receipt.objects IS NULL)
          AND (flow.effect_receipt.verifier_enrollment IS NULL OR
               flow.effect_receipt.verifier_enrollment = EXCLUDED.verifier_enrollment)
          AND (flow.effect_receipt.verifier_enrollment IS NULL
               OR (flow.effect_receipt.parent IS NULL AND EXCLUDED.parent IS NOT NULL)
               OR (flow.effect_receipt.objects IS NULL AND EXCLUDED.objects IS NOT NULL))",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .bind(claim.owner)
    .bind(&effect.org_id)
    .bind(&effect.project_id)
    .bind(&effect.repository_id)
    .bind(&effect.remote)
    .bind(&effect.target)
    .bind(&effect.revision)
    .bind(&sealed.parent)
    .bind(&sealed.objects)
    .bind(sealed.verifier_enrollment)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(inserted == 1)
}

pub async fn record(pool: &PgPool, claim: Claimed<'_>, body: &str) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "WITH claimed AS MATERIALIZED (
             SELECT run_id, execution, firing, attempt, claim_no FROM flow.step
             WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND claim_no=$5
               AND claimed_by=$6 AND state='running'
             FOR UPDATE
         )
         UPDATE flow.effect_receipt e SET outcome=$7 FROM claimed c
         WHERE (e.run_id, e.execution, e.firing, e.attempt, e.claim_no) =
               (c.run_id, c.execution, c.firing, c.attempt, c.claim_no)
           AND e.outcome IS NULL AND e.checked_at IS NULL",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .bind(claim.owner)
    .bind(pack(body)?)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated == 1)
}

pub(super) async fn recorded(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
    claim_no: i64,
) -> Result<Option<String>, sqlx::Error> {
    let outcome: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT outcome FROM flow.effect_receipt
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND claim_no=$5
           AND outcome IS NOT NULL",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(claim_no)
    .fetch_optional(&mut **tx)
    .await?;
    outcome.as_deref().map(unpack).transpose()
}

pub(crate) async fn open(
    pool: &PgPool,
    run: Option<Uuid>,
    version: i32,
    limit: i64,
) -> Result<Vec<Open>, sqlx::Error> {
    sqlx::query_as(
        "SELECT e.run_id, e.execution, e.firing, e.attempt, e.claim_no,
                e.org_id, e.project_id, e.repository_id, e.remote, e.target, e.revision,
                e.verifier_enrollment,
                COALESCE(e.parent, '') AS parent, COALESCE(e.objects, ''::bytea) AS objects
         FROM flow.step s
         JOIN flow.run r USING (run_id, execution, shard)
         JOIN flow.effect_receipt e USING (run_id, execution, firing, attempt, claim_no)
         WHERE s.state='running' AND s.claim_until <= statement_timestamp()
           AND s.repeat='never' AND s.signal IS NULL
           AND r.status IN ('running','waiting-budget') AND r.engine_version=$1 AND ($2::uuid IS NULL OR s.run_id=$2)
           AND e.outcome IS NULL AND e.checked_at IS NULL
         ORDER BY s.claim_until, s.run_id, s.firing, s.attempt LIMIT $3",
    )
    .bind(version)
    .bind(run)
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub(crate) async fn conclude(
    pool: &PgPool,
    open: &Open,
    finding: Finding<'_>,
) -> Result<(), sqlx::Error> {
    let (outcome, unreachable) = match finding {
        Finding::Recorded(body) => (Some(pack(body)?), false),
        Finding::Unreachable => (None, true),
    };
    sqlx::query(
        "WITH claimed AS MATERIALIZED (
             SELECT run_id, execution, firing, attempt, claim_no, claim_until FROM flow.step
             WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND claim_no=$5
               AND state='running' AND claim_until <= clock_timestamp()
             FOR UPDATE
         )
         UPDATE flow.effect_receipt e SET outcome=$6, checked_at=clock_timestamp() FROM claimed c
         WHERE (e.run_id, e.execution, e.firing, e.attempt, e.claim_no) =
               (c.run_id, c.execution, c.firing, c.attempt, c.claim_no)
           AND e.outcome IS NULL
           AND (NOT $7 OR c.claim_until <= clock_timestamp() - make_interval(secs => $8))",
    )
    .bind(open.run_id)
    .bind(open.execution)
    .bind(open.firing)
    .bind(open.attempt)
    .bind(open.claim_no)
    .bind(outcome)
    .bind(unreachable)
    .bind(LOOKUP_GRACE_SECS)
    .execute(pool)
    .await?;
    Ok(())
}
