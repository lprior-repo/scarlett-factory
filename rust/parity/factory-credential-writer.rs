//! Tenant provider-credential writes: `setCredential` and `removeCredential`
//! (`@mastra/factory` dist `storage/domains/credentials/base.js:136-171`) keyed by the tenant
//! scope of `tenantWhere` (`base.js:80-86`), and the tenant branch of
//! `resolveCredentialContext` (`routes/provider-credentials.js:104`).
//!
//! `on_changed` is the route's `onCredentialsChanged(tenant)` (`routes/config.js:903`,
//! `:1003`); it runs only after the database write succeeds.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, types::Json};
use thiserror::Error;

use super::factory_request_auth::RequestAuth;
use super::factory_sandbox_env_input::{EncryptError, SecretKey};

/// `PostgreSQL` `unique_violation`, which dist maps to `UniqueViolationError`.
const UNIQUE_VIOLATION: &str = "23505";

/// The tenant a credential row belongs to. `user_id: None` is the organization-wide row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tenant {
    pub(crate) org_id: String,
    pub(crate) user_id: Option<String>,
}

/// `resolveCredentialContext`'s tenant branch: the authenticated viewer scopes reads and writes.
pub(crate) fn resolve_credential_context(auth: &RequestAuth) -> Tenant {
    Tenant {
        org_id: auth.org_id.clone(),
        user_id: Some(auth.user_id.clone()),
    }
}

/// The scope a `scope` request field addresses: `org` is the organization-wide row, anything
/// else the viewer's own (`provider-credentials.js:92` `storedScopeFor`, `config.js:884`).
pub(crate) fn write_tenant(auth: &RequestAuth, org_scope: bool) -> Tenant {
    if org_scope {
        Tenant {
            org_id: auth.org_id.clone(),
            user_id: None,
        }
    } else {
        resolve_credential_context(auth)
    }
}

#[derive(Debug, Error)]
pub(crate) enum CredentialWriteError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Encrypt(#[from] EncryptError),
}

/// Upsert the tenant's credential. `credential_type` is the `type` column and must match the
/// credential's own `type` field, as dist writes `type: credential.type`.
pub(crate) async fn set_tenant_credential<C: Serialize + ?Sized>(
    pool: &PgPool,
    key: &SecretKey,
    tenant: &Tenant,
    provider: &str,
    credential_type: &str,
    credential: &C,
    now: DateTime<Utc>,
    on_changed: impl FnOnce(&Tenant),
) -> Result<(), CredentialWriteError> {
    let data = Json(Value::String(key.encrypt(credential)?));
    let row = Row {
        tenant,
        provider,
        credential_type,
        data: &data,
        now,
    };
    match write_row(pool, &row).await {
        Err(error) if is_unique_violation(&error) => write_row(pool, &row).await?,
        result => result?,
    }
    on_changed(tenant);
    Ok(())
}

/// Delete the tenant's credential at exactly that scope. Returns whether a row was removed;
/// `on_changed` runs either way, as the route notifies after `removeCredential`.
pub(crate) async fn remove_tenant_credential(
    pool: &PgPool,
    tenant: &Tenant,
    provider: &str,
    on_changed: impl FnOnce(&Tenant),
) -> Result<bool, sqlx::Error> {
    let removed = sqlx::query(
        "DELETE FROM model_provider_credentials
         WHERE org_id = $1 AND provider = $2 AND user_id IS NOT DISTINCT FROM $3",
    )
    .bind(&tenant.org_id)
    .bind(provider)
    .bind(tenant.user_id.as_deref())
    .execute(pool)
    .await?
    .rows_affected()
        > 0;
    on_changed(tenant);
    Ok(removed)
}

struct Row<'a> {
    tenant: &'a Tenant,
    provider: &'a str,
    credential_type: &'a str,
    data: &'a Json<Value>,
    now: DateTime<Utc>,
}

/// One `setCredential` attempt: update in place (clearing `refresh_failed_at`), else insert.
async fn write_row(pool: &PgPool, row: &Row<'_>) -> Result<(), sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE model_provider_credentials
         SET type = $4, data = $5, updated_at = $6, refresh_failed_at = NULL
         WHERE org_id = $1 AND provider = $2 AND user_id IS NOT DISTINCT FROM $3",
    )
    .bind(&row.tenant.org_id)
    .bind(row.provider)
    .bind(row.tenant.user_id.as_deref())
    .bind(row.credential_type)
    .bind(row.data)
    .bind(row.now)
    .execute(pool)
    .await?
    .rows_affected();
    if updated > 0 {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO model_provider_credentials
            (id, org_id, user_id, provider, type, data, created_at, updated_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $6)",
    )
    .bind(&row.tenant.org_id)
    .bind(row.tenant.user_id.as_deref())
    .bind(row.provider)
    .bind(row.credential_type)
    .bind(row.data)
    .bind(row.now)
    .execute(pool)
    .await?;
    Ok(())
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .is_some_and(|code| code == UNIQUE_VIOLATION)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;

    use super::*;

    const DATABASE: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_credential_writer";

    fn key() -> SecretKey {
        SecretKey::from_config("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=")
            .expect("synthetic key")
    }

    fn at(second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, second).unwrap()
    }

    fn user_tenant() -> Tenant {
        Tenant {
            org_id: "local".to_owned(),
            user_id: Some("local".to_owned()),
        }
    }

    fn org_tenant() -> Tenant {
        Tenant {
            org_id: "local".to_owned(),
            user_id: None,
        }
    }

    async fn rows(
        pool: &PgPool,
        user_id: Option<&str>,
    ) -> Vec<(Option<String>, Option<DateTime<Utc>>)> {
        sqlx::query_as::<_, (Option<String>, Option<DateTime<Utc>>)>(
            "SELECT type, refresh_failed_at FROM model_provider_credentials
             WHERE provider = 'openai' AND user_id IS NOT DISTINCT FROM $1 ORDER BY type",
        )
        .bind(user_id)
        .fetch_all(pool)
        .await
        .expect("read credential rows")
    }

    #[tokio::test]
    async fn writes_are_scoped_and_notify_after_each_change() {
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(DATABASE)
            .await
            .expect("connect to isolated PostgreSQL");
        sqlx::query("DROP TABLE IF EXISTS model_provider_credentials CASCADE")
            .execute(&pool)
            .await
            .expect("reset table");
        sqlx::query(
            "CREATE TABLE model_provider_credentials (
                id UUID PRIMARY KEY, org_id TEXT, user_id TEXT, provider TEXT, type TEXT,
                data JSONB, created_at TIMESTAMPTZ, updated_at TIMESTAMPTZ,
                refresh_failed_at TIMESTAMPTZ
            )",
        )
        .execute(&pool)
        .await
        .expect("create credentials table");
        let key = key();
        let mut notified = Vec::new();

        set_tenant_credential(
            &pool,
            &key,
            &user_tenant(),
            "openai",
            "api_key",
            &json!({"type": "api_key", "key": "first"}),
            at(1),
            |tenant| notified.push(tenant.clone()),
        )
        .await
        .expect("insert user credential");
        assert_eq!(rows(&pool, Some("local")).await.len(), 1);

        sqlx::query(
            "UPDATE model_provider_credentials SET refresh_failed_at = NOW()
             WHERE provider = 'openai' AND user_id = 'local'",
        )
        .execute(&pool)
        .await
        .expect("mark refresh failed");
        set_tenant_credential(
            &pool,
            &key,
            &user_tenant(),
            "openai",
            "api_key",
            &json!({"type": "api_key", "key": "second"}),
            at(2),
            |tenant| notified.push(tenant.clone()),
        )
        .await
        .expect("update user credential");
        let user_rows = rows(&pool, Some("local")).await;
        assert_eq!(user_rows.len(), 1, "update keeps one row per tenant");
        assert_eq!(user_rows[0].1, None, "update clears refresh_failed_at");

        set_tenant_credential(
            &pool,
            &key,
            &org_tenant(),
            "openai",
            "api_key",
            &json!({"type": "api_key", "key": "org"}),
            at(3),
            |tenant| notified.push(tenant.clone()),
        )
        .await
        .expect("insert org credential");
        assert_eq!(rows(&pool, None).await.len(), 1);
        assert_eq!(
            rows(&pool, Some("local")).await.len(),
            1,
            "org write leaves user row"
        );

        assert!(
            remove_tenant_credential(&pool, &user_tenant(), "openai", |tenant| {
                notified.push(tenant.clone())
            })
            .await
            .expect("remove user credential")
        );
        assert!(
            !remove_tenant_credential(&pool, &user_tenant(), "openai", |tenant| {
                notified.push(tenant.clone())
            })
            .await
            .expect("remove absent user credential")
        );
        assert_eq!(rows(&pool, Some("local")).await.len(), 0);
        assert_eq!(
            rows(&pool, None).await.len(),
            1,
            "user remove leaves org row"
        );

        assert_eq!(
            notified,
            vec![
                user_tenant(),
                user_tenant(),
                org_tenant(),
                user_tenant(),
                user_tenant()
            ],
            "each successful write or remove notifies its own tenant"
        );
    }
}
