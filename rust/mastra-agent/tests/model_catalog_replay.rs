#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/model_catalog.json`, captured from the original JS: the real
//! `buildProviderAccess` and `buildModelCatalog` from the installed
//! `@mastra/factory/dist/routes/config.js` (with the code-sdk `withCodexFastModels`), run
//! under Node 20 on stub controllers. Reads outside the module (controller models, local
//! auth store, gateway key, reasoning capabilities, custom providers) are recorded as
//! input. Capture method: rust/MAP.md ("model catalog").

use std::collections::{BTreeMap, BTreeSet};

use mastra_agent::model_catalog::{
    Access, CatalogError, CatalogPorts, CustomProviderRecord, GatewayModel, Mode, ModelEntry,
    StoredCredential, TenantCredential, TenantRecord, TenantScope, build_model_catalog,
    build_provider_access,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/model_catalog.json");

struct World {
    models: Vec<ModelEntry>,
    oauth: Vec<String>,
    direct: BTreeMap<String, StoredCredential>,
    stored_api_key: Vec<String>,
    gateway_key: Option<String>,
    reasoning: BTreeMap<String, Value>,
    custom: Vec<CustomProviderRecord>,
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap().to_owned()
}

fn opt_text(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

fn stored(value: &Value) -> StoredCredential {
    match value["type"].as_str().unwrap() {
        "api_key" => StoredCredential::ApiKey {
            key: text(value, "key"),
        },
        "oauth" => StoredCredential::OAuth,
        _ => StoredCredential::Other,
    }
}

fn world_of(input: &Value) -> World {
    let models = input["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| ModelEntry {
            id: text(m, "id"),
            provider: text(m, "provider"),
            model_name: text(m, "modelName"),
            has_api_key: m["hasApiKey"].as_bool().unwrap(),
            release_date: opt_text(m, "releaseDate"),
        })
        .collect();
    let auth = &input["auth"];
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| a.iter().map(|s| s.as_str().unwrap().to_owned()).collect())
            .unwrap_or_default()
    };
    let direct = auth["direct"]
        .as_object()
        .map(|map| map.iter().map(|(k, v)| (k.clone(), stored(v))).collect())
        .unwrap_or_default();
    let reasoning = input["reasoning"]
        .as_object()
        .map(|map| {
            map.iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    let custom = input["customProviders"]
        .as_array()
        .map(|records| {
            records
                .iter()
                .map(|r| CustomProviderRecord {
                    provider_id: text(r, "providerId"),
                    user_id: opt_text(r, "userId"),
                    models: strings(&r["models"]),
                })
                .collect()
        })
        .unwrap_or_default();
    World {
        models,
        oauth: strings(&auth["oauth"]),
        direct,
        stored_api_key: strings(&auth["storedApiKey"]),
        gateway_key: opt_text(input, "gatewayKey"),
        reasoning,
        custom,
    }
}

impl CatalogPorts for World {
    fn available_models(&self) -> Result<Vec<ModelEntry>, CatalogError> {
        Ok(self.models.clone())
    }
    fn gateway_models(&self) -> Result<Vec<GatewayModel>, CatalogError> {
        // Every captured tenant case lists a `mastra` model or is not reached.
        Err(CatalogError("gateway fetch not captured".to_owned()))
    }
    fn stored_credential(&self, provider_id: &str) -> Option<StoredCredential> {
        if self.oauth.iter().any(|id| id == provider_id) {
            return Some(StoredCredential::OAuth);
        }
        self.direct.get(provider_id).cloned()
    }
    fn has_stored_api_key(&self, provider: &str) -> bool {
        self.stored_api_key.iter().any(|p| p == provider)
    }
    fn gateway_api_key(&self) -> Option<String> {
        self.gateway_key.clone()
    }
    fn reasoning_options(&self, model_id: &str) -> Option<Value> {
        self.reasoning.get(model_id).cloned()
    }
    fn custom_providers(&self) -> Result<Vec<CustomProviderRecord>, CatalogError> {
        Ok(self.custom.clone())
    }
}

const DEPLOYMENT_PROVIDERS: [&str; 2] = ["amazon-bedrock", "google-vertex"];

fn tenant_of(input: &Value) -> Option<Vec<TenantRecord>> {
    input["tenant"].as_array().map(|rows| {
        rows.iter()
            .map(|row| {
                let credential = &row["credential"];
                TenantRecord {
                    scope: match row["scope"].as_str().unwrap() {
                        "user" => TenantScope::User,
                        _ => TenantScope::Org,
                    },
                    provider: text(row, "provider"),
                    credential: match credential["type"].as_str().unwrap() {
                        "oauth" => TenantCredential::OAuth,
                        "api_key" => TenantCredential::ApiKey {
                            key: text(credential, "key"),
                        },
                        other => TenantCredential::Other(other.to_owned()),
                    },
                }
            })
            .collect()
    })
}

fn access_json(access: &BTreeMap<String, Option<Access>>) -> Value {
    Value::Object(
        access
            .iter()
            .map(|(provider, level)| {
                let value = match level {
                    None => Value::Bool(false),
                    Some(Access::OAuth) => json!("oauth"),
                    Some(Access::ApiKey) => json!("apikey"),
                };
                (provider.clone(), value)
            })
            .collect(),
    )
}

#[test]
fn model_catalog_matches_original_js() {
    let cases: Vec<Value> = serde_json::from_str(FIXTURES).unwrap();
    assert!(!cases.is_empty());
    for case in &cases {
        let name = text(case, "name");
        let input = &case["input"];
        let world = world_of(input);
        let tenant = tenant_of(input);
        let mode = match &tenant {
            Some(records) => Mode::Tenant(records),
            None => Mode::Local,
        };
        let deployment: BTreeSet<String> = input["deployment"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|p| p.as_str().unwrap().to_owned())
                    .filter(|p| DEPLOYMENT_PROVIDERS.contains(&p.as_str()))
                    .collect()
            })
            .unwrap_or_default();

        let access = build_provider_access(&world, mode, &deployment).unwrap();
        assert_eq!(
            access_json(&access),
            case["expected"]["access"],
            "{name}: access"
        );

        let catalog = build_model_catalog(&world, mode, &deployment).unwrap();
        let actual = serde_json::to_value(&catalog).unwrap();
        assert_eq!(actual, case["expected"]["catalog"], "{name}: catalog");
    }
}
