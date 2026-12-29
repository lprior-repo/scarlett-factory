use super::types::{Lease, Save};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};

fn invalid(message: impl Into<String>) -> sqlx::Error {
    sqlx::Error::Protocol(message.into())
}

fn validate_save(save: &Save) -> Result<(), sqlx::Error> {
    if save.reserve < 0 {
        return Err(invalid("negative budget reserve"));
    }
    if save.applied.len() > 100 || save.records.len() > 100_000 {
        return Err(invalid("turn bounds exceeded"));
    }
    if save.records.is_empty() {
        return Err(invalid("turn must contain a record"));
    }
    let mut ids = HashSet::with_capacity(save.applied.len());
    for id in &save.applied {
        if *id < 1 || !ids.insert(*id) {
            return Err(invalid("invalid applied inbox id"));
        }
    }
    for record in &save.records {
        if record.origin != "host" && record.origin != "engine" {
            return Err(invalid("invalid record origin"));
        }
        super::types::validate_json(&record.body, super::types::MAX_PAYLOAD)?;
    }
    if let Some((status, result)) = &save.finish {
        if !matches!(
            status.as_str(),
            "success" | "failed" | "cancelled" | "halted"
        ) {
            return Err(invalid("invalid terminal status"));
        }
        super::types::validate_json(result, super::types::MAX_PAYLOAD)?;
    }
    Ok(())
}

pub async fn save(pool: &PgPool, lease: &Lease, save: &Save) -> Result<bool, sqlx::Error> {
    save_batch(pool, &[(lease, save)]).await
}

pub async fn save_batch(pool: &PgPool, batch: &[(&Lease, &Save)]) -> Result<bool, sqlx::Error> {
    if batch.is_empty() || batch.len() > 512 {
        return Err(invalid("invalid batch size"));
    }
    let mut runs = HashSet::with_capacity(batch.len());
    let mut shards = HashSet::with_capacity(batch.len());
    for (lease, save) in batch {
        if !runs.insert(lease.run_id) {
            return Err(invalid("duplicate run in batch"));
        }
        validate_save(save)?;
        shards.insert(lease.shard);
    }
    let mut shard_ids: Vec<i16> = shards.into_iter().collect();
    shard_ids.sort_unstable();
    let mut tx = pool.begin().await?;
    let locked = sqlx::query(
        "SELECT shard, lease_no, lease_owner, \
                COALESCE(lease_until > clock_timestamp(), false) AS live \
         FROM flow.shard WHERE shard = ANY($1::smallint[]) ORDER BY shard FOR SHARE",
    )
    .bind(&shard_ids)
    .fetch_all(&mut *tx)
    .await?;
    let mut expected_fences: HashMap<i16, (i64, &str)> = HashMap::with_capacity(shard_ids.len());
    let mut conflicting_fence = false;
    for (lease, _) in batch {
        if let Some(expected) = expected_fences.get(&lease.shard) {
            if expected.0 != lease.lease_no || expected.1 != lease.owner.as_str() {
                conflicting_fence = true;
            }
        } else {
            expected_fences.insert(lease.shard, (lease.lease_no, lease.owner.as_str()));
        }
    }
    if conflicting_fence {
        tx.rollback().await?;
        return Ok(false);
    }
    if locked.len() != shard_ids.len()
        || locked.iter().any(|row| {
            let shard = row.try_get::<i16, _>("shard").ok();
            let no = row.try_get::<i64, _>("lease_no").ok();
            let owner = row.try_get::<Option<String>, _>("lease_owner").ok();
            let live = row.try_get::<bool, _>("live").ok();
            match (shard, no, owner, live) {
                (Some(shard), Some(no), Some(owner), Some(true)) => {
                    expected_fences.get(&shard).is_none_or(|expected| {
                        no != expected.0 || owner.as_deref() != Some(expected.1)
                    })
                }
                _ => true,
            }
        })
    {
        tx.rollback().await?;
        return Ok(false);
    }
    let run_ids: Vec<uuid::Uuid> = batch.iter().map(|(lease, _)| lease.run_id).collect();
    let expected_exec: Vec<i32> = batch.iter().map(|(lease, _)| lease.execution).collect();
    let expected_versions: Vec<i32> = batch.iter().map(|(lease, _)| lease.version).collect();
    let expected_shards: Vec<i16> = batch.iter().map(|(lease, _)| lease.shard).collect();
    let expected_digests: Vec<Vec<u8>> = batch
        .iter()
        .map(|(lease, _)| lease.digest.clone())
        .collect();
    let expected_seqs: Vec<i64> = batch.iter().map(|(lease, _)| lease.next_seq).collect();
    let rows = sqlx::query(
        "SELECT r.log_bytes FROM UNNEST($1::uuid[], $2::integer[], $3::integer[], $4::smallint[], $5::bytea[], $6::bigint[]) WITH ORDINALITY AS v(run_id, execution, engine_version, shard, digest, next_seq, ord) \
         JOIN flow.run r ON r.run_id = v.run_id AND r.execution = v.execution \
           AND r.engine_version = v.engine_version AND r.shard = v.shard \
           AND r.graph_digest = v.digest AND r.next_seq = v.next_seq AND r.status = 'running' \
         ORDER BY v.ord",
    )
    .bind(&run_ids)
    .bind(&expected_exec)
    .bind(&expected_versions)
    .bind(&expected_shards)
    .bind(&expected_digests)
    .bind(&expected_seqs)
    .fetch_all(&mut *tx)
    .await?;
    if rows.len() != batch.len() {
        tx.rollback().await?;
        return Ok(false);
    }
    let terminal: Vec<uuid::Uuid> = batch
        .iter()
        .filter_map(|(lease, save)| save.finish.as_ref().map(|_| lease.run_id))
        .collect();
    if !terminal.is_empty() {
        sqlx::query(
            r#"WITH ids AS (
                SELECT run_id FROM unnest($1::uuid[]) AS input(run_id)
                UNION
                SELECT p.run_id
                FROM flow.run c
                JOIN flow.run p ON p.run_id = c.parent_run AND p.project_id = c.project_id
                WHERE c.run_id = ANY($2::uuid[]) AND p.status = 'running'
            )
            SELECT r.run_id
            FROM flow.run r
            JOIN ids ON ids.run_id = r.run_id
            ORDER BY r.run_id
            FOR NO KEY UPDATE OF r"#,
        )
        .bind(&run_ids)
        .bind(&terminal)
        .fetch_all(&mut *tx)
        .await?;
    }
    let mut rec_run = Vec::with_capacity(batch.len());
    let mut rec_exec = Vec::with_capacity(batch.len());
    let mut rec_first = Vec::with_capacity(batch.len());
    let mut rec_body = Vec::with_capacity(batch.len());
    let mut rec_counts = Vec::with_capacity(batch.len());
    let mut total_bytes = Vec::with_capacity(batch.len());
    for (index, (lease, save)) in batch.iter().enumerate() {
        let row = &rows[index];
        let seq = lease.next_seq;
        let record_count =
            i64::try_from(save.records.len()).map_err(|_| invalid("record count overflow"))?;
        if seq
            .checked_add(record_count)
            .ok_or_else(|| invalid("sequence overflow"))?
            > 100_000
        {
            tx.rollback().await?;
            return Err(invalid("execution record limit exceeded"));
        }
        let old_bytes: i64 = row.try_get("log_bytes")?;
        let packed = super::codec::encode(&save.records)?;
        let bytes = i64::try_from(packed.len()).map_err(|_| invalid("log byte overflow"))?;
        rec_run.push(lease.run_id);
        rec_exec.push(lease.execution);
        rec_first.push(seq);
        rec_body.push(packed);
        rec_counts
            .push(i32::try_from(save.records.len()).map_err(|_| invalid("record count overflow"))?);
        let total = old_bytes
            .checked_add(bytes)
            .ok_or_else(|| invalid("log byte overflow"))?;
        if save.records.len() > 100_000 || total > 64 * 1024 * 1024 {
            tx.rollback().await?;
            return Err(invalid("log bounds exceeded"));
        }
        total_bytes.push(total);
    }
    if !super::effects::write_batch(&mut tx, batch).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    super::snapshots::save_batch(&mut tx, batch, &total_bytes).await?;
    let next_seqs: Vec<i64> = batch
        .iter()
        .map(|(lease, save)| {
            i64::try_from(save.records.len())
                .ok()
                .and_then(|count| lease.next_seq.checked_add(count))
                .ok_or_else(|| invalid("sequence overflow"))
        })
        .collect::<Result<_, _>>()?;
    let statuses: Vec<Option<String>> = batch
        .iter()
        .map(|(_, save)| save.finish.as_ref().map(|f| f.0.clone()))
        .collect();
    let results: Vec<Option<Vec<u8>>> = batch
        .iter()
        .map(|(_, save)| save.finish.as_ref().map(|f| super::codec::pack(&f.1)))
        .map(|value| value.transpose())
        .collect::<Result<_, _>>()?;
    let updates = sqlx::query("WITH input AS MATERIALIZED (SELECT * FROM UNNEST($1::uuid[],$2::integer[],$3::integer[],$4::smallint[],$5::bytea[],$6::bigint[],$7::bigint[],$8::bigint[],$9::integer[],$10::bytea[],$11::text[],$12::bytea[]) AS v(run_id,execution,engine_version,shard,digest,old_seq,new_seq,log_bytes,record_count,record_body,status,result)), updated AS (UPDATE flow.run AS r SET next_seq=i.new_seq, log_bytes=i.log_bytes, status=COALESCE(i.status,r.status), result=COALESCE(i.result,r.result), finished_at=CASE WHEN i.status IS NULL THEN r.finished_at ELSE clock_timestamp() END FROM input i WHERE r.run_id=i.run_id AND r.execution=i.execution AND r.engine_version=i.engine_version AND r.shard=i.shard AND r.graph_digest=i.digest AND r.status='running' AND r.next_seq=i.old_seq RETURNING r.run_id) INSERT INTO flow.record (run_id,execution,first_seq,count,body) SELECT i.run_id,i.execution,i.old_seq,i.record_count,i.record_body FROM input i JOIN updated u ON u.run_id=i.run_id")
        .bind(&rec_run).bind(&rec_exec).bind(&expected_versions).bind(&expected_shards).bind(&expected_digests).bind(&rec_first).bind(&next_seqs).bind(&total_bytes).bind(&rec_counts).bind(&rec_body).bind(&statuses).bind(&results).execute(&mut *tx).await?;
    if updates.rows_affected() != batch.len() as u64 {
        tx.rollback().await?;
        return Ok(false);
    }
    super::inbox::apply_batch(&mut tx, batch).await?;
    if !super::budget::reserve_batch(&mut tx, batch).await? {
        tx.rollback().await?;
        return Err(invalid("budget_conflict"));
    }
    let fence_rows = sqlx::query(
        "SELECT shard, lease_no, lease_owner, \
                COALESCE(lease_until > clock_timestamp(), false) AS live \
         FROM flow.shard WHERE shard = ANY($1::smallint[]) ORDER BY shard",
    )
    .bind(&shard_ids)
    .fetch_all(&mut *tx)
    .await?;
    let mut stale = fence_rows.len() != expected_fences.len();
    for row in fence_rows {
        let shard: i16 = row.try_get("shard")?;
        let lease_no: i64 = row.try_get("lease_no")?;
        let owner: Option<String> = row.try_get("lease_owner")?;
        let live: bool = row.try_get("live")?;
        let Some(expected) = expected_fences.get(&shard) else {
            stale = true;
            continue;
        };
        if lease_no != expected.0 || owner.as_deref() != Some(expected.1) || !live {
            stale = true;
        }
    }
    if stale {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}
