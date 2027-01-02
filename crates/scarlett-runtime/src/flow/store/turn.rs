use super::types::{Lease, Save};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const MAX_EXECUTIONS: i32 = 32;
const MAX_BATCH: usize = 512;
const MAX_STEPS: usize = 1_000;
const MAX_PINNED: usize = MAX_BATCH * MAX_STEPS;
const MAX_RECORDS: usize = 100_000;
const MAX_SEQ: i64 = 100_000;
const MAX_LOG_BYTES: i64 = 64 * 1024 * 1024;

fn invalid(message: String) -> sqlx::Error {
    sqlx::Error::Protocol(message)
}

fn validate_save(save: &Save) -> Result<(), sqlx::Error> {
    if save.reserve < 0 {
        return Err(invalid("negative budget reserve".into()));
    }
    if save.applied.len() > MAX_RECORDS || save.records.len() > MAX_RECORDS {
        return Err(invalid("turn bounds exceeded".into()));
    }
    if save.records.is_empty() {
        return Err(invalid("turn must contain a record".into()));
    }
    let mut ids = BTreeSet::new();
    for id in &save.applied {
        if *id < 1 {
            return Err(invalid("invalid applied inbox id".into()));
        }
        if !ids.insert(*id) {
            return Err(invalid("duplicate inbox acknowledgement".into()));
        }
    }
    for record in &save.records {
        if !matches!(record.origin.as_str(), "host" | "engine") {
            return Err(invalid("invalid record origin".into()));
        }
        super::types::validate_json(&record.body, super::types::MAX_PAYLOAD)?;
    }
    if let Some(body) = &save.restart {
        if save.finish.is_some() {
            return Err(invalid("finish and restart are mutually exclusive".into()));
        }
        super::types::validate_json(body, super::types::MAX_PAYLOAD)?;
    }
    if let Some((status, result)) = &save.finish {
        if !matches!(
            status.as_str(),
            "success" | "failed" | "cancelled" | "halted"
        ) {
            return Err(invalid("invalid terminal status".into()));
        }
        super::types::validate_json(result, super::types::MAX_PAYLOAD)?;
    }
    Ok(())
}

fn collect_pinned_and_shards(
    batch: &[(&Lease, &Save)],
) -> Result<(Vec<String>, Vec<i16>), sqlx::Error> {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= MAX_BATCH);
    let mut runs = BTreeSet::new();
    let mut shards = BTreeSet::new();
    let mut pinned = BTreeSet::new();
    for (lease, save) in batch {
        if !runs.insert(lease.run_id) {
            return Err(invalid("duplicate run in batch".into()));
        }
        validate_save(save)?;
        if save.steps.len() > MAX_STEPS {
            return Err(invalid("effect limit exceeded".into()));
        }
        for step in &save.steps {
            if step.queue != "wait" && !step.machine.is_empty() {
                pinned.insert(step.machine.clone());
            }
        }
        shards.insert(lease.shard);
    }
    Ok((pinned.into_iter().collect(), shards.into_iter().collect()))
}

async fn lock_pinned_machines(
    tx: &mut Transaction<'_, Postgres>,
    pinned: &[String],
) -> Result<bool, sqlx::Error> {
    assert!(!pinned.is_empty());
    if pinned.len() > MAX_PINNED {
        return Err(invalid("effect limit exceeded".into()));
    }
    sqlx::query_scalar::<_, bool>(
        "SELECT COALESCE(bool_or(lost), false)
         FROM (
             SELECT lost_at IS NOT NULL AS lost FROM flow.machine
             WHERE machine = ANY($1::text[])
             ORDER BY machine FOR SHARE
         ) AS locked",
    )
    .bind(pinned)
    .fetch_one(&mut **tx)
    .await
}

async fn lock_shards(
    tx: &mut Transaction<'_, Postgres>,
    shard_ids: &[i16],
) -> Result<Vec<PgRow>, sqlx::Error> {
    assert!(!shard_ids.is_empty());
    assert!(shard_ids.len() <= MAX_BATCH);
    sqlx::query(
        "SELECT shard, lease_no, lease_owner, \
                COALESCE(lease_until > clock_timestamp(), false) AS live \
         FROM flow.shard WHERE shard = ANY($1::smallint[]) ORDER BY shard FOR SHARE",
    )
    .bind(shard_ids)
    .fetch_all(&mut **tx)
    .await
}

fn build_expected_fences(batch: &[(&Lease, &Save)]) -> (BTreeMap<i16, (i64, String)>, bool) {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= MAX_BATCH);
    let mut expected: BTreeMap<i16, (i64, String)> = BTreeMap::new();
    let mut conflicting = false;
    for (lease, _) in batch {
        if let Some(found) = expected.get(&lease.shard) {
            conflicting |= found.0 != lease.lease_no || found.1 != lease.owner;
        } else {
            expected.insert(lease.shard, (lease.lease_no, lease.owner.clone()));
        }
    }
    (expected, conflicting)
}

fn row_i16(row: &PgRow, key: &str) -> Result<i16, sqlx::Error> {
    row.try_get::<i16, _>(key)
        .map_err(|_| invalid("shard column decode failed".to_owned()))
}

fn row_i64(row: &PgRow, key: &str) -> Result<i64, sqlx::Error> {
    row.try_get::<i64, _>(key)
        .map_err(|_| invalid("lease_no column decode failed".to_owned()))
}

fn row_bool(row: &PgRow, key: &str) -> Result<bool, sqlx::Error> {
    row.try_get::<bool, _>(key)
        .map_err(|_| invalid("live column decode failed".to_owned()))
}

fn row_opt_string(row: &PgRow, key: &str) -> Result<Option<String>, sqlx::Error> {
    row.try_get::<Option<String>, _>(key)
        .map_err(|_| invalid("lease_owner column decode failed".to_owned()))
}

fn locked_rows_ok(locked: &[PgRow], expected: &BTreeMap<i16, (i64, String)>) -> bool {
    if locked.len() != expected.len() {
        return false;
    }
    for row in locked {
        let shard = row_i16(row, "shard");
        let no = row_i64(row, "lease_no");
        let owner = row_opt_string(row, "lease_owner");
        let live = row_bool(row, "live");
        match (shard, no, owner, live) {
            (Ok(shard), Ok(no), Ok(owner), Ok(true)) => match expected.get(&shard) {
                Some(found) => {
                    if no != found.0 || owner.as_deref() != Some(found.1.as_str()) {
                        return false;
                    }
                }
                None => return false,
            },
            _ => return false,
        }
    }
    locked.len() == expected.len()
}

fn terminal_runs(batch: &[(&Lease, &Save)]) -> Vec<Uuid> {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= MAX_BATCH);
    batch
        .iter()
        .filter_map(|(lease, save)| save.finish.as_ref().map(|_| lease.run_id))
        .collect()
}

struct ExpectedVectors {
    run_ids: Vec<Uuid>,
    executions: Vec<i32>,
    versions: Vec<i32>,
    shards: Vec<i16>,
    digests: Vec<Vec<u8>>,
    seqs: Vec<i64>,
}

fn build_expected_vectors(batch: &[(&Lease, &Save)]) -> ExpectedVectors {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= MAX_BATCH);
    let mut vectors = ExpectedVectors {
        run_ids: Vec::with_capacity(batch.len()),
        executions: Vec::with_capacity(batch.len()),
        versions: Vec::with_capacity(batch.len()),
        shards: Vec::with_capacity(batch.len()),
        digests: Vec::with_capacity(batch.len()),
        seqs: Vec::with_capacity(batch.len()),
    };
    for (lease, _) in batch {
        vectors.run_ids.push(lease.run_id);
        vectors.executions.push(lease.execution);
        vectors.versions.push(lease.version);
        vectors.shards.push(lease.shard);
        vectors.digests.push(lease.digest.clone());
        vectors.seqs.push(lease.next_seq);
    }
    vectors
}

async fn lock_runs(
    tx: &mut Transaction<'_, Postgres>,
    run_ids: &[Uuid],
    terminal: &[Uuid],
) -> Result<(), sqlx::Error> {
    assert!(!run_ids.is_empty());
    assert!(run_ids.len() <= MAX_BATCH);
    assert!(terminal.len() <= run_ids.len());
    sqlx::query(
        r#"WITH ids AS (
            SELECT run_id FROM unnest($1::uuid[]) AS input(run_id)
            UNION
            SELECT p.run_id
            FROM flow.run c
            JOIN flow.run p ON p.run_id = c.parent_run AND p.project_id = c.project_id
            WHERE c.run_id = ANY($2::uuid[]) AND p.status IN ('running','waiting-budget')
        )
        SELECT r.run_id
        FROM flow.run r
        JOIN ids ON ids.run_id = r.run_id
        ORDER BY r.run_id
        FOR NO KEY UPDATE OF r"#,
    )
    .bind(run_ids)
    .bind(terminal)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn fetch_expected_rows(
    tx: &mut Transaction<'_, Postgres>,
    vectors: &ExpectedVectors,
) -> Result<Vec<PgRow>, sqlx::Error> {
    assert!(!vectors.run_ids.is_empty());
    assert!(vectors.run_ids.len() <= MAX_BATCH);
    assert!(vectors.executions.len() == vectors.run_ids.len());
    assert!(vectors.versions.len() == vectors.run_ids.len());
    assert!(vectors.shards.len() == vectors.run_ids.len());
    assert!(vectors.digests.len() == vectors.run_ids.len());
    assert!(vectors.seqs.len() == vectors.run_ids.len());
    sqlx::query(
        "SELECT r.log_bytes FROM UNNEST($1::uuid[], $2::integer[], $3::integer[], $4::smallint[], $5::bytea[], $6::bigint[]) WITH ORDINALITY AS v(run_id, execution, engine_version, shard, digest, next_seq, ord) \
         JOIN flow.run r ON r.run_id = v.run_id AND r.execution = v.execution \
           AND r.engine_version = v.engine_version AND r.shard = v.shard \
           AND r.graph_digest = v.digest AND r.next_seq = v.next_seq AND r.status IN ('running','waiting-budget') \
         ORDER BY v.ord",
    )
    .bind(&vectors.run_ids)
    .bind(&vectors.executions)
    .bind(&vectors.versions)
    .bind(&vectors.shards)
    .bind(&vectors.digests)
    .bind(&vectors.seqs)
    .fetch_all(&mut **tx)
    .await
}

struct Payloads {
    restart_runs: Vec<Uuid>,
    restart_bodies: Vec<Vec<u8>>,
    charges: Vec<i64>,
    rec_body: Vec<Vec<u8>>,
    rec_counts: Vec<i32>,
    total_bytes: Vec<i64>,
}

fn build_payloads(batch: &[(&Lease, &Save)], rows: &[PgRow]) -> Result<Payloads, sqlx::Error> {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= MAX_BATCH);
    assert!(rows.len() == batch.len());
    let mut payloads = Payloads {
        restart_runs: Vec::with_capacity(batch.len()),
        restart_bodies: Vec::with_capacity(batch.len()),
        charges: Vec::with_capacity(batch.len()),
        rec_body: Vec::with_capacity(batch.len()),
        rec_counts: Vec::with_capacity(batch.len()),
        total_bytes: Vec::with_capacity(batch.len()),
    };
    for (index, (lease, save)) in batch.iter().enumerate() {
        assert!(index < rows.len());
        assert!(save.reserve >= 0);
        payloads.charges.push(save.reserve);
        if let Some(body) = &save.restart {
            if lease.execution >= MAX_EXECUTIONS - 1 {
                return Err(invalid("execution limit exceeded".into()));
            }
            payloads.restart_runs.push(lease.run_id);
            payloads.restart_bodies.push(super::codec::pack(body)?);
        }
        let row = rows
            .get(index)
            .ok_or_else(|| invalid("expected row missing".to_owned()))?;
        let seq = lease.next_seq;
        let record_count = i64::try_from(save.records.len())
            .map_err(|_| invalid("record count overflow".to_owned()))?;
        let next_seq = seq
            .checked_add(record_count)
            .ok_or_else(|| invalid("sequence overflow".to_owned()))?;
        if next_seq > MAX_SEQ {
            return Err(invalid("execution record limit exceeded".into()));
        }
        let old_bytes = row_i64(row, "log_bytes")?;
        let packed = super::codec::encode(&save.records)?;
        let bytes =
            i64::try_from(packed.len()).map_err(|_| invalid("log byte overflow".to_owned()))?;
        let total = old_bytes
            .checked_add(bytes)
            .ok_or_else(|| invalid("log byte overflow".to_owned()))?;
        assert!(save.records.len() <= MAX_RECORDS);
        if total > MAX_LOG_BYTES {
            return Err(invalid("log bounds exceeded".into()));
        }
        payloads.rec_body.push(packed);
        payloads.rec_counts.push(
            i32::try_from(save.records.len())
                .map_err(|_| invalid("record count overflow".to_owned()))?,
        );
        payloads.total_bytes.push(total);
    }
    Ok(payloads)
}

async fn lock_restart_runs(
    tx: &mut Transaction<'_, Postgres>,
    restart_runs: &[Uuid],
) -> Result<(), sqlx::Error> {
    assert!(!restart_runs.is_empty());
    assert!(restart_runs.len() <= MAX_BATCH);
    sqlx::query(
        "SELECT run_id FROM flow.run WHERE run_id = ANY($1::uuid[])
         ORDER BY run_id FOR UPDATE",
    )
    .bind(restart_runs)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_updates(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
    vectors: &ExpectedVectors,
    payloads: &Payloads,
) -> Result<bool, sqlx::Error> {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= MAX_BATCH);
    assert!(payloads.charges.len() == batch.len());
    assert!(payloads.rec_counts.len() == batch.len());
    assert!(payloads.rec_body.len() == batch.len());
    assert!(payloads.total_bytes.len() == batch.len());
    let statuses: Vec<Option<&str>> = batch
        .iter()
        .map(|(_, save)| save.finish.as_ref().map(|f| f.0.as_str()))
        .collect();
    let mut results: Vec<Option<Vec<u8>>> = Vec::with_capacity(batch.len());
    for (_, save) in batch {
        match &save.finish {
            Some((_, result)) => results.push(Some(super::codec::pack(result)?)),
            None if save.fired.iter().any(|(_, _, kind)| kind == "run_stall") => {
                results.push(Some(super::codec::pack(r#"{"reason":"run_inactivity_timeout"}"#)?));
            }
            None => results.push(None),
        }
    }
    let updates = sqlx::query(
        "WITH input AS MATERIALIZED (
             SELECT v.*, v.run_id = ANY($12::uuid[]) AS restarting
             FROM unnest($1::uuid[], $2::integer[], $3::integer[], $4::smallint[],
                         $5::bytea[], $6::bigint[], $7::bigint[], $8::integer[],
                         $9::bytea[], $10::text[], $11::bytea[], $13::bigint[])
                AS v(run_id, execution, engine_version, shard, digest, old_seq,
                     log_bytes, record_count, record_body, status, result, charge)
         ), updated AS (
             UPDATE flow.run AS r
             SET execution = CASE WHEN i.restarting THEN i.execution + 1 ELSE i.execution END,
                 next_seq = CASE WHEN i.restarting THEN 0 ELSE i.old_seq + i.record_count END,
                 log_bytes = CASE WHEN i.restarting THEN 0 ELSE i.log_bytes END,
                 status = COALESCE(i.status, r.status),
                 result = CASE WHEN i.restarting THEN NULL
                               WHEN i.status='cancelled' THEN COALESCE(r.result, i.result)
                               ELSE COALESCE(i.result, r.result) END,
                 finished_at = CASE WHEN i.status IS NULL THEN r.finished_at ELSE clock_timestamp() END
             FROM input i
             WHERE r.run_id = i.run_id AND r.execution = i.execution
               AND r.engine_version = i.engine_version AND r.shard = i.shard
               AND r.graph_digest = i.digest AND r.status IN ('running','waiting-budget') AND r.next_seq = i.old_seq
             RETURNING r.run_id
         )
         INSERT INTO flow.record (run_id, execution, first_seq, count, body, reserved_microusd)
         SELECT i.run_id, i.execution, i.old_seq, i.record_count, i.record_body, i.charge
         FROM input i JOIN updated u ON u.run_id = i.run_id",
    )
    .bind(&vectors.run_ids)
    .bind(&vectors.executions)
    .bind(&vectors.versions)
    .bind(&vectors.shards)
    .bind(&vectors.digests)
    .bind(&vectors.seqs)
    .bind(&payloads.total_bytes)
    .bind(&payloads.rec_counts)
    .bind(&payloads.rec_body)
    .bind(&statuses)
    .bind(&results)
    .bind(&payloads.restart_runs)
    .bind(&payloads.charges)
    .execute(&mut **tx)
    .await?;
    let expected =
        u64::try_from(batch.len()).map_err(|_| invalid("batch length overflow".to_owned()))?;
    Ok(updates.rows_affected() == expected)
}

async fn enqueue_restarts(
    tx: &mut Transaction<'_, Postgres>,
    runs: &[Uuid],
    bodies: &[Vec<u8>],
) -> Result<(), sqlx::Error> {
    assert!(!runs.is_empty());
    assert!(runs.len() <= MAX_BATCH);
    assert!(runs.len() == bodies.len());
    let (pending, inserted) = sqlx::query_as::<_, (bool, i64)>(
        "WITH pending AS (
             SELECT 1 FROM flow.inbox
             WHERE run_id = ANY($1::uuid[]) AND applied_at IS NULL
             LIMIT 1
         ), starts AS (
             INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
             SELECT r.shard, r.run_id, 'restart:' || r.execution, i.body
             FROM unnest($1::uuid[], $2::bytea[]) AS i(run_id, body)
             JOIN flow.run r ON r.run_id = i.run_id
             WHERE NOT EXISTS (SELECT 1 FROM pending)
             ON CONFLICT (run_id, dedupe_key) DO NOTHING
             RETURNING run_id
         ), notified AS (
             SELECT pg_notify('scarlett_flow', run_id::text) FROM starts
         )
         SELECT EXISTS (SELECT 1 FROM pending), count(*) FROM notified",
    )
    .bind(runs)
    .bind(bodies)
    .fetch_one(&mut **tx)
    .await?;
    if pending {
        return Err(invalid("terminal save has unapplied inbox messages".into()));
    }
    let inserted_usize =
        usize::try_from(inserted).map_err(|_| invalid("inbox insert count overflow".to_owned()))?;
    if inserted_usize != runs.len() {
        return Err(invalid("inbox dedupe collision".into()));
    }
    Ok(())
}

async fn fence_rows_ok(
    tx: &mut Transaction<'_, Postgres>,
    expected: &BTreeMap<i16, (i64, String)>,
) -> Result<bool, sqlx::Error> {
    assert!(!expected.is_empty());
    assert!(expected.len() <= MAX_BATCH);
    let fence_rows = sqlx::query(
        "SELECT shard, lease_no, lease_owner, \
                COALESCE(lease_until > clock_timestamp(), false) AS live \
         FROM flow.shard WHERE shard = ANY($1::smallint[]) ORDER BY shard",
    )
    .bind(&expected.keys().copied().collect::<Vec<i16>>())
    .fetch_all(&mut **tx)
    .await?;
    assert!(fence_rows.len() <= expected.len());
    Ok(locked_rows_ok(&fence_rows, expected))
}

pub async fn save(pool: &PgPool, lease: &Lease, save: &Save) -> Result<bool, sqlx::Error> {
    assert!(lease.shard >= 0);
    save_batch(pool, &[(lease, save)]).await
}

pub async fn save_batch(pool: &PgPool, batch: &[(&Lease, &Save)]) -> Result<bool, sqlx::Error> {
    let mut attempt = 0;
    loop {
        match save_batch_once(pool, batch).await {
            Ok(done) => return Ok(done),
            Err(error) if is_retryable_deadlock(&error) && attempt < 3 => attempt += 1,
            Err(error) => return Err(error),
        }
    }
}

fn is_retryable_deadlock(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db)
        if matches!(db.code().as_deref(), Some("40P01") | Some("40001")))
}

async fn save_batch_once(pool: &PgPool, batch: &[(&Lease, &Save)]) -> Result<bool, sqlx::Error> {
    if batch.is_empty() || batch.len() > MAX_BATCH {
        return Err(invalid("invalid batch size".into()));
    }
    let (pinned, shard_ids) = collect_pinned_and_shards(batch)?;
    let mut tx = pool.begin().await?;
    if !pinned.is_empty() {
        let lost = lock_pinned_machines(&mut tx, &pinned).await?;
        if lost {
            tx.rollback().await?;
            return Ok(false);
        }
    }
    let locked = lock_shards(&mut tx, &shard_ids).await?;
    let (expected_fences, conflicting) = build_expected_fences(batch);
    if conflicting {
        tx.rollback().await?;
        return Ok(false);
    }
    if !locked_rows_ok(&locked, &expected_fences) {
        tx.rollback().await?;
        return Ok(false);
    }
    let vectors = build_expected_vectors(batch);
    let terminal = terminal_runs(batch);
    lock_runs(&mut tx, &vectors.run_ids, &terminal).await?;
    let rows = fetch_expected_rows(&mut tx, &vectors).await?;
    if rows.len() != batch.len() {
        tx.rollback().await?;
        return Ok(false);
    }
    super::budget::restore_running_fenced(
        &mut tx,
        &vectors.run_ids,
        &vectors.executions,
        &vectors.seqs,
    )
    .await?;
    let payloads = build_payloads(batch, &rows)?;
    if !super::effects::write_batch(&mut tx, batch).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    if !payloads.restart_runs.is_empty() {
        lock_restart_runs(&mut tx, &payloads.restart_runs).await?;
    }
    if !apply_updates(&mut tx, batch, &vectors, &payloads).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    if !terminal.is_empty() {
        sqlx::query("DELETE FROM flow.run_control WHERE run_id = ANY($1::uuid[])")
            .bind(&terminal)
            .execute(&mut *tx)
            .await?;
    }
    let mut stream_items: Vec<super::stream::StreamAppend> = Vec::with_capacity(batch.len());
    for ((lease, _), count) in batch.iter().zip(payloads.rec_counts.iter()) {
        if *count <= 0 {
            continue;
        }
        stream_items.push(super::stream::StreamAppend {
            run_id: lease.run_id,
            execution: lease.execution,
            first_seq: lease.next_seq,
            record_count: *count,
        });
    }
    if !stream_items.is_empty() {
        super::stream::append_flow_records(&mut tx, &stream_items).await?;
    }
    super::snapshots::save_batch(&mut tx, batch, &payloads.total_bytes).await?;
    super::inbox::apply_batch(&mut tx, batch).await?;
    if !payloads.restart_runs.is_empty() {
        enqueue_restarts(&mut tx, &payloads.restart_runs, &payloads.restart_bodies).await?;
    }
    if !super::budget::reserve_batch(&mut tx, &vectors.run_ids, &payloads.charges, &terminal)
        .await?
    {
        tx.rollback().await?;
        let mut waiting: Vec<(Uuid, i32, i64, i64)> = Vec::new();
        for (idx, run_id) in vectors.run_ids.iter().enumerate() {
            if payloads.charges[idx] > 0 && !terminal.contains(run_id) {
                waiting.push((
                    *run_id,
                    vectors.executions[idx],
                    vectors.seqs[idx],
                    payloads.charges[idx],
                ));
            }
        }
        if !waiting.is_empty() {
            let mut mark_tx = pool.begin().await?;
            let waiting_ids: Vec<Uuid> = waiting.iter().map(|(run, _, _, _)| *run).collect();
            sqlx::query("SELECT run_id FROM flow.run WHERE run_id = ANY($1::uuid[]) ORDER BY run_id FOR UPDATE")
                .bind(&waiting_ids)
                .execute(&mut *mark_tx)
                .await?;
            for (run_id, execution, next_seq, needed) in &waiting {
                super::budget::mark_waiting_for_budget_fenced(
                    &mut mark_tx,
                    *run_id,
                    *execution,
                    *next_seq,
                    *needed,
                )
                .await?;
            }
            mark_tx.commit().await?;
        }
        return Err(invalid("budget_conflict".to_owned()));
    }
    if !fence_rows_ok(&mut tx, &expected_fences).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    for (lease, save) in batch {
        super::super::super::api_runs::run_logs::enqueue(pool, lease.run_id, &save.records);
    }
    Ok(true)
}
