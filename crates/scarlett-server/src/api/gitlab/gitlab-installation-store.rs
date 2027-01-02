use sqlx::PgPool;

use super::DirectGitLab;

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

pub(super) async fn register_direct(
    pool: &PgPool,
    org_id: &str,
    user_id: &str,
    client: &DirectGitLab,
    label: &str,
) -> Result<String, RegisterDirectError> {
    let oauth = client.oauth_connection_id();
    let external = oauth.map(|id| format!("oauth:{id}"));
    sqlx::query_scalar::<_, String>(
        "INSERT INTO source_control_installations \
         (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, \
          provider_metadata, created_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, \
          jsonb_build_object('connection', jsonb_build_object('type', 'oauth', 'accessToken', $8::text), \
                             'host', $7::text, 'oauthConnectionId', $9::uuid), \
          date_trunc('milliseconds', transaction_timestamp())) \
         ON CONFLICT (integration_id, org_id, external_id) DO UPDATE SET \
          connected_by_user_id = EXCLUDED.connected_by_user_id, \
          account_name = EXCLUDED.account_name, \
          account_type = EXCLUDED.account_type, \
          provider_metadata = EXCLUDED.provider_metadata, \
          created_at = EXCLUDED.created_at \
         WHERE source_control_installations.provider_metadata->>'host' = $7 \
          AND source_control_installations.provider_metadata->>'oauthConnectionId' IS NOT DISTINCT FROM $9::uuid::text \
         RETURNING id::text",
    )
    .bind(INTEGRATION_ID)
    .bind(org_id)
    .bind(user_id)
    .bind(external.as_deref().unwrap_or(DIRECT_EXTERNAL_ID))
    .bind(label)
    .bind(ACCOUNT_TYPE)
    .bind(client.endpoint_host())
    .bind(DIRECT_ACCESS_TOKEN_SENTINEL)
    .bind(oauth)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| RegisterDirectError::Host("GitLab installation belongs to another host or credential".to_owned()))
}
