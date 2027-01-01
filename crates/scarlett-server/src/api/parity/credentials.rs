use chrono::{DateTime, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use subtle::{Choice, ConstantTimeEq};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};

use super::error::ApiError;

const ID_BYTES: usize = 16;
const SECRET_BYTES: usize = 32;
const HASH_LEN: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CredentialKind {
    Token,
    Session,
    Worker,
}

impl CredentialKind {
    pub(super) const fn column(self) -> &'static str {
        match self {
            CredentialKind::Token => "token",
            CredentialKind::Session => "session",
            CredentialKind::Worker => "worker",
        }
    }

    const fn prefix(self) -> &'static str {
        match self {
            CredentialKind::Token => "sct",
            CredentialKind::Session => "scs",
            CredentialKind::Worker => "scw",
        }
    }

    fn from_prefix(prefix: &str) -> Option<Self> {
        [
            CredentialKind::Token,
            CredentialKind::Session,
            CredentialKind::Worker,
        ]
        .into_iter()
        .find(|kind| kind.prefix() == prefix)
    }

    fn from_column(column: &str) -> Option<Self> {
        [
            CredentialKind::Token,
            CredentialKind::Session,
            CredentialKind::Worker,
        ]
        .into_iter()
        .find(|kind| kind.column() == column)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct NewCredential {
    pub(crate) kind: CredentialKind,
    pub(crate) org: String,
    pub(crate) user: String,
    pub(crate) label: String,
    pub(crate) projects: Vec<String>,
    pub(crate) default_project: Option<String>,
    pub(crate) scopes: Vec<String>,
    pub(crate) admin: bool,
    pub(crate) run: Option<String>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
}

pub(crate) struct Issued {
    pub(crate) id: String,
    pub(crate) secret: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CredentialSummary {
    pub(crate) id: String,
    pub(crate) kind: CredentialKind,
    pub(crate) user: String,
    pub(crate) label: String,
    pub(crate) projects: Vec<String>,
    pub(crate) scopes: Vec<String>,
    pub(crate) admin: bool,
    pub(crate) run: Option<String>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
    pub(crate) revoked_at: Option<DateTime<Utc>>,
}

pub(super) struct Record {
    pub(super) kind: CredentialKind,
    pub(super) id: String,
    pub(super) org: String,
    pub(super) user: String,
    pub(super) projects: Vec<String>,
    pub(super) default_project: Option<String>,
    pub(super) scopes: Vec<String>,
    pub(super) admin: bool,
    pub(super) run: Option<String>,
}

pub(super) enum Lookup {
    Found(Record),
    Unknown,
    Revoked,
    Expired,
}

pub(super) struct Presented {
    pub(super) kind: CredentialKind,
    pub(super) id: String,
    pub(super) secret: String,
}

fn store_error(error: &sqlx::Error) -> ApiError {
    tracing::error!("API credential store error: {error}");
    ApiError::internal("credential store unavailable")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn random_hex(length: usize) -> Result<String, ApiError> {
    let mut bytes = vec![0_u8; length];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| ApiError::internal("random source unavailable"))?;
    Ok(hex(&bytes))
}

fn secret_hash(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

fn is_lower_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn parse(text: &str) -> Option<Presented> {
    let mut parts = text.split('_');
    let (prefix, id, secret) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some()
        || !is_lower_hex(id, ID_BYTES * 2)
        || !is_lower_hex(secret, SECRET_BYTES * 2)
    {
        return None;
    }
    Some(Presented {
        kind: CredentialKind::from_prefix(prefix)?,
        id: id.to_owned(),
        secret: secret.to_owned(),
    })
}

fn invalid(message: &str) -> ApiError {
    ApiError::bad_request(message)
}

fn check_new(new: &NewCredential) -> Result<(), ApiError> {
    if new.org.is_empty() || new.user.is_empty() {
        return Err(invalid("credential needs an organisation and a user"));
    }
    if (new.kind == CredentialKind::Worker) != new.run.is_some() {
        return Err(invalid("only worker credentials carry exactly one run"));
    }
    if new.projects.is_empty() {
        return Err(invalid("credential must name at least one project"));
    }
    if new
        .default_project
        .as_ref()
        .is_some_and(|default| !new.projects.contains(default))
    {
        return Err(invalid("default project must be one of the credential's projects"));
    }
    if new.kind == CredentialKind::Worker && new.admin {
        return Err(invalid("worker credentials cannot be administrators"));
    }
    Ok(())
}

pub(crate) async fn issue(pool: &PgPool, new: NewCredential) -> Result<Issued, ApiError> {
    check_new(&new)?;
    let id = random_hex(ID_BYTES)?;
    let secret = random_hex(SECRET_BYTES)?;
    sqlx::query(
        "INSERT INTO scarlett_api_credentials \
         (id, kind, secret_hash, org, user_id, label, projects, default_project, scopes, admin, run_id, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(&id)
    .bind(new.kind.column())
    .bind(secret_hash(&secret))
    .bind(&new.org)
    .bind(&new.user)
    .bind(&new.label)
    .bind(&new.projects)
    .bind(&new.default_project)
    .bind(&new.scopes)
    .bind(new.admin)
    .bind(&new.run)
    .bind(new.expires_at)
    .execute(pool)
    .await
    .map_err(|error| store_error(&error))?;
    let presented = format!("{}_{id}_{secret}", new.kind.prefix());
    Ok(Issued {
        id,
        secret: presented,
    })
}

pub(crate) async fn revoke(pool: &PgPool, org: &str, id: &str) -> Result<bool, ApiError> {
    let result = sqlx::query(
        "UPDATE scarlett_api_credentials SET revoked_at = now() \
         WHERE org = $1 AND id = $2 AND revoked_at IS NULL",
    )
    .bind(org)
    .bind(id)
    .execute(pool)
    .await
    .map_err(|error| store_error(&error))?;
    Ok(result.rows_affected() == 1)
}

pub(crate) async fn list(
    pool: &PgPool,
    org: &str,
    user: &str,
) -> Result<Vec<CredentialSummary>, ApiError> {
    let rows = sqlx::query(
        "SELECT id, kind, user_id, label, projects, scopes, admin, run_id, created_at, expires_at, revoked_at \
         FROM scarlett_api_credentials WHERE org = $1 AND user_id = $2 \
         ORDER BY created_at DESC, id DESC",
    )
    .bind(org)
    .bind(user)
    .fetch_all(pool)
    .await
    .map_err(|error| store_error(&error))?;
    rows.iter()
        .map(|row| {
            let kind: String = row.try_get("kind").map_err(|error| store_error(&error))?;
            Ok(CredentialSummary {
                id: row.try_get("id").map_err(|error| store_error(&error))?,
                kind: CredentialKind::from_column(&kind)
                    .ok_or_else(|| ApiError::internal("credential kind unknown"))?,
                user: row.try_get("user_id").map_err(|error| store_error(&error))?,
                label: row.try_get("label").map_err(|error| store_error(&error))?,
                projects: row.try_get("projects").map_err(|error| store_error(&error))?,
                scopes: row.try_get("scopes").map_err(|error| store_error(&error))?,
                admin: row.try_get("admin").map_err(|error| store_error(&error))?,
                run: row.try_get("run_id").map_err(|error| store_error(&error))?,
                created_at: row.try_get("created_at").map_err(|error| store_error(&error))?,
                expires_at: row.try_get("expires_at").map_err(|error| store_error(&error))?,
                revoked_at: row.try_get("revoked_at").map_err(|error| store_error(&error))?,
            })
        })
        .collect()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(Choice::from(1), |acc, (a, b)| acc & a.ct_eq(b))
        .into()
}

pub(super) async fn lookup(pool: &PgPool, presented: &Presented) -> Result<Lookup, ApiError> {
    let row = sqlx::query(
        "SELECT kind, secret_hash, org, user_id, projects, default_project, scopes, admin, run_id, \
                revoked_at IS NOT NULL AS revoked, \
                COALESCE(expires_at <= now(), false) AS expired \
         FROM scarlett_api_credentials WHERE id = $1",
    )
    .bind(&presented.id)
    .fetch_optional(pool)
    .await
    .map_err(|error| store_error(&error))?;
    let supplied = secret_hash(&presented.secret);
    let Some(row) = row else {
        let _ = constant_time_eq(&supplied, &[0_u8; HASH_LEN]);
        return Ok(Lookup::Unknown);
    };
    let stored: Vec<u8> = row
        .try_get("secret_hash")
        .map_err(|error| store_error(&error))?;
    let kind: String = row.try_get("kind").map_err(|error| store_error(&error))?;
    let matches = constant_time_eq(&supplied, &stored);
    if !matches || CredentialKind::from_column(&kind) != Some(presented.kind) {
        return Ok(Lookup::Unknown);
    }
    let revoked: bool = row.try_get("revoked").map_err(|error| store_error(&error))?;
    let expired: bool = row.try_get("expired").map_err(|error| store_error(&error))?;
    if revoked {
        return Ok(Lookup::Revoked);
    }
    if expired {
        return Ok(Lookup::Expired);
    }
    Ok(Lookup::Found(Record {
        kind: presented.kind,
        id: presented.id.clone(),
        org: row.try_get("org").map_err(|error| store_error(&error))?,
        user: row.try_get("user_id").map_err(|error| store_error(&error))?,
        projects: row.try_get("projects").map_err(|error| store_error(&error))?,
        default_project: row
            .try_get("default_project")
            .map_err(|error| store_error(&error))?,
        scopes: row.try_get("scopes").map_err(|error| store_error(&error))?,
        admin: row.try_get("admin").map_err(|error| store_error(&error))?,
        run: row.try_get("run_id").map_err(|error| store_error(&error))?,
    }))
}

#[cfg(test)]
#[path = "credentials_tests.rs"]
mod tests;
