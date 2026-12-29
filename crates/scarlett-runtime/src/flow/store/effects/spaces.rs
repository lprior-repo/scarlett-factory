use sqlx::{Postgres, Transaction};

use super::super::types::{Lease, Save};

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned().into())
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    let mut acquire: Vec<(uuid::Uuid, i32, i16, i32, String)> = Vec::new();
    let mut release: Vec<(uuid::Uuid, i32, i32)> = Vec::new();
    for (lease, save) in batch {
        for scope in &save.scopes {
            match scope.state.as_str() {
                "acquiring" => acquire.push((
                    lease.run_id,
                    lease.execution,
                    lease.shard,
                    scope.id,
                    scope.queue.clone(),
                )),
                "releasing" => release.push((lease.run_id, lease.execution, scope.id)),
                _ => return Err(invalid("invalid scope transition")),
            }
        }
    }

    if !acquire.is_empty() {
        let runs: Vec<uuid::Uuid> = acquire.iter().map(|v| v.0).collect();
        let executions: Vec<i32> = acquire.iter().map(|v| v.1).collect();
        let shards: Vec<i16> = acquire.iter().map(|v| v.2).collect();
        let scopes: Vec<i32> = acquire.iter().map(|v| v.3).collect();
        let queues: Vec<String> = acquire.iter().map(|v| v.4.clone()).collect();
        let result = sqlx::query(
            "INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state, machine, sandbox_ref, claimed_by, claim_until)
             SELECT run_id, execution, scope, shard, queue, 'acquiring', NULL, NULL, NULL, NULL
             FROM UNNEST($1::uuid[], $2::int[], $3::smallint[], $4::int[], $5::text[])
                 AS input(run_id, execution, shard, scope, queue)
             ON CONFLICT (run_id, execution, scope) DO UPDATE
             SET shard = EXCLUDED.shard,
                 queue = EXCLUDED.queue,
                 state = 'acquiring',
                 machine = NULL,
                 sandbox_ref = NULL,
                 claimed_by = NULL,
                 claim_until = NULL
             WHERE flow.scope.state IN ('released', 'failed')",
        )
        .bind(runs)
        .bind(executions)
        .bind(shards)
        .bind(scopes)
        .bind(queues)
        .execute(&mut **tx)
        .await?;
        if result.rows_affected() != acquire.len() as u64 {
            return Err(invalid("scope acquisition conflict"));
        }
    }

    if !release.is_empty() {
        let runs: Vec<uuid::Uuid> = release.iter().map(|v| v.0).collect();
        let executions: Vec<i32> = release.iter().map(|v| v.1).collect();
        let scopes: Vec<i32> = release.iter().map(|v| v.2).collect();
        let result = sqlx::query(
            "UPDATE flow.scope AS current
             SET state = 'releasing',
                 claim_no = current.claim_no + 1,
                 claimed_by = NULL,
                 claim_until = NULL
             FROM UNNEST($1::uuid[], $2::int[], $3::int[])
                 AS input(run_id, execution, scope)
             WHERE current.run_id = input.run_id
               AND current.execution = input.execution
               AND current.scope = input.scope
               AND current.state = 'held'",
        )
        .bind(runs)
        .bind(executions)
        .bind(scopes)
        .execute(&mut **tx)
        .await?;
        if result.rows_affected() != release.len() as u64 {
            return Err(invalid("scope release conflict"));
        }
    }

    Ok(())
}
