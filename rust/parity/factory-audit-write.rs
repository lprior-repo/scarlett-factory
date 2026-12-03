//! Durable local-user audit events. The mutation owns the transaction; the audit sink is best-effort.

use axum::http::{HeaderMap, header};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_js_text;

pub(super) struct Event<'a, T> {
    pub(super) org: &'a str,
    pub(super) actor: &'a str,
    pub(super) project: &'a str,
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
    let metadata = serde_json::to_string(&Metadata {
        fields: event.metadata,
        actor_profile: json!({"name":"Local user"}),
    })?;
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
    sqlx::query(
        "INSERT INTO audit_events \
            (id, org_id, actor_id, actor_type, action, targets, metadata, factory_project_id, context, occurred_at) \
         VALUES (gen_random_uuid(), $1, $2, 'human', $3, $4, $5::text::jsonb, $6, $7, date_trunc('milliseconds', statement_timestamp()))",
    )
    .bind(event.org)
    .bind(event.actor)
    .bind(event.action)
    .bind(event.targets)
    .bind(metadata)
    .bind(event.project)
    .bind(Value::Object(context))
    .execute(pool)
    .await?;
    Ok(())
}
