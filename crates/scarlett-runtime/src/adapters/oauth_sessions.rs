use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use sqlx::types::Json;

const COLUMNS: &str =
    "org_id, user_id, provider, kind, credential_scope, pending, expires_at, next_poll_at";

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoginSession {
    pub org_id: String,
    pub user_id: String,
    pub provider: String,
    pub kind: String,
    pub credential_scope: Option<String>,
    pub pending: Json<Value>,
    pub expires_at: DateTime<Utc>,
    pub next_poll_at: Option<DateTime<Utc>>,
}

pub struct Owner<'a> {
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub provider: &'a str,
    pub kind: &'a str,
}

pub struct NewLoginReservation<'a> {
    pub session_id: &'a str,
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub provider: &'a str,
    pub kind: &'a str,
    pub credential_scope: Option<&'a str>,
    pub expires_at: DateTime<Utc>,
}

pub async fn reserve(
    pool: &PgPool,
    reservation: NewLoginReservation<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO oauth_login_sessions
            (session_id, org_id, user_id, provider, kind, credential_scope, pending,
             expires_at, next_poll_at, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, '{\"starting\":true}'::jsonb, $7, NULL, $8)",
    )
    .bind(reservation.session_id)
    .bind(reservation.org_id)
    .bind(reservation.user_id)
    .bind(reservation.provider)
    .bind(reservation.kind)
    .bind(reservation.credential_scope)
    .bind(reservation.expires_at)
    .bind(Utc::now())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn complete_start(
    pool: &PgPool,
    session_id: &str,
    pending: &Value,
    expires_at: DateTime<Utc>,
    next_poll_at: Option<DateTime<Utc>>,
) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE oauth_login_sessions
         SET pending = $2, expires_at = $3, next_poll_at = $4
         WHERE session_id = $1 AND pending = '{\"starting\":true}'::jsonb
           AND expires_at > $5",
    )
    .bind(session_id)
    .bind(Json(pending))
    .bind(expires_at)
    .bind(next_poll_at)
    .bind(Utc::now())
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated == 1)
}

pub async fn fail_start(pool: &PgPool, session_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM oauth_login_sessions
         WHERE session_id = $1 AND pending = '{\"starting\":true}'::jsonb",
    )
    .bind(session_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get(
    pool: &PgPool,
    session_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<LoginSession>, sqlx::Error> {
    let row = sqlx::query_as::<_, LoginSession>(&format!(
        "SELECT {COLUMNS} FROM oauth_login_sessions WHERE session_id = $1"
    ))
    .bind(session_id)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(session) if session.expires_at <= now => {
            delete(pool, session_id).await?;
            Ok(None)
        }
        other => Ok(other),
    }
}

pub async fn claim(
    pool: &PgPool,
    session_id: &str,
    owner: Owner<'_>,
    now: DateTime<Utc>,
) -> Result<Option<LoginSession>, sqlx::Error> {
    sqlx::query_as::<_, LoginSession>(&format!(
        "UPDATE oauth_login_sessions SET next_poll_at = expires_at
         WHERE session_id = $1 AND org_id = $2 AND user_id = $3 AND provider = $4 AND kind = $5
           AND pending <> '{{\"starting\":true}}'::jsonb
           AND expires_at > $6 AND (next_poll_at IS NULL OR next_poll_at <= $6)
         RETURNING {COLUMNS}"
    ))
    .bind(session_id)
    .bind(owner.org_id)
    .bind(owner.user_id)
    .bind(owner.provider)
    .bind(owner.kind)
    .bind(now)
    .fetch_optional(pool)
    .await
}

pub async fn set_next_poll_at(
    pool: &PgPool,
    session_id: &str,
    next_poll_at: Option<DateTime<Utc>>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE oauth_login_sessions SET next_poll_at = $2 WHERE session_id = $1")
        .bind(session_id)
        .bind(next_poll_at)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn touch_pending(
    pool: &PgPool,
    session_id: &str,
    pending: Option<&Value>,
    next_poll_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE oauth_login_sessions SET pending = COALESCE($2, pending), next_poll_at = $3
         WHERE session_id = $1",
    )
    .bind(session_id)
    .bind(pending.map(Json))
    .bind(next_poll_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete(pool: &PgPool, session_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM oauth_login_sessions WHERE session_id = $1")
        .bind(session_id)
        .execute(pool)
        .await?;
    Ok(())
}
