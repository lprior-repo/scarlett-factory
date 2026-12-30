use std::collections::HashSet;

use sqlx::{Postgres, Row, Transaction};

use super::super::types::{Lease, Save};

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned().into())
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    let total: usize = batch.iter().map(|(_, save)| save.completed.len()).sum();
    if total == 0 {
        return Ok(());
    }

    let mut seen = HashSet::with_capacity(total);
    let mut runs = Vec::with_capacity(total);
    let mut executions = Vec::with_capacity(total);
    let mut firings = Vec::with_capacity(total);
    let mut attempts = Vec::with_capacity(total);
    let mut claims = Vec::with_capacity(total);
    let mut leases = Vec::with_capacity(total);

    for (lease, save) in batch {
        for (key, claim_no) in &save.completed {
            if key.run_id != lease.run_id || key.execution != lease.execution {
                return Err(invalid("completion run mismatch"));
            }
            if *claim_no < 0 || (*claim_no == 0 && lease.shard < 64) {
                return Err(invalid("invalid completion claim"));
            }
            let identity = (key.run_id, key.execution, key.firing, key.attempt);
            if !seen.insert(identity) {
                return Err(invalid("duplicate completion"));
            }
            runs.push(key.run_id);
            executions.push(key.execution);
            firings.push(key.firing);
            attempts.push(key.attempt);
            claims.push(*claim_no);
            leases.push(lease.lease_no);
        }
    }

    sqlx::query(
        "SELECT 1 FROM flow.step s
         JOIN unnest($1::uuid[], $2::int[], $3::bigint[], $4::int[])
           AS e(run_id, execution, firing, attempt) USING (run_id, execution, firing, attempt)
         ORDER BY s.run_id, s.execution, s.firing, s.attempt FOR UPDATE OF s",
    )
    .bind(&runs)
    .bind(&executions)
    .bind(&firings)
    .bind(&attempts)
    .execute(&mut **tx)
    .await?;

    let row = sqlx::query(
        r#"WITH expected AS (
             SELECT * FROM unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[],$5::bigint[],$6::bigint[])
             AS e(run_id,execution,firing,attempt,claim_no,lease_no)
         ), updated AS (
             UPDATE flow.step s
             SET state='done', local_lease=NULL, claimed_by=NULL, claim_until=NULL
             FROM expected e
             WHERE s.run_id=e.run_id AND s.execution=e.execution
               AND s.firing=e.firing AND s.attempt=e.attempt
               AND s.state='running' AND s.local_lease=e.lease_no
               AND s.claim_no=e.claim_no
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer due
                   WHERE due.run_id=s.run_id AND due.execution=s.execution
                     AND due.firing=s.firing AND due.attempt=s.attempt
                     AND due.kind IN ('timeout','cancel_grace')
                     AND due.due_at <= clock_timestamp()
               )
             RETURNING s.run_id,s.execution,s.firing,s.attempt
         ), deleted AS (
             DELETE FROM flow.timer t
             USING updated u
             WHERE t.run_id=u.run_id AND t.execution=u.execution
               AND t.firing=u.firing AND t.attempt=u.attempt
               AND t.kind IN ('timeout','cancel_grace')
             RETURNING t.run_id
         )
         SELECT count(*) AS updated FROM updated"#,
    )
    .bind(&runs)
    .bind(&executions)
    .bind(&firings)
    .bind(&attempts)
    .bind(&claims)
    .bind(&leases)
    .fetch_one(&mut **tx)
    .await?;

    if row.get::<i64, _>("updated") != total as i64 {
        return Err(invalid("completion mismatch"));
    }
    Ok(())
}
