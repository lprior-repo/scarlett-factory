use jiff::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueFormat, PgValueRef};
use sqlx::{Decode, Encode, PgPool, Postgres, Type};
use uuid::Uuid;

use super::{
    AccessFuture, AccessIdentity, AccessPrincipal, AuthError, AuthMethod, CliSession,
    CliSessionStore, SessionStoreError,
};

pub const MAX_ACTIVE_SESSIONS: usize = 256;

#[derive(Clone, Debug)]
pub struct PostgresCliSessions {
    pool: PgPool,
}

#[derive(Clone, Copy, Debug)]
struct PgTimestamp(Timestamp);

impl Type<Postgres> for PgTimestamp {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_name("timestamptz")
    }
}

impl Encode<'_, Postgres> for PgTimestamp {
    fn encode_by_ref(
        &self,
        buf: &mut PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        let micros = self
            .0
            .as_microsecond()
            .checked_sub(946_684_800_000_000)
            .ok_or("timestamp out of PostgreSQL range")?;
        i64::encode(micros, buf)
    }

    fn size_hint(&self) -> usize {
        size_of::<i64>()
    }
}

impl<'r> Decode<'r, Postgres> for PgTimestamp {
    fn decode(value: PgValueRef<'r>) -> Result<Self, sqlx::error::BoxDynError> {
        let micros = match value.format() {
            PgValueFormat::Binary => i64::decode(value)?,
            PgValueFormat::Text => value
                .as_str()?
                .parse::<Timestamp>()?
                .as_microsecond()
                .checked_sub(946_684_800_000_000)
                .ok_or("timestamp out of PostgreSQL range")?,
        };
        let unix_micros = micros
            .checked_add(946_684_800_000_000)
            .ok_or("timestamp out of range")?;
        Ok(Self(Timestamp::from_microsecond(unix_micros)?))
    }
}

type SessionRow = (
    Uuid,
    String,
    String,
    String,
    PgTimestamp,
    PgTimestamp,
    PgTimestamp,
);

type IdentityRow = (String, String, String);
type RejectionRow = (Option<PgTimestamp>, PgTimestamp);

const SESSION_COLUMNS: &str =
    "id, login, provider, user_agent, created_at, last_seen_at, expires_at";

fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn auth_method(value: &str) -> AuthMethod {
    match value {
        "github" => AuthMethod::Github,
        "local" => AuthMethod::Local,
        _ => AuthMethod::DevToken,
    }
}

fn session(row: SessionRow) -> CliSession {
    CliSession {
        id: row.0,
        login: row.1,
        provider: auth_method(&row.2),
        user_agent: row.3,
        created_at: row.4.0,
        last_seen_at: row.5.0,
        expires_at: row.6.0,
    }
}

impl PostgresCliSessions {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn authenticate_cli(
        &self,
        token: &str,
        _user_agent: &str,
        now: Timestamp,
        principal: &AccessPrincipal,
    ) -> Result<AccessPrincipal, AuthError> {
        let hash = token_hash(token);
        let authenticated = sqlx::query_as::<_, IdentityRow>(
            "UPDATE scarlett_auth_sessions SET last_seen_at = $2 \
             WHERE token_hash = $1 AND revoked_at IS NULL AND expires_at > $2 \
             RETURNING issuer, subject, login",
        )
        .bind(hash.as_slice())
        .bind(PgTimestamp(now))
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| AuthError::Store)?;
        if let Some((issuer, subject, login)) = authenticated {
            let mut principal = principal.clone();
            principal.identity = AccessIdentity::new(issuer, subject);
            principal.login = login;
            return Ok(principal);
        }
        let stored = sqlx::query_as::<_, RejectionRow>(
            "SELECT revoked_at, expires_at FROM scarlett_auth_sessions WHERE token_hash = $1",
        )
        .bind(hash.as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| AuthError::Store)?;
        match stored {
            Some((Some(_), _)) => Err(AuthError::Revoked),
            Some((None, expires_at)) if expires_at.0 <= now => Err(AuthError::Expired),
            Some((None, _)) => Err(AuthError::Store),
            None => Err(AuthError::Invalid),
        }
    }
}

impl CliSessionStore for PostgresCliSessions {
    fn active_sessions<'a>(
        &'a self,
        identity: &'a AccessIdentity,
        now: Timestamp,
    ) -> AccessFuture<'a, Result<Vec<CliSession>, SessionStoreError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, SessionRow>(&format!(
                "SELECT {SESSION_COLUMNS} FROM scarlett_auth_sessions \
                 WHERE issuer = $1 AND subject = $2 AND revoked_at IS NULL AND expires_at > $3 \
                 ORDER BY last_seen_at DESC, id LIMIT {MAX_ACTIVE_SESSIONS}"
            ))
            .bind(&identity.issuer)
            .bind(&identity.subject)
            .bind(PgTimestamp(now))
            .fetch_all(&self.pool)
            .await
            .map_err(|_| SessionStoreError::Unavailable)?;
            Ok(rows.into_iter().map(session).collect())
        })
    }

    fn revoke<'a>(
        &'a self,
        identity: &'a AccessIdentity,
        id: Uuid,
        now: Timestamp,
    ) -> AccessFuture<'a, Result<bool, SessionStoreError>> {
        Box::pin(async move {
            let result = sqlx::query(
                "UPDATE scarlett_auth_sessions SET revoked_at = $4 \
                 WHERE id = $1 AND issuer = $2 AND subject = $3 \
                 AND revoked_at IS NULL AND expires_at > $4",
            )
            .bind(id)
            .bind(&identity.issuer)
            .bind(&identity.subject)
            .bind(PgTimestamp(now))
            .execute(&self.pool)
            .await
            .map_err(|_| SessionStoreError::Unavailable)?;
            Ok(result.rows_affected() == 1)
        })
    }
}

#[cfg(test)]
#[path = "postgres-tests.rs"]
mod tests;
