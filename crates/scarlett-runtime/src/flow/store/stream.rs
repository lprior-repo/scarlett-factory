use uuid::Uuid;

use sqlx::{Postgres, Transaction};

#[derive(Debug)]
pub struct StreamAppend<'a> {
    pub run_id: Uuid,
    pub execution: i32,
    pub first_seq: i64,
    pub record_count: i32,
    pub packed_records: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamRange {
    pub run_id: Uuid,
    pub first_stream_seq: i64,
    pub last_stream_seq: i64,
}

pub async fn append_flow_records(
    tx: &mut Transaction<'_, Postgres>,
    items: &[StreamAppend<'_>],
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
