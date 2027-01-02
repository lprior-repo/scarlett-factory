use uuid::Uuid;

use sqlx::{Postgres, Transaction};
use super::types::{Record, StepKey};

#[derive(Debug, PartialEq, Eq)]
enum CheckpointError {
    NotCheckpoint,
    AttemptOverflow,
}

struct CheckpointOperation<'a> {
    run_id: Uuid,
    execution: i32,
    decision: &'a scarlett_flow::Event,
}

impl TryFrom<CheckpointOperation<'_>> for StepKey {
    type Error = CheckpointError;

    fn try_from(operation: CheckpointOperation<'_>) -> Result<Self, Self::Error> {
        let scarlett_flow::Event::Finished { firing, attempt, .. } = operation.decision else {
            return Err(CheckpointError::NotCheckpoint);
        };
        Ok(Self {
            run_id: operation.run_id,
            execution: operation.execution,
            firing: i64::from(firing.get()),
            attempt: i32::try_from(*attempt).map_err(|_| CheckpointError::AttemptOverflow)?,
        })
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;
    use scarlett_flow::{engine::{Outcome, Status}, ids::FiringId, Event};

    #[test]
    fn finished_operation_recovers_key_and_route_is_rejected() {
        let run_id = Uuid::from_u128(123);
        let firing = FiringId::new(7);
        let finished = Event::Finished {
            firing,
            attempt: 3,
            outcome: Outcome::new(Status::Success, serde_json::Value::Null),
        };
        let key = StepKey::try_from(CheckpointOperation { run_id, execution: 2, decision: &finished });
        assert_eq!(key, Ok(StepKey { run_id, execution: 2, firing: 7, attempt: 3 }));
        let route = Event::Routed { firing, attempt: 3, choices: Vec::new() };
        assert_eq!(StepKey::try_from(CheckpointOperation { run_id, execution: 2, decision: &route }), Err(CheckpointError::NotCheckpoint));
    }
}

#[derive(Debug)]
pub struct StreamAppend {
    pub run_id: Uuid,
    pub execution: i32,
    pub first_seq: i64,
    pub record_count: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamRange {
    pub run_id: Uuid,
    pub first_stream_seq: i64,
    pub last_stream_seq: i64,
}

pub async fn append_positioned(
    tx: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
    execution: i32,
    first_seq: i64,
    records: &[Record],
) -> Result<(), sqlx::Error> {
    let mut start = 0usize;
    for (index, record) in records.iter().enumerate() {
        if record.origin != "host" { continue; }
        let key = {
            let Ok(decision) = serde_json::from_str::<scarlett_flow::Event>(&record.body) else { continue; };
            match StepKey::try_from(CheckpointOperation { run_id, execution, decision: &decision }) {
                Ok(key) => key,
                Err(CheckpointError::NotCheckpoint) => continue,
                Err(CheckpointError::AttemptOverflow) => return Err(sqlx::Error::Protocol("attempt overflow".into())),
            }
        };
        let firing = key.firing;
        let attempt = key.attempt;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_run_stage_checkpoints c JOIN public.scarlett_api_runs r ON r.org=c.org AND r.project_id=c.project_id AND r.run_id=c.run_id WHERE c.run_id=$1 AND c.execution=$2 AND c.firing=$3 AND c.attempt=$4) AND NOT EXISTS (SELECT 1 FROM flow.run_stream_checkpoint p WHERE p.run_id=$1 AND p.execution=$2 AND p.firing=$3 AND p.attempt=$4)"
        ).bind(run_id).bind(execution).bind(firing).bind(attempt).fetch_one(&mut **tx).await?;
        if !exists { continue; }
        append_segment(tx, run_id, execution, first_seq, start, index + 1).await?;
        let seq: i64 = sqlx::query_scalar("UPDATE flow.run SET stream_head=stream_head+1 WHERE run_id=$1 RETURNING stream_head")
            .bind(run_id).fetch_one(&mut **tx).await?;
        sqlx::query("INSERT INTO flow.run_stream_checkpoint (run_id, stream_seq, execution, firing, attempt) VALUES ($1,$2,$3,$4,$5)")
            .bind(run_id).bind(seq).bind(execution).bind(firing).bind(attempt).execute(&mut **tx).await?;
        start = index + 1;
    }
    if start < records.len() { append_segment(tx, run_id, execution, first_seq, start, records.len()).await?; }
    Ok(())
}

async fn append_segment(tx: &mut Transaction<'_, Postgres>, run_id: Uuid, execution: i32, first_seq: i64, start: usize, end: usize) -> Result<(), sqlx::Error> {
    let count = i32::try_from(end - start).map_err(|_| sqlx::Error::Protocol("record count overflow".into()))?;
    let offset = i32::try_from(start).map_err(|_| sqlx::Error::Protocol("record offset overflow".into()))?;
    let head: i64 = sqlx::query_scalar("UPDATE flow.run SET stream_head=stream_head+$2 WHERE run_id=$1 RETURNING stream_head")
        .bind(run_id).bind(i64::from(count)).fetch_one(&mut **tx).await?;
    sqlx::query("INSERT INTO flow.run_stream (run_id,first_stream_seq,count,execution,first_record_seq,record_offset) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(run_id).bind(head-i64::from(count)+1).bind(count).bind(execution).bind(first_seq).bind(offset)
        .execute(&mut **tx).await?;
    Ok(())
}

pub async fn append_flow_records(
    tx: &mut Transaction<'_, Postgres>,
    items: &[StreamAppend],
) -> Result<Vec<StreamRange>, sqlx::Error> {
    let mut ranges = Vec::with_capacity(items.len());
    for item in items {
        if item.record_count <= 0 {
            return Err(sqlx::Error::Protocol(format!(
                "record_count must be positive, got {}",
                item.record_count
            )));
        }
        if item.first_seq < 0 {
            return Err(sqlx::Error::Protocol(format!(
                "first_seq must be non-negative, got {}",
                item.first_seq
            )));
        }
        let (first_stream_seq,): (i64,) = sqlx::query_as(
            "UPDATE flow.run SET stream_head = stream_head + $2 WHERE run_id = $1 RETURNING stream_head",
        )
        .bind(item.run_id)
        .bind(item.record_count as i64)
        .fetch_one(&mut **tx)
        .await?;
        let first_stream_seq = first_stream_seq - item.record_count as i64 + 1;
        sqlx::query(
            "INSERT INTO flow.run_stream (run_id, first_stream_seq, count, execution, first_record_seq) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(item.run_id)
        .bind(first_stream_seq)
        .bind(item.record_count)
        .bind(item.execution)
        .bind(item.first_seq)
        .execute(&mut **tx)
        .await?;
        ranges.push(StreamRange {
            run_id: item.run_id,
            first_stream_seq,
            last_stream_seq: first_stream_seq + item.record_count as i64 - 1,
        });
    }
    Ok(ranges)
}
