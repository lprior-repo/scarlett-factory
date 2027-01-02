use std::collections::BTreeSet;

use sqlx::{Postgres, Transaction};

use super::super::{
    codec,
    types::{Lease, MAX_PAYLOAD, Save},
};

const MAX_BATCH: usize = super::MAX_BATCH;
const MAX_STEPS: usize = super::MAX_ACTIVE;
const MAX_BATCH_STEPS: usize = MAX_BATCH * MAX_STEPS;
const MAX_QUEUE_LEN: usize = 256;
const MAX_MACHINE_LEN: usize = 256;

fn invalid(message: &str) -> sqlx::Error {
    assert!(!message.is_empty());
    assert!(message.len() <= 256);
    sqlx::Error::Protocol(message.to_owned().into())
}

fn validate_step(step: &super::super::types::QueuedStep) -> Result<(), sqlx::Error> {
    assert!(step.firing >= 0);
    assert!(step.attempt >= 0);
    assert!(step.queue.len() >= 1);
    assert!(step.queue.len() <= MAX_QUEUE_LEN);
    assert!(step.machine.len() <= MAX_MACHINE_LEN);
    assert!(step.body.len() <= MAX_PAYLOAD);
    Ok(())
}

fn local_set(local: &[(i64, i32)]) -> Result<BTreeSet<(i64, i32)>, sqlx::Error> {
    if local.len() > MAX_STEPS {
        return Err(invalid("local dispatch limit exceeded"));
    }
    let mut set = BTreeSet::new();
    for &(firing, attempt) in local {
        if firing < 0 || attempt < 0 {
            return Err(invalid("invalid local dispatch key"));
        }
        if !set.insert((firing, attempt)) {
            return Err(invalid("duplicate local dispatch key"));
        }
    }
    assert!(set.len() <= local.len());
    Ok(set)
}

struct Columns {
    run_ids: Vec<uuid::Uuid>,
    executions: Vec<i32>,
    firings: Vec<i64>,
    attempts: Vec<i32>,
    shards: Vec<i16>,
    queues: Vec<String>,
    machines: Vec<String>,
    repeats: Vec<String>,
    bodies: Vec<Vec<u8>>,
    states: Vec<String>,
    local_leases: Vec<Option<i64>>,
    reservations: Vec<i64>,
    record_seqs: Vec<i64>,
    started: Vec<bool>,
}

fn push_step(
    cols: &mut Columns,
    lease: &Lease,
    step: &super::super::types::QueuedStep,
    is_local: bool,
    packed: Vec<u8>,
    reserve: i64,
) {
    assert!(reserve >= 0);
    assert!(cols.run_ids.len() == cols.executions.len());
    assert!(cols.run_ids.len() == cols.firings.len());
    assert!(cols.run_ids.len() == cols.attempts.len());
    assert!(cols.run_ids.len() == cols.shards.len());
    assert!(cols.run_ids.len() == cols.queues.len());
    assert!(cols.run_ids.len() == cols.machines.len());
    assert!(cols.run_ids.len() == cols.repeats.len());
    assert!(cols.run_ids.len() == cols.bodies.len());
    assert!(cols.run_ids.len() == cols.states.len());
    assert!(cols.run_ids.len() == cols.local_leases.len());
    assert!(cols.run_ids.len() == cols.reservations.len());
    assert!(cols.run_ids.len() == cols.record_seqs.len());
    assert!(cols.run_ids.len() == cols.started.len());
    cols.run_ids.push(lease.run_id);
    cols.executions.push(lease.execution);
    cols.firings.push(step.firing);
    cols.attempts.push(step.attempt);
    cols.shards.push(lease.shard);
    cols.queues.push(step.queue.clone());
    cols.machines.push(step.machine.clone());
    cols.repeats.push(step.repeat.as_str().to_owned());
    cols.bodies.push(packed);
    cols.states.push(if is_local {
        "running".to_owned()
    } else {
        "queued".to_owned()
    });
    cols.local_leases
        .push(if is_local { Some(lease.lease_no) } else { None });
    cols.reservations.push(reserve);
    cols.record_seqs.push(lease.next_seq);
    cols.started.push(is_local);
    assert!(cols.run_ids.len() == cols.executions.len());
    assert!(cols.run_ids.len() == cols.firings.len());
    assert!(cols.run_ids.len() == cols.attempts.len());
    assert!(cols.run_ids.len() == cols.shards.len());
    assert!(cols.run_ids.len() == cols.queues.len());
    assert!(cols.run_ids.len() == cols.machines.len());
    assert!(cols.run_ids.len() == cols.repeats.len());
    assert!(cols.run_ids.len() == cols.bodies.len());
    assert!(cols.run_ids.len() == cols.states.len());
    assert!(cols.run_ids.len() == cols.local_leases.len());
    assert!(cols.run_ids.len() == cols.reservations.len());
    assert!(cols.run_ids.len() == cols.record_seqs.len());
}

fn collect(cols: &mut Columns, lease: &Lease, save: &Save) -> Result<(), sqlx::Error> {
    assert!(save.steps.len() <= MAX_STEPS);
    assert!(save.reservations.len() <= save.steps.len());
    let mut local = local_set(&save.local)?;
    let mut reservations = save.reservations.iter().peekable();
    for step in &save.steps {
        validate_step(step)?;
        let is_local = local.remove(&(step.firing, step.attempt));
        if step.queue == "wait" && is_local {
            return Err(invalid("wait step cannot be local"));
        }
        let reserve = match reservations.peek() {
            Some((firing, attempt, cost)) if *firing == step.firing && *attempt == step.attempt => {
                let cost = *cost;
                reservations.next();
                cost
            }
            _ => 0,
        };
        if reserve != 0 && step.queue != "model" {
            return Err(invalid("reservation on a non-model step"));
        }
        let packed = codec::pack(&step.body)?;
        push_step(cols, lease, step, is_local, packed, reserve);
    }
    if reservations.next().is_some() {
        return Err(invalid("reservation is not a step"));
    }
    if !local.is_empty() {
        return Err(invalid("local dispatch key is not a step"));
    }
    Ok(())
}

async fn insert_columns(
    tx: &mut Transaction<'_, Postgres>,
    cols: &Columns,
) -> Result<(), sqlx::Error> {
    assert!(cols.run_ids.len() >= 1);
    assert!(cols.run_ids.len() <= MAX_BATCH_STEPS);
    assert!(cols.run_ids.len() == cols.executions.len());
    assert!(cols.run_ids.len() == cols.firings.len());
    assert!(cols.run_ids.len() == cols.attempts.len());
    assert!(cols.run_ids.len() == cols.shards.len());
    assert!(cols.run_ids.len() == cols.queues.len());
    assert!(cols.run_ids.len() == cols.machines.len());
    assert!(cols.run_ids.len() == cols.repeats.len());
    assert!(cols.run_ids.len() == cols.bodies.len());
    assert!(cols.run_ids.len() == cols.states.len());
    assert!(cols.run_ids.len() == cols.local_leases.len());
    assert!(cols.run_ids.len() == cols.reservations.len());
    assert!(cols.run_ids.len() == cols.record_seqs.len());
    let result = sqlx::query(
        "WITH input AS (
             SELECT * FROM UNNEST($1::uuid[], $2::integer[], $3::bigint[], $4::integer[], $5::smallint[], $6::text[], $7::text[], $8::text[], $9::bytea[], $10::text[], $11::bigint[], $12::bigint[], $13::bigint[], $14::boolean[])
                 AS e(run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, local_lease, reserve, record_seq, started)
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
            (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, local_lease, reserved_microusd, record_seq, started_at)
        SELECT i.run_id, i.execution, i.firing, i.attempt, i.shard, i.queue, i.machine, i.repeat, i.body, i.state, i.local_lease, i.reserve, i.record_seq,
               CASE WHEN i.started THEN clock_timestamp() ELSE NULL END
         FROM input i JOIN allowed a ON a.run_id=i.run_id AND a.execution=i.execution",
    )
    .bind(&cols.run_ids)
    .bind(&cols.executions)
    .bind(&cols.firings)
    .bind(&cols.attempts)
    .bind(&cols.shards)
    .bind(&cols.queues)
    .bind(&cols.machines)
    .bind(&cols.repeats)
    .bind(&cols.bodies)
    .bind(&cols.states)
    .bind(&cols.local_leases)
    .bind(&cols.reservations)
    .bind(&cols.record_seqs)
    .bind(&cols.started)
    .execute(&mut **tx)
    .await?;
    let expected =
        u64::try_from(cols.run_ids.len()).map_err(|_| invalid("step insert count overflow"))?;
    assert!(expected >= 1);
    let max_batch =
        u64::try_from(MAX_BATCH_STEPS).map_err(|_| invalid("step insert count overflow"))?;
    assert!(expected <= max_batch);
    if result.rows_affected() != expected {
        return Err(invalid("step insert count mismatch"));
    }
    Ok(())
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    assert!(batch.len() <= MAX_BATCH);
    let mut cols = Columns {
        run_ids: Vec::new(),
        executions: Vec::new(),
        firings: Vec::new(),
        attempts: Vec::new(),
        shards: Vec::new(),
        queues: Vec::new(),
        machines: Vec::new(),
        repeats: Vec::new(),
        bodies: Vec::new(),
        states: Vec::new(),
        local_leases: Vec::new(),
        reservations: Vec::new(),
        record_seqs: Vec::new(),
        started: Vec::new(),
    };
    for (lease, save) in batch {
        collect(&mut cols, lease, save)?;
    }
    if cols.run_ids.is_empty() {
        return Ok(());
    }
    insert_columns(tx, &cols).await
}
