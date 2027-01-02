use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::{Scope, control::{Actor, ControlError}, pg_signal, stages};
use crate::flow::owner::{self, SignalKind, SignalMode, SignalOutcome, SignalRequest};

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

fn record(row: &sqlx::postgres::PgRow) -> Result<Value, ControlError> {
    let pair: Uuid = row.try_get("pair_id").map_err(failure)?;
    let run: Uuid = row.try_get("run_id").map_err(failure)?;
    let started: DateTime<Utc> = row.try_get("started_at").map_err(failure)?;
    let ended: Option<DateTime<Utc>> = row.try_get("ended_at").map_err(failure)?;
    Ok(json!({"pair_id": external(pair), "run_id": external(run), "status": row.try_get::<String,_>("status").map_err(failure)?,
        "started_at":started, "ended_at":ended, "failure_reason":null,
        "target":{"stage_id":row.try_get::<String,_>("stage_id").map_err(failure)?,"node_label":row.try_get::<String,_>("node_label").map_err(failure)?}}))
}

async fn worker(tx: &mut Transaction<'_, Postgres>, scope: &Scope, run: Uuid) -> Result<(), ControlError> {
    if !pg_signal::live_channel(tx, scope.project(), run).await?.worker { return Err(unavailable()); }
    Ok(())
}

pub async fn get(pool: &PgPool, scope: &Scope, run: Uuid, pair: Option<Uuid>) -> Result<Option<Value>, ControlError> {
    let row = sqlx::query("SELECT * FROM public.scarlett_run_pairs WHERE org=$1 AND project_id=$2 AND run_id=$3 AND (($4::uuid IS NULL AND status='active') OR pair_id=$4) LIMIT 1")
        .bind(scope.org()).bind(scope.project()).bind(run).bind(pair).fetch_optional(pool).await.map_err(failure)?;
    row.as_ref().map(record).transpose()
}

async fn append(tx: &mut Transaction<'_, Postgres>, pair: Uuid, kind: &str, body: Value, id: Uuid) -> Result<(i64, DateTime<Utc>), ControlError> {
    sqlx::query_as("INSERT INTO public.scarlett_run_pair_events(pair_id,event_id,kind,body) VALUES($1,$2,$3,$4) RETURNING seq,created_at")
        .bind(pair).bind(id).bind(kind).bind(body).fetch_one(&mut **tx).await.map_err(failure)
}

pub async fn start(pool: &PgPool, scope: &Scope, run: Uuid, stage_id: &str) -> Result<Value, ControlError> {
    let target = targets(pool, scope, run).await?.into_iter().find(|t| t.stage_id == stage_id).ok_or_else(|| conflict("Selected stage is not active or pairable."))?;
    let mut tx = pool.begin().await.map_err(failure)?;
    worker(&mut tx, scope, run).await?;
    let live = pg_signal::model_targets(&mut tx, scope.project(), run).await?;
    if !live.iter().any(|m| m.session && !m.signalled && m.key.execution == target.execution && m.key.firing == target.firing && m.key.attempt == target.attempt && m.claim_no == target.claim_no) { return Err(conflict("Selected stage is no longer active.")); }
    let existing = sqlx::query("SELECT * FROM public.scarlett_run_pairs WHERE run_id=$1 AND status='active' FOR UPDATE")
        .bind(run).fetch_optional(&mut *tx).await.map_err(failure)?;
    if let Some(existing) = existing {
        let active = live.iter().any(|m| m.session && !m.signalled
            && existing.try_get::<i32,_>("execution").ok() == Some(m.key.execution)
            && existing.try_get::<i64,_>("firing").ok() == Some(m.key.firing)
            && existing.try_get::<i32,_>("attempt").ok() == Some(m.key.attempt));
        if active { return Err(conflict("Run already paired.")); }
        sqlx::query("UPDATE public.scarlett_run_pairs SET status='failed',ended_at=clock_timestamp() WHERE pair_id=$1")
            .bind(existing.try_get::<Uuid,_>("pair_id").map_err(failure)?).execute(&mut *tx).await.map_err(failure)?;
    }
    let locked = sqlx::query_scalar::<_, i64>("SELECT claim_no FROM flow.step WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND claim_no=$5 AND state='running' AND signal IS NULL AND claimed_by IS NOT NULL AND claim_until>clock_timestamp() FOR UPDATE")
        .bind(run).bind(target.execution).bind(target.firing).bind(target.attempt).bind(target.claim_no)
        .fetch_optional(&mut *tx).await.map_err(failure)?;
    if locked.is_none() { return Err(conflict("Selected stage is no longer active.")); }
    let id = Uuid::new_v4();
    let row = sqlx::query("INSERT INTO public.scarlett_run_pairs(pair_id,org,project_id,run_id,stage_id,node_label,node,execution,firing,attempt,status) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'active') RETURNING *")
        .bind(id).bind(scope.org()).bind(scope.project()).bind(run).bind(&target.stage_id).bind(&target.node_label).bind(&target.node).bind(target.execution).bind(target.firing).bind(target.attempt)
        .fetch_one(&mut *tx).await.map_err(|e| if matches!(&e, sqlx::Error::Database(db) if db.is_unique_violation()) { conflict("Run already paired.") } else { failure(e) })?;
    append(&mut tx, id, "system_message", json!({"system_message_kind":"human_joined","text":"Human joined"}), Uuid::new_v4()).await?;
    let result = record(&row)?;
    tx.commit().await.map_err(failure)?;
    Ok(result)
}

async fn lock_pair(tx: &mut Transaction<'_, Postgres>, scope: &Scope, run: Uuid, pair: Uuid) -> Result<sqlx::postgres::PgRow, ControlError> {
    sqlx::query("SELECT * FROM public.scarlett_run_pairs WHERE org=$1 AND project_id=$2 AND run_id=$3 AND pair_id=$4 FOR UPDATE")
        .bind(scope.org()).bind(scope.project()).bind(run).bind(pair).fetch_optional(&mut **tx).await.map_err(failure)?.ok_or(ControlError::NotFound)
}

pub async fn end(pool: &PgPool, scope: &Scope, run: Uuid, pair: Uuid) -> Result<Value, ControlError> {
    let mut tx = pool.begin().await.map_err(failure)?;
    let row = lock_pair(&mut tx, scope, run, pair).await?;
    if row.try_get::<String,_>("status").map_err(failure)? != "active" { return Err(conflict("Pair is not active.")); }
    worker(&mut tx, scope, run).await?;
    let row = sqlx::query("UPDATE public.scarlett_run_pairs SET status='ended',ended_at=clock_timestamp() WHERE pair_id=$1 RETURNING *").bind(pair).fetch_one(&mut *tx).await.map_err(failure)?;
    append(&mut tx, pair, "system_message", json!({"system_message_kind":"human_left","text":"Human left"}), Uuid::new_v4()).await?;
    let result = record(&row)?;
    tx.commit().await.map_err(failure)?;
    Ok(result)
}

pub async fn send(pool: &PgPool, scope: &Scope, run: Uuid, pair: Uuid, text: &str, client: Option<&str>, user: &str) -> Result<Value, ControlError> {
    if text.is_empty() || text.chars().count() > 8192 || text.len() > 32768 || client.is_some_and(|s| s.is_empty() || s.len() > 256) { return Err(ControlError::Invalid { detail: "Invalid pair message.".into() }); }
    let mut tx = pool.begin().await.map_err(failure)?;
    let row = lock_pair(&mut tx, scope, run, pair).await?;
    if row.try_get::<String,_>("status").map_err(failure)? != "active" { return Err(conflict("Pair is not active.")); }
    if let Some(client) = client {
        if let Some(event) = sqlx::query("SELECT event_id,body,created_at FROM public.scarlett_run_pair_events WHERE pair_id=$1 AND kind='user_message' AND body->>'client_message_id'=$2").bind(pair).bind(client).fetch_optional(&mut *tx).await.map_err(failure)? {
            let body: Value = event.try_get("body").map_err(failure)?;
            if body["text"] != text { return Err(conflict("Client message ID already used.")); }
            return message(&row, event.try_get("event_id").map_err(failure)?, text, Some(client), event.try_get("created_at").map_err(failure)?);
        }
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_run_pair_events WHERE pair_id=$1 AND kind='user_message'")
        .bind(pair).fetch_one(&mut *tx).await.map_err(failure)?;
    if count >= 10_000 { return Err(conflict("Pair message limit reached.")); }
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run_signal s JOIN public.scarlett_run_pair_events e ON e.event_id=s.command_id WHERE e.pair_id=$1 AND s.outcome IS NULL")
        .bind(pair).fetch_one(&mut *tx).await.map_err(failure)?;
    if pending >= 64 { return Err(conflict("Pair message queue is full.")); }
    worker(&mut tx, scope, run).await?;
    let execution: i32 = row.try_get("execution").map_err(failure)?;
    let firing: i64 = row.try_get("firing").map_err(failure)?;
    let attempt: i32 = row.try_get("attempt").map_err(failure)?;
    let target = pg_signal::model_targets(&mut tx, scope.project(), run).await?.into_iter().find(|m| m.session && !m.signalled && m.key.execution == execution && m.key.firing == firing && m.key.attempt == attempt).ok_or_else(|| conflict("Pair target is no longer active."))?;
    let id = Uuid::new_v4();
    let signal = SignalRequest { command_id:id, key:target.key, claim_no:target.claim_no, kind:SignalKind::Steer, stage:Some(target.node), text:Some(text.to_owned()), dedupe_key:id.to_string(), mode:SignalMode::Cancel };
    match owner::request_signal_in(&mut tx, scope.project(), &signal, &Actor::User(user.to_owned())).await.map_err(failure)? {
        SignalOutcome::Accepted => (), _ => return Err(conflict("Pair message rejected by runtime.")),
    }
    let (_, at) = append(&mut tx, pair, "user_message", json!({"message_id":external(id),"client_message_id":client,"text":text}), id).await?;
    let result = message(&row, id, text, client, at)?;
    tx.commit().await.map_err(failure)?;
    Ok(result)
}

fn message(row: &sqlx::postgres::PgRow, id: Uuid, text: &str, client: Option<&str>, at: DateTime<Utc>) -> Result<Value, ControlError> {
    Ok(json!({"message_id":external(id), "client_message_id":client, "pair_id":external(row.try_get("pair_id").map_err(failure)?), "run_id":external(row.try_get("run_id").map_err(failure)?), "stage_id":row.try_get::<String,_>("stage_id").map_err(failure)?, "text":text,"accepted_at":at}))
}

pub async fn transcript(pool: &PgPool, scope: &Scope, run: Uuid, pair: Uuid, since: i64, limit: i64) -> Result<Value, ControlError> {
    let record = get(pool, scope, run, Some(pair)).await?.ok_or(ControlError::NotFound)?;
    let rows = sqlx::query("SELECT seq,event_id,kind,body,created_at FROM public.scarlett_run_pair_events WHERE pair_id=$1 AND seq >= $2 ORDER BY seq LIMIT $3").bind(pair).bind(since).bind(limit + 1).fetch_all(pool).await.map_err(failure)?;
    let more = rows.len() > limit as usize;
    let mut next = since;
    let mut data = Vec::new();
    for row in rows.iter().take(limit as usize) {
        let seq: i64 = row.try_get("seq").map_err(failure)?;
        next = seq.checked_add(1).ok_or_else(|| failure("pair event sequence overflow"))?;
        let mut body: Value = row.try_get("body").map_err(failure)?;
        let object = body.as_object_mut().ok_or_else(|| failure("invalid pair event"))?;
        object.insert("kind".into(), json!(row.try_get::<String,_>("kind").map_err(failure)?));
        object.insert("seq".into(), json!(seq));
        object.insert("event_id".into(), json!(external(row.try_get("event_id").map_err(failure)?)));
        object.insert("ts".into(), json!(row.try_get::<DateTime<Utc>,_>("created_at").map_err(failure)?));
        object.insert("pair_id".into(), json!(external(pair)));
        object.insert("target".into(), record["target"].clone());
        data.push(body);
    }
    Ok(json!({"data":data,"meta":{"next_since_seq":next,"has_more":more,"complete":false,"incomplete_reason":"Assistant and tool events are not available."}}))
}

pub fn target_values(targets: &[Target]) -> Vec<Value> { targets.iter().map(Target::json).collect() }
