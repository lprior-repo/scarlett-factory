use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::types::{Lease, Save};

const SNAPSHOT_RECORD_CADENCE: i64 = 500;
const SNAPSHOT_BYTE_CADENCE: i64 = 4 * 1024 * 1024;
const SNAPSHOT_MAX_BYTES: usize = 64 * 1024 * 1024;
const SNAPSHOT_MAX_STATE_LEN: usize = 2_147_483_647;

const fn snapshot_len_allowed(len: usize) -> bool {
    len <= SNAPSHOT_MAX_BYTES
}

#[derive(Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub next_seq: i64,
    pub log_bytes: i64,
    pub state: Vec<u8>,
}

struct ChecksumContext {
    next_seq: i64,
    log_bytes: i64,
    run_next_seq: i64,
    run_log_bytes: i64,
}

type StagedRow = (uuid::Uuid, i32, i64, i32, i64, Vec<u8>, [u8; 32]);

async fn checksum(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    ctx: &ChecksumContext,
    state: &[u8],
) -> Result<Option<[u8; 32]>, sqlx::Error> {
    assert!(ctx.next_seq >= 0, "snapshot next_seq must be non-negative");
    assert!(
        ctx.log_bytes >= 0,
        "snapshot log_bytes must be non-negative"
    );
    assert!(
        ctx.run_next_seq >= ctx.next_seq && ctx.run_log_bytes >= ctx.log_bytes,
        "run progress must not trail snapshot progress"
    );
    let digest_len = u64::try_from(lease.digest.len())
        .map_err(|_| sqlx::Error::Protocol("digest length overflow".into()))?;
    let mut hasher = Sha256::new();
    hasher.update(b"scarlett.flow.snapshot.v2\0");
    hasher.update(lease.run_id.as_bytes());
    hasher.update(lease.execution.to_be_bytes());
    hasher.update(lease.version.to_be_bytes());
    hasher.update(digest_len.to_be_bytes());
    hasher.update(&lease.digest);
    hasher.update(ctx.next_seq.to_be_bytes());
    hasher.update(ctx.log_bytes.to_be_bytes());
    let matched = fold_frames(tx, lease, ctx, &mut hasher).await?;
    if !matched {
        return Ok(None);
    }
    let state_len = u64::try_from(state.len())
        .map_err(|_| sqlx::Error::Protocol("state length overflow".into()))?;
    hasher.update(state_len.to_be_bytes());
    hasher.update(state);
    Ok(Some(hasher.finalize().into()))
}

async fn fold_frames(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    ctx: &ChecksumContext,
    hasher: &mut Sha256,
) -> Result<bool, sqlx::Error> {
    let frame_limit = ctx.run_next_seq.saturating_add(1);
    let mut frames = sqlx::query(
        r#"SELECT first_seq, count,
                  CASE WHEN sum(octet_length(body)) OVER (ORDER BY first_seq) <= $3
                       THEN body END AS body
           FROM flow.record
           WHERE run_id = $1 AND execution = $2
           ORDER BY first_seq LIMIT $4"#,
    )
    .bind(lease.run_id)
    .bind(lease.execution)
    .bind(ctx.run_log_bytes)
    .bind(frame_limit)
    .fetch(&mut **tx);
    let mut expected = 0_i64;
    let mut bytes = 0_i64;
    let mut prefix_bytes = 0_i64;
    let mut served = 0_i64;
    while let Some(frame) = frames.try_next().await? {
        served = served.saturating_add(1);
        if served > frame_limit {
            return Ok(false);
        }
        let first: i64 = frame.try_get("first_seq")?;
        let count: i32 = frame.try_get("count")?;
        let Some(body) = frame.try_get::<Option<&[u8]>, _>("body")? else {
            return Ok(false);
        };
        if first != expected
            || count <= 0
            || first > ctx.run_next_seq
            || i64::from(count) > ctx.run_next_seq.saturating_sub(first)
        {
            return Ok(false);
        }
        let Ok(frame_count) = usize::try_from(i64::from(count)) else {
            return Ok(false);
        };
        expected += i64::from(count);
        if first < ctx.next_seq && expected > ctx.next_seq {
            return Ok(false);
        }
        if !super::codec::decode(body).is_ok_and(|records| records.len() == frame_count) {
            return Ok(false);
        }
        let Ok(body_len) = i64::try_from(body.len()) else {
            return Ok(false);
        };
        bytes += body_len;
        if first < ctx.next_seq {
            let body_u64 = u64::try_from(body.len())
                .map_err(|_| sqlx::Error::Protocol("frame length overflow".into()))?;
            prefix_bytes = bytes;
            hasher.update(first.to_be_bytes());
            hasher.update(count.to_be_bytes());
            hasher.update(body_u64.to_be_bytes());
            hasher.update(body);
        }
    }
    Ok(expected == ctx.run_next_seq && bytes == ctx.run_log_bytes && prefix_bytes == ctx.log_bytes)
}

pub(super) async fn save_batch(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
    total_log_bytes: &[i64],
) -> Result<(), sqlx::Error> {
    if batch.len() != total_log_bytes.len() {
        return Err(sqlx::Error::Protocol(
            "snapshot totals length mismatch".into(),
        ));
    }
    let next_seqs: Vec<i64> = batch
        .iter()
        .map(|(lease, save)| {
            let count = i64::try_from(save.records.len())
                .map_err(|_| sqlx::Error::Protocol("record count overflow".into()))?;
            lease
                .next_seq
                .checked_add(count)
                .ok_or_else(|| sqlx::Error::Protocol("sequence overflow".into()))
        })
        .collect::<Result<_, _>>()?;
    assert_eq!(next_seqs.len(), batch.len(), "one next_seq per batch entry");
    assert!(
        next_seqs.iter().all(|seq| *seq >= 0),
        "computed next_seq must be non-negative"
    );
    save_batch_with_totals(tx, batch, &next_seqs, total_log_bytes).await
}

async fn save_batch_with_totals(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
    next_seqs: &[i64],
    total_log_bytes: &[i64],
) -> Result<(), sqlx::Error> {
    assert_eq!(
        batch.len(),
        next_seqs.len(),
        "next_seqs length matches batch"
    );
    assert_eq!(
        batch.len(),
        total_log_bytes.len(),
        "totals length matches batch"
    );
    if batch.is_empty() {
        return Ok(());
    }
    let active = active_entries(batch);
    assert!(active.len() <= batch.len(), "active subset of batch");
    if active.is_empty() {
        return Ok(());
    }
    let prior = prior_snapshots(tx, &active).await?;
    let mut rows: Vec<StagedRow> = Vec::with_capacity(active.len());
    for entry in &active {
        if let Some(row) = stage_row(tx, entry, next_seqs, total_log_bytes, &prior).await? {
            rows.push(row);
        }
    }
    assert!(
        rows.len() <= active.len(),
        "staged subset of active entries"
    );
    insert_rows(tx, &rows).await
}

fn active_entries<'a>(batch: &[(&'a Lease, &'a Save)]) -> Vec<(usize, &'a Lease, &'a Save)> {
    batch
        .iter()
        .enumerate()
        .filter_map(|(index, (lease, save))| {
            save.snapshot
                .as_deref()
                .filter(|state| snapshot_len_allowed(state.len()))
                .map(|_| (index, *lease, *save))
        })
        .collect()
}

async fn prior_snapshots(
    tx: &mut Transaction<'_, Postgres>,
    active: &[(usize, &Lease, &Save)],
) -> Result<Vec<PgRow>, sqlx::Error> {
    let run_ids: Vec<uuid::Uuid> = active.iter().map(|(_, lease, _)| lease.run_id).collect();
    let executions: Vec<i32> = active.iter().map(|(_, lease, _)| lease.execution).collect();
    assert_eq!(run_ids.len(), active.len(), "one run_id per active entry");
    assert_eq!(
        executions.len(),
        active.len(),
        "one execution per active entry"
    );
    sqlx::query(
        "SELECT run_id, execution, engine_version, next_seq, log_bytes FROM flow.snapshot \
         WHERE (run_id, execution) IN (SELECT * FROM UNNEST($1::uuid[], $2::int4[])) \
           AND octet_length(state) <= 67108864",
    )
    .bind(&run_ids)
    .bind(&executions)
    .fetch_all(&mut **tx)
    .await
}

async fn stage_row(
    tx: &mut Transaction<'_, Postgres>,
    entry: &(usize, &Lease, &Save),
    next_seqs: &[i64],
    total_log_bytes: &[i64],
    prior: &[PgRow],
) -> Result<Option<StagedRow>, sqlx::Error> {
    let (index, lease, save) = *entry;
    let Some(state) = save.snapshot.as_deref() else {
        return Ok(None);
    };
    let Some(next_seq) = next_seqs.get(index).copied() else {
        return Err(sqlx::Error::Protocol("missing next_seq entry".into()));
    };
    let Some(log_bytes) = total_log_bytes.get(index).copied() else {
        return Err(sqlx::Error::Protocol("missing log_bytes entry".into()));
    };
    if next_seq < 0 || log_bytes < 0 || state.len() > SNAPSHOT_MAX_STATE_LEN {
        return Err(sqlx::Error::Protocol("invalid snapshot bounds".into()));
    }
    let (old_seq, old_bytes) = prior_progress(prior, lease)?;
    if !should_save(old_seq, old_bytes, next_seq, log_bytes)? {
        return Ok(None);
    }
    let ctx = ChecksumContext {
        next_seq,
        log_bytes,
        run_next_seq: next_seq,
        run_log_bytes: log_bytes,
    };
    let digest = checksum(tx, lease, &ctx, state)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("invalid snapshot record prefix".into()))?;
    Ok(Some((
        lease.run_id,
        lease.execution,
        next_seq,
        lease.version,
        log_bytes,
        state.to_vec(),
        digest,
    )))
}

fn prior_progress(
    prior: &[PgRow],
    lease: &Lease,
) -> Result<(Option<i64>, Option<i64>), sqlx::Error> {
    let old = prior.iter().find(|row| {
        match (
            row.try_get::<uuid::Uuid, _>("run_id"),
            row.try_get::<i32, _>("execution"),
            row.try_get::<i32, _>("engine_version"),
        ) {
            (Ok(run_id), Ok(execution), Ok(version)) => {
                run_id == lease.run_id && execution == lease.execution && version == lease.version
            }
            _ => false,
        }
    });
    let old_seq = old
        .map(|row| row.try_get::<i64, _>("next_seq"))
        .transpose()?;
    let old_bytes = old
        .map(|row| row.try_get::<i64, _>("log_bytes"))
        .transpose()?;
    Ok((old_seq, old_bytes))
}

fn should_save(
    old_seq: Option<i64>,
    old_bytes: Option<i64>,
    next_seq: i64,
    log_bytes: i64,
) -> Result<bool, sqlx::Error> {
    assert!(
        next_seq >= 0 && log_bytes >= 0,
        "candidate snapshot progress must be non-negative"
    );
    match (old_seq, old_bytes) {
        (None, _) => Ok(next_seq >= SNAPSHOT_RECORD_CADENCE || log_bytes >= SNAPSHOT_BYTE_CADENCE),
        (Some(previous_seq), Some(previous_bytes)) => Ok(next_seq.saturating_sub(previous_seq)
            >= SNAPSHOT_RECORD_CADENCE
            || log_bytes.saturating_sub(previous_bytes) >= SNAPSHOT_BYTE_CADENCE),
        _ => Err(sqlx::Error::Protocol(
            "incomplete snapshot cadence row".into(),
        )),
    }
}

async fn insert_rows(
    tx: &mut Transaction<'_, Postgres>,
    rows: &[StagedRow],
) -> Result<(), sqlx::Error> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut ids = Vec::with_capacity(rows.len());
    let mut exs = Vec::with_capacity(rows.len());
    let mut seqs = Vec::with_capacity(rows.len());
    let mut versions = Vec::with_capacity(rows.len());
    let mut bytes = Vec::with_capacity(rows.len());
    let mut states = Vec::with_capacity(rows.len());
    let mut checksums = Vec::with_capacity(rows.len());
    for (id, execution, seq, version, log_bytes, state, checksum) in rows {
        ids.push(*id);
        exs.push(*execution);
        seqs.push(*seq);
        versions.push(*version);
        bytes.push(*log_bytes);
        states.push(state.as_slice());
        checksums.push(checksum.as_slice());
    }
    assert_eq!(ids.len(), rows.len(), "one id per staged row");
    assert_eq!(checksums.len(), rows.len(), "one checksum per staged row");
    sqlx::query(
        "INSERT INTO flow.snapshot (run_id, execution, next_seq, engine_version, log_bytes, state, checksum) \
         SELECT * FROM UNNEST($1::uuid[], $2::int4[], $3::int8[], $4::int4[], $5::int8[], $6::bytea[], $7::bytea[]) \
         ON CONFLICT (run_id, execution) DO UPDATE SET next_seq = EXCLUDED.next_seq, engine_version = EXCLUDED.engine_version, log_bytes = EXCLUDED.log_bytes, state = EXCLUDED.state, checksum = EXCLUDED.checksum \
         WHERE flow.snapshot.engine_version <> EXCLUDED.engine_version
            OR (EXCLUDED.next_seq >= flow.snapshot.next_seq AND EXCLUDED.log_bytes >= flow.snapshot.log_bytes)",
    )
    .bind(ids)
    .bind(exs)
    .bind(seqs)
    .bind(versions)
    .bind(bytes)
    .bind(states)
    .bind(checksums)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn load(pool: &PgPool, lease: &Lease) -> Result<Option<Snapshot>, sqlx::Error> {
    let max_state_bytes = i32::try_from(SNAPSHOT_MAX_BYTES)
        .map_err(|_| sqlx::Error::Protocol("snapshot byte limit overflow".into()))?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query(
        r#"SELECT s.next_seq, s.log_bytes, s.state, s.checksum,
                  r.next_seq AS run_next_seq, r.log_bytes AS run_log_bytes
           FROM flow.snapshot s
           JOIN flow.run r ON r.run_id = s.run_id AND r.execution = s.execution
                          AND r.engine_version = s.engine_version
           WHERE s.run_id = $1 AND s.execution = $2 AND s.engine_version = $3
             AND r.graph_digest = $4 AND s.next_seq <= $5
             AND octet_length(s.state) <= $6
             AND s.next_seq BETWEEN 0 AND r.next_seq AND r.next_seq <= 100000
             AND s.log_bytes BETWEEN 0 AND r.log_bytes"#,
    )
    .bind(lease.run_id)
    .bind(lease.execution)
    .bind(lease.version)
    .bind(&lease.digest)
    .bind(lease.next_seq)
    .bind(max_state_bytes)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.commit().await?;
        return Ok(None);
    };
    let next_seq = row.try_get("next_seq")?;
    let log_bytes = row.try_get("log_bytes")?;
    let state: &[u8] = row.try_get("state")?;
    let stored: &[u8] = row.try_get("checksum")?;
    assert!(
        next_seq >= 0 && log_bytes >= 0,
        "loaded snapshot progress must be non-negative"
    );
    assert!(
        state.len() <= SNAPSHOT_MAX_BYTES,
        "loaded snapshot state within byte limit"
    );
    assert_eq!(stored.len(), 32, "stored checksum is a SHA-256 digest");
    let digest = checksum(
        &mut tx,
        lease,
        &ChecksumContext {
            next_seq,
            log_bytes,
            run_next_seq: row.try_get("run_next_seq")?,
            run_log_bytes: row.try_get("run_log_bytes")?,
        },
        state,
    )
    .await?;
    tx.commit().await?;
    if digest.as_ref().map(<[u8; 32]>::as_slice) != Some(stored) {
        return Ok(None);
    }
    Ok(Some(Snapshot {
        next_seq,
        log_bytes,
        state: state.to_vec(),
    }))
}
