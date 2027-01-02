use jiff::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueFormat, PgValueRef};
use sqlx::{Decode, Encode, PgPool, Postgres, Type};
use uuid::Uuid;

use super::{
    AccessFuture, AccessIdentity, AccessPrincipal, AuthError, AuthMethod, CliSession,
    CliSessionStore, SessionStoreError,
};

pub const MAX_SESSION_USER_AGENT_BYTES: usize = 512;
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

type IdentityRow = (String, String, String, Option<PgTimestamp>, PgTimestamp);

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

fn valid_user_agent(user_agent: &str) -> bool {
    !user_agent.is_empty() && user_agent.len() <= MAX_SESSION_USER_AGENT_BYTES
}

impl PostgresCliSessions {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn authenticate_cli(
        &self,
        token: &str,
        user_agent: &str,
        now: Timestamp,
        expires_at: Timestamp,
        principal: &AccessPrincipal,
    ) -> Result<AccessPrincipal, AuthError> {
        if !valid_user_agent(user_agent) {
            return Err(AuthError::Invalid);
        }
        let hash = token_hash(token);
        match self.lookup(&hash, user_agent).await? {
            Some(row) => self.resume(row, &hash, user_agent, now, principal).await,
            None => self.create(&hash, user_agent, now, expires_at, principal).await,
        }
    }

    async fn lookup(
        &self,
        hash: &[u8; 32],
        user_agent: &str,
    ) -> Result<Option<IdentityRow>, AuthError> {
        sqlx::query_as::<_, IdentityRow>(
            "SELECT issuer, subject, login, revoked_at, expires_at \
             FROM fabro_auth_sessions WHERE token_hash = $1 AND user_agent = $2",
        )
        .bind(hash.as_slice())
        .bind(user_agent)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| AuthError::Store)
    }

    async fn resume(
        &self,
        row: IdentityRow,
        hash: &[u8; 32],
        user_agent: &str,
        now: Timestamp,
        principal: &AccessPrincipal,
    ) -> Result<AccessPrincipal, AuthError> {
        let (issuer, subject, login, revoked_at, expires_at) = row;
        if revoked_at.is_some() {
            return Err(AuthError::Revoked);
        }
        if expires_at.0 <= now {
            return Err(AuthError::Expired);
        }
        self.touch(hash, user_agent, now).await?;
        let mut authenticated = principal.clone();
        authenticated.identity = AccessIdentity::new(issuer, subject);
        authenticated.login = login;
        Ok(authenticated)
    }

    async fn touch(
        &self,
        hash: &[u8; 32],
        user_agent: &str,
        now: Timestamp,
    ) -> Result<(), AuthError> {
        sqlx::query(
            "UPDATE fabro_auth_sessions SET last_seen_at = $3 \
             WHERE token_hash = $1 AND user_agent = $2 AND revoked_at IS NULL",
        )
        .bind(hash.as_slice())
        .bind(user_agent)
        .bind(PgTimestamp(now))
        .execute(&self.pool)
        .await
        .map_err(|_| AuthError::Store)?;
        Ok(())
    }

    async fn create(
        &self,
        hash: &[u8; 32],
        user_agent: &str,
        now: Timestamp,
        expires_at: Timestamp,
        principal: &AccessPrincipal,
    ) -> Result<AccessPrincipal, AuthError> {
        let inserted = sqlx::query(
            "INSERT INTO fabro_auth_sessions \
             (id, token_hash, issuer, subject, login, provider, user_agent, created_at, last_seen_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8, $9) \
             ON CONFLICT (token_hash, user_agent) DO NOTHING",
        )
        .bind(Uuid::new_v4())
        .bind(hash.as_slice())
        .bind(&principal.identity.issuer)
        .bind(&principal.identity.subject)
        .bind(&principal.login)
        .bind(principal.auth_method.as_str())
        .bind(user_agent)
        .bind(PgTimestamp(now))
        .bind(PgTimestamp(expires_at))
        .execute(&self.pool)
        .await
        .map_err(|_| AuthError::Store)?;
        if inserted.rows_affected() == 1 {
            return Ok(principal.clone());
        }
        match self.lookup(hash, user_agent).await? {
            Some(row) => self.resume(row, hash, user_agent, now, principal).await,
            None => Err(AuthError::Store),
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
                "SELECT {SESSION_COLUMNS} FROM fabro_auth_sessions \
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
                "UPDATE fabro_auth_sessions SET revoked_at = $4 \
                 WHERE id = $1 AND issuer = $2 AND subject = $3 AND revoked_at IS NULL",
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
