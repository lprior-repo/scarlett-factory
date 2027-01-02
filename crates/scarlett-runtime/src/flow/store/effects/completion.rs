use std::collections::BTreeSet;

use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use super::super::types::{Lease, Save};

const MAX_COMPLETIONS: usize = super::MAX_BATCH * super::MAX_ACTIVE;

fn invalid(message: &str) -> sqlx::Error {
    assert!(message.len() >= 1);
    assert!(message.len() <= 64);
    sqlx::Error::Protocol(message.to_owned().into())
}

struct Entry {
    run_id: Uuid,
    execution: i32,
    firing: i64,
    attempt: i32,
    claim_no: i64,
    lease_no: i64,
}

fn collect(batch: &[(&Lease, &Save)]) -> Result<Vec<Entry>, sqlx::Error> {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= super::MAX_BATCH);
    let mut seen: BTreeSet<(Uuid, i32, i64, i32)> = BTreeSet::new();
    let mut entries: Vec<Entry> = Vec::new();
    for (lease, save) in batch {
        assert!(lease.lease_no >= 0);
        for (key, claim_no) in &save.completed {
            if key.run_id != lease.run_id || key.execution != lease.execution {
                return Err(invalid("completion does not belong to lease"));
            }
            if key.firing < 0 || key.attempt < 0 || *claim_no < 0 {
                return Err(invalid("invalid completion key"));
            }
            let identity = (key.run_id, key.execution, key.firing, key.attempt);
            if !seen.insert(identity) {
                return Err(invalid("duplicate completion"));
            }
            entries.push(Entry {
                run_id: key.run_id,
                execution: key.execution,
                firing: key.firing,
                attempt: key.attempt,
                claim_no: *claim_no,
                lease_no: lease.lease_no,
            });
        }
    }
    assert!(entries.len() >= 1);
    assert!(entries.len() <= MAX_COMPLETIONS);
    Ok(entries)
}

async fn lock_rows(
    tx: &mut Transaction<'_, Postgres>,
    entries: &[Entry],
) -> Result<(), sqlx::Error> {
    assert!(entries.len() >= 1);
    assert!(entries.len() <= MAX_COMPLETIONS);
    let runs: Vec<Uuid> = entries.iter().map(|e| e.run_id).collect();
    let executions: Vec<i32> = entries.iter().map(|e| e.execution).collect();
    let firings: Vec<i64> = entries.iter().map(|e| e.firing).collect();
    let attempts: Vec<i32> = entries.iter().map(|e| e.attempt).collect();
    assert_eq!(runs.len(), entries.len());
    assert_eq!(executions.len(), entries.len());
    assert_eq!(firings.len(), entries.len());
    assert_eq!(attempts.len(), entries.len());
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
    Ok(())
}

async fn update_rows(
    tx: &mut Transaction<'_, Postgres>,
    entries: &[Entry],
) -> Result<i64, sqlx::Error> {
    assert!(entries.len() >= 1);
    assert!(entries.len() <= MAX_COMPLETIONS);
    let runs: Vec<Uuid> = entries.iter().map(|e| e.run_id).collect();
    let executions: Vec<i32> = entries.iter().map(|e| e.execution).collect();
    let firings: Vec<i64> = entries.iter().map(|e| e.firing).collect();
    let attempts: Vec<i32> = entries.iter().map(|e| e.attempt).collect();
    let claims: Vec<i64> = entries.iter().map(|e| e.claim_no).collect();
    let leases: Vec<i64> = entries.iter().map(|e| e.lease_no).collect();
    assert_eq!(runs.len(), entries.len());
    assert_eq!(executions.len(), entries.len());
    assert_eq!(firings.len(), entries.len());
    assert_eq!(attempts.len(), entries.len());
    assert_eq!(claims.len(), entries.len());
    assert_eq!(leases.len(), entries.len());
    let row = sqlx::query(
        r#"WITH expected AS (
             SELECT * FROM unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[],$5::bigint[],$6::bigint[])
             AS e(run_id,execution,firing,attempt,claim_no,lease_no)
         ), updated AS (
             UPDATE flow.step s
             SET state='done', local_lease=NULL, claimed_by=NULL, claim_until=NULL,
                 finished_at=clock_timestamp()
             FROM expected e
             WHERE s.run_id=e.run_id AND s.execution=e.execution
               AND s.firing=e.firing AND s.attempt=e.attempt
               AND s.state='running' AND s.local_lease=e.lease_no
               AND s.claim_no=e.claim_no
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer due
                   WHERE due.run_id=s.run_id AND due.execution=s.execution
                     AND due.firing=s.firing AND due.attempt=s.attempt
                     AND due.kind IN ('timeout','cancel_grace','stall','run_stall')
                     AND due.due_at <= clock_timestamp()
               )
             RETURNING s.run_id,s.execution,s.firing,s.attempt
         ), deleted AS (
             DELETE FROM flow.timer t
             USING updated u
             WHERE t.run_id=u.run_id AND t.execution=u.execution
               AND t.firing=u.firing AND t.attempt=u.attempt
               AND t.kind IN ('timeout','cancel_grace','stall','run_stall')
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
    let updated: i64 = row.get("updated");
    let max = i64::try_from(entries.len()).map_err(|_| invalid("completion count overflow"))?;
    assert!(updated >= 0);
    assert!(updated <= max);
    Ok(updated)
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    assert!(batch.len() <= super::MAX_BATCH);
    let mut total: usize = 0;
    for (_, save) in batch {
        total = total
            .checked_add(save.completed.len())
            .ok_or_else(|| invalid("completion overflow"))?;
    }
    assert!(total <= MAX_COMPLETIONS);
    if total == 0 {
        return Ok(());
    }
    let entries = collect(batch)?;
    assert_eq!(entries.len(), total);
    assert!(entries.len() >= 1);
    lock_rows(tx, &entries).await?;
    let updated = update_rows(tx, &entries).await?;
    let expected =
        i64::try_from(entries.len()).map_err(|_| invalid("completion count overflow"))?;
    if updated != expected {
        return Err(invalid("completion mismatch"));
    }
    assert_eq!(updated, expected);
    Ok(())
}
