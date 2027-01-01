use sqlx::{Postgres, Transaction};

use super::super::types::{Lease, Save};

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned().into())
}

struct ScopeBatch {
    acquire_runs: Vec<uuid::Uuid>,
    acquire_executions: Vec<i32>,
    acquire_scopes: Vec<i32>,
    shards: Vec<i16>,
    queues: Vec<String>,
    release_runs: Vec<uuid::Uuid>,
    release_executions: Vec<i32>,
    release_scopes: Vec<i32>,
    machines: Vec<Option<String>>,
    references: Vec<Option<String>>,
}

impl ScopeBatch {
    fn new() -> Self {
        Self {
            acquire_runs: Vec::new(),
            acquire_executions: Vec::new(),
            acquire_scopes: Vec::new(),
            shards: Vec::new(),
            queues: Vec::new(),
            release_runs: Vec::new(),
            release_executions: Vec::new(),
            release_scopes: Vec::new(),
            machines: Vec::new(),
            references: Vec::new(),
        }
    }

    fn check_consistent(&self) -> Result<(), sqlx::Error> {
        assert!(self.acquire_runs.len() == self.acquire_executions.len());
        assert!(self.acquire_runs.len() == self.acquire_scopes.len());
        assert!(self.acquire_runs.len() == self.shards.len());
        assert!(self.acquire_runs.len() == self.queues.len());
        assert!(self.release_runs.len() == self.release_executions.len());
        assert!(self.release_runs.len() == self.release_scopes.len());
        assert!(self.release_runs.len() == self.machines.len());
        assert!(self.release_runs.len() == self.references.len());
        Ok(())
    }

    fn push_acquire(&mut self, lease: &Lease, scope: &super::super::types::Scope) {
        self.acquire_runs.push(lease.run_id);
        self.acquire_executions.push(lease.execution);
        self.acquire_scopes.push(scope.id);
        self.shards.push(lease.shard);
        self.queues.push(scope.queue.clone());
        assert!(self.acquire_runs.len() == self.acquire_executions.len());
        assert!(self.acquire_runs.len() == self.queues.len());
    }

    fn push_release(&mut self, lease: &Lease, scope: &super::super::types::Scope) {
        self.release_runs.push(lease.run_id);
        self.release_executions.push(lease.execution);
        self.release_scopes.push(scope.id);
        self.machines.push(scope.machine.clone());
        self.references.push(scope.sandbox_ref.clone());
        assert!(self.release_runs.len() == self.release_executions.len());
        assert!(self.release_runs.len() == self.machines.len());
    }
}

fn collect(batch: &[(&Lease, &Save)]) -> Result<ScopeBatch, sqlx::Error> {
    let mut scopes = ScopeBatch::new();
    let count = batch.len();
    let mut index = 0;
    while index < count {
        let Some((lease, save)) = batch.get(index) else {
            return Err(invalid("batch entry vanished"));
        };
        let scope_count = save.scopes.len();
        let mut scope_index = 0;
        while scope_index < scope_count {
            let Some(scope) = save.scopes.get(scope_index) else {
                return Err(invalid("scope entry vanished"));
            };
            match scope.state.as_str() {
                "acquiring" => scopes.push_acquire(lease, scope),
                "releasing" => scopes.push_release(lease, scope),
                _ => return Err(invalid("invalid scope transition")),
            }
            scope_index += 1;
        }
        index += 1;
    }
    scopes.check_consistent()?;
    Ok(scopes)
}

async fn release_phase(
    tx: &mut Transaction<'_, Postgres>,
    scopes: &ScopeBatch,
) -> Result<(), sqlx::Error> {
    if scopes.release_runs.is_empty() {
        return Ok(());
    }
    let expected = u64::try_from(scopes.release_runs.len())
        .map_err(|_| invalid("scope release count overflow"))?;
    assert!(expected >= 1);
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
    .bind(&scopes.release_runs)
    .bind(&scopes.release_executions)
    .bind(&scopes.release_scopes)
    .bind(&scopes.machines)
    .bind(&scopes.references)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != expected {
        return Err(invalid("scope release conflict"));
    }
    assert!(result.rows_affected() == expected);
    Ok(())
}

async fn acquire_phase(
    tx: &mut Transaction<'_, Postgres>,
    scopes: &ScopeBatch,
) -> Result<(), sqlx::Error> {
    if scopes.acquire_runs.is_empty() {
        return Ok(());
    }
    let expected = u64::try_from(scopes.acquire_runs.len())
        .map_err(|_| invalid("scope acquisition count overflow"))?;
    assert!(expected >= 1);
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
    .bind(&scopes.acquire_runs)
    .bind(&scopes.acquire_executions)
    .bind(&scopes.acquire_scopes)
    .bind(&scopes.shards)
    .bind(&scopes.queues)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != expected {
        return Err(invalid("scope acquisition conflict"));
    }
    assert!(result.rows_affected() == expected);
    Ok(())
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    let scopes = collect(batch)?;
    release_phase(tx, &scopes).await?;
    acquire_phase(tx, &scopes).await?;
    assert!(scopes.acquire_runs.len() == scopes.queues.len());
    Ok(())
}
