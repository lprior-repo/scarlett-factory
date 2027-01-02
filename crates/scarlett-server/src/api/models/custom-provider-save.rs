use chrono::Utc;
use serde_json::{Value, json};
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Transaction};

use super::draft::{AuthScheme, Draft, Refusal, Resolved};
use super::{DecryptError, EncryptError, ProviderRow, SecretKey};

#[derive(Debug, thiserror::Error)]
pub(super) enum SecretError {
    #[error(transparent)]
    Decrypt(#[from] DecryptError),
    #[error(transparent)]
    Encrypt(#[from] EncryptError),
}

pub(super) enum SaveError {
    Refused(Refusal),
    Secret(SecretError),
    Storage(sqlx::Error),
}

impl From<Refusal> for SaveError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<sqlx::Error> for SaveError {
    fn from(error: sqlx::Error) -> Self {
        if error
            .as_database_error()
            .is_some_and(|db| db.is_unique_violation())
        {
            Self::Refused(Refusal::NameTaken)
        } else {
            Self::Storage(error)
        }
    }
}

struct Encrypted {
    api_key: Option<String>,
    headers: Option<String>,
    auth: Option<&'static str>,
    keep_check: bool,
}

fn encrypt(
    key: &SecretKey,
    draft: &Draft<'_>,
    settings: Resolved<'_>,
) -> Result<Encrypted, SaveError> {
    let encrypt_error = |error: EncryptError| SaveError::Secret(error.into());
    let api_key = draft
        .connection
        .api_key
        .map(|s| key.encrypt(s))
        .transpose()
        .map_err(encrypt_error)?;
    let headers = (!settings.headers.is_empty())
        .then(|| key.encrypt(&settings.headers))
        .transpose()
        .map_err(encrypt_error)?;
    Ok(Encrypted {
        api_key,
        headers,
        auth: settings.auth.map(AuthScheme::name),
        keep_check: settings.keep_check,
    })
}

macro_rules! columns {
    () => {
        "provider_id, name, url, api_key, auth_scheme, headers, last_check, models, id::text AS row_id, updated_at"
    };
}

pub(super) struct VerifiedSave {
    pub(super) snapshot: Option<ProviderRow>,
    pub(super) last_check: Value,
}

pub(super) async fn lookup(
    pool: &PgPool,
    personal: bool,
    id: &str,
) -> Result<Option<ProviderRow>, SaveError> {
    Ok(sqlx::query_as(select_row(personal))
        .bind(id)
        .fetch_optional(pool)
        .await?)
}

pub(super) async fn lookup_owner(
    pool: &PgPool,
    personal: bool,
    owner: &str,
    id: &str,
) -> Result<Option<ProviderRow>, SaveError> {
    lookup_owner_for(pool, "local", personal, owner, id).await
}

pub(super) async fn lookup_owner_for(
    pool: &PgPool,
    org: &str,
    personal: bool,
    owner: &str,
    id: &str,
) -> Result<Option<ProviderRow>, SaveError> {
    let row = if personal {
        sqlx::query_as::<_, ProviderRow>(&format!(
            "SELECT {}, true AS personal FROM user_custom_providers \
             WHERE org_id=$1 AND user_id=$2 AND provider_id=$3",
            columns!()
        ))
        .bind(org)
        .bind(owner)
        .bind(id)
        .fetch_optional(pool)
        .await?
    } else {
        sqlx::query_as::<_, ProviderRow>(&format!(
            "SELECT {}, false AS personal FROM custom_providers \
             WHERE org_id=$1 AND provider_id=$2",
            columns!()
        ))
        .bind(org)
        .bind(id)
        .fetch_optional(pool)
        .await?
    };
    Ok(row)
}

fn select_row(personal: bool) -> &'static str {
    if personal {
        concat!(
            "SELECT ",
            columns!(),
            ", true AS personal FROM user_custom_providers ",
            "WHERE org_id = 'local' AND user_id = 'local' AND provider_id = $1"
        )
    } else {
        concat!(
            "SELECT ",
            columns!(),
            ", false AS personal FROM custom_providers ",
            "WHERE org_id = 'local' AND provider_id = $1"
        )
    }
}

fn select_row_owner() -> &'static str {
    concat!(
        "SELECT ",
        columns!(),
        ", true AS personal FROM user_custom_providers ",
        "WHERE org_id = 'local' AND user_id = $2 AND provider_id = $1"
    )
}

pub(super) fn last_check(failure: Option<&str>) -> Value {
    let at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    match failure {
        Some(message) => json!({"at": at, "ok": false, "message": message}),
        None => json!({"at": at, "ok": true}),
    }
}

pub(super) async fn record_check(
    pool: &PgPool,
    snapshot: &ProviderRow,
    failure: Option<&str>,
) -> Result<Option<ProviderRow>, SaveError> {
    macro_rules! record {
        () => { " SET last_check = $5 WHERE org_id = 'local' AND provider_id = $1 AND id::text = $2 AND url = $3 AND updated_at = $4 " };
    }
    let sql = if snapshot.personal {
        concat!(
            "UPDATE user_custom_providers",
            record!(),
            "AND user_id = 'local' RETURNING ",
            columns!(),
            ", true AS personal"
        )
    } else {
        concat!(
            "UPDATE custom_providers",
            record!(),
            "RETURNING ",
            columns!(),
            ", false AS personal"
        )
    };
    Ok(sqlx::query_as(sql)
        .bind(&snapshot.provider_id)
        .bind(&snapshot.row_id)
        .bind(&snapshot.url)
        .bind(snapshot.updated_at)
        .bind(Json(last_check(failure)))
        .fetch_optional(pool)
        .await?)
}

pub(super) async fn write(
    pool: &PgPool,
    key: &SecretKey,
    draft: Draft<'_>,
    verified: Option<VerifiedSave>,
) -> Result<ProviderRow, SaveError> {
    match draft.previous_id {
        None => insert(pool, key, &draft, verified.as_ref().map(|v| &v.last_check)).await,
        Some(previous_id) => update(pool, key, &draft, previous_id, verified.as_ref()).await,
    }
}

async fn insert(
    pool: &PgPool,
    key: &SecretKey,
    draft: &Draft<'_>,
    last_check: Option<&Value>,
) -> Result<ProviderRow, SaveError> {
    let encrypted = encrypt(key, draft, draft.connection.resolve(None)?)?;
    let sql = if draft.personal {
        concat!(
            "INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, api_key, auth_scheme, headers, models, last_check, created_at, updated_at) ",
            "VALUES (gen_random_uuid(), 'local', 'local', 'local', $1, $2, $3, $4, $5, $6, $7, $8, date_trunc('milliseconds', statement_timestamp()), date_trunc('milliseconds', statement_timestamp())) ",
            "RETURNING ",
            columns!(),
            ", true AS personal"
        )
    } else {
        concat!(
            "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, auth_scheme, headers, models, last_check, created_at, updated_at) ",
            "VALUES (gen_random_uuid(), 'local', 'local', $1, $2, $3, $4, $5, $6, $7, $8, date_trunc('milliseconds', statement_timestamp()), date_trunc('milliseconds', statement_timestamp())) ",
            "RETURNING ",
            columns!(),
            ", false AS personal"
        )
    };
    Ok(sqlx::query_as(sql)
        .bind(&draft.id)
        .bind(draft.name)
        .bind(draft.connection.url)
        .bind(encrypted.api_key)
        .bind(encrypted.auth)
        .bind(encrypted.headers)
        .bind(Json(&draft.models))
        .bind(last_check.map(Json))
        .fetch_one(pool)
        .await?)
}

async fn lock_row(
    tx: &mut Transaction<'_, Postgres>,
    personal: bool,
    id: &str,
) -> Result<ProviderRow, SaveError> {
    let sql = format!("{} FOR UPDATE", select_row(personal));
    sqlx::query_as(&sql)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Refusal::NotFound.into())
}

async fn update(
    pool: &PgPool,
    key: &SecretKey,
    draft: &Draft<'_>,
    previous_id: &str,
    verified: Option<&VerifiedSave>,
) -> Result<ProviderRow, SaveError> {
    let mut tx = pool.begin().await?;
    let current = lock_row(&mut tx, draft.personal, previous_id).await?;
    if let Some(snapshot) = verified.and_then(|v| v.snapshot.as_ref())
        && (snapshot.row_id != current.row_id || snapshot.updated_at != current.updated_at)
    {
        return Err(Refusal::Changed.into());
    }
    let decoded = current
        .decode(key)
        .map_err(SecretError::from)
        .map_err(SaveError::Secret)?;
    let saved = decoded.saved(&current);
    let encrypted = encrypt(key, draft, draft.connection.resolve(Some(&saved))?)?;
    commit_update(
        tx,
        draft,
        previous_id,
        encrypted,
        verified.map(|v| &v.last_check),
    )
    .await
}

async fn commit_update(
    mut tx: Transaction<'_, Postgres>,
    draft: &Draft<'_>,
    previous_id: &str,
    encrypted: Encrypted,
    last_check: Option<&Value>,
) -> Result<ProviderRow, SaveError> {
    macro_rules! changes {
        () => { " SET provider_id = $2, name = $3, url = $4, api_key = COALESCE($5, api_key), auth_scheme = $6, headers = $7, last_check = COALESCE($10, CASE WHEN $8 THEN last_check ELSE NULL END), models = $9, updated_at = GREATEST(date_trunc('milliseconds', statement_timestamp()), date_trunc('milliseconds', updated_at) + interval '1 millisecond') " };
    }
    let sql = if draft.personal {
        concat!(
            "UPDATE user_custom_providers",
            changes!(),
            "WHERE org_id = 'local' AND user_id = 'local' AND provider_id = $1 RETURNING ",
            columns!(),
            ", true AS personal"
        )
    } else {
        concat!(
            "UPDATE custom_providers",
            changes!(),
            "WHERE org_id = 'local' AND provider_id = $1 RETURNING ",
            columns!(),
            ", false AS personal"
        )
    };
    let saved = sqlx::query_as(sql)
        .bind(previous_id)
        .bind(&draft.id)
        .bind(draft.name)
        .bind(draft.connection.url)
        .bind(encrypted.api_key)
        .bind(encrypted.auth)
        .bind(encrypted.headers)
        .bind(encrypted.keep_check)
        .bind(Json(&draft.models))
        .bind(last_check.map(Json))
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(saved)
}
