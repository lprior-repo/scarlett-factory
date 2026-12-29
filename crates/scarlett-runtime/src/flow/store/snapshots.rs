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

fn checksum(
    run_id: uuid::Uuid,
    execution: i32,
    version: i32,
    graph_digest: &[u8],
    next_seq: i64,
    log_bytes: i64,
    state: &[u8],
) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(b"scarlett.flow.snapshot.v1\0");
    hasher.update(run_id.as_bytes());
    hasher.update(execution.to_be_bytes());
    hasher.update(version.to_be_bytes());
    hasher.update((graph_digest.len() as u64).to_be_bytes());
    hasher.update(graph_digest);
    hasher.update(next_seq.to_be_bytes());
    hasher.update(log_bytes.to_be_bytes());
    hasher.update((state.len() as u64).to_be_bytes());
    hasher.update(state);
    hasher.finalize().to_vec()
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
        rows.push((
            lease.run_id,
            lease.execution,
            next_seq,
            lease.version,
            log_bytes,
            state.to_vec(),
            checksum(
                lease.run_id,
                lease.execution,
                lease.version,
                &lease.digest,
                next_seq,
                log_bytes,
                state,
            ),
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
    for (id, execution, seq, version, log_bytes, state, checksum) in rows {
        ids.push(id);
        exs.push(execution);
        seqs.push(seq);
        versions.push(version);
        bytes.push(log_bytes);
        states.push(state);
        checksums.push(checksum);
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
    let row = sqlx::query(
        r#"
            WITH candidate AS (
                SELECT s.next_seq, s.log_bytes, s.engine_version, s.state, s.checksum,
                       r.graph_digest, r.next_seq AS run_next_seq
                FROM flow.snapshot AS s
                JOIN flow.run AS r ON r.run_id = s.run_id
                WHERE s.run_id = $1
                  AND s.execution = $2
                  AND s.engine_version = $3
                  AND r.execution = $2
                  AND r.engine_version = $3
                  AND r.graph_digest = $4
                  AND octet_length(s.state) <= 67108864
                  AND s.next_seq <= r.next_seq
                  AND s.next_seq <= $5
                  AND s.log_bytes <= r.log_bytes
                  AND (s.next_seq < r.next_seq OR s.log_bytes = r.log_bytes)
                  AND (
                      s.next_seq = r.next_seq
                      OR EXISTS (
                          SELECT 1 FROM flow.record AS f
                          WHERE f.run_id = s.run_id
                            AND f.execution = s.execution
                            AND f.first_seq = s.next_seq
                      )
                  )
            )
            SELECT *
            FROM candidate AS c
            WHERE c.run_next_seq = 0
               OR (
                    EXISTS (
                        SELECT 1 FROM flow.record AS f
                        WHERE f.run_id = $1 AND f.execution = $2 AND f.first_seq = 0
                    )
                    AND NOT EXISTS (
                        SELECT 1 FROM flow.record AS f
                        WHERE f.run_id = $1 AND f.execution = $2 AND f.first_seq >= c.run_next_seq
                    )
                    AND NOT EXISTS (
                        SELECT 1
                        FROM flow.record AS a
                        JOIN flow.record AS b
                          ON b.run_id = a.run_id
                         AND b.execution = a.execution
                         AND b.first_seq > a.first_seq
                         AND a.first_seq + a.count > b.first_seq
                        WHERE a.run_id = $1 AND a.execution = $2
                    )
                    AND NOT EXISTS (
                        SELECT 1
                        FROM flow.record AS a
                        WHERE a.run_id = $1
                          AND a.execution = $2
                          AND a.first_seq + a.count < c.run_next_seq
                          AND NOT EXISTS (
                              SELECT 1
                              FROM flow.record AS b
                              WHERE b.run_id = a.run_id
                                AND b.execution = a.execution
                                AND b.first_seq = a.first_seq + a.count
                          )
                    )
                    AND EXISTS (
                        SELECT 1 FROM flow.record AS f
                        WHERE f.run_id = $1
                          AND f.execution = $2
                          AND f.first_seq + f.count = c.run_next_seq
                    )
               )
            ORDER BY c.next_seq DESC
            LIMIT 1
        "#,
    )
    .bind(lease.run_id)
    .bind(lease.execution)
    .bind(lease.version)
    .bind(&lease.digest)
    .bind(lease.next_seq)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let next_seq: i64 = row.try_get("next_seq")?;
    let log_bytes: i64 = row.try_get("log_bytes")?;
    let version: i32 = row.try_get("engine_version")?;
    let state: Vec<u8> = row.try_get("state")?;
    let stored: Vec<u8> = row.try_get("checksum")?;
    let graph_digest: Vec<u8> = row.try_get("graph_digest")?;
    if version != lease.version || stored.len() != 32 || next_seq < 0 || log_bytes < 0 {
        return Ok(None);
    }
    if checksum(
        lease.run_id,
        lease.execution,
        version,
        &graph_digest,
        next_seq,
        log_bytes,
        &state,
    ) != stored
    {
        return Ok(None);
    }
    Ok(Some(Snapshot {
        next_seq,
        log_bytes,
        state,
    }))
}
