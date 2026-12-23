use axum::http::{HeaderMap, header};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::{PgConnection, PgPool};

use super::factory_js_text;

pub(super) struct Event<'a, T, P = &'a str> {
    pub(super) org: &'a str,
    pub(super) actor: &'a str,
    pub(super) project: P,
    pub(super) action: &'a str,
    pub(super) targets: Value,
    pub(super) metadata: T,
}

#[derive(Serialize)]
struct Metadata<T> {
    #[serde(flatten)]
    fields: T,
    #[serde(rename = "__actorProfile")]
    actor_profile: Value,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error(transparent)]
    Serialize(#[from] serde_json::Error),
    #[error(transparent)]
    Store(#[from] sqlx::Error),
}

pub(super) async fn record<T: Serialize>(
    pool: &PgPool,
    event: Event<'_, T>,
    headers: &HeaderMap,
) -> Result<(), Error> {
    let mut conn = pool.acquire().await?;
    record_human(&mut conn, event, None, None, headers).await
}
pub(super) async fn record_tx<T: Serialize>(
    conn: &mut PgConnection,
    event: Event<'_, T>,
    headers: &HeaderMap,
) -> Result<(), Error> {
    record_human(conn, event, None, None, headers).await
}

pub(super) async fn record_org<T: Serialize>(
    pool: &PgPool,
    event: Event<'_, T, Option<&str>>,
    headers: &HeaderMap,
) -> Result<(), Error> {
    let mut conn = pool.acquire().await?;
    record_human(&mut conn, event, None, None, headers).await
}

pub(super) async fn record_transition(
    conn: &mut PgConnection,
    event: Event<'_, Value>,
    key: &str,
    headers: Option<&HeaderMap>,
    actor_type: &str,
) -> Result<(), Error> {
    let id = idempotent_id(&event, key)?;
    if actor_type == "human" {
        return record_human(
            conn,
            event,
            Some(id),
            None,
            headers.unwrap_or(&HeaderMap::new()),
        )
        .await;
    }
    sqlx::query(
        "INSERT INTO audit_events
           (id, org_id, actor_id, actor_type, action, targets, metadata, factory_project_id, context, occurred_at)
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, '{}'::jsonb,
                 date_trunc('milliseconds', statement_timestamp()))
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(id).bind(event.org).bind(event.actor).bind(actor_type).bind(event.action)
    .bind(event.targets).bind(event.metadata).bind(event.project)
    .execute(conn).await?;
    Ok(())
}

pub(super) async fn record_repository<T: Serialize>(
    pool: &PgPool,
    event: Event<'_, T>,
    repository: &str,
    id: Option<String>,
    headers: &HeaderMap,
) -> Result<(), Error> {
    let mut conn = pool.acquire().await?;
    record_human(&mut conn, event, id, Some(repository), headers).await
}

async fn record_human<'a, T: Serialize, P: Into<Option<&'a str>>>(
    conn: &mut PgConnection,
    event: Event<'a, T, P>,
    id: Option<String>,
    repository: Option<&str>,
    headers: &HeaderMap,
) -> Result<(), Error> {
    let metadata = serde_json::to_string(&Metadata {
        fields: event.metadata,
        actor_profile: json!({"name":"Local user"}),
    })?;
    sqlx::query(
        "INSERT INTO audit_events \
            (id, org_id, actor_id, actor_type, action, targets, metadata, factory_project_id, context, project_repository_id, occurred_at) \
         VALUES (COALESCE($1::uuid, gen_random_uuid()), $2, $3, 'human', $4, $5, $6::text::jsonb, \
                 NULLIF($7, ''), $8, $9, date_trunc('milliseconds', statement_timestamp())) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(event.org)
    .bind(event.actor)
    .bind(event.action)
    .bind(event.targets)
    .bind(metadata)
    .bind(event.project.into())
    .bind(request_context(headers))
    .bind(repository)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub(super) async fn record_system_once<T: Serialize>(
    pool: &PgPool,
    event: Event<'_, T>,
    key: &str,
    headers: &HeaderMap,
) -> Result<(), Error> {
    let id = idempotent_id(&event, key)?;
    let metadata = serde_json::to_string(&event.metadata)?;
    sqlx::query(
        "INSERT INTO audit_events \
            (id, org_id, actor_id, actor_type, action, targets, metadata, factory_project_id, context, occurred_at) \
         VALUES ($1::uuid, $2, $3, 'system', $4, $5, $6::text::jsonb, $7, $8, \
            date_trunc('milliseconds', statement_timestamp())) ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(event.org)
    .bind(event.actor)
    .bind(event.action)
    .bind(event.targets)
    .bind(metadata)
    .bind(event.project)
    .bind(request_context(headers))
    .execute(pool)
    .await?;
    Ok(())
}

fn idempotent_id<T>(event: &Event<'_, T>, key: &str) -> Result<String, serde_json::Error> {
    let identity = serde_json::to_vec(&[event.org, event.project, event.action, key])?;
    let hash = format!("{:x}", Sha256::digest(identity));
    Ok(format!(
        "{}-{}-8{}-a{}-{}",
        &hash[..8],
        &hash[8..12],
        &hash[13..16],
        &hash[17..20],
        &hash[20..32],
    ))
}

fn request_context(headers: &HeaderMap) -> Value {
    let mut context = Map::new();
    if let Some(location) = headers
        .get("x-forwarded-for")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.split(',').next())
        .map(|h| h.trim_matches(factory_js_text::is_whitespace))
        .filter(|h| !h.is_empty())
    {
        context.insert("location".to_owned(), json!(location));
    }
    if let Some(user_agent) = headers
        .get(header::USER_AGENT)
        .and_then(|h| h.to_str().ok())
        .filter(|h| !h.is_empty())
    {
        context.insert("userAgent".to_owned(), json!(user_agent));
    }
    Value::Object(context)
}
