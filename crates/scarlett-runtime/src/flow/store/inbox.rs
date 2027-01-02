use std::collections::BTreeSet;
use std::time::Duration;

use scarlett_flow::limits::MAX_LOG_RECORDS;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::codec::{pack, unpack};
use super::types::{Lease, Message, Save, ShardLease};

pub(super) const MAX_DEDUPE_KEY: usize = 1024;

fn protocol(message: &'static str) -> sqlx::Error {
    assert!(!message.is_empty());
    assert!(message.len() <= 256);
    sqlx::Error::Protocol(message.into())
}

fn is_strictly_increasing(values: &[i64]) -> bool {
    values
        .iter()
        .zip(values.iter().skip(1))
        .all(|(prev, next)| prev < next)
}

pub(crate) async fn enqueue_locked(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    key: &str,
    body: &str,
) -> Result<bool, sqlx::Error> {
    assert!(MAX_DEDUPE_KEY > 0);
    assert!(MAX_DEDUPE_KEY <= 4096);
    if key.is_empty() || key.len() > MAX_DEDUPE_KEY {
        return Err(protocol("invalid dedupe key"));
    }
    let inserted = sqlx::query("INSERT INTO flow.inbox (shard, run_id, dedupe_key, body) SELECT r.shard, r.run_id, $2, $3 FROM flow.run r WHERE r.run_id = $1 AND r.status IN ('running','waiting-budget') ON CONFLICT (run_id, dedupe_key) DO NOTHING")
        .bind(run).bind(key).bind(pack(body)?).execute(&mut **tx).await?.rows_affected() == 1;
    if inserted {
        sqlx::query("SELECT pg_notify('scarlett_flow', $1)")
            .bind(run.to_string())
            .execute(&mut **tx)
            .await?;
    }
    Ok(inserted)
}

pub(super) fn validate_external_key(key: &str) -> Result<(), sqlx::Error> {
    assert!(MAX_DEDUPE_KEY > 0);
    assert!(MAX_DEDUPE_KEY <= 4096);
    if key.is_empty()
        || key.len() > MAX_DEDUPE_KEY
        || key.contains('\0')
        || key == "start"
        || matches!(
            key.split_once(':'),
            Some((
                "step"
                    | "scope"
                    | "child"
                    | "restart"
                    | "control"
                    | "internal"
                    | "machine"
                    | "external",
                _
            ))
        )
    {
        return Err(protocol("invalid external dedupe key"));
    }
    assert!(key.len() <= MAX_DEDUPE_KEY);
    assert!(!key.is_empty());
    Ok(())
}

pub(super) async fn wake_parent(
    tx: &mut Transaction<'_, Postgres>,
    parent: Uuid,
    child: Uuid,
    status: &str,
) -> Result<bool, sqlx::Error> {
    assert!(!status.is_empty());
    assert!(status.len() <= 64);
    let key = format!("child:{child}");
    let body =
        format!("{{\"event\":\"child.finished\",\"run_id\":\"{child}\",\"status\":\"{status}\"}}");
    assert!(!key.is_empty());
    assert!(key.len() <= MAX_DEDUPE_KEY);
    if enqueue_locked(tx, parent, &key, &body).await? {
        return Ok(true);
    }
    sqlx::query_scalar("SELECT body = $3 FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
        .bind(parent)
        .bind(key)
        .bind(pack(&body)?)
        .fetch_one(&mut **tx)
        .await
}

fn collect_acknowledgements(
    batch: &[(&Lease, &Save)],
) -> Result<(Vec<Uuid>, Vec<i64>), sqlx::Error> {
    assert!(batch.len() <= 512);
    let mut runs = Vec::new();
    let mut ids = Vec::new();
    let mut seen: BTreeSet<(Uuid, i64)> = BTreeSet::new();
    for (lease, save) in batch {
        assert!(save.applied.len() <= MAX_LOG_RECORDS);
        if !is_strictly_increasing(&save.applied) {
            return Err(protocol("reversed inbox acknowledgements"));
        }
        for id in &save.applied {
            assert!(*id >= 0);
            if !seen.insert((lease.run_id, *id)) {
                return Err(protocol("duplicate inbox acknowledgement"));
            }
            runs.push(lease.run_id);
            ids.push(*id);
        }
    }
    assert!(runs.len() == ids.len());
    assert!(runs.len() <= 512 * MAX_LOG_RECORDS);
    Ok((runs, ids))
}

async fn apply_acknowledgements(
    tx: &mut Transaction<'_, Postgres>,
    runs: Vec<Uuid>,
    ids: Vec<i64>,
) -> Result<(), sqlx::Error> {
    assert!(runs.len() == ids.len());
    assert!(runs.len() <= 512 * MAX_LOG_RECORDS);
    if ids.is_empty() {
        return Ok(());
    }
    let n = sqlx::query("UPDATE flow.inbox i SET applied_at = clock_timestamp() FROM unnest($1::uuid[], $2::bigint[]) a(run_id, inbox_id) WHERE i.run_id=a.run_id AND i.inbox_id=a.inbox_id AND i.applied_at IS NULL").bind(&runs).bind(&ids).execute(&mut **tx).await?.rows_affected();
    let expected =
        u64::try_from(ids.len()).map_err(|_| protocol("inbox acknowledgement overflow"))?;
    if n != expected {
        return Err(protocol("inbox acknowledgement mismatch"));
    }
    Ok(())
}

async fn wake_terminal_parents(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    assert!(batch.len() <= 512);
    let terminal: Vec<Uuid> = batch
        .iter()
        .filter_map(|(l, s)| s.finish.as_ref().map(|_| l.run_id))
        .collect();
    assert!(terminal.len() <= batch.len());
    if terminal.is_empty() {
        return Ok(());
    }
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM flow.inbox WHERE run_id=ANY($1::uuid[]) AND applied_at IS NULL)").bind(&terminal).fetch_one(&mut **tx).await? {
        return Err(protocol("terminal save has unapplied inbox messages"));
    }
    let rows = sqlx::query_as::<_, (Uuid, Uuid, String)>("SELECT p.run_id, c.run_id, c.status FROM flow.run c JOIN flow.run p ON p.run_id = c.parent_run AND p.project_id = c.project_id WHERE c.run_id = ANY($1::uuid[]) AND c.status IN ('success', 'failed', 'cancelled', 'halted') AND p.status IN ('running','waiting-budget') AND p.run_id <> ALL($1::uuid[]) ORDER BY p.run_id, c.run_id FOR SHARE OF p").bind(&terminal).fetch_all(&mut **tx).await?;
    assert!(rows.len() <= terminal.len());
    for (parent, child, status) in rows {
        if !wake_parent(tx, parent, child, &status).await? {
            return Err(protocol("inbox dedupe collision"));
        }
    }
    Ok(())
}

pub(super) async fn apply_batch(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    assert!(batch.len() <= 512);
    let (runs, ids) = collect_acknowledgements(batch)?;
    apply_acknowledgements(tx, runs, ids).await?;
    for (lease, save) in batch {
        super::rejections::record_in(tx, lease.run_id, lease.execution, &save.rejected).await?;
    }
    wake_terminal_parents(tx, batch).await
}

pub async fn send(pool: &PgPool, run: Uuid, key: &str, body: &str) -> Result<bool, sqlx::Error> {
    validate_external_key(key)?;
    assert!(key.len() <= MAX_DEDUPE_KEY);
    let mut tx = pool.begin().await?;
    let live = sqlx::query_scalar::<_, bool>(
        "SELECT status IN ('running','waiting-budget') FROM flow.run WHERE run_id=$1 FOR SHARE",
    )
    .bind(run)
    .fetch_optional(&mut *tx)
    .await?;
    if !matches!(live, Some(true)) {
        tx.rollback().await?;
        return Ok(false);
    }
    let ok = enqueue_locked(&mut tx, run, key, body).await?;
    tx.commit().await?;
    Ok(ok)
}

pub async fn pending(pool: &PgPool, lease: &Lease) -> Result<Vec<Message>, sqlx::Error> {
    sqlx::query_as::<_, (i64, Vec<u8>)>(
        "SELECT i.inbox_id, i.body
         FROM flow.inbox i JOIN flow.run r USING (run_id, shard)
         WHERE i.run_id = $1 AND i.shard = $2 AND i.applied_at IS NULL
           AND r.status IN ('running','waiting-budget') AND r.execution = $3 AND r.engine_version = $4
         ORDER BY i.inbox_id LIMIT 100",
    )
    .bind(lease.run_id)
    .bind(lease.shard)
    .bind(lease.execution)
    .bind(lease.version)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(id, bytes)| {
        Ok(Message {
            id,
            body: unpack(&bytes)?,
        })
    })
    .collect()
}

pub async fn gather(
    pool: &PgPool,
    shard: &ShardLease,
    limit: i64,
) -> Result<Vec<(Uuid, Message)>, sqlx::Error> {
    gather_with(pool, shard, limit, |run, _, message| (run, message)).await
}

pub async fn gather_keyed(
    pool: &PgPool,
    lease: &ShardLease,
    limit: i64,
) -> Result<Vec<(Uuid, String, Message)>, sqlx::Error> {
    gather_with(pool, lease, limit, |run, key, message| {
        (run, key.to_owned(), message)
    })
    .await
}

async fn gather_with<T>(
    pool: &PgPool,
    lease: &ShardLease,
    limit: i64,
    item: impl Fn(Uuid, &str, Message) -> T,
) -> Result<Vec<T>, sqlx::Error> {
    let bounded = limit.clamp(0, 512);
    let rows = sqlx::query(
        "WITH eligible AS (
             SELECT i.inbox_id,
                    row_number() OVER (PARTITION BY i.run_id ORDER BY i.inbox_id) AS run_row
             FROM flow.inbox i
             JOIN flow.run r ON r.run_id = i.run_id
             JOIN flow.shard s ON s.shard = r.shard
             WHERE i.shard = $1
               AND i.applied_at IS NULL
               AND r.status IN ('running','waiting-budget')
               AND r.shard = i.shard
               AND r.engine_version = s.engine_version
               AND s.lease_no = $2
               AND s.lease_owner = $3
               AND s.lease_until > clock_timestamp()
               AND NOT (r.execution = 0 AND r.next_seq = 0
                        AND EXISTS (SELECT 1 FROM flow.hold p WHERE p.run_id = r.run_id))
               AND (
                   (i.dedupe_key NOT LIKE 'step:%' AND i.dedupe_key NOT LIKE 'scope:%')
                   OR split_part(i.dedupe_key, ':', 2) = r.execution::text
               )
         ), page AS (
             SELECT inbox_id FROM eligible
             WHERE run_row <= 100
             ORDER BY inbox_id
             LIMIT $4
         )
         SELECT i.run_id, i.dedupe_key, i.inbox_id, i.body
         FROM page JOIN flow.inbox i USING (inbox_id)
         ORDER BY i.inbox_id",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .bind(bounded)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(item(
                row.try_get("run_id")?,
                row.try_get("dedupe_key")?,
                Message {
                    id: row.try_get("inbox_id")?,
                    body: unpack(row.try_get("body")?)?,
                },
            ))
        })
        .collect()
}

pub(crate) async fn full_page(
    pool: &PgPool,
    lease: &Lease,
) -> Result<Vec<(String, Message)>, sqlx::Error> {
    use scarlett_flow::limits::MAX_LOG_BYTES;

    assert!(MAX_LOG_BYTES > 0);
    assert!(MAX_LOG_RECORDS > 0);
    let max_bytes =
        i64::try_from(MAX_LOG_BYTES).map_err(|_| protocol("inbox byte limit overflow"))?;
    let max_records =
        i64::try_from(MAX_LOG_RECORDS).map_err(|_| protocol("inbox record limit overflow"))?;
    let max_records_plus_one = max_records
        .checked_add(1)
        .ok_or_else(|| protocol("inbox record limit overflow"))?;
    let rows = sqlx::query(
        "SELECT inbox_id, dedupe_key,
                CASE WHEN sum(octet_length(body)) OVER (ORDER BY inbox_id) <= $3 THEN body END AS body
         FROM flow.inbox WHERE run_id = $1 AND shard = $2 AND applied_at IS NULL
           AND ((dedupe_key NOT LIKE 'step:%' AND dedupe_key NOT LIKE 'scope:%')
                OR split_part(dedupe_key, ':', 2) = $5)
         ORDER BY inbox_id LIMIT $4",
    )
    .bind(lease.run_id)
    .bind(lease.shard)
    .bind(max_bytes)
    .bind(max_records_plus_one)
    .bind(lease.execution.to_string())
    .fetch_all(pool)
    .await?;
    if rows.len() > MAX_LOG_RECORDS {
        return Err(protocol("inbox exceeds execution limit"));
    }
    rows.into_iter()
        .map(|row| {
            let bytes = row
                .try_get::<Option<&[u8]>, _>("body")?
                .ok_or_else(|| protocol("inbox exceeds execution byte limit"))?;
            Ok((
                row.try_get("dedupe_key")?,
                Message {
                    id: row.try_get("inbox_id")?,
                    body: unpack(bytes)?,
                },
            ))
        })
        .collect()
}

pub async fn listen(pool: &PgPool) -> Result<sqlx::postgres::PgListener, sqlx::Error> {
    let mut l = sqlx::postgres::PgListener::connect_with(pool).await?;
    l.listen("scarlett_flow").await?;
    Ok(l)
}
pub async fn wait(
    listener: &mut sqlx::postgres::PgListener,
    timeout: Duration,
) -> Result<bool, sqlx::Error> {
    match tokio::time::timeout(timeout.min(Duration::from_secs(1)), listener.recv()).await {
        Ok(r) => r.map(|_| true),
        Err(_) => Ok(false),
    }
}
