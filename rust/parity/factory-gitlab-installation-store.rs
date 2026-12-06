//! PostgreSQL storage for an explicitly linked direct GitLab installation.
//!
//! The integration's credential is intentionally not part of this API. Persist only the stable
//! synthetic connection descriptor used by the pinned route, never the configured private token.

use sqlx::PgPool;

use super::check_linked_host;

const INTEGRATION_ID: &str = "gitlab";
const DIRECT_EXTERNAL_ID: &str = "direct";
const DIRECT_ACCESS_TOKEN_SENTINEL: &str = "gitlab-direct-access-token";
const ACCOUNT_TYPE: &str = "GitLab";

#[derive(Debug)]
pub(super) enum RegisterDirectError {
    Host(String),
    Sql(sqlx::Error),
}

impl From<sqlx::Error> for RegisterDirectError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(error)
    }
}

/// Register or refresh the tenant's direct GitLab installation and return its stable storage ID.
///
/// The original checks the existing host before upserting. Re-registration preserves
/// `id` but refreshes user, account, metadata, and the adapter's `created_at`.
pub(super) async fn register_direct(
    pool: &PgPool,
    org_id: &str,
    user_id: &str,
    host: &str,
    label: &str,
) -> Result<String, RegisterDirectError> {
    let linked_host = sqlx::query_scalar::<_, Option<String>>(
        "SELECT CASE WHEN jsonb_typeof(provider_metadata::jsonb->'host') = 'string' \
               THEN provider_metadata->>'host' END FROM source_control_installations \
         WHERE integration_id = $1 AND org_id = $2 AND external_id = $3",
    )
    .bind(INTEGRATION_ID)
    .bind(org_id)
    .bind(DIRECT_EXTERNAL_ID)
    .fetch_optional(pool)
    .await?
    .flatten();
    check_linked_host(linked_host.as_deref(), host).map_err(RegisterDirectError::Host)?;
    sqlx::query_scalar::<_, String>(
        "INSERT INTO source_control_installations \
         (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, \
          provider_metadata, created_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, \
          jsonb_build_object('connection', jsonb_build_object('type', 'oauth', 'accessToken', $8::text), \
                             'host', $7::text), \
          date_trunc('milliseconds', transaction_timestamp())) \
         ON CONFLICT (integration_id, org_id, external_id) DO UPDATE SET \
          connected_by_user_id = EXCLUDED.connected_by_user_id, \
          account_name = EXCLUDED.account_name, \
          account_type = EXCLUDED.account_type, \
          provider_metadata = EXCLUDED.provider_metadata, \
          created_at = EXCLUDED.created_at \
         RETURNING id::text",
    )
    .bind(INTEGRATION_ID)
    .bind(org_id)
    .bind(user_id)
    .bind(DIRECT_EXTERNAL_ID)
    .bind(label)
    .bind(ACCOUNT_TYPE)
    .bind(host)
    .bind(DIRECT_ACCESS_TOKEN_SENTINEL)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}
