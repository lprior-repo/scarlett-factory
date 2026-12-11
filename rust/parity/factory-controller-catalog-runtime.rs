//! Runtime adapter for the pinned Factory model-catalog input path.
//!
//! Supported profiles are deliberately offline and exact: cold ordinary startup has the shipped
//! default remote catalogs fail in gateway order and no server Mastra key; tenant fallback uses
//! Mastra's bundled v1 catalog, or a caller-supplied synthetic v2 response. No environment, live
//! provider endpoint, or credential value is read here. Callers supply already-resolved access and
//! tenant facts, then deserialize [`ProjectionInputSource::to_value`] as the existing
//! `factory_model_projection::ProjectionInput`.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

#[cfg(test)]
use mastra_contracts::gateway_catalog::decode_v2_catalog_response;
use mastra_contracts::{
    controller_catalog_cache::{CatalogCache, Gateway, RemoteOutcome},
    controller_catalog_projection::{
        GatewayModel, GatewayProvider, GatewayProviders, assemble_gateway_models,
    },
    gateway_catalog::{CatalogConfig, CatalogError, CatalogSource, catalog_source},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(test)]
const SYNTHETIC_V2_KEY: &str = "mskv2_factory_synthetic";
const COLD_REMOTE_GATEWAYS: [&str; 2] = ["netlify", "models.dev"];
const TENANT_MODELS_WITHOUT_CREDENTIALS: [&str; 6] = [
    "anthropic",
    "openai",
    "cerebras",
    "google",
    "deepseek",
    "github-copilot",
];

/// The only catalog input configurations this adapter can reproduce without external effects.
pub enum CatalogProfile {
    /// The oracle's ordinary cold start: default remote catalogs fail offline and Mastra has no
    /// server key, so the shipped controller catalog is empty.
    ColdOrdinaryOffline,
    /// Factory's tenant fallback calls a fresh, unconfigured MastraGateway, whose v1 models and
    /// release dates come from the installed bundled OpenRouter registry.
    TenantFallbackV1,
    /// The same Factory fallback under v2, supplied with an offline synthetic `/v1/models` reply.
    #[cfg(test)]
    SyntheticTenantFallbackV2 { status: u16, body: &'static str },
    /// Custom gateway sets, server-key-backed controller catalogs, and live remote snapshots are
    /// intentionally unsupported until their actual source inputs are supplied by an adapter.
    #[cfg(test)]
    Unsupported(&'static str),
}

/// Already-resolved provider access, safe to pass across the application boundary.
#[derive(Clone, Debug, Serialize)]
pub struct ProviderAccessFact {
    pub provider: String,
    pub access: ProviderAccessValue,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(untagged)]
pub enum ProviderAccessValue {
    Method(ProviderAccessMethod),
    Denied(bool),
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderAccessMethod {
    ApiKey,
    Oauth,
}

/// Tenant credential metadata only; the credential value is never accepted or observed.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantCredentialFact {
    pub provider: String,
    pub scope: TenantCredentialScope,
    pub kind: TenantCredentialKind,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TenantCredentialScope {
    User,
    Org,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TenantCredentialKind {
    ApiKey,
    Oauth,
}

/// Custom-provider models are metadata, not provider URL/header/key material.
#[derive(Clone, Debug, Serialize)]
pub struct CustomProviderModelFacts {
    #[serde(rename = "providerId")]
    pub provider_id: String,
    #[serde(rename = "userId")]
    pub user_id: Option<String>,
    pub models: Vec<String>,
}

/// The typed source model shape consumed by the existing projection module.
#[derive(Clone, Debug, Serialize)]
pub struct SourceModel {
    pub id: Option<String>,
    pub provider: String,
    #[serde(rename = "modelName")]
    pub model_name: Option<String>,
    #[serde(rename = "releaseDate")]
    pub release_date: Option<String>,
    /// Typed-only facts for the provider list; not part of the model projection JSON.
    #[serde(skip)]
    pub has_api_key: bool,
    #[serde(skip)]
    pub api_key_env_var: Option<String>,
}

/// JSON-compatible fields of the existing `ProjectionInput` without requiring app internals.
#[derive(Clone, Debug, Serialize)]
pub struct ProjectionInputSource {
    pub models: Vec<SourceModel>,
    pub provider_access: Vec<ProviderAccessFact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant_credentials: Option<Vec<TenantCredentialFact>>,
    pub custom_providers: Vec<CustomProviderModelFacts>,
}

impl ProjectionInputSource {
    /// Serialize typed source facts using the exact field names accepted by `ProjectionInput`.
    pub fn to_value(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(self)
    }
}

/// Caller-supplied facts that the source route has already resolved.
pub struct ProjectionFacts {
    pub provider_access: Vec<ProviderAccessFact>,
    pub tenant_credentials: Option<Vec<TenantCredentialFact>>,
    pub custom_providers: Vec<CustomProviderModelFacts>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeError {
    UnsupportedProfile(String),
    TenantContextRequired,
    ColdProfileHasTenantData,
    CachePlanMismatch,
    MissingBuildTicket,
    BundledRegistry(String),
    GatewayCatalog(CatalogError),
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedProfile(profile) => {
                write!(
                    formatter,
                    "unsupported controller catalog configuration: {profile}"
                )
            }
            Self::TenantContextRequired => {
                formatter.write_str("tenant fallback requires resolved tenant context")
            }
            Self::ColdProfileHasTenantData => formatter
                .write_str("cold ordinary profile cannot include tenant or custom-provider data"),
            Self::CachePlanMismatch => {
                formatter.write_str("cold catalog cache plan differs from pinned default gateways")
            }
            Self::MissingBuildTicket => {
                formatter.write_str("cold catalog cache did not produce a build ticket")
            }
            Self::BundledRegistry(error) => {
                write!(formatter, "bundled OpenRouter registry is invalid: {error}")
            }
            Self::GatewayCatalog(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for RuntimeError {}

impl From<CatalogError> for RuntimeError {
    fn from(error: CatalogError) -> Self {
        Self::GatewayCatalog(error)
    }
}

/// Assemble source models and source facts for the existing Factory projection.
///
/// # Errors
/// Returns an explicit error for unsupported gateway configurations, absent tenant context for
/// the Factory fallback, a cache-policy mismatch, or an invalid synthetic v2 response.
pub fn build_projection_input(
    profile: CatalogProfile,
    facts: ProjectionFacts,
) -> Result<ProjectionInputSource, RuntimeError> {
    let models = match profile {
        CatalogProfile::ColdOrdinaryOffline => {
            if facts.tenant_credentials.is_some() || !facts.custom_providers.is_empty() {
                return Err(RuntimeError::ColdProfileHasTenantData);
            }
            cold_offline_models()?
        }
        CatalogProfile::TenantFallbackV1 => {
            require_tenant_context(&facts)?;
            tenant_fallback_v1_models()?
        }
        #[cfg(test)]
        CatalogProfile::SyntheticTenantFallbackV2 { status, body } => {
            require_tenant_context(&facts)?;
            tenant_fallback_v2_models(status, body)?
        }
        #[cfg(test)]
        CatalogProfile::Unsupported(profile) => {
            return Err(RuntimeError::UnsupportedProfile(profile.to_owned()));
        }
    };
    Ok(ProjectionInputSource {
        models,
        provider_access: facts.provider_access,
        tenant_credentials: facts.tenant_credentials,
        custom_providers: facts.custom_providers,
    })
}

fn require_tenant_context(facts: &ProjectionFacts) -> Result<(), RuntimeError> {
    facts
        .tenant_credentials
        .as_ref()
        .map(|_| ())
        .ok_or(RuntimeError::TenantContextRequired)
}

fn cold_offline_models() -> Result<Vec<SourceModel>, RuntimeError> {
    let remote_gateways = COLD_REMOTE_GATEWAYS.map(Gateway::new);
    let mut cache = CatalogCache::<Vec<SourceModel>>::new(remote_gateways.clone());
    let plan = cache.request(0);
    let matches_boot_order =
        plan.start_remote == remote_gateways && plan.wait_for_remote == remote_gateways;
    if !matches_boot_order {
        return Err(RuntimeError::CachePlanMismatch);
    }
    let ticket = plan.build.ok_or(RuntimeError::MissingBuildTicket)?;
    plan.start_remote.iter().for_each(|gateway| {
        cache.complete_remote(gateway, RemoteOutcome::Failure, 0);
    });
    let models = Vec::new();
    let merged = cache.merged(ticket);
    let _cached = cache.finish_build(merged, 0, models.clone());
    Ok(models)
}

fn tenant_fallback_v1_models() -> Result<Vec<SourceModel>, RuntimeError> {
    match catalog_source(CatalogConfig::default())? {
        CatalogSource::Bundled => bundled_mastra_models(),
        CatalogSource::Remote(_) => Err(RuntimeError::UnsupportedProfile(
            "unexpected v1 remote catalog source".to_owned(),
        )),
    }
}

#[cfg(test)]
fn tenant_fallback_v2_models(status: u16, body: &str) -> Result<Vec<SourceModel>, RuntimeError> {
    let config = CatalogConfig {
        version: Some("v2"),
        key: Some(SYNTHETIC_V2_KEY),
        ..CatalogConfig::default()
    };
    match catalog_source(config)? {
        CatalogSource::Remote(request) if request.key == SYNTHETIC_V2_KEY => {
            let names = decode_v2_catalog_response(status, body)?;
            Ok(mastra_models(names, HashMap::new()))
        }
        CatalogSource::Remote(_) | CatalogSource::Bundled => Err(RuntimeError::UnsupportedProfile(
            "unexpected synthetic v2 gateway source".to_owned(),
        )),
    }
}

#[derive(Deserialize, Clone)]
struct OpenRouterRegistrySnapshot {
    models: Vec<String>,
    #[serde(rename = "modelReleaseDates")]
    model_release_dates: HashMap<String, String>,
}

/// The `providers.openrouter` snapshot the original takes from `loadRegistry` (provider-registry-B9YvVrng.js:24808).
/// Loaded at boot and reloaded after each written refresh, the point where the original clears `registryData`. A
/// registry that did not load leaves the compiled-in snapshot, as the original falls back to its static registry.
struct BundledRegistry {
    live: RwLock<Option<Arc<OpenRouterRegistrySnapshot>>>,
}

impl BundledRegistry {
    const fn new() -> Self {
        Self {
            live: RwLock::new(None),
        }
    }

    fn load(&self, registry: Option<&Value>) {
        let loaded = registry
            .and_then(|value| value.pointer("/providers/openrouter").cloned())
            .and_then(|entry| serde_json::from_value::<OpenRouterRegistrySnapshot>(entry).ok())
            .map(Arc::new);
        *self.live.write().unwrap_or_else(PoisonError::into_inner) = loaded;
    }

    fn models(&self) -> Result<Vec<SourceModel>, RuntimeError> {
        let live = self
            .live
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let registry = match live {
            Some(registry) => registry,
            None => Arc::new(
                serde_json::from_str(include_str!("factory-openrouter-provider-registry.json"))
                    .map_err(|error| RuntimeError::BundledRegistry(error.to_string()))?,
            ),
        };
        Ok(mastra_models(
            registry.models.clone(),
            registry.model_release_dates.clone(),
        ))
    }
}

static LIVE_REGISTRY: BundledRegistry = BundledRegistry::new();

pub fn reload_bundled_registry(registry: Option<&Value>) {
    LIVE_REGISTRY.load(registry);
}

fn bundled_mastra_models() -> Result<Vec<SourceModel>, RuntimeError> {
    LIVE_REGISTRY.models()
}

fn mastra_models(names: Vec<String>, release_dates: HashMap<String, String>) -> Vec<SourceModel> {
    let gateway = GatewayProviders {
        gateway_id: "mastra".to_owned(),
        providers: vec![GatewayProvider {
            id: "mastra".to_owned(),
            models: names,
            release_dates,
            api_key_env_var: None,
            has_api_key: false,
        }],
    };
    assemble_gateway_models(&[gateway])
        .into_iter()
        .map(source_model)
        .collect()
}

fn source_model(model: GatewayModel) -> SourceModel {
    SourceModel {
        id: Some(model.id),
        provider: model.provider,
        model_name: Some(model.model_name),
        release_date: model.release_date,
        has_api_key: model.has_api_key,
        api_key_env_var: model.api_key_env_var,
    }
}

/// Provider facts matching the source Factory route's uncredentialed provider baseline.
pub fn unavailable_default_provider_access() -> Vec<ProviderAccessFact> {
    TENANT_MODELS_WITHOUT_CREDENTIALS
        .iter()
        .map(|provider| ProviderAccessFact {
            provider: (*provider).to_owned(),
            access: ProviderAccessValue::Denied(false),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        CatalogProfile, ProjectionFacts, ProviderAccessFact, ProviderAccessMethod,
        ProviderAccessValue, TenantCredentialFact, TenantCredentialKind, TenantCredentialScope,
        build_projection_input, unavailable_default_provider_access,
    };
    use serde_json::json;

    #[test]
    fn cold_ordinary_input_replays_offline_default_remote_failures() {
        let input = build_projection_input(
            CatalogProfile::ColdOrdinaryOffline,
            ProjectionFacts {
                provider_access: unavailable_default_provider_access(),
                tenant_credentials: None,
                custom_providers: Vec::new(),
            },
        );
        assert!(input.is_ok());
        let Ok(input) = input else { return };
        let value = input.to_value();
        assert!(value.is_ok());
        let Ok(value) = value else { return };
        assert_eq!(value["models"], json!([]));
        assert_eq!(
            value["provider_access"][0],
            json!({"provider":"anthropic","access":false})
        );
        assert!(value.get("tenant_credentials").is_none());
    }

    #[test]
    fn tenant_v1_input_preserves_bundled_order_and_projection_contract() {
        let input = build_projection_input(
            CatalogProfile::TenantFallbackV1,
            ProjectionFacts {
                provider_access: vec![ProviderAccessFact {
                    provider: "mastra".to_owned(),
                    access: ProviderAccessValue::Method(ProviderAccessMethod::ApiKey),
                }],
                tenant_credentials: Some(vec![tenant_grant(TenantCredentialScope::User)]),
                custom_providers: Vec::new(),
            },
        );
        assert!(input.is_ok());
        let Ok(input) = input else { return };
        assert_eq!(input.models.len(), 373);
        assert_eq!(
            input.models.first().and_then(|model| model.id.as_deref()),
            Some("mastra/aion-labs/aion-2.0")
        );
        assert_eq!(
            input.models.last().and_then(|model| model.id.as_deref()),
            Some("mastra/~z-ai/glm-latest")
        );
        assert_eq!(
            input
                .models
                .last()
                .and_then(|model| model.release_date.as_deref()),
            Some("2026-08-19")
        );

        let serialized = input.to_value();
        assert!(serialized.is_ok());
        let Ok(serialized) = serialized else { return };
        let projection: Result<super::super::factory_model_projection::ProjectionInput, _> =
            serde_json::from_value(serialized);
        assert!(projection.is_ok());
        let Ok(projection) = projection else { return };
        let reasoning = super::super::factory_model_reasoning::ReasoningRegistry::pinned();
        assert!(reasoning.is_ok());
        let Ok(reasoning) = reasoning else { return };
        let projected =
            super::super::factory_model_projection::project_catalog(projection, &reasoning);
        assert!(projected.is_ok());
        let Ok(projected) = projected else { return };
        assert_eq!(projected.len(), 373);
        assert!(projected.iter().all(|model| model["provider"] == "mastra"));
    }

    #[test]
    fn synthetic_v2_gateway_key_uses_the_real_catalog_decoder_without_transport() {
        let body = r#"{"data":[{"id":"clean/model-a","endpoints":["chat"]},{"id":"clean/model-a","endpoints":["chat","embeddings"]},{"id":"filtered/no-chat","endpoints":["embeddings"]},{"id":"filtered/not-an-array","endpoints":"chat"},null,7,{"id":9,"endpoints":["chat"]},{"endpoints":["chat"]},{"id":"filtered/no-endpoints"},{"id":"filtered/non-chat","endpoints":[null,"completion"]}]}"#;
        let input = build_projection_input(
            CatalogProfile::SyntheticTenantFallbackV2 { status: 200, body },
            ProjectionFacts {
                provider_access: vec![ProviderAccessFact {
                    provider: "mastra".to_owned(),
                    access: ProviderAccessValue::Method(ProviderAccessMethod::ApiKey),
                }],
                tenant_credentials: Some(vec![tenant_grant(TenantCredentialScope::User)]),
                custom_providers: Vec::new(),
            },
        );
        assert!(input.is_ok());
        let Ok(input) = input else { return };
        assert_eq!(input.models.len(), 2);
        assert_eq!(input.models[0].id.as_deref(), Some("mastra/clean/model-a"));
        assert_eq!(input.models[1].id, input.models[0].id);
        assert_eq!(input.models[0].release_date, None);
    }

    #[test]
    fn unsupported_server_catalogs_are_errors_not_empty_successes() {
        let result = build_projection_input(
            CatalogProfile::Unsupported("server-key controller catalog or custom gateways"),
            ProjectionFacts {
                provider_access: Vec::new(),
                tenant_credentials: None,
                custom_providers: Vec::new(),
            },
        );
        assert!(matches!(
            result,
            Err(super::RuntimeError::UnsupportedProfile(profile))
                if profile == "server-key controller catalog or custom gateways"
        ));
    }

    fn tenant_grant(scope: TenantCredentialScope) -> TenantCredentialFact {
        TenantCredentialFact {
            provider: "mastra-gateway".to_owned(),
            scope,
            kind: TenantCredentialKind::ApiKey,
        }
    }

    fn model_ids(models: &[super::SourceModel]) -> Vec<String> {
        models.iter().filter_map(|model| model.id.clone()).collect()
    }

    #[test]
    fn bundled_snapshot_follows_each_loaded_registry() {
        let registry = |model: &str| {
            json!({"providers": {"openrouter": {
                "models": [model],
                "modelReleaseDates": {model: "2026-01-01"}
            }}})
        };
        let bundled = super::BundledRegistry::new();
        let models =
            |bundled: &super::BundledRegistry| bundled.models().map(|models| model_ids(&models));

        bundled.load(Some(&registry("vendor/before")));
        let before = models(&bundled);
        assert!(before.is_ok_and(|ids| ids.iter().any(|id| id.ends_with("vendor/before"))));

        bundled.load(Some(&registry("vendor/after")));
        let after = models(&bundled);
        assert!(after.is_ok_and(|ids| {
            ids.iter().any(|id| id.ends_with("vendor/after"))
                && !ids.iter().any(|id| id.ends_with("vendor/before"))
        }));

        bundled.load(None);
        let fallback = models(&bundled);
        assert!(fallback.is_ok_and(|ids| ids.iter().any(|id| id.ends_with("aion-labs/aion-2.0"))));
    }
}
