//! Writes are scoped to Scarlett's single loopback owner, never a request field.

use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Transaction};

use super::draft::{AuthScheme, Draft, Refusal, Resolved, Saved};
use super::{DecryptError, EncryptError, ProviderRow, SecretKey, saved_headers};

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
        "provider_id, name, url, api_key, auth_scheme, headers, last_check, models"
    };
}

pub(super) async fn write(
    pool: &PgPool,
    key: &SecretKey,
    draft: Draft<'_>,
) -> Result<ProviderRow, SaveError> {
    match draft.previous_id {
        None => insert(pool, key, &draft).await,
        Some(previous_id) => update(pool, key, &draft, previous_id).await,
    }
}

async fn insert(
    pool: &PgPool,
    key: &SecretKey,
    draft: &Draft<'_>,
) -> Result<ProviderRow, SaveError> {
    let encrypted = encrypt(key, draft, draft.resolve(None)?)?;
    // A create never overwrites a peer, an organization row, or an existing name.
    let sql = if draft.personal {
        concat!(
            "INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, api_key, auth_scheme, headers, models, created_at, updated_at) ",
            "VALUES (gen_random_uuid(), 'local', 'local', 'local', $1, $2, $3, $4, $5, $6, $7, date_trunc('milliseconds', statement_timestamp()), date_trunc('milliseconds', statement_timestamp())) ",
            "RETURNING ",
            columns!(),
            ", true AS personal"
        )
    } else {
        concat!(
            "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, auth_scheme, headers, models, created_at, updated_at) ",
            "VALUES (gen_random_uuid(), 'local', 'local', $1, $2, $3, $4, $5, $6, $7, date_trunc('milliseconds', statement_timestamp()), date_trunc('milliseconds', statement_timestamp())) ",
            "RETURNING ",
            columns!(),
            ", false AS personal"
        )
    };
    Ok(sqlx::query_as(sql)
        .bind(&draft.id)
        .bind(draft.name)
        .bind(draft.url)
        .bind(encrypted.api_key)
        .bind(encrypted.auth)
        .bind(encrypted.headers)
        .bind(Json(&draft.models))
        .fetch_one(pool)
        .await?)
}

async fn lock_row(
    tx: &mut Transaction<'_, Postgres>,
    personal: bool,
    id: &str,
) -> Result<ProviderRow, SaveError> {
    let sql = if personal {
        concat!(
            "SELECT ",
            columns!(),
            ", true AS personal FROM user_custom_providers ",
            "WHERE org_id = 'local' AND user_id = 'local' AND provider_id = $1 FOR UPDATE"
        )
    } else {
        concat!(
            "SELECT ",
            columns!(),
            ", false AS personal FROM custom_providers ",
            "WHERE org_id = 'local' AND provider_id = $1 FOR UPDATE"
        )
    };
    sqlx::query_as(sql)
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
) -> Result<ProviderRow, SaveError> {
    // The locked row supplies the prior settings, even when another edit won the race.
    let mut tx = pool.begin().await?;
    let current = lock_row(&mut tx, draft.personal, previous_id).await?;
    let saved_key = current
        .decoded_key(key)
        .map_err(SecretError::from)
        .map_err(SaveError::Secret)?;
    let decoded_headers = current
        .decoded_headers(key)
        .map_err(SecretError::from)
        .map_err(SaveError::Secret)?;
    let saved = Saved {
        url: &current.url,
        api_key: saved_key.as_deref(),
        auth: current.auth_scheme.as_deref().and_then(AuthScheme::parse),
        headers: saved_headers(decoded_headers.as_ref()).collect(),
    };
    let encrypted = encrypt(key, draft, draft.resolve(Some(&saved))?)?;
    commit_update(tx, draft, previous_id, encrypted).await
}

async fn commit_update(
    mut tx: Transaction<'_, Postgres>,
    draft: &Draft<'_>,
    previous_id: &str,
    encrypted: Encrypted,
) -> Result<ProviderRow, SaveError> {
    macro_rules! changes {
        () => { " SET provider_id = $2, name = $3, url = $4, api_key = COALESCE($5, api_key), auth_scheme = $6, headers = $7, last_check = CASE WHEN $8 THEN last_check ELSE NULL END, models = $9, updated_at = GREATEST(date_trunc('milliseconds', statement_timestamp()), date_trunc('milliseconds', updated_at) + interval '1 millisecond') " };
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
        .bind(draft.url)
        .bind(encrypted.api_key)
        .bind(encrypted.auth)
        .bind(encrypted.headers)
        .bind(encrypted.keep_check)
        .bind(Json(&draft.models))
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(saved)
}
