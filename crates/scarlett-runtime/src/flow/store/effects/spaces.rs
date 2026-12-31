use sqlx::{Postgres, Transaction};

use super::super::types::{Lease, Save};

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned().into())
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    let mut acquire_runs = Vec::new();
    let mut acquire_executions = Vec::new();
    let mut acquire_scopes = Vec::new();
    let mut shards = Vec::new();
    let mut queues = Vec::new();
    let mut release_runs = Vec::new();
    let mut release_executions = Vec::new();
    let mut release_scopes = Vec::new();
    let mut machines = Vec::new();
    let mut references = Vec::new();
    for (lease, save) in batch {
        for scope in &save.scopes {
            match scope.state.as_str() {
                "acquiring" => {
                    acquire_runs.push(lease.run_id);
                    acquire_executions.push(lease.execution);
                    acquire_scopes.push(scope.id);
                    shards.push(lease.shard);
                    queues.push(scope.queue.as_str());
                }
                "releasing" => {
                    release_runs.push(lease.run_id);
                    release_executions.push(lease.execution);
                    release_scopes.push(scope.id);
                    machines.push(scope.machine.as_deref());
                    references.push(scope.sandbox_ref.as_deref());
                }
                _ => return Err(invalid("invalid scope transition")),
            }
        }
    }

    if !release_runs.is_empty() {
        let result = sqlx::query(
            "UPDATE flow.scope AS s
             SET state = 'releasing', claimed_by = NULL, claim_until = NULL
             FROM UNNEST($1::uuid[], $2::int[], $3::int[], $4::text[], $5::text[])
                 AS i(run_id, execution, scope, machine, sandbox_ref)
             CROSS JOIN LATERAL (
                 SELECT instance FROM flow.scope
                 WHERE run_id = i.run_id AND execution = i.execution AND scope = i.scope
                 ORDER BY instance DESC LIMIT 1
             ) latest
             WHERE s.run_id = i.run_id AND s.execution = i.execution AND s.scope = i.scope
               AND s.instance = latest.instance AND s.state = 'held'
               AND (i.machine IS NULL OR s.machine = i.machine)
               AND (i.sandbox_ref IS NULL OR s.sandbox_ref = i.sandbox_ref)",
        )
        .bind(&release_runs)
        .bind(&release_executions)
        .bind(&release_scopes)
        .bind(&machines)
        .bind(&references)
        .execute(&mut **tx)
        .await?;
        if result.rows_affected() != release_runs.len() as u64 {
            return Err(invalid("scope release conflict"));
        }
    }

    if !acquire_runs.is_empty() {
        let result = sqlx::query(
            "INSERT INTO flow.scope (run_id, execution, scope, instance, shard, queue)
             SELECT i.run_id, i.execution, i.scope, COALESCE(latest.instance, 0) + 1,
                    i.shard, i.queue
             FROM UNNEST($1::uuid[], $2::int[], $3::int[], $4::smallint[], $5::text[])
                 AS i(run_id, execution, scope, shard, queue)
             LEFT JOIN LATERAL (
                 SELECT instance, state FROM flow.scope
                 WHERE run_id = i.run_id AND execution = i.execution AND scope = i.scope
                 ORDER BY instance DESC LIMIT 1
             ) latest ON true
             WHERE latest.instance IS NULL OR latest.state IN ('releasing', 'released', 'failed')
             ON CONFLICT (run_id, execution, scope, instance) DO NOTHING",
        )
        .bind(&acquire_runs)
        .bind(&acquire_executions)
        .bind(&acquire_scopes)
        .bind(&shards)
        .bind(&queues)
        .execute(&mut **tx)
        .await?;
        if result.rows_affected() != acquire_runs.len() as u64 {
            return Err(invalid("scope acquisition conflict"));
        }
    }

    Ok(())
}
