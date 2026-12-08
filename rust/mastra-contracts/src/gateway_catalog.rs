//! Provider catalog inputs for the pinned Mastra Gateway.
//!
//! The v1 registry is the ordered OpenRouter list bundled by
//! `@mastra/core@1.87.0-alpha.12`. A v2 client uses the GET request plan
//! and supplies the resulting status and body after transport.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;

const OPENROUTER_CATALOG: &str = include_str!("gateway_openrouter.tsv");
const OPENROUTER_RELEASE_ORDER: &str = include_str!("gateway_openrouter_release_order.txt");
const DEFAULT_BASE: &str = "https://gateway-api.mastra.ai";
const MASTRA_USER_AGENT: &str = "mastra/1.87.0-alpha.12";

/// A model name and its bundled release date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GatewayModel {
    pub name: &'static str,
    pub release_date: &'static str,
}

/// Iterate v1 entries, preserving the upstream registry's order.
pub fn openrouter_models() -> impl Iterator<Item = GatewayModel> {
    OPENROUTER_CATALOG.lines().filter_map(|line| {
        let (name, release_date) = line.split_once('\t')?;
        Some(GatewayModel { name, release_date })
    })
}

/// The bundled release dates in the order the shipped registry's `modelReleaseDates` lists them.
/// `fetchProviders` copies that map as-is (provider-registry-B9YvVrng.js:147), so its key order is part of the output.
pub fn openrouter_release_dates() -> impl Iterator<Item = GatewayModel> {
    let dates: HashMap<&'static str, &'static str> = openrouter_models()
        .map(|model| (model.name, model.release_date))
        .collect();
    OPENROUTER_RELEASE_ORDER.lines().filter_map(move |name| {
        let release_date = *dates.get(name)?;
        Some(GatewayModel { name, release_date })
    })
}

/// Effective gateway configuration after resolving configured values over environment values.
///
/// Intentionally not `Debug`: credentials must not be logged.
#[derive(Default)]
pub struct CatalogConfig<'a> {
    pub version: Option<&'a str>,
    pub key: Option<&'a str>,
    pub base_url: Option<&'a str>,
    pub custom_fetch: bool,
}

/// The v1 catalog needs no network, even if no gateway key is configured.
pub enum CatalogSource<'a> {
    Bundled,
    Remote(GatewayModelsGet<'a>),
}

/// A v2 `/v1/models` GET. The transport sets a Bearer value with `key` and applies `timeout`.
///
/// Intentionally not `Debug`: credentials must not be logged.
pub struct GatewayModelsGet<'a> {
    pub url: String,
    pub key: &'a str,
    pub authorization_header: &'static str,
    pub user_agent: Option<&'static str>,
    pub timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogError {
    MissingKey,
    Http(u16),
    InvalidJson,
    InvalidResponse,
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::MissingKey => f.write_str("Missing MASTRA_GATEWAY_API_KEY environment variable"),
            Self::Http(status) => write!(f, "Gateway model catalog unavailable ({status})"),
            Self::InvalidJson => f.write_str("Gateway model catalog body is not valid JSON"),
            Self::InvalidResponse => f.write_str("Gateway model catalog has an invalid response"),
        }
    }
}

impl std::error::Error for CatalogError {}

/// Choose the bundled catalog or plan an authenticated v2 GET without making a request.
///
/// # Errors
/// Returns [`CatalogError::MissingKey`] when v2 is selected without a key.
pub fn catalog_source(config: CatalogConfig<'_>) -> Result<CatalogSource<'_>, CatalogError> {
    let use_v2 = config.version == Some("v2")
        || config
            .key
            .is_some_and(|key| key.starts_with("msk-gateway-") || key.starts_with("mskv2_"));
    if !use_v2 {
        return Ok(CatalogSource::Bundled);
    }
    let key = config
        .key
        .filter(|key| !key.is_empty())
        .ok_or(CatalogError::MissingKey)?;
    let base = config
        .base_url
        .unwrap_or(DEFAULT_BASE)
        .trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    Ok(CatalogSource::Remote(GatewayModelsGet {
        url: format!("{base}/v1/models"),
        key,
        authorization_header: if config.custom_fetch {
            "x-memory-gateway-authorization"
        } else {
            "authorization"
        },
        user_agent: config.custom_fetch.then_some(MASTRA_USER_AGENT),
        timeout: Duration::from_secs(10),
    }))
}

/// Return the v2 IDs that can be used through chat, retaining response order and duplicates.
///
/// # Errors
/// Non-2xx statuses are errors regardless of payload. A successful response must be valid JSON
/// with an array in `data`; unrecognized rows inside that array are ignored.
pub fn decode_v2_catalog_response(status: u16, body: &str) -> Result<Vec<String>, CatalogError> {
    if !(200..300).contains(&status) {
        return Err(CatalogError::Http(status));
    }
    let mut parsed: Value = serde_json::from_str(body).map_err(|_| CatalogError::InvalidJson)?;
    let Some(Value::Array(data)) = parsed.as_object_mut().and_then(|map| map.remove("data")) else {
        return Err(CatalogError::InvalidResponse);
    };
    Ok(data.into_iter().filter_map(chat_model_id).collect())
}

fn chat_model_id(item: Value) -> Option<String> {
    let Value::Object(mut row) = item else {
        return None;
    };
    let endpoints = row.get("endpoints")?.as_array()?;
    if !endpoints
        .iter()
        .any(|endpoint| endpoint.as_str() == Some("chat"))
    {
        return None;
    }
    let Value::String(id) = row.remove("id")? else {
        return None;
    };
    Some(id)
}

#[cfg(test)]
mod tests {
    use std::{env, error::Error, fs, io};

    use serde::Deserialize;
    use serde_json::{Map, json};

    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Input {
        version: Option<String>,
        key: Option<String>,
        base_url: Option<String>,
        custom_fetch: bool,
        body: String,
        status: u16,
    }

    #[derive(Deserialize)]
    struct Case {
        name: String,
        input: Input,
        expected: Value,
    }

    #[derive(Deserialize)]
    struct Receipts {
        differential: Vec<Case>,
    }

    fn label(error: CatalogError) -> String {
        match error {
            CatalogError::MissingKey => "missing_key".to_owned(),
            CatalogError::Http(status) => format!("http_{status}"),
            CatalogError::InvalidJson => "invalid_json".to_owned(),
            CatalogError::InvalidResponse => "invalid_response".to_owned(),
        }
    }

    fn evaluate(input: &Input) -> Value {
        let config = CatalogConfig {
            version: input.version.as_deref(),
            key: input.key.as_deref(),
            base_url: input.base_url.as_deref(),
            custom_fetch: input.custom_fetch,
        };
        match catalog_source(config) {
            Ok(CatalogSource::Bundled) => json!({"request": null, "result": "bundled"}),
            Err(error) => json!({"request": null, "result": {"error": label(error)}}),
            Ok(CatalogSource::Remote(plan)) => {
                assert_eq!(plan.timeout, Duration::from_secs(10));
                let mut headers = Map::new();
                headers.insert(
                    plan.authorization_header.into(),
                    json!(format!("Bearer {}", plan.key)),
                );
                if let Some(ua) = plan.user_agent {
                    headers.insert("user-agent".into(), json!(ua));
                }
                let result = match decode_v2_catalog_response(input.status, &input.body) {
                    Ok(models) => json!({"models": models}),
                    Err(error) => json!({"error": label(error)}),
                };
                json!({ "request": {"url": plan.url, "method": "GET", "headers": headers}, "result": result })
            }
        }
    }

    #[test]
    #[ignore = "requires SCARLETT_GATEWAY_CATALOG_ORACLE set to rust/parity/factory-gateway-catalog-receipts.json"]
    fn matches_installed_gateway_catalog() -> Result<(), Box<dyn Error>> {
        let file = env::var_os("SCARLETT_GATEWAY_CATALOG_ORACLE")
            .ok_or_else(|| io::Error::other("missing gateway differential receipt path"))?;
        let v1 = env::var_os("SCARLETT_GATEWAY_CATALOG_V1")
            .ok_or_else(|| io::Error::other("missing ordered v1 catalog receipt path"))?;
        let Receipts { differential } = serde_json::from_reader(fs::File::open(file)?)?;
        assert!(!differential.is_empty());
        let pinned = fs::read_to_string(v1)?;
        let expected = pinned.lines().map(|line| line.split_once('\t'));
        let actual = openrouter_models().map(|row| Some((row.name, row.release_date)));
        assert!(
            expected.eq(actual),
            "ordered names and dates differ from the installed v1 catalog"
        );
        let count = differential.len();
        for Case {
            name,
            input,
            mut expected,
        } in differential
        {
            if let Some(request) = expected["request"].as_object_mut() {
                assert_eq!(request.remove("signalPresent"), Some(json!(true)));
                assert_eq!(request.remove("signalAborted"), Some(json!(false)));
            }
            assert_eq!(evaluate(&input), expected, "{name}");
        }
        println!(
            "Matched {} v1 rows and {count} gateway request/response cases",
            pinned.lines().count()
        );
        Ok(())
    }
}
