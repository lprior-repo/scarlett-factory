use super::{Duration, PgPool, StepClaim};
use tokio::sync::Notify;

tokio::task_local! {
    pub(super) static OUTPUT: std::sync::Arc<Notify>;
}

pub(in crate::flow::steps) fn output() {
    let _ = OUTPUT.try_with(|signal| signal.notify_one());
}

pub(super) async fn watch(
    pool: &PgPool,
    claim: &StepClaim,
    signal: &Notify,
) -> Result<bool, sqlx::Error> {
    let mut refresh = false;
    loop {
        let delay = next_deadline(pool, claim, refresh).await?;
        let Some(ms) = delay else {
            signal.notified().await;
            refresh = true;
            continue;
        };
        if ms <= 0 {
            return Ok(false);
        }
        let duration = Duration::from_millis(ms.unsigned_abs());
        refresh = tokio::select! {
            () = tokio::time::sleep(duration) => false,
            () = signal.notified() => true,
        };
    }
}

pub(super) async fn refresh(pool: &PgPool, claim: &StepClaim) -> Result<bool, sqlx::Error> {
    let key = claim.key;
    let result = sqlx::query(
        "SELECT flow.refresh_activity(run_id,firing,attempt) FROM flow.step
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
           AND claim_no=$5 AND claimed_by=$6 AND state='running' AND signal IS NULL
           AND claim_until>clock_timestamp() FOR UPDATE",
    )
    .bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
    .bind(claim.claim_no).bind(&claim.owner).execute(pool).await?;
    Ok(result.rows_affected() == 1)
}

async fn next_deadline(
    pool: &PgPool,
    claim: &StepClaim,
    refresh: bool,
) -> Result<Option<i64>, sqlx::Error> {
    let key = claim.key;
    let mut tx = pool.begin().await?;
    if refresh {
        tx.rollback().await?;
        if !self::refresh(pool, claim).await? {
            return Ok(Some(0));
        }
        tx = pool.begin().await?;
    }
    let delay = sqlx::query_scalar::<_, Option<i64>>(
        "WITH RECURSIVE lineage AS (
            SELECT run_id,parent_run,start_key,execution,0 AS depth FROM flow.run WHERE run_id=$1
            UNION ALL
            SELECT p.run_id,p.parent_run,p.start_key,p.execution,l.depth+1
              FROM lineage l JOIN flow.run p ON p.run_id=l.parent_run WHERE l.depth < $7
         )
         SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM flow.step WHERE run_id=$1 AND execution=$2
                    AND firing=$3 AND attempt=$4 AND claim_no=$5 AND claimed_by=$6 AND state='running')
                THEN 0 WHEN count(*)=0 THEN NULL
                ELSE coalesce(ceil(extract(epoch FROM (min(t.due_at) FILTER (WHERE isfinite(t.due_at))
                    - statement_timestamp()))*1000)::bigint, 1000) END
         FROM lineage l JOIN flow.timer t USING(run_id,execution)
         WHERE t.stall_ms IS NOT NULL AND (t.kind='run_stall' OR (l.depth=0 AND t.firing=$3 AND t.attempt=$4)
             OR EXISTS (SELECT 1 FROM lineage c WHERE c.parent_run=l.run_id AND
                 c.start_key=concat('child:',t.run_id,':',t.execution,':',t.firing,':',t.attempt)))",
    )
    .bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
    .bind(claim.claim_no).bind(&claim.owner)
    .bind(i32::try_from(scarlett_flow::limits::MAX_NESTED_RUN_DEPTH)
        .map_err(|_| sqlx::Error::Protocol("invalid workflow depth".into()))?)
    .fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(delay)
}
