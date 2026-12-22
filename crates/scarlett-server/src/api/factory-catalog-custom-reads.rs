use std::borrow::Cow;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use url::Url;

use super::factory_sandbox_env_input::{
    SecretKey,
    factory_secret_read::{ReadError as SecretReadError, read_secret},
};

const USER_ROWS_SQL: &str = "SELECT provider_id, name, url, api_key, headers, models, last_check, auth_scheme \
    FROM user_custom_providers WHERE org_id = $1 AND user_id = $2 ORDER BY name ASC";
const ORG_ROWS_SQL: &str = "SELECT provider_id, name, url, api_key, headers, models, last_check, auth_scheme \
    FROM custom_providers WHERE org_id = $1 ORDER BY name ASC";

use super::factory_model_projection::CredentialScope as Scope;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReadScope<'a> {
    User {
        org_id: &'a str,
        user_id: &'a str,
    },
    Org {
        org_id: &'a str,
    },
    Both {
        org_id: &'a str,
        user_id: &'a str,
    },
    #[cfg(test)]
    Local,
}

#[derive(sqlx::FromRow)]
struct StoredProvider {
    provider_id: String,
    name: String,
    url: String,
    api_key: Option<String>,
    headers: Option<String>,
    models: Value,
    last_check: Option<Value>,
    auth_scheme: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProviderInfo {
    pub(super) id: String,
    name: String,
    url: String,
    has_api_key: bool,
    auth_scheme: &'static str,
    headers: Vec<HeaderInfoOwned>,
    pub(super) models: Vec<Value>,
    pub(super) scope: Scope,
    #[serde(skip_serializing_if = "Option::is_none")]
    url_problem: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_check: Option<Value>,
}

impl ProviderInfo {
    pub(super) fn has_api_key(&self) -> bool {
        self.has_api_key
    }

    pub(super) fn is_callable(&self) -> bool {
        !super::factory_custom_providers::turn_endpoint_problem(
            &self.url,
            super::factory_custom_providers::hosted_on_platform(),
        )
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HeaderInfoOwned {
    name: String,
    secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ReadError {
    #[error("list custom providers: {0}")]
    Storage(#[from] sqlx::Error),
    #[error("decode custom-provider secret: {0:?}")]
    Secret(SecretReadError),
}

impl ReadError {
    pub(super) fn message(&self) -> Cow<'_, str> {
        match self {
            Self::Storage(error) => error.as_database_error().map_or_else(
                || Cow::Owned(error.to_string()),
                |error| Cow::Borrowed(error.message()),
            ),
            Self::Secret(error) => error.message(),
        }
    }
}

pub(super) async fn list_settings(
    pool: &PgPool,
    org_id: &str,
    user_id: &str,
    hosted: bool,
    key: &SecretKey,
) -> Result<Vec<ProviderInfo>, ReadError> {
    list_initialized(pool, ReadScope::Both { org_id, user_id }, hosted, key).await
}

pub(super) async fn list_initialized(
    pool: &PgPool,
    scope: ReadScope<'_>,
    hosted: bool,
    key: &SecretKey,
) -> Result<Vec<ProviderInfo>, ReadError> {
    let (user, org, org_scope) = match scope {
        ReadScope::User { org_id, user_id } => (
            query_user(pool, org_id, user_id).await?,
            Vec::new(),
            Scope::Org,
        ),
        ReadScope::Org { org_id } => (Vec::new(), query_org(pool, org_id).await?, Scope::Org),
        ReadScope::Both { org_id, user_id } => {
            let (user, org) =
                tokio::try_join!(query_user(pool, org_id, user_id), query_org(pool, org_id))?;
            (user, org, Scope::Org)
        }
        #[cfg(test)]
        ReadScope::Local => (Vec::new(), query_org(pool, "local").await?, Scope::User),
    };
    user.into_iter()
        .map(|row| (row, Scope::User))
        .chain(org.into_iter().map(|row| (row, org_scope)))
        .map(|(row, row_scope)| public_info(row, row_scope, hosted, key))
        .collect()
}

async fn query_user(
    pool: &PgPool,
    org_id: &str,
    user_id: &str,
) -> Result<Vec<StoredProvider>, sqlx::Error> {
    sqlx::query_as::<_, StoredProvider>(USER_ROWS_SQL)
        .bind(org_id)
        .bind(user_id)
        .fetch_all(pool)
        .await
}

async fn query_org(pool: &PgPool, org_id: &str) -> Result<Vec<StoredProvider>, sqlx::Error> {
    sqlx::query_as::<_, StoredProvider>(ORG_ROWS_SQL)
        .bind(org_id)
        .fetch_all(pool)
        .await
}

fn public_info(
    row: StoredProvider,
    scope: Scope,
    hosted: bool,
    key: &SecretKey,
) -> Result<ProviderInfo, ReadError> {
    let has_api_key = match row.api_key {
        Some(stored) => {
            let raw_nonempty = !stored.is_empty();
            read_secret(key, Value::String(stored))
                .map_err(ReadError::Secret)?
                .value
                .as_str()
                .map_or(raw_nonempty, |decoded| !decoded.is_empty())
        }
        None => false,
    };
    let headers = match row.headers {
        Some(ciphertext) => public_headers(
            read_secret(key, Value::String(ciphertext))
                .map_err(ReadError::Secret)?
                .value,
        ),
        None => Vec::new(),
    };
    Ok(ProviderInfo {
        id: row.provider_id,
        name: row.name,
        url_problem: url_problem(&row.url, hosted),
        url: row.url,
        has_api_key,
        auth_scheme: if row.auth_scheme.as_deref() == Some("x-api-key") {
            "x-api-key"
        } else {
            "bearer"
        },
        headers,
        models: match row.models {
            Value::Array(models) => models,
            _ => Vec::new(),
        },
        scope,
        last_check: read_last_check(row.last_check),
    })
}

fn public_headers(decoded: Value) -> Vec<HeaderInfoOwned> {
    let Value::Array(entries) = decoded else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter_map(|header| {
            let Value::Object(mut header) = header else {
                return None;
            };
            let Some(Value::String(name)) = header.remove("name") else {
                return None;
            };
            let Some(Value::String(value)) = header.remove("value") else {
                return None;
            };
            let secret = header.get("secret").and_then(Value::as_bool) != Some(false);
            Some(HeaderInfoOwned {
                name,
                secret,
                value: (!secret).then_some(value),
            })
        })
        .collect()
}

fn read_last_check(value: Option<Value>) -> Option<Value> {
    let value = value?;
    let at = value.get("at")?.as_str()?;
    let ok = value.get("ok")?.as_bool()?;
    let message = value.get("message").and_then(Value::as_str);
    Some(match message {
        Some(message) => serde_json::json!({"at": at, "ok": ok, "message": message}),
        None => serde_json::json!({"at": at, "ok": ok}),
    })
}
pub(super) fn url_problem(url: &str, hosted: bool) -> Option<&'static str> {
    if !hosted {
        return None;
    }
    hosted_url_problem(url)
}

fn hosted_url_problem(url: &str) -> Option<&'static str> {
    let parsed = match Url::parse(url) {
        Ok(parsed) => parsed,
        Err(_) => return Some("Enter a valid URL."),
    };
    if parsed.scheme() != "https" {
        return Some(
            "Use an HTTPS address: a hosted Factory only calls custom endpoints over HTTPS.",
        );
    }
    let host = match parsed.host_str() {
        Some(host) => host,
        None => return Some("Enter a valid URL."),
    };
    if is_local_ip(host) || is_local_hostname(host) {
        return Some(
            "Use an address reachable over the internet, not a local or private network one.",
        );
    }
    None
}

fn is_local_ip(host: &str) -> bool {
    let unbracketed = match host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
    {
        Some(address) => address,
        None => host,
    };
    match unbracketed.parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => local_v4(address),
        Ok(IpAddr::V6(address)) => local_v6(address),
        Err(_) => false,
    }
}

fn local_v4(address: Ipv4Addr) -> bool {
    let octets = address.octets();
    octets[0] == 0
        || octets[0] == 10
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || octets[0] == 127
        || (octets[0] == 169 && octets[1] == 254)
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168)
}

fn local_v6(address: Ipv6Addr) -> bool {
    address.is_unspecified()
        || address.is_loopback()
        || address.to_ipv4_mapped().is_some_and(local_v4)
        || (address.segments()[0] & 0xfe00) == 0xfc00
        || (address.segments()[0] & 0xffc0) == 0xfe80
}

fn is_local_hostname(host: &str) -> bool {
    let normalized = host.strip_suffix('.').unwrap_or(host);
    ["localhost", "local", "internal"]
        .into_iter()
        .any(|suffix| {
            normalized == suffix
                || normalized
                    .strip_suffix(suffix)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn local_mode_keeps_malformed_and_private_urls_unparsed_by_policy() {
        assert_eq!(None, url_problem("not a URL", false));
        assert_eq!(None, url_problem("http://192.168.1.4:11434/v1", false));
    }

    #[test]
    fn hosted_mode_uses_whatwg_url_parse_and_https_requirements() {
        assert!(url_problem("https://example.com/v1", true).is_none());
        assert!(url_problem("https://example.com:bad", true).is_some());
        assert!(url_problem("not a URL", true).is_some());
        assert!(url_problem("http://example.com", true).is_some());
    }

    #[test]
    fn hosted_mode_blocks_exact_installed_network_ranges_and_local_suffixes() {
        [
            "0.1.2.3",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
        ]
        .into_iter()
        .map(str::parse::<Ipv4Addr>)
        .for_each(|address| assert!(matches!(address, Ok(address) if local_v4(address))));
        ["::", "::1", "fc00::1", "fdff::1", "fe80::1", "febf::1"]
            .into_iter()
            .map(str::parse::<Ipv6Addr>)
            .for_each(|address| assert!(matches!(address, Ok(address) if local_v6(address))));
        ["localhost", "api.local", "model.internal", "machine.local."]
            .into_iter()
            .for_each(|host| assert!(is_local_hostname(host)));
        assert!(!is_local_hostname("localhost.example.com"));
        assert!(url_problem("https://127.0.0.1/v1", true).is_some());
        assert!(url_problem("https://ollama.internal/v1", true).is_some());
        assert!(url_problem("https://[::1]/v1", true).is_some());
        const PRIVATE: &str =
            "Use an address reachable over the internet, not a local or private network one.";
        for url in [
            "https://[::ffff:127.0.0.1]/v1",
            "https://127.1/v1",
            "https://0x7f000001/v1",
            "https://LOCALHOST./v1",
        ] {
            assert_eq!(url_problem(url, true), Some(PRIVATE), "{url}");
        }
        for url in [
            "https://[::ffff:8.8.8.8]/v1",
            "https://[::127.0.0.1]/v1",
            "https://100.63.255.255/v1",
            "https://[fec0::1]/v1",
        ] {
            assert_eq!(url_problem(url, true), None, "{url}");
        }
    }

    #[test]
    fn redaction_keeps_public_headers_and_never_secret_values() {
        let headers = public_headers(json!([
            {"name":"X-Public", "value":"visible", "secret":false},
            {"name":"Authorization", "value":"do-not-return", "secret":true},
            {"name":"Legacy", "value":"also-secret"},
            {"name": 4, "value":"ignored"}
        ]));
        assert_eq!(
            json!(headers),
            json!([
                {"name":"X-Public", "secret":false, "value":"visible"},
                {"name":"Authorization", "secret":true},
                {"name":"Legacy", "secret":true}
            ])
        );
    }

    #[tokio::test]
    #[ignore = "requires the disposable authenticated Factory catalog replay"]
    async fn matches_original_custom_provider_settings() {
        const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        assert_eq!(
            std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
            Ok("yes")
        );
        let database = std::env::var("DATABASE_URL")
            .expect("DATABASE_URL names the disposable parity database");
        assert!(
            database.contains("127.0.0.1:54339/scarlett_rust_parity"),
            "DATABASE_URL must name a disposable parity database"
        );
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&database)
            .await
            .expect("connect to disposable catalog PostgreSQL");
        let mut connection = pool
            .acquire()
            .await
            .expect("acquire catalog schema connection");
        crate::fresh_schema::ensure_public_schema(&mut connection)
            .await
            .expect("initialize disposable catalog schema");
        drop(connection);
        sqlx::raw_sql(include_str!(
            "../../../../rust/parity/factory-models-http-seed.sql"
        ))
        .execute(&pool)
        .await
        .expect("seed the checked-in catalog replay rows");
        let key = SecretKey::from_config(KEY).expect("32-byte synthetic key");
        crate::units::factory_custom_provider_readiness::ensure_schema(&pool)
            .await
            .expect("initialize custom-provider schema");
        use crate::units::factory_custom_provider_readiness::{
            FactorySecretCrypto, ReadinessOwner, migrate_secrets,
        };
        let owner = ReadinessOwner::default();
        migrate_secrets(
            &owner,
            &pool,
            std::sync::Arc::new(FactorySecretCrypto::new(key.clone())),
        )
        .await
        .expect("migrate seeded credentials");
        owner.drain().await.expect("finish provider migrations");
        let expected =
            include_str!("../../../../rust/parity/factory-catalog-authenticated-original.jsonl")
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).expect("valid original response"))
                .find(|record| record["name"] == "custom-providers-loopback")
                .expect("original response for seeded custom settings");
        let expected = expected["body"]["providers"]
            .as_array()
            .expect("providers array");
        let both = ReadScope::Both {
            org_id: "local",
            user_id: "local",
        };
        for (scope, expected) in [
            (both, expected.as_slice()),
            (
                ReadScope::User {
                    org_id: "local",
                    user_id: "local",
                },
                &expected[..1],
            ),
            (ReadScope::Org { org_id: "local" }, &expected[1..]),
            (
                ReadScope::User {
                    org_id: "other-org",
                    user_id: "local",
                },
                &[],
            ),
            (
                ReadScope::User {
                    org_id: "local",
                    user_id: "other-user",
                },
                &[],
            ),
        ] {
            let actual = list_initialized(&pool, scope, false, &key)
                .await
                .expect("seeded catalog reads");
            assert_eq!(
                serde_json::to_value(actual).expect("redacted settings JSON"),
                Value::Array(expected.to_vec()),
                "{scope:?}"
            );
        }
        let local = list_initialized(&pool, ReadScope::Local, false, &key)
            .await
            .expect("local sentinel scope");
        let mut expected_local = expected[1].clone();
        expected_local["scope"] = json!("user");
        assert_eq!(
            serde_json::to_value(local).expect("redacted settings JSON"),
            json!([expected_local])
        );
        let wrong_key = SecretKey::from_config("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=")
            .expect("second synthetic key");
        assert!(matches!(
            list_initialized(&pool, both, false, &wrong_key).await,
            Err(ReadError::Secret(SecretReadError::WrongKey))
        ));
    }
}
