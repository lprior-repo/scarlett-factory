use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow};
use uuid::Uuid;

use super::{Scope, control::{Actor, ControlError}, pg_signal, stages};
use crate::flow::owner::{self, SignalKind, SignalMode, SignalOutcome, SignalRequest};
use crate::flow::store::types::StepKey;

fn failure(error: impl std::fmt::Display) -> ControlError { ControlError::Store(error.to_string()) }
fn conflict(detail: &'static str) -> ControlError { ControlError::Conflict { detail: detail.into(), code: None } }
fn unavailable() -> ControlError { ControlError::Unavailable { detail: "Worker control channel unavailable.".into(), code: None } }
fn external(id: Uuid) -> String { super::uuid_to_ulid(id).to_string() }

#[derive(Clone)]
pub struct Target {
    pub stage_id: String,
    pub node_label: String,
    node: String,
    execution: i32,
    firing: i64,
    attempt: i32,
    claim_no: i64,
}

impl Target {
    fn key(&self, run_id: Uuid) -> StepKey {
        StepKey { run_id, execution: self.execution, firing: self.firing, attempt: self.attempt }
    }

    fn json(&self) -> Value { json!({"stage_id":self.stage_id,"node_label":self.node_label}) }
}

pub async fn targets(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Vec<Target>, ControlError> {
    let loaded = stages::load(pool, scope, run).await.map_err(failure)?.ok_or(ControlError::NotFound)?;
    let mut tx = pool.begin().await.map_err(failure)?;
    let models = pg_signal::model_targets(&mut tx, scope.project(), run).await?;
    tx.commit().await.map_err(failure)?;
    Ok(models.into_iter().filter(|m| m.session && !m.signalled).filter_map(|m| {
        let stage = loaded.projection.stages.iter().find(|stage| {
            let (execution, firing, attempt) = stage.coordinates();
            execution == m.key.execution && i64::from(firing) == m.key.firing && i32::try_from(attempt).ok() == Some(m.key.attempt)
        })?;
        Some(Target { stage_id: stage.id.clone(), node_label: stage.name.clone(), node: m.node,
            execution: m.key.execution, firing: m.key.firing, attempt: m.key.attempt, claim_no: m.claim_no })
    }).collect())
}

fn record(row: &PgRow, target_gone: bool) -> Result<Value, ControlError> {
    let pair: Uuid = row.try_get("pair_id").map_err(failure)?;
    let run: Uuid = row.try_get("run_id").map_err(failure)?;
    let started: DateTime<Utc> = row.try_get("started_at").map_err(failure)?;
    let ended: Option<DateTime<Utc>> = row.try_get("ended_at").map_err(failure)?;
    let status: String = row.try_get("status").map_err(failure)?;
    let failed = status == "failed" || (status == "active" && target_gone);
    Ok(json!({
        "pair_id": external(pair), "run_id": external(run),
        "status": if failed { "failed" } else { &status },
        "started_at": started.to_rfc3339(), "ended_at": ended.map(|at| at.to_rfc3339()),
        "failure_reason": failed.then_some("Pair target is no longer active."),
        "target": { "stage_id": row.try_get::<String, _>("stage_id").map_err(failure)?,
                    "node_label": row.try_get::<String, _>("node_label").map_err(failure)? }
    }))
}

async fn worker(tx: &mut Transaction<'_, Postgres>, scope: &Scope, run: Uuid) -> Result<(), ControlError> {
    if !pg_signal::has_live_worker(tx, scope.project(), run).await? { return Err(unavailable()); }
    Ok(())
}

pub async fn get(pool: &PgPool, scope: &Scope, run: Uuid, pair: Option<Uuid>) -> Result<Option<Value>, ControlError> {
    let row = sqlx::query(
        "SELECT p.*, state.target_gone FROM public.scarlett_run_pairs p
         CROSS JOIN LATERAL (SELECT NOT EXISTS (
             SELECT 1 FROM flow.run r JOIN flow.step s ON s.run_id=r.run_id AND s.shard=r.shard
             WHERE r.run_id=p.run_id AND r.project_id=p.project_id AND r.execution=p.execution
               AND r.status IN ('running','waiting-budget') AND s.execution=p.execution
               AND s.firing=p.firing AND s.attempt=p.attempt AND s.state='running' AND s.signal IS NULL
         ) AS target_gone) state
         WHERE p.org=$1 AND p.project_id=$2 AND p.run_id=$3
           AND (($4::uuid IS NULL AND p.status='active' AND NOT state.target_gone) OR p.pair_id=$4)",
    )
    .bind(scope.org()).bind(scope.project()).bind(run).bind(pair)
    .fetch_optional(pool).await.map_err(failure)?;
    row.as_ref().map(|row| record(row, row.try_get("target_gone").map_err(failure)?)).transpose()
}

async fn append(tx: &mut Transaction<'_, Postgres>, pair: Uuid, kind: &str, body: Value, id: Uuid) -> Result<(i64, DateTime<Utc>), ControlError> {
    sqlx::query_as("INSERT INTO public.scarlett_run_pair_events(pair_id,event_id,kind,body) VALUES($1,$2,$3,$4) RETURNING seq,created_at")
        .bind(pair).bind(id).bind(kind).bind(body).fetch_one(&mut **tx).await.map_err(failure)
}

pub async fn start(pool: &PgPool, scope: &Scope, run: Uuid, stage_id: &str) -> Result<Value, ControlError> {
    let targets = targets(pool, scope, run).await?;
    let target = targets.into_iter().find(|target| target.stage_id == stage_id);
    let mut tx = pool.begin().await.map_err(failure)?;
    let existing = sqlx::query(
        "SELECT * FROM public.scarlett_run_pairs
         WHERE org=$1 AND project_id=$2 AND run_id=$3 AND status='active' FOR UPDATE",
    )
    .bind(scope.org()).bind(scope.project()).bind(run)
    .fetch_optional(&mut *tx).await.map_err(failure)?;
    let Some(execution) = lock_execution(&mut tx, scope, run).await? else {
        return Err(target_gone());
    };
    worker(&mut tx, scope, run).await?;
    let target = target.filter(|target| target.execution == execution)
        .ok_or_else(|| conflict("Selected stage is not active or pairable."))?;
    if let Some(existing) = existing {
        retire_pair(&mut tx, &existing, run, execution).await?;
    }
    lock_target(&mut tx, &target.key(run), target.claim_no).await?;
    let id = Uuid::new_v4();
    let row = sqlx::query(
        "INSERT INTO public.scarlett_run_pairs
         (pair_id,org,project_id,run_id,stage_id,node_label,node,execution,firing,attempt,status)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'active') RETURNING *",
    )
    .bind(id).bind(scope.org()).bind(scope.project()).bind(run).bind(&target.stage_id)
    .bind(&target.node_label).bind(&target.node).bind(target.execution).bind(target.firing).bind(target.attempt)
    .fetch_one(&mut *tx).await.map_err(|error| {
        if matches!(&error, sqlx::Error::Database(db) if db.is_unique_violation()) {
            conflict("Run already paired.")
        } else {
            failure(error)
        }
    })?;
    append(&mut tx, id, "system_message", json!({"system_message_kind":"human_joined","text":"Human joined"}), Uuid::new_v4()).await?;
    let result = record(&row, false)?;
    tx.commit().await.map_err(failure)?;
    Ok(result)
}

async fn lock_execution(tx: &mut Transaction<'_, Postgres>, scope: &Scope, run: Uuid) -> Result<Option<i32>, ControlError> {
    sqlx::query_scalar(
        "SELECT execution FROM flow.run WHERE project_id=$1 AND run_id=$2
         AND status IN ('running','waiting-budget') FOR NO KEY UPDATE",
    )
    .bind(scope.project()).bind(run).fetch_optional(&mut **tx).await.map_err(failure)
}

fn target_gone() -> ControlError {
    conflict("Pair target is no longer active.")
}

fn pair_key(row: &PgRow, run: Uuid) -> Result<StepKey, ControlError> {
    Ok(StepKey {
        run_id: run,
        execution: row.try_get("execution").map_err(failure)?,
        firing: row.try_get("firing").map_err(failure)?,
        attempt: row.try_get("attempt").map_err(failure)?,
    })
}

async fn lock_target(tx: &mut Transaction<'_, Postgres>, key: &StepKey, claim_no: i64) -> Result<(), ControlError> {
    let live = sqlx::query_scalar::<_, i64>(
        "SELECT claim_no FROM flow.step WHERE run_id=$1 AND execution=$2 AND firing=$3
         AND attempt=$4 AND claim_no=$5 AND state='running' AND signal IS NULL
         AND claimed_by IS NOT NULL AND claim_until>clock_timestamp() FOR UPDATE",
    )
    .bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt).bind(claim_no)
    .fetch_optional(&mut **tx).await.map_err(failure)?;
    live.map(|_| ()).ok_or_else(target_gone)
}

async fn target_open(tx: &mut Transaction<'_, Postgres>, key: &StepKey, execution: i32) -> Result<bool, ControlError> {
    if key.execution != execution {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.step WHERE run_id=$1 AND execution=$2
         AND firing=$3 AND attempt=$4 AND state='running' AND signal IS NULL)",
    )
    .bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
    .fetch_one(&mut **tx).await.map_err(failure)
}

async fn retire_pair(tx: &mut Transaction<'_, Postgres>, row: &PgRow, run: Uuid, execution: i32) -> Result<(), ControlError> {
    if target_open(tx, &pair_key(row, run)?, execution).await? {
        return Err(conflict("Run already paired."));
    }
    sqlx::query("UPDATE public.scarlett_run_pairs SET status='failed',ended_at=clock_timestamp() WHERE pair_id=$1")
        .bind(row.try_get::<Uuid, _>("pair_id").map_err(failure)?)
        .execute(&mut **tx).await.map_err(failure)?;
    Ok(())
}

async fn lock_pair(tx: &mut Transaction<'_, Postgres>, scope: &Scope, run: Uuid, pair: Uuid) -> Result<sqlx::postgres::PgRow, ControlError> {
    sqlx::query("SELECT * FROM public.scarlett_run_pairs WHERE org=$1 AND project_id=$2 AND run_id=$3 AND pair_id=$4 FOR UPDATE")
        .bind(scope.org()).bind(scope.project()).bind(run).bind(pair).fetch_optional(&mut **tx).await.map_err(failure)?.ok_or(ControlError::NotFound)
}

pub async fn end(pool: &PgPool, scope: &Scope, run: Uuid, pair: Uuid) -> Result<Value, ControlError> {
    let mut tx = pool.begin().await.map_err(failure)?;
    let row = lock_pair(&mut tx, scope, run, pair).await?;
    if row.try_get::<String, _>("status").map_err(failure)? != "active" {
        return Err(conflict("Pair is not active."));
    }
    let Some(execution) = lock_execution(&mut tx, scope, run).await? else {
        return Err(target_gone());
    };
    if !target_open(&mut tx, &pair_key(&row, run)?, execution).await? {
        return Err(target_gone());
    }
    worker(&mut tx, scope, run).await?;
    let row = sqlx::query("UPDATE public.scarlett_run_pairs SET status='ended',ended_at=clock_timestamp() WHERE pair_id=$1 RETURNING *").bind(pair).fetch_one(&mut *tx).await.map_err(failure)?;
    append(&mut tx, pair, "system_message", json!({"system_message_kind":"human_left","text":"Human left"}), Uuid::new_v4()).await?;
    let result = record(&row, false)?;
    tx.commit().await.map_err(failure)?;
    Ok(result)
}

pub async fn send(pool: &PgPool, scope: &Scope, run: Uuid, pair: Uuid, text: &str, client: Option<&str>, user: &str) -> Result<Value, ControlError> {
    validate_message(text, client)?;
    let mut tx = pool.begin().await.map_err(failure)?;
    let row = lock_pair(&mut tx, scope, run, pair).await?;
    if let Some(client) = client {
        if let Some(result) = previous_message(&mut tx, &row, pair, text, client).await? {
            tx.commit().await.map_err(failure)?;
            return Ok(result);
        }
    }
    if row.try_get::<String, _>("status").map_err(failure)? != "active" {
        return Err(conflict("Pair is not active."));
    }
    let key = pair_key(&row, run)?;
    let Some(execution) = lock_execution(&mut tx, scope, run).await? else {
        return Err(target_gone());
    };
    if !target_open(&mut tx, &key, execution).await? {
        return Err(target_gone());
    }
    worker(&mut tx, scope, run).await?;
    let target = pg_signal::model_targets(&mut tx, scope.project(), run).await?.into_iter()
        .find(|target| target.session && !target.signalled && target.key == key)
        .ok_or_else(target_gone)?;
    lock_target(&mut tx, &key, target.claim_no).await?;
    check_message_capacity(&mut tx, pair).await?;
    let id = Uuid::new_v4();
    let signal = SignalRequest {
        command_id: id, key, claim_no: target.claim_no, kind: SignalKind::Steer,
        stage: Some(target.node), text: Some(text.to_owned()), dedupe_key: id.to_string(), mode: SignalMode::Cancel,
    };
    if owner::request_signal_in(&mut tx, scope.project(), &signal, &Actor::User(user.to_owned()))
        .await.map_err(failure)? != SignalOutcome::Accepted
    {
        return Err(conflict("Pair message rejected by runtime."));
    }
    let (_, at) = append(&mut tx, pair, "user_message", json!({
        "message_id": external(id), "client_message_id": client, "text": text
    }), id).await?;
    let result = message(&row, id, text, client, at)?;
    tx.commit().await.map_err(failure)?;
    Ok(result)
}

fn validate_message(text: &str, client: Option<&str>) -> Result<(), ControlError> {
    if text.is_empty() || text.len() > 32_768 || text.chars().count() > 8192 || text.contains('\0')
        || client.is_some_and(|id| id.is_empty() || id.len() > 256 || id.contains('\0'))
    {
        return Err(ControlError::Invalid { detail: "Invalid pair message.".into() });
    }
    Ok(())
}

async fn previous_message(tx: &mut Transaction<'_, Postgres>, row: &PgRow, pair: Uuid, text: &str, client: &str) -> Result<Option<Value>, ControlError> {
    let event = sqlx::query_as::<_, (Uuid, String, DateTime<Utc>)>(
        "SELECT event_id,body->>'text',created_at FROM public.scarlett_run_pair_events
         WHERE pair_id=$1 AND kind='user_message' AND body->>'client_message_id'=$2",
    )
    .bind(pair).bind(client).fetch_optional(&mut **tx).await.map_err(failure)?;
    let Some((id, previous, at)) = event else {
        return Ok(None);
    };
    if previous != text {
        return Err(conflict("Client message ID already used."));
    }
    message(row, id, text, Some(client), at).map(Some)
}

async fn check_message_capacity(tx: &mut Transaction<'_, Postgres>, pair: Uuid) -> Result<(), ControlError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_run_pair_events WHERE pair_id=$1 AND kind='user_message'",
    ).bind(pair).fetch_one(&mut **tx).await.map_err(failure)?;
    if count >= 10_000 {
        return Err(conflict("Pair message limit reached."));
    }
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run_signal s JOIN public.scarlett_run_pair_events e ON e.event_id=s.command_id
         WHERE e.pair_id=$1 AND s.outcome IS NULL",
    ).bind(pair).fetch_one(&mut **tx).await.map_err(failure)?;
    if pending >= crate::flow::store::steps::MAX_PENDING_STEER {
        return Err(conflict("Pair message queue is full."));
    }
    Ok(())
}

fn message(row: &sqlx::postgres::PgRow, id: Uuid, text: &str, client: Option<&str>, at: DateTime<Utc>) -> Result<Value, ControlError> {
    Ok(json!({"message_id":external(id), "client_message_id":client, "pair_id":external(row.try_get("pair_id").map_err(failure)?), "run_id":external(row.try_get("run_id").map_err(failure)?), "stage_id":row.try_get::<String,_>("stage_id").map_err(failure)?, "text":text,"accepted_at":at.to_rfc3339()}))
}

pub async fn transcript(pool: &PgPool, scope: &Scope, run: Uuid, pair: Uuid, since: i64, limit: i64) -> Result<Value, ControlError> {
    let page_size = usize::try_from(limit).ok().filter(|size| (1..=1000).contains(size));
    let Some(page_size) = page_size.filter(|_| since >= 1) else {
        return Err(ControlError::Invalid { detail: "Invalid transcript pagination.".into() });
    };
    let record = get(pool, scope, run, Some(pair)).await?.ok_or(ControlError::NotFound)?;
    let rows = sqlx::query("SELECT seq,event_id,kind,body,created_at FROM public.scarlett_run_pair_events WHERE pair_id=$1 AND seq >= $2 ORDER BY seq LIMIT $3").bind(pair).bind(since).bind(limit + 1).fetch_all(pool).await.map_err(failure)?;
    let more = rows.len() > page_size;
    let mut next = since;
    let mut data = Vec::with_capacity(rows.len().min(page_size));
    let pair_id = external(pair);
    for row in rows.into_iter().take(page_size) {
        let seq: i64 = row.try_get("seq").map_err(failure)?;
        next = seq.checked_add(1).ok_or_else(|| failure("pair event sequence overflow"))?;
        let mut body: Value = row.try_get("body").map_err(failure)?;
        let object = body.as_object_mut().ok_or_else(|| failure("invalid pair event"))?;
        object.insert("kind".into(), json!(row.try_get::<String,_>("kind").map_err(failure)?));
        object.insert("seq".into(), json!(seq));
        object.insert("event_id".into(), json!(external(row.try_get("event_id").map_err(failure)?)));
        object.insert("ts".into(), json!(row.try_get::<DateTime<Utc>,_>("created_at").map_err(failure)?.to_rfc3339()));
        object.insert("pair_id".into(), json!(pair_id));
        object.insert("target".into(), record["target"].clone());
        data.push(body);
    }
    Ok(json!({"data":data,"meta":{"next_since_seq":next,"has_more":more,"complete":false,"incomplete_reason":"Assistant and tool events are not available."}}))
}

pub fn target_values(targets: &[Target]) -> Vec<Value> { targets.iter().map(Target::json).collect() }
