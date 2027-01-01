use sha2::Digest;
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::codec;
use super::types::{Lease, Record};

const MAX_RECORDS: i64 = 100_000;
const MAX_LOG_BYTES: i64 = 64 * 1024 * 1024;
const PAGE_SIZE: i64 = 64;

const MAX_REPLAY_RECORD_PREALLOC: usize = 100_000;

struct RunFields {
    digest: Vec<u8>,
    execution: i32,
    next_seq: i64,
    log_bytes: i64,
}

struct PageRequest {
    log_bytes: i64,
    from_seq: i64,
    verified_prefix_bytes: Option<i64>,
}

struct PageState {
    expected: i64,
    bytes: i64,
    cursor: i64,
    records: Vec<Record>,
}

pub async fn load(pool: &PgPool, lease: &Lease) -> Result<(String, Vec<Record>), sqlx::Error> {
    let mut tx = begin_read(pool).await?;
    let run = checked_run(&mut tx, lease, false).await?;
    let graph = fetch_graph(&mut tx, &run.digest).await?;
    let records = page_records(
        &mut tx,
        lease,
        &PageRequest {
            log_bytes: run.log_bytes,
            from_seq: 0,
            verified_prefix_bytes: None,
        },
    )
    .await?;
    tx.commit().await?;
    Ok((graph, records))
}

pub async fn tail(pool: &PgPool, lease: &Lease, from_seq: i64) -> Result<Vec<Record>, sqlx::Error> {
    let mut tx = begin_read(pool).await?;
    let run = checked_run(&mut tx, lease, false).await?;
    let records = page_records(
        &mut tx,
        lease,
        &PageRequest {
            log_bytes: run.log_bytes,
            from_seq,
            verified_prefix_bytes: None,
        },
    )
    .await?;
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
    let run = checked_run(&mut tx, lease, true).await?;
    let records = page_records(
        &mut tx,
        lease,
        &PageRequest {
            log_bytes: run.log_bytes,
            from_seq,
            verified_prefix_bytes: Some(prefix_bytes),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(records)
}

async fn begin_read(pool: &PgPool) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn checked_run(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    verify_graph: bool,
) -> Result<RunFields, sqlx::Error> {
    let row = run_row(tx, lease, verify_graph).await?;
    let digest: Vec<u8> = row.try_get("graph_digest")?;
    let execution: i32 = row.try_get("execution")?;
    let next_seq: i64 = row.try_get("next_seq")?;
    let log_bytes: i64 = row.try_get("log_bytes")?;
    fence(
        &row,
        lease,
        &RunFields {
            digest: digest.clone(),
            execution,
            next_seq,
            log_bytes,
        },
    )?;
    if verify_graph {
        verify_graph_digest(&row).await?;
    }
    validate_run_bounds(next_seq, log_bytes)?;
    Ok(RunFields {
        digest,
        execution,
        next_seq,
        log_bytes,
    })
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

async fn fetch_graph(
    tx: &mut Transaction<'_, Postgres>,
    digest: &[u8],
) -> Result<String, sqlx::Error> {
    let graph_row = sqlx::query("SELECT source, body FROM flow.graph WHERE digest = $1")
        .bind(digest)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| corrupt("missing graph"))?;
    let graph: String = graph_row.try_get("source")?;
    let compiled: Vec<u8> = graph_row.try_get("body")?;
    let computed = sha2::Sha256::digest(&compiled);
    if &computed[..] != digest {
        return Err(corrupt("graph digest mismatch"));
    }
    Ok(graph)
}

async fn verify_graph_digest(row: &sqlx::postgres::PgRow) -> Result<(), sqlx::Error> {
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
    request: &PageRequest,
) -> Result<Vec<Record>, sqlx::Error> {
    let (expected, bytes) = match request.verified_prefix_bytes {
        Some(prefix) => (request.from_seq, prefix),
        None => (0, 0),
    };
    if !(0..=lease.next_seq).contains(&request.from_seq)
        || !(0..=request.log_bytes).contains(&bytes)
    {
        return Err(corrupt("record bounds"));
    }
    let page_size = usize::try_from(PAGE_SIZE).map_err(|_| corrupt("page size"))?;
    let capacity = match usize::try_from(lease.next_seq - request.from_seq) {
        Ok(value) => value.min(MAX_REPLAY_RECORD_PREALLOC),
        Err(_) => return Err(corrupt("record bounds")),
    };
    let mut state = PageState {
        expected,
        bytes,
        cursor: expected,
        records: Vec::with_capacity(capacity),
    };
    let remaining = lease.next_seq - state.expected;
    let max_pages = (remaining / PAGE_SIZE) + 2;
    for _ in 0..max_pages {
        let rows = sqlx::query(
            "SELECT first_seq, count,
                    CASE WHEN SUM(octet_length(body)) OVER (ORDER BY first_seq ROWS UNBOUNDED PRECEDING) <= $5
                         THEN body END AS body
             FROM (SELECT first_seq, count, body FROM flow.record
                   WHERE run_id = $1 AND execution = $2 AND first_seq >= $3
                   ORDER BY first_seq LIMIT $4) page
             ORDER BY first_seq",
        )
        .bind(lease.run_id)
        .bind(lease.execution)
        .bind(state.cursor)
        .bind(PAGE_SIZE)
        .bind(request.log_bytes - state.bytes)
        .fetch_all(&mut **tx)
        .await?;
        let page_len = rows.len();
        for row in rows {
            apply_row(&mut state, lease, request.from_seq, row)?;
        }
        if page_len < page_size {
            break;
        }
    }
    if state.expected != lease.next_seq {
        return Err(corrupt("record gap"));
    }
    if state.bytes != request.log_bytes {
        return Err(corrupt("log byte count mismatch"));
    }
    Ok(state.records)
}

fn apply_row(
    state: &mut PageState,
    lease: &Lease,
    from_seq: i64,
    row: sqlx::postgres::PgRow,
) -> Result<(), sqlx::Error> {
    let first: i64 = row.try_get("first_seq")?;
    let count: i32 = row.try_get("count")?;
    if count <= 0 {
        return Err(corrupt("record bounds"));
    }
    if first != state.expected {
        return Err(corrupt(if first > state.expected {
            "record gap"
        } else {
            "record overlap"
        }));
    }
    let end = first
        .checked_add(i64::from(count))
        .ok_or_else(|| corrupt("record bounds"))?;
    if end > lease.next_seq {
        return Err(corrupt("extraneous record"));
    }
    let body = row
        .try_get::<Option<&[u8]>, _>("body")?
        .ok_or_else(|| corrupt("log byte count mismatch"))?;
    let body_len = i64::try_from(body.len()).map_err(|_| corrupt("log byte overflow"))?;
    state.bytes = state
        .bytes
        .checked_add(body_len)
        .ok_or_else(|| corrupt("log byte overflow"))?;
    let batch = codec::decode(body)?;
    if batch.len() != usize::try_from(count).map_err(|_| corrupt("record count mismatch"))? {
        return Err(corrupt("record count mismatch"));
    }
    if end > from_seq {
        let skip =
            usize::try_from((from_seq - first).max(0)).map_err(|_| corrupt("record bounds"))?;
        state.records.extend(batch.into_iter().skip(skip));
    }
    state.expected = end;
    state.cursor = end;
    assert!(state.expected == end);
    assert!(state.cursor == end);
    Ok(())
}

fn validate_run_bounds(next_seq: i64, log_bytes: i64) -> Result<(), sqlx::Error> {
    if !(0..=MAX_RECORDS).contains(&next_seq) || !(0..=MAX_LOG_BYTES).contains(&log_bytes) {
        return Err(corrupt("record count bounds"));
    }
    Ok(())
}

fn fence(row: &sqlx::postgres::PgRow, lease: &Lease, run: &RunFields) -> Result<(), sqlx::Error> {
    let owner: Option<String> = row.try_get("lease_owner")?;
    let live: bool = row.try_get("live")?;
    let version: i32 = row.try_get("engine_version")?;
    let status: String = row.try_get("status")?;
    let lease_no: i64 = row.try_get("lease_no")?;
    let shard: i16 = row.try_get("shard")?;
    if run.execution != lease.execution
        || shard != lease.shard
        || run.next_seq != lease.next_seq
        || run.digest != lease.digest
        || run.log_bytes < 0
        || run.log_bytes > MAX_LOG_BYTES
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
