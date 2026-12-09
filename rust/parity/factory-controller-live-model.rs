use axum::http::HeaderMap;
use reqwest::Url;
use sqlx::PgPool;

use super::factory_custom_providers::{
    ProviderAuthorityLoadError,
    load_provider_authority,
};
use super::factory_sandbox_env_input::SecretKey;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(super) enum LiveModelResolveError {
    #[error("selected model id is invalid")]
    InvalidModelId,
    #[error("custom provider is unknown")]
    UnknownProvider,
    #[error("custom provider storage failed")]
    Database,
    #[error("custom provider secret decryption failed")]
    Decrypt,
    #[error("saved custom provider configuration is invalid")]
    InvalidConfiguration,
}

pub(super) enum CredentialScope<'a> {
    User { org_id: &'a str, user_id: &'a str },
    Factory { org_id: &'a str },
    LocalNoAuth,
}

pub(super) struct ResolvedLiveModel {
    pub(super) full_model_id: String,
    pub(super) model_id: String,
    pub(super) provider_id: String,
    pub(super) chat_completions_url: Url,
    pub(super) request_headers: HeaderMap,
}

pub(super) async fn resolve_live_model(
    pool: &PgPool,
    key: &SecretKey,
    scope: CredentialScope<'_>,
    selected_model_id: &str,
) -> Result<ResolvedLiveModel, LiveModelResolveError> {
    let (provider_id, model_id) = split_model_id(selected_model_id)?;
    let (org_id, user_id) = match scope {
        CredentialScope::User { org_id, user_id } => (org_id, Some(user_id)),
        CredentialScope::Factory { org_id } => (org_id, None),
        CredentialScope::LocalNoAuth => ("local", None),
    };
    let authority = load_provider_authority(pool, key, org_id, user_id, provider_id)
        .await
        .map_err(|error| match error {
            ProviderAuthorityLoadError::Storage => LiveModelResolveError::Database,
            ProviderAuthorityLoadError::Decrypt => LiveModelResolveError::Decrypt,
            ProviderAuthorityLoadError::InvalidHeaders => {
                LiveModelResolveError::InvalidConfiguration
            }
        })?
        .ok_or(LiveModelResolveError::UnknownProvider)?;
    let chat_completions_url = chat_completions_url(&authority.url)?;
    Ok(ResolvedLiveModel {
        full_model_id: selected_model_id.to_owned(),
        model_id: model_id.to_owned(),
        provider_id: authority.provider_id,
        chat_completions_url,
        request_headers: authority.request_headers,
    })
}

fn split_model_id(selected_model_id: &str) -> Result<(&str, &str), LiveModelResolveError> {
    selected_model_id
        .split_once('/')
        .filter(|(provider_id, model_id)| !provider_id.is_empty() && !model_id.is_empty())
        .ok_or(LiveModelResolveError::InvalidModelId)
}

fn chat_completions_url(base: &str) -> Result<Url, LiveModelResolveError> {
    let base = base.trim();
    let parsed = Url::parse(base).map_err(|_| LiveModelResolveError::InvalidConfiguration)?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || base.contains(['?', '#'])
    {
        return Err(LiveModelResolveError::InvalidConfiguration);
    }
    let endpoint = format!("{}/chat/completions", base.trim_end_matches('/'));
    Url::parse(&endpoint).map_err(|_| LiveModelResolveError::InvalidConfiguration)
}

#[cfg(test)]
mod tests {
    use super::{
        CredentialScope,
        LiveModelResolveError,
        SecretKey,
        chat_completions_url,
        resolve_live_model,
        split_model_id,
    };
    use serde_json::json;
    use sqlx::{PgPool, postgres::PgPoolOptions, types::Json};

    const DATABASE: &str = "postgres://factory@127.0.0.1:54339/scarlett_rust_parity";
    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const OTHER_KEY: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";

    #[test]
    fn model_id_splits_once_and_keeps_undeclared_raw_ids() {
        assert_eq!(
            split_model_id("live-model-oracle/not-declared"),
            Ok(("live-model-oracle", "not-declared"))
        );
        assert_eq!(
            split_model_id("live-model-oracle/org/model"),
            Ok(("live-model-oracle", "org/model"))
        );
    }

    #[test]
    fn malformed_model_ids_are_deferred_errors() {
        for model_id in ["", "malformed", "/model", "provider/"] {
            assert_eq!(
                split_model_id(model_id),
                Err(LiveModelResolveError::InvalidModelId)
            );
        }
    }

    #[test]
    fn chat_endpoint_preserves_base_path_and_trailing_slash_semantics() {
        assert_eq!(
            chat_completions_url("http://127.0.0.1:4131/v1/")
                .map(|url| url.to_string()),
            Ok("http://127.0.0.1:4131/v1/chat/completions".to_owned())
        );
    }

    #[test]
    fn unsafe_or_unusable_saved_endpoints_are_rejected() {
        for base in [
            "not a URL",
            "ftp://127.0.0.1/v1",
            "http://user:password@127.0.0.1/v1",
            "http://127.0.0.1/v1?key=value",
            "http://127.0.0.1/v1#fragment",
        ] {
            assert_eq!(
                chat_completions_url(base),
                Err(LiveModelResolveError::InvalidConfiguration)
            );
        }
    }

    #[tokio::test]
    #[ignore = "requires the disposable provider-authority PostgreSQL replay"]
    async fn credential_scopes_are_exclusive_and_keep_credentials_sensitive(
    ) -> Result<(), Box<dyn std::error::Error>> {
        if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes")
            || std::env::var("DATABASE_URL").as_deref() != Ok(DATABASE)
        {
            return Err(std::io::Error::other("provider authority requires the disposable database").into());
        }
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(DATABASE)
            .await?;
        let mut connection = pool.acquire().await?;
        super::super::factory_custom_provider_readiness::ensure_schemas(&mut connection).await?;
        drop(connection);
        let key = SecretKey::from_config(KEY)
            .ok_or_else(|| std::io::Error::other("invalid synthetic encryption key"))?;
        let wrong_key = SecretKey::from_config(OTHER_KEY)
            .ok_or_else(|| std::io::Error::other("invalid alternate encryption key"))?;
        let org_id = "live-model-authority-test-org";
        let user_id = "live-model-authority-test-user";
        let local_user_id = "live-model-authority-local-user";
        let personal_headers = key.encrypt(&json!([
            {"name":"X-Owner", "value":"personal", "secret":false},
            {"name":"X-Private", "value":"synthetic-personal-header-secret", "secret":true}
        ]))?;
        let org_headers = key.encrypt(&json!([
            {"name":"X-Owner", "value":"organization", "secret":false}
        ]))?;
        let local_user_headers = key.encrypt(&json!([
            {"name":"X-Owner", "value":"local-user", "secret":false}
        ]))?;
        let local_org_headers = key.encrypt(&json!([
            {"name":"X-Owner", "value":"local-org", "secret":false}
        ]))?;
        let personal_key = key.encrypt("synthetic-personal-api-key")?;
        let org_key = key.encrypt("synthetic-org-api-key")?;
        let local_user_key = key.encrypt("synthetic-local-user-api-key")?;
        let local_org_key = key.encrypt("synthetic-local-org-api-key")?;
        let invalid_key = wrong_key.encrypt("synthetic-invalid-provider-api-key")?;
        sqlx::query(
            "DELETE FROM user_custom_providers WHERE org_id = $1 AND user_id = $2 AND provider_id IN ($3, $4)",
        )
        .bind(org_id)
        .bind(user_id)
        .bind("live-model-oracle")
        .bind("decrypt-oracle")
        .execute(&pool)
        .await?;
        sqlx::query(
            "DELETE FROM custom_providers WHERE org_id = $1 AND provider_id IN ($2, $3)",
        )
        .bind(org_id)
        .bind("live-model-oracle")
        .bind("decrypt-oracle")
        .execute(&pool)
        .await?;
        sqlx::query(
            "DELETE FROM user_custom_providers WHERE org_id = 'local' AND user_id = $1 AND provider_id IN ($2, $3)",
        )
        .bind(local_user_id)
        .bind("live-model-local-oracle")
        .bind("live-model-local-user-only")
        .execute(&pool)
        .await?;
        sqlx::query(
            "DELETE FROM custom_providers WHERE org_id = 'local' AND provider_id = $1",
        )
        .bind("live-model-local-oracle")
        .execute(&pool)
        .await?;
        insert_personal(
            &pool,
            "00000000-0000-4000-8000-000000000101",
            org_id,
            user_id,
            "live-model-oracle",
            "Live Model Oracle",
            "http://127.0.0.1:4301/v1/",
            &personal_key,
            Some(&personal_headers),
        )
        .await?;
        insert_org(
            &pool,
            "00000000-0000-4000-8000-000000000102",
            org_id,
            "live-model-oracle",
            "Live Model Oracle",
            "http://127.0.0.1:4302/v1",
            &org_key,
            Some(&org_headers),
        )
        .await?;
        insert_personal(
            &pool,
            "00000000-0000-4000-8000-000000000103",
            org_id,
            user_id,
            "decrypt-oracle",
            "Decrypt Oracle",
            "http://127.0.0.1:4303/v1",
            &invalid_key,
            None,
        )
        .await?;
        insert_org(
            &pool,
            "00000000-0000-4000-8000-000000000104",
            org_id,
            "decrypt-oracle",
            "Decrypt Oracle",
            "http://127.0.0.1:4304/v1",
            &org_key,
            None,
        )
        .await?;
        insert_personal(
            &pool,
            "00000000-0000-4000-8000-000000000105",
            "local",
            local_user_id,
            "live-model-local-oracle",
            "Local Model Oracle",
            "http://127.0.0.1:4305/v1",
            &local_user_key,
            Some(&local_user_headers),
        )
        .await?;
        insert_org(
            &pool,
            "00000000-0000-4000-8000-000000000106",
            "local",
            "live-model-local-oracle",
            "Local Model Oracle",
            "http://127.0.0.1:4306/v1",
            &local_org_key,
            Some(&local_org_headers),
        )
        .await?;
        insert_personal(
            &pool,
            "00000000-0000-4000-8000-000000000107",
            "local",
            local_user_id,
            "live-model-local-user-only",
            "Local User Only",
            "http://127.0.0.1:4307/v1",
            &local_user_key,
            Some(&local_user_headers),
        )
        .await?;
        let personal = resolve_live_model(
            &pool,
            &key,
            CredentialScope::User { org_id, user_id },
            "live-model-oracle/not-declared",
        )
        .await?;
        assert_eq!(personal.full_model_id, "live-model-oracle/not-declared");
        assert_eq!(personal.model_id, "not-declared");
        assert_eq!(personal.provider_id, "live-model-oracle");
        assert_eq!(
            personal.chat_completions_url.as_str(),
            "http://127.0.0.1:4301/v1/chat/completions"
        );
        assert_eq!(
            personal
                .request_headers
                .get("x-owner")
                .and_then(|value| value.to_str().ok()),
            Some("personal")
        );
        assert!(
            personal
                .request_headers
                .get("authorization")
                .is_some_and(|value| value.is_sensitive())
        );
        assert!(
            personal
                .request_headers
                .get("x-private")
                .is_some_and(|value| value.is_sensitive())
        );
        let factory = resolve_live_model(
            &pool,
            &key,
            CredentialScope::Factory { org_id },
            "live-model-oracle/unlisted",
        )
        .await?;
        assert_eq!(
            factory.chat_completions_url.as_str(),
            "http://127.0.0.1:4302/v1/chat/completions"
        );
        assert_eq!(
            factory
                .request_headers
                .get("x-owner")
                .and_then(|value| value.to_str().ok()),
            Some("organization")
        );
        assert!(matches!(
            resolve_live_model(
                &pool,
                &key,
                CredentialScope::User {
                    org_id,
                    user_id: "another-user"
                },
                "live-model-oracle/unlisted"
            )
            .await,
            Err(LiveModelResolveError::UnknownProvider)
        ));
        let local = resolve_live_model(
            &pool,
            &key,
            CredentialScope::LocalNoAuth,
            "live-model-local-oracle/model",
        )
        .await?;
        assert_eq!(
            local.chat_completions_url.as_str(),
            "http://127.0.0.1:4306/v1/chat/completions"
        );
        assert_eq!(
            local
                .request_headers
                .get("x-owner")
                .and_then(|value| value.to_str().ok()),
            Some("local-org")
        );
        assert!(matches!(
            resolve_live_model(
                &pool,
                &key,
                CredentialScope::LocalNoAuth,
                "live-model-local-user-only/model"
            )
            .await,
            Err(LiveModelResolveError::UnknownProvider)
        ));
        assert!(matches!(
            resolve_live_model(
                &pool,
                &key,
                CredentialScope::User { org_id, user_id },
                "unknown-provider/model"
            )
            .await,
            Err(LiveModelResolveError::UnknownProvider)
        ));
        assert!(matches!(
            resolve_live_model(
                &pool,
                &key,
                CredentialScope::User { org_id, user_id },
                "malformed"
            )
            .await,
            Err(LiveModelResolveError::InvalidModelId)
        ));
        assert!(matches!(
            resolve_live_model(
                &pool,
                &key,
                CredentialScope::User { org_id, user_id },
                "decrypt-oracle/model"
            )
            .await,
            Err(LiveModelResolveError::Decrypt)
        ));
        sqlx::query(
            "DELETE FROM user_custom_providers WHERE org_id = $1 AND user_id = $2 AND provider_id IN ($3, $4)",
        )
        .bind(org_id)
        .bind(user_id)
        .bind("live-model-oracle")
        .bind("decrypt-oracle")
        .execute(&pool)
        .await?;
        sqlx::query(
            "DELETE FROM custom_providers WHERE org_id = $1 AND provider_id IN ($2, $3)",
        )
        .bind(org_id)
        .bind("live-model-oracle")
        .bind("decrypt-oracle")
        .execute(&pool)
        .await?;
        sqlx::query(
            "DELETE FROM user_custom_providers WHERE org_id = 'local' AND user_id = $1 AND provider_id IN ($2, $3)",
        )
        .bind(local_user_id)
        .bind("live-model-local-oracle")
        .bind("live-model-local-user-only")
        .execute(&pool)
        .await?;
        sqlx::query(
            "DELETE FROM custom_providers WHERE org_id = 'local' AND provider_id = $1",
        )
        .bind("live-model-local-oracle")
        .execute(&pool)
        .await?;
        pool.close().await;
        assert!(matches!(
            resolve_live_model(
                &pool,
                &key,
                CredentialScope::User { org_id, user_id },
                "live-model-oracle/model"
            )
            .await,
            Err(LiveModelResolveError::Database)
        ));
        Ok(())
    }

    async fn insert_personal(
        pool: &PgPool,
        row_id: &str,
        org_id: &str,
        user_id: &str,
        provider_id: &str,
        name: &str,
        url: &str,
        api_key: &str,
        headers: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO user_custom_providers
             (id, org_id, user_id, created_by, provider_id, name, url, api_key, auth_scheme, headers, models, created_at, updated_at)
             VALUES ($1::uuid, $2, $3, 'fixture', $4, $5, $6, $7, 'bearer', $8, $9, now(), now())",
        )
        .bind(row_id)
        .bind(org_id)
        .bind(user_id)
        .bind(provider_id)
        .bind(name)
        .bind(url)
        .bind(api_key)
        .bind(headers)
        .bind(Json(json!(["declared-model"])))
        .execute(pool)
        .await
        .map(|_| ())
    }

    async fn insert_org(
        pool: &PgPool,
        row_id: &str,
        org_id: &str,
        provider_id: &str,
        name: &str,
        url: &str,
        api_key: &str,
        headers: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO custom_providers
             (id, org_id, created_by, provider_id, name, url, api_key, auth_scheme, headers, models, created_at, updated_at)
             VALUES ($1::uuid, $2, 'fixture', $3, $4, $5, $6, 'bearer', $7, $8, now(), now())",
        )
        .bind(row_id)
        .bind(org_id)
        .bind(provider_id)
        .bind(name)
        .bind(url)
        .bind(api_key)
        .bind(headers)
        .bind(Json(json!(["declared-model"])))
        .execute(pool)
        .await
        .map(|_| ())
    }
}
