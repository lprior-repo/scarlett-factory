use sqlx::{Postgres, Transaction};

use super::super::{
    codec,
    types::{Lease, MAX_PAYLOAD, Save},
};

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned().into())
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    if batch.len() > 512 {
        return Err(invalid("effect batch too large"));
    }

    let mut run_ids = Vec::new();
    let mut executions = Vec::new();
    let mut firings = Vec::new();
    let mut attempts = Vec::new();
    let mut shards = Vec::new();
    let mut queues = Vec::new();
    let mut machines = Vec::new();
    let mut repeats = Vec::new();
    let mut bodies = Vec::new();
    let mut states = Vec::new();
    let mut local_leases = Vec::new();
    let mut claim_nos = Vec::new();

    for (lease, save) in batch {
        let mut local = std::collections::HashSet::with_capacity(save.local.len());
        for &(firing, attempt) in &save.local {
            if !local.insert((firing, attempt)) {
                return Err(invalid("duplicate local dispatch key"));
            }
        }
        for step in &save.steps {
            if step.firing < 0
                || step.attempt < 0
                || step.queue.is_empty()
                || step.queue.len() > 256
                || step.machine.len() > 256
            {
                return Err(invalid("invalid step"));
            }
            if step.body.len() > MAX_PAYLOAD {
                return Err(invalid("step payload exceeds limit"));
            }
            let is_local = local.remove(&(step.firing, step.attempt));
            if step.queue == "wait" && is_local {
                return Err(invalid("wait step cannot be local"));
            }
            let packed = codec::pack(&step.body)?;
            run_ids.push(lease.run_id);
            executions.push(lease.execution);
            firings.push(step.firing);
            attempts.push(step.attempt);
            shards.push(lease.shard);
            queues.push(step.queue.as_str());
            machines.push(step.machine.as_str());
            repeats.push(step.repeat.as_str());
            bodies.push(packed);
            states.push(if is_local { "running" } else { "queued" });
            local_leases.push(if is_local { Some(lease.lease_no) } else { None });
            claim_nos.push(i64::from(is_local && lease.shard < 64));
        }
        if !local.is_empty() {
            return Err(invalid("local dispatch key is not a step"));
        }
    }

    if run_ids.is_empty() {
        return Ok(());
    }
    let result = sqlx::query(
        "WITH input AS (
             SELECT * FROM UNNEST($1::uuid[], $2::integer[], $3::bigint[], $4::integer[], $5::smallint[], $6::text[], $7::text[], $8::text[], $9::bytea[], $10::text[], $11::bigint[], $12::bigint[])
                 AS e(run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, local_lease, claim_no)
         ), added AS (
             SELECT run_id, execution, count(*)::bigint AS amount FROM input GROUP BY run_id, execution
         ), current AS (
             SELECT s.run_id, s.execution, count(*)::bigint AS amount
             FROM flow.step s JOIN added a ON a.run_id=s.run_id AND a.execution=s.execution
             WHERE s.state IN ('queued','running') GROUP BY s.run_id, s.execution
         ), allowed AS (
             SELECT a.run_id, a.execution FROM added a
             LEFT JOIN current c ON c.run_id=a.run_id AND c.execution=a.execution
             WHERE COALESCE(c.amount, 0) + a.amount <= 1000
         )
         INSERT INTO flow.step
             (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, local_lease, claim_no)
         SELECT i.run_id, i.execution, i.firing, i.attempt, i.shard, i.queue, i.machine, i.repeat, i.body, i.state, i.local_lease, i.claim_no
         FROM input i JOIN allowed a ON a.run_id=i.run_id AND a.execution=i.execution",
    )
    .bind(&run_ids)
    .bind(&executions)
    .bind(&firings)
    .bind(&attempts)
    .bind(&shards)
    .bind(&queues)
    .bind(&machines)
    .bind(&repeats)
    .bind(&bodies)
    .bind(&states)
    .bind(&local_leases)
    .bind(&claim_nos)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != run_ids.len() as u64 {
        return Err(invalid("step insert count mismatch"));
    }
    Ok(())
}
