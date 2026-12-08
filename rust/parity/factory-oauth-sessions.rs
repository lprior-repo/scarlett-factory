//! `oauth_login_sessions` access, mirroring `storage/domains/credentials/base.js`
//! (`createLoginSession`, `getLoginSession`, `claimLoginSession`, `touchLoginSession`,
//! `deleteLoginSession`).
//!
//! Every web OAuth flow writes its pending state here. The table is only accessed in this module.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use sqlx::types::Json;

const COLUMNS: &str =
    "org_id, user_id, provider, kind, credential_scope, pending, expires_at, next_poll_at";

#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct LoginSession {
    pub org_id: String,
    pub user_id: String,
    pub provider: String,
    pub kind: String,
    pub credential_scope: Option<String>,
    pub pending: Json<Value>,
    pub expires_at: DateTime<Utc>,
    pub next_poll_at: Option<DateTime<Utc>>,
}

/// The owner a flow is claimed for, mirroring `claimLoginSession`'s `owner` argument.
pub(super) struct Owner<'a> {
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub provider: &'a str,
    pub kind: &'a str,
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

/// `claimLoginSession`: one atomic step that matches the owner, requires an unexpired row whose
/// poll gate is open, and closes the gate until the flow's expiry. `None` means not claimed.
pub(super) async fn claim(
    pool: &PgPool,
    session_id: &str,
    owner: Owner<'_>,
    now: DateTime<Utc>,
) -> Result<Option<LoginSession>, sqlx::Error> {
    sqlx::query_as::<_, LoginSession>(&format!(
        "UPDATE oauth_login_sessions SET next_poll_at = expires_at
         WHERE session_id = $1 AND org_id = $2 AND user_id = $3 AND provider = $4 AND kind = $5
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

/// `touchLoginSession` for `nextPollAt`: `None` clears the poll gate.
pub(super) async fn set_next_poll_at(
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

/// `touchLoginSession` for a device poll that stays pending: it may replace the stored pending
/// state and always sets the next poll gate.
pub(super) async fn touch_pending(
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

pub(super) async fn delete(pool: &PgPool, session_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM oauth_login_sessions WHERE session_id = $1")
        .bind(session_id)
        .execute(pool)
        .await?;
    Ok(())
}
