use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::types::{Lease, Save};

const SNAPSHOT_RECORD_CADENCE: i64 = 500;
const SNAPSHOT_BYTE_CADENCE: i64 = 4 * 1024 * 1024;
const SNAPSHOT_MAX_BYTES: usize = 64 * 1024 * 1024;

fn snapshot_len_allowed(len: usize) -> bool {
    len <= SNAPSHOT_MAX_BYTES
}

#[derive(Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub next_seq: i64,
    pub log_bytes: i64,
    pub state: Vec<u8>,
}

async fn checksum(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    next_seq: i64,
    log_bytes: i64,
    state: &[u8],
    run_next_seq: i64,
    run_log_bytes: i64,
) -> Result<Option<[u8; 32]>, sqlx::Error> {
    let mut hasher = Sha256::new();
    hasher.update(b"scarlett.flow.snapshot.v2\0");
    hasher.update(lease.run_id.as_bytes());
    hasher.update(lease.execution.to_be_bytes());
    hasher.update(lease.version.to_be_bytes());
    hasher.update((lease.digest.len() as u64).to_be_bytes());
    hasher.update(&lease.digest);
    hasher.update(next_seq.to_be_bytes());
    hasher.update(log_bytes.to_be_bytes());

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
    .bind(run_log_bytes)
    .bind(run_next_seq + 1)
    .fetch(&mut **tx);
    let mut expected = 0_i64;
    let mut bytes = 0_i64;
    let mut prefix_bytes = 0_i64;
    while let Some(frame) = frames.try_next().await? {
        let first: i64 = frame.try_get("first_seq")?;
        let count: i32 = frame.try_get("count")?;
        let Some(body) = frame.try_get::<Option<&[u8]>, _>("body")? else {
            return Ok(None);
        };
        if first != expected || count <= 0 || i64::from(count) > run_next_seq - first {
            return Ok(None);
        }
        expected += i64::from(count);
        if first < next_seq && expected > next_seq {
            return Ok(None);
        }
        if !super::codec::decode(body).is_ok_and(|records| records.len() == count as usize) {
            return Ok(None);
        }
        bytes += body.len() as i64;
        if first < next_seq {
            prefix_bytes = bytes;
            hasher.update(first.to_be_bytes());
            hasher.update(count.to_be_bytes());
            hasher.update((body.len() as u64).to_be_bytes());
            hasher.update(body);
        }
    }
    if expected != run_next_seq || bytes != run_log_bytes || prefix_bytes != log_bytes {
        return Ok(None);
    }
    hasher.update((state.len() as u64).to_be_bytes());
    hasher.update(state);
    Ok(Some(hasher.finalize().into()))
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
    save_batch_with_totals(tx, batch, &next_seqs, total_log_bytes).await
}

async fn save_batch_with_totals(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
    next_seqs: &[i64],
    total_log_bytes: &[i64],
) -> Result<(), sqlx::Error> {
    if batch.len() != next_seqs.len() || batch.len() != total_log_bytes.len() {
        return Err(sqlx::Error::Protocol(
            "snapshot batch length mismatch".into(),
        ));
    }
    if batch.is_empty() {
        return Ok(());
    }
    let active: Vec<(usize, &Lease, &Save)> = batch
        .iter()
        .enumerate()
        .filter_map(|(index, (lease, save))| {
            save.snapshot
                .as_deref()
                .filter(|state| snapshot_len_allowed(state.len()))
                .map(|_| (index, *lease, *save))
        })
        .collect();
    if active.is_empty() {
        return Ok(());
    }
    let run_ids: Vec<uuid::Uuid> = active.iter().map(|(_, lease, _)| lease.run_id).collect();
    let executions: Vec<i32> = active.iter().map(|(_, lease, _)| lease.execution).collect();
    let prior = sqlx::query(
        "SELECT run_id, execution, engine_version, next_seq, log_bytes FROM flow.snapshot \
         WHERE (run_id, execution) IN (SELECT * FROM UNNEST($1::uuid[], $2::int4[])) \
           AND octet_length(state) <= 67108864",
    )
    .bind(&run_ids)
    .bind(&executions)
    .fetch_all(&mut **tx)
    .await?;
    let mut rows = Vec::new();
    for (index, lease, save) in active {
        let Some(state) = save.snapshot.as_deref() else {
            continue;
        };
        let next_seq = next_seqs[index];
        let log_bytes = total_log_bytes[index];
        if next_seq < 0 || log_bytes < 0 || state.len() > i32::MAX as usize {
            return Err(sqlx::Error::Protocol("invalid snapshot bounds".into()));
        }
        let old = prior.iter().find(|row| {
            row.try_get::<uuid::Uuid, _>("run_id").ok() == Some(lease.run_id)
                && row.try_get::<i32, _>("execution").ok() == Some(lease.execution)
                && row.try_get::<i32, _>("engine_version").ok() == Some(lease.version)
        });
        let old_seq = old
            .map(|row| row.try_get::<i64, _>("next_seq"))
            .transpose()?;
        let old_bytes = old
            .map(|row| row.try_get::<i64, _>("log_bytes"))
            .transpose()?;
        let should_save = match (old_seq, old_bytes) {
            (None, _) => next_seq >= SNAPSHOT_RECORD_CADENCE || log_bytes >= SNAPSHOT_BYTE_CADENCE,
            (Some(previous_seq), Some(previous_bytes)) => {
                next_seq.saturating_sub(previous_seq) >= SNAPSHOT_RECORD_CADENCE
                    || log_bytes.saturating_sub(previous_bytes) >= SNAPSHOT_BYTE_CADENCE
            }
            _ => {
                return Err(sqlx::Error::Protocol(
                    "incomplete snapshot cadence row".into(),
                ));
            }
        };
        if !should_save {
            continue;
        }
        let digest = checksum(tx, lease, next_seq, log_bytes, state, next_seq, log_bytes)
            .await?
            .ok_or_else(|| sqlx::Error::Protocol("invalid snapshot record prefix".into()))?;
        rows.push((
            lease.run_id,
            lease.execution,
            next_seq,
            lease.version,
            log_bytes,
            state,
            digest,
        ));
    }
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
    for (id, execution, seq, version, log_bytes, state, checksum) in &rows {
        ids.push(*id);
        exs.push(*execution);
        seqs.push(*seq);
        versions.push(*version);
        bytes.push(*log_bytes);
        states.push(*state);
        checksums.push(checksum.as_slice());
    }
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
    .bind(SNAPSHOT_MAX_BYTES as i32)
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
    let digest = checksum(
        &mut tx,
        lease,
        next_seq,
        log_bytes,
        state,
        row.try_get("run_next_seq")?,
        row.try_get("run_log_bytes")?,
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
