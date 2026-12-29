use sqlx::{Postgres, Transaction};

use super::super::types::{Lease, Save};

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    let terminal: Vec<(&Lease, &Save)> = batch
        .iter()
        .copied()
        .filter(|(_, save)| save.finish.is_some())
        .collect();
    if terminal.is_empty() {
        return Ok(());
    }

    let run_ids: Vec<uuid::Uuid> = terminal.iter().map(|(lease, _)| lease.run_id).collect();
    let executions: Vec<i32> = terminal.iter().map(|(lease, _)| lease.execution).collect();

    sqlx::query(
        "WITH keys AS MATERIALIZED (
             SELECT * FROM UNNEST($1::uuid[], $2::integer[]) AS v(run_id, execution)
         ),
         step_cleanup AS (
             UPDATE flow.step AS s
             SET state = 'dropped', signal = NULL, claimed_by = NULL,
                 claim_until = NULL, local_lease = NULL
             FROM keys AS k
             WHERE s.run_id = k.run_id AND s.execution = k.execution
               AND (s.state IN ('queued', 'running')
                    OR s.signal IS NOT NULL OR s.claimed_by IS NOT NULL
                    OR s.claim_until IS NOT NULL OR s.local_lease IS NOT NULL)
             RETURNING s.run_id, s.execution
         ),
         timer_cleanup AS (
             DELETE FROM flow.timer AS t
             USING keys AS k, (SELECT count(*) FROM step_cleanup) AS dep
             WHERE t.run_id = k.run_id AND t.execution = k.execution
             RETURNING t.run_id, t.execution
         ),
         scope_cleanup AS (
             UPDATE flow.scope AS s
             SET state = CASE s.state
                     WHEN 'acquiring' THEN 'released'
                     WHEN 'held' THEN 'releasing'
                     ELSE s.state
                 END,
                 claim_until = NULL,
                 claimed_by = NULL,
                 machine = CASE WHEN s.state = 'acquiring' THEN NULL ELSE s.machine END,
                 sandbox_ref = CASE WHEN s.state = 'acquiring' THEN NULL ELSE s.sandbox_ref END
             FROM keys AS k, (SELECT count(*) FROM timer_cleanup) AS dep
             WHERE s.run_id = k.run_id AND s.execution = k.execution
               AND s.state IN ('acquiring', 'held')
             RETURNING s.run_id, s.execution
         )
         SELECT 1 FROM scope_cleanup
         UNION ALL SELECT 1 FROM timer_cleanup
         UNION ALL SELECT 1 FROM step_cleanup
         LIMIT 1",
    )
    .bind(&run_ids)
    .bind(&executions)
    .execute(&mut **tx)
    .await?;

    Ok(())
}
