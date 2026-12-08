//! `oauth_login_sessions` access, mirroring `storage/domains/credentials/base.js`
//! (`createLoginSession`, `getLoginSession`, `deleteLoginSession`).
//!
//! Every web OAuth flow writes its pending state here. Other slices (`complete`, `poll`, the
//! `/auth/*` routes) reuse these functions, so the table is only accessed in this module.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use sqlx::types::Json;

#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct LoginSession {
    pub org_id: String,
    pub user_id: String,
    pub provider: String,
    pub expires_at: DateTime<Utc>,
}

pub(super) struct NewLoginSession<'a> {
    pub session_id: &'a str,
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub provider: &'a str,
    pub kind: &'a str,
    pub credential_scope: Option<&'a str>,
    pub pending: &'a Value,
    pub expires_at: DateTime<Utc>,
    pub next_poll_at: Option<DateTime<Utc>>,
}

pub(super) async fn create(pool: &PgPool, session: NewLoginSession<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO oauth_login_sessions
            (session_id, org_id, user_id, provider, kind, credential_scope, pending,
             expires_at, next_poll_at, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(session.session_id)
    .bind(session.org_id)
    .bind(session.user_id)
    .bind(session.provider)
    .bind(session.kind)
    .bind(session.credential_scope)
    .bind(Json(session.pending))
    .bind(session.expires_at)
    .bind(session.next_poll_at)
    .bind(Utc::now())
    .execute(pool)
    .await?;
    Ok(())
}

/// `getLoginSession`: an expired row is deleted on read and reported as absent.
pub(super) async fn get(
    pool: &PgPool,
    session_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<LoginSession>, sqlx::Error> {
    let row = sqlx::query_as::<_, LoginSession>(
        "SELECT org_id, user_id, provider, expires_at
         FROM oauth_login_sessions WHERE session_id = $1",
    )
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

pub(super) async fn delete(pool: &PgPool, session_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM oauth_login_sessions WHERE session_id = $1")
        .bind(session_id)
        .execute(pool)
        .await?;
    Ok(())
}
