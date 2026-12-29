use sha2::Digest;
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::codec;
use super::types::{Lease, Record};

const MAX_RECORDS: i64 = 100_000;
const MAX_LOG_BYTES: i64 = 64 * 1024 * 1024;
const PAGE_SIZE: i64 = 64;

pub async fn load(pool: &PgPool, lease: &Lease) -> Result<(String, Vec<Record>), sqlx::Error> {
    let mut tx = begin_read(pool).await?;
    let run = run_row(&mut tx, lease, false).await?;
    let digest: Vec<u8> = run.try_get("graph_digest")?;
    let execution: i32 = run.try_get("execution")?;
    let next_seq: i64 = run.try_get("next_seq")?;
    let log_bytes: i64 = run.try_get("log_bytes")?;
    fence(&run, lease, execution, next_seq, log_bytes, &digest)?;
    validate_run_bounds(next_seq, log_bytes)?;
    let graph_row = sqlx::query("SELECT source, body FROM flow.graph WHERE digest = $1")
        .bind(&digest)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| corrupt("missing graph"))?;
    let graph: String = graph_row.try_get("source")?;
    let compiled: Vec<u8> = graph_row.try_get("body")?;
    if sha2::Sha256::digest(&compiled)[..] != digest[..] {
        return Err(corrupt("graph digest mismatch"));
    }
    let (records, bytes) = page_records(&mut tx, lease, execution, 0, next_seq, None).await?;
    if bytes != log_bytes {
        return Err(corrupt("log byte count mismatch"));
    }
    tx.commit().await?;
    Ok((graph, records))
}

pub async fn tail(pool: &PgPool, lease: &Lease, from_seq: i64) -> Result<Vec<Record>, sqlx::Error> {
    let mut tx = begin_read(pool).await?;
    let run = run_row(&mut tx, lease, false).await?;
    let digest: Vec<u8> = run.try_get("graph_digest")?;
    let execution: i32 = run.try_get("execution")?;
    let next_seq: i64 = run.try_get("next_seq")?;
    let log_bytes: i64 = run.try_get("log_bytes")?;
    fence(&run, lease, execution, next_seq, log_bytes, &digest)?;
    validate_run_bounds(next_seq, log_bytes)?;
    if !(0..=next_seq).contains(&from_seq) {
        return Err(corrupt("record bounds"));
    }
    if from_seq == next_seq {
        verify_empty_tail(&mut tx, lease, execution, next_seq, log_bytes).await?;
        tx.commit().await?;
        return Ok(Vec::new());
    }
    let initial = sqlx::query("SELECT first_seq, count, CASE WHEN octet_length(body) <= $4 THEN body ELSE NULL END AS body FROM flow.record WHERE run_id = $1 AND execution = $2 AND first_seq <= $3 ORDER BY first_seq DESC LIMIT 1")
        .bind(lease.run_id)
        .bind(execution)
        .bind(from_seq)
        .bind(MAX_LOG_BYTES)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| corrupt("record gap"))?;
    let initial_first: i64 = initial.try_get("first_seq")?;
    let overlap: Option<i64> = sqlx::query_scalar::<_, i64>("SELECT 1 FROM flow.record WHERE run_id = $1 AND execution = $2 AND first_seq < $3 AND CAST(first_seq AS numeric) + count > CAST($3 AS numeric) LIMIT 1")
        .bind(lease.run_id).bind(execution).bind(initial_first)
        .fetch_optional(&mut *tx).await?;
    if overlap.is_some() {
        return Err(corrupt("record overlap"));
    }
    let (records, bytes) =
        page_records(&mut tx, lease, execution, from_seq, next_seq, Some(initial)).await?;
    if bytes > log_bytes {
        return Err(corrupt("log byte count mismatch"));
    }
    if from_seq == 0 && bytes != log_bytes {
        return Err(corrupt("log byte count mismatch"));
    }
    if initial_first == 0 && bytes != log_bytes {
        return Err(corrupt("log byte count mismatch"));
    }
    tx.commit().await?;
    Ok(records)
}

pub(super) async fn recovery_tail(
    pool: &PgPool,
    lease: &Lease,
    from_seq: i64,
    prefix_bytes: i64,
) -> Result<Vec<Record>, sqlx::Error> {
    let mut tx = begin_read(pool).await?;
    let run = run_row(&mut tx, lease, true).await?;
    let digest: Vec<u8> = run.try_get("graph_digest")?;
    let execution: i32 = run.try_get("execution")?;
    let next_seq: i64 = run.try_get("next_seq")?;
    let log_bytes: i64 = run.try_get("log_bytes")?;
    fence(&run, lease, execution, next_seq, log_bytes, &digest)?;
    verify_graph_digest(&run)?;
    validate_run_bounds(next_seq, log_bytes)?;
    if !(0..=next_seq).contains(&from_seq) || !(0..=log_bytes).contains(&prefix_bytes) {
        return Err(corrupt("record bounds"));
    }
    if from_seq == next_seq {
        if prefix_bytes != log_bytes {
            return Err(corrupt("log byte count mismatch"));
        }
        verify_empty_tail(&mut tx, lease, execution, next_seq, log_bytes).await?;
        tx.commit().await?;
        return Ok(Vec::new());
    }
    let initial = {
        Some(sqlx::query("SELECT first_seq, count, CASE WHEN octet_length(body) <= $4 THEN body ELSE NULL END AS body FROM flow.record WHERE run_id = $1 AND execution = $2 AND first_seq <= $3 ORDER BY first_seq DESC LIMIT 1")
            .bind(lease.run_id).bind(execution).bind(from_seq).bind(MAX_LOG_BYTES)
            .fetch_optional(&mut *tx).await?.ok_or_else(|| corrupt("record gap"))?)
    };
    let initial_first: i64 = initial
        .as_ref()
        .map(|row| row.try_get("first_seq"))
        .transpose()?
        .ok_or_else(|| corrupt("record gap"))?;
    let overlap: Option<i64> = sqlx::query_scalar::<_, i64>("SELECT 1 FROM flow.record WHERE run_id = $1 AND execution = $2 AND first_seq < $3 AND CAST(first_seq AS numeric) + count > CAST($3 AS numeric) LIMIT 1")
        .bind(lease.run_id).bind(execution).bind(initial_first)
        .fetch_optional(&mut *tx).await?;
    if overlap.is_some() {
        return Err(corrupt("record overlap"));
    }
    let (records, tail_bytes) =
        page_records(&mut tx, lease, execution, from_seq, next_seq, initial).await?;
    if prefix_bytes.checked_add(tail_bytes) != Some(log_bytes) {
        return Err(corrupt("log byte count mismatch"));
    }
    tx.commit().await?;
    Ok(records)
}

async fn verify_empty_tail(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    execution: i32,
    next_seq: i64,
    log_bytes: i64,
) -> Result<(), sqlx::Error> {
    let last = sqlx::query("SELECT first_seq, count FROM flow.record WHERE run_id = $1 AND execution = $2 ORDER BY first_seq DESC LIMIT 1")
        .bind(lease.run_id)
        .bind(execution)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = last else {
        if next_seq != 0 {
            return Err(corrupt("record gap"));
        }
        if log_bytes != 0 {
            return Err(corrupt("log byte count mismatch"));
        }
        return Ok(());
    };
    let first: i64 = row.try_get("first_seq")?;
    let count: i32 = row.try_get("count")?;
    if first < 0 || count <= 0 {
        return Err(corrupt("record bounds"));
    }
    if first >= next_seq {
        return Err(corrupt("extraneous record"));
    }
    let end = first
        .checked_add(i64::from(count))
        .ok_or_else(|| corrupt("record bounds"))?;
    if end != next_seq {
        return Err(corrupt(if end > next_seq {
            "extraneous record"
        } else {
            "record gap"
        }));
    }
    Ok(())
}

async fn begin_read(pool: &PgPool) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn run_row(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    verify_graph: bool,
) -> Result<sqlx::postgres::PgRow, sqlx::Error> {
    let query = if verify_graph {
        sqlx::query(
            "SELECT r.graph_digest, r.shard, r.execution, r.next_seq, r.log_bytes, s.lease_no, s.lease_owner, s.lease_until > clock_timestamp() AS live, r.engine_version, r.status, g.digest IS NOT NULL AS graph_present, sha256(g.body) = r.graph_digest AS graph_digest_matches FROM flow.run r JOIN flow.shard s ON s.shard = r.shard LEFT JOIN flow.graph g ON g.digest = r.graph_digest WHERE r.run_id = $1",
        )
    } else {
        sqlx::query(
            "SELECT r.graph_digest, r.shard, r.execution, r.next_seq, r.log_bytes, s.lease_no, s.lease_owner, s.lease_until > clock_timestamp() AS live, r.engine_version, r.status FROM flow.run r JOIN flow.shard s ON s.shard = r.shard WHERE r.run_id = $1",
        )
    };
    query
        .bind(lease.run_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| corrupt("missing run"))
}
fn verify_graph_digest(row: &sqlx::postgres::PgRow) -> Result<(), sqlx::Error> {
    let present: bool = row.try_get("graph_present")?;
    if !present {
        return Err(corrupt("missing graph"));
    }
    let matches: Option<bool> = row.try_get("graph_digest_matches")?;
    if matches != Some(true) {
        return Err(corrupt("graph digest mismatch"));
    }
    Ok(())
}

async fn page_records(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    execution: i32,
    mut expected: i64,
    next_seq: i64,
    initial: Option<sqlx::postgres::PgRow>,
) -> Result<(Vec<Record>, i64), sqlx::Error> {
    let capacity = usize::try_from(next_seq - expected).map_err(|_| corrupt("record bounds"))?;
    let mut records = Vec::with_capacity(capacity);
    let mut bytes = 0_i64;
    let mut cursor = None;
    let mut last_first = None;
    let mut first_page = true;
    let mut artificial_initial_page = initial.is_some();
    let mut page = initial.map(|row| vec![row]);
    loop {
        let rows = match page.take() {
            Some(rows) => rows,
            None => {
                let query = match cursor {
                    Some(_) => sqlx::query(
                        "SELECT first_seq, count, CASE WHEN SUM(octet_length(body)) OVER (ORDER BY first_seq ROWS UNBOUNDED PRECEDING) <= $5 THEN body ELSE NULL END AS body FROM (SELECT first_seq, count, body FROM flow.record WHERE run_id = $1 AND execution = $2 AND first_seq > $3 ORDER BY first_seq ASC LIMIT $4) page ORDER BY first_seq ASC",
                    ),
                    None => sqlx::query(
                        "SELECT first_seq, count, CASE WHEN SUM(octet_length(body)) OVER (ORDER BY first_seq ROWS UNBOUNDED PRECEDING) <= $4 THEN body ELSE NULL END AS body FROM (SELECT first_seq, count, body FROM flow.record WHERE run_id = $1 AND execution = $2 ORDER BY first_seq ASC LIMIT $3) page ORDER BY first_seq ASC",
                    ),
                };
                let rows = match cursor {
                    Some(cursor) => {
                        query
                            .bind(lease.run_id)
                            .bind(execution)
                            .bind(cursor)
                            .bind(PAGE_SIZE)
                            .bind(MAX_LOG_BYTES - bytes)
                            .fetch_all(&mut **tx)
                            .await?
                    }
                    None => {
                        query
                            .bind(lease.run_id)
                            .bind(execution)
                            .bind(PAGE_SIZE)
                            .bind(MAX_LOG_BYTES - bytes)
                            .fetch_all(&mut **tx)
                            .await?
                    }
                };
                rows
            }
        };
        if rows.is_empty() {
            if expected != next_seq {
                return Err(corrupt("record gap"));
            }
            break;
        }
        let page_len = rows.len();
        for row in rows {
            let first: i64 = row.try_get("first_seq")?;
            let count: i32 = row.try_get("count")?;
            let body: Option<Vec<u8>> = row.try_get("body")?;
            if count <= 0 || first < 0 {
                return Err(corrupt("record bounds"));
            }
            let count = i64::from(count);
            let end = first
                .checked_add(count)
                .ok_or_else(|| corrupt("record bounds"))?;
            if end > next_seq || first >= next_seq {
                return Err(corrupt("extraneous record"));
            }
            if last_first.is_some_and(|last| first <= last) {
                return Err(corrupt("record overlap"));
            }
            if first > expected {
                return Err(corrupt("record gap"));
            }
            if !first_page && last_first.is_some() && first < expected {
                return Err(corrupt("record overlap"));
            }
            let body = body.ok_or_else(|| corrupt("record frame too large"))?;
            bytes = bytes
                .checked_add(i64::try_from(body.len()).map_err(|_| corrupt("log byte overflow"))?)
                .ok_or_else(|| corrupt("log byte overflow"))?;
            if bytes > MAX_LOG_BYTES {
                return Err(corrupt("log byte limit"));
            }
            let batch = codec::decode(&body)?;
            if batch.len()
                != usize::try_from(count).map_err(|_| corrupt("record count mismatch"))?
            {
                return Err(corrupt("record count mismatch"));
            }
            let skip = usize::try_from(expected - first).map_err(|_| corrupt("record overlap"))?;
            if skip > batch.len() {
                return Err(corrupt("record gap"));
            }
            for record in batch.into_iter().skip(skip) {
                records.push(record);
            }
            expected = end;
            last_first = Some(first);
            cursor = Some(first);
            first_page = false;
        }
        if expected == next_seq
            && !artificial_initial_page
            && page_len < usize::try_from(PAGE_SIZE).map_err(|_| corrupt("page size"))?
        {
            break;
        }
        artificial_initial_page = false;
    }
    Ok((records, bytes))
}

fn validate_run_bounds(next_seq: i64, log_bytes: i64) -> Result<(), sqlx::Error> {
    if !(0..=MAX_RECORDS).contains(&next_seq) || !(0..=MAX_LOG_BYTES).contains(&log_bytes) {
        return Err(corrupt("record count bounds"));
    }
    Ok(())
}

fn fence(
    row: &sqlx::postgres::PgRow,
    lease: &Lease,
    execution: i32,
    next_seq: i64,
    log_bytes: i64,
    digest: &[u8],
) -> Result<(), sqlx::Error> {
    let owner: Option<String> = row.try_get("lease_owner")?;
    let live: bool = row.try_get("live")?;
    let version: i32 = row.try_get("engine_version")?;
    let status: String = row.try_get("status")?;
    let lease_no: i64 = row.try_get("lease_no")?;
    let shard: i16 = row.try_get("shard")?;
    if execution != lease.execution
        || shard != lease.shard
        || next_seq != lease.next_seq
        || digest != lease.digest.as_slice()
        || log_bytes < 0
        || log_bytes > MAX_LOG_BYTES
        || lease_no != lease.lease_no
        || owner.as_deref() != Some(lease.owner.as_str())
        || !live
        || version != lease.version
        || status != "running"
    {
        return Err(corrupt("stale lease"));
    }
    Ok(())
}

fn corrupt(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned())
}
