//! The model catalog a caller may use: port of `buildProviderAccess`, `buildModelCatalog`
//! and `withCodexFastModels` (plus `parseCodexModelSelection`) from `routes/config.js` and
//! `@mastra/code-sdk/providers/model-ids`. The controller's model list, the gateway fetch,
//! local credential storage, custom provider records, and reasoning capabilities are
//! external reads behind `CatalogPorts`.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::js_text::js_trim;
use crate::locale_order::{catalog_order, collator};
use crate::provider_ids::{credential_label, get_auth_provider_id};

/// A failed external read (controller listing, gateway fetch, custom provider listing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError(pub String);

/// A model as the controller lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelEntry {
    pub id: String,
    pub provider: String,
    pub model_name: String,
    pub has_api_key: bool,
    pub release_date: Option<String>,
}

/// A model the Mastra Gateway lists, before it is named `mastra/<name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayModel {
    pub name: String,
    pub release_date: Option<String>,
}

/// An org or personal custom provider record. `user_id: None` is an organization record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomProviderRecord {
    pub provider_id: String,
    pub user_id: Option<String>,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredCredential {
    OAuth,
    ApiKey { key: String },
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantScope {
    User,
    Org,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TenantCredential {
    OAuth,
    ApiKey { key: String },
    Other(String),
}

/// A tenant credential row. `provider` is the stored (auth) provider id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantRecord {
    pub scope: TenantScope,
    pub provider: String,
    pub credential: TenantCredential,
}

/// Whose credentials decide access: the server-global local store, or a tenant's rows.
#[derive(Debug, Clone, Copy)]
pub enum Mode<'a> {
    Local,
    Tenant(&'a [TenantRecord]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    OAuth,
    ApiKey,
}

/// Reads the catalog needs from outside this module.
pub trait CatalogPorts {
    fn available_models(&self) -> Result<Vec<ModelEntry>, CatalogError>;
    /// Only called for tenant callers when the controller lists no `mastra` model.
    fn gateway_models(&self) -> Result<Vec<GatewayModel>, CatalogError>;
    fn stored_credential(&self, provider_id: &str) -> Option<StoredCredential>;
    fn has_stored_api_key(&self, provider: &str) -> bool;
    fn gateway_api_key(&self) -> Option<String>;
    fn reasoning_options(&self, model_id: &str) -> Option<Value>;
    /// A failure is swallowed by `buildModelCatalog`: custom models are then omitted.
    fn custom_providers(&self) -> Result<Vec<CustomProviderRecord>, CatalogError>;
}

/// One catalog entry as the Settings picker and `factory_switch_session_model` read it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    pub id: String,
    pub provider: String,
    pub model_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    pub has_api_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_options: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_holder: Option<&'static str>,
}

/// `CODEX_FAST_MODELS`: OpenAI models with a Fast tier on Codex sign-in.
const CODEX_FAST_MODELS: [&str; 11] = [
    "gpt-6.2-sol",
    "gpt-6.2-astra",
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6-astra",
    "gpt-6-sol",
    "gpt-6-luna",
    "gpt-5.6",
    "gpt-5.6-sol",
    "gpt-5.5",
    "gpt-5.4",
];

const DEPLOYMENT_MODEL_PROVIDERS: [&str; 2] = ["amazon-bedrock", "google-vertex"];
const FIXED_ACCESS_PROVIDERS: [&str; 6] = [
    "anthropic",
    "openai",
    "cerebras",
    "google",
    "deepseek",
    "github-copilot",
];

fn is_deployment_model_provider(provider: &str) -> bool {
    DEPLOYMENT_MODEL_PROVIDERS.contains(&provider)
}

/// `stripMastraGatewayPrefix`.
fn strip_gateway_prefix(model_id: &str) -> &str {
    model_id.strip_prefix("mastra/").unwrap_or(model_id)
}

/// The `<model>` of a native `openai/<model>:fast` selection (`^openai/[^/:]+:fast$`).
fn fast_selection_model(model_id: &str) -> Option<&str> {
    let model = strip_gateway_prefix(model_id)
        .strip_prefix("openai/")?
        .strip_suffix(":fast")?;
    (!model.is_empty() && !model.contains(['/', ':'])).then_some(model)
}

/// `withCodexFastModels`: `:fast` selections are not catalog entries. Under Codex OAuth,
/// each connected OpenAI model with a Fast tier gets a `<model>:fast` entry after it.
pub fn with_codex_fast_models(models: Vec<CatalogModel>, codex_oauth: bool) -> Vec<CatalogModel> {
    let mut listed = Vec::with_capacity(models.len());
    for model in models {
        if fast_selection_model(&model.id).is_some() {
            continue;
        }
        let fast_entry = (codex_oauth
            && model.has_api_key
            && model.id.starts_with("openai/")
            && fast_selection_model(&format!("{}:fast", model.id))
                .is_some_and(|name| CODEX_FAST_MODELS.contains(&name)))
        .then(|| CatalogModel {
            id: format!("{}:fast", model.id),
            model_name: format!("{}:fast", model.model_name),
            ..model.clone()
        });
        listed.push(model);
        listed.extend(fast_entry);
    }
    listed
}

/// `listCatalogModels`: tenants also see the Mastra Gateway's models when the controller
/// lists none.
fn list_catalog_models(
    ports: &impl CatalogPorts,
    mode: Mode<'_>,
) -> Result<Vec<ModelEntry>, CatalogError> {
    let mut models = ports.available_models()?;
    if matches!(mode, Mode::Local) || models.iter().any(|m| m.provider == "mastra") {
        return Ok(models);
    }
    for gateway in ports.gateway_models()? {
        models.push(ModelEntry {
            id: format!("mastra/{}", gateway.name),
            provider: "mastra".to_owned(),
            model_name: gateway.name,
            has_api_key: false,
            release_date: gateway.release_date,
        });
    }
    Ok(models)
}

fn granting_record<'a>(records: &'a [TenantRecord], auth_id: &str) -> Option<&'a TenantRecord> {
    records
        .iter()
        .find(|r| r.scope == TenantScope::User && r.provider == auth_id)
        .or_else(|| {
            records
                .iter()
                .find(|r| r.scope == TenantScope::Org && r.provider == auth_id)
        })
}

fn has_non_blank_key(key: &str) -> bool {
    !js_trim(key).is_empty()
}

fn has_model_key(models: &[ModelEntry], provider: &str) -> bool {
    models
        .iter()
        .any(|m| m.provider == provider && m.has_api_key)
}

fn tenant_access(
    ports: &impl CatalogPorts,
    records: &[TenantRecord],
    models: &[ModelEntry],
    deployment_providers: &BTreeSet<String>,
    provider: &str,
) -> Option<Access> {
    if is_deployment_model_provider(provider) {
        return (deployment_providers.contains(provider) && has_model_key(models, provider))
            .then_some(Access::ApiKey);
    }
    match granting_record(records, get_auth_provider_id(provider)).map(|r| &r.credential) {
        Some(TenantCredential::OAuth) => return Some(Access::OAuth),
        Some(TenantCredential::ApiKey { key }) if has_non_blank_key(key) => {
            return Some(Access::ApiKey);
        }
        _ => {}
    }
    (provider == "mastra" && ports.gateway_api_key().is_some_and(|key| !key.is_empty()))
        .then_some(Access::ApiKey)
}

fn local_access(
    ports: &impl CatalogPorts,
    models: &[ModelEntry],
    provider: &str,
) -> Option<Access> {
    let auth_id = get_auth_provider_id(provider);
    if ports.stored_credential(auth_id) == Some(StoredCredential::OAuth) {
        return Some(Access::OAuth);
    }
    if ports.has_stored_api_key(provider) {
        return Some(Access::ApiKey);
    }
    if let Some(StoredCredential::ApiKey { key }) = ports.stored_credential(provider)
        && has_non_blank_key(&key)
    {
        return Some(Access::ApiKey);
    }
    has_model_key(models, provider).then_some(Access::ApiKey)
}

fn access_from_models(
    ports: &impl CatalogPorts,
    models: &[ModelEntry],
    mode: Mode<'_>,
    deployment_providers: &BTreeSet<String>,
) -> BTreeMap<String, Option<Access>> {
    let access_level = |provider: &str| -> Option<Access> {
        match mode {
            Mode::Tenant(records) => {
                tenant_access(ports, records, models, deployment_providers, provider)
            }
            Mode::Local => local_access(ports, models, provider),
        }
    };
    let mut access: BTreeMap<String, Option<Access>> = FIXED_ACCESS_PROVIDERS
        .iter()
        .map(|p| ((*p).to_owned(), access_level(p)))
        .collect();
    for model in models {
        access
            .entry(model.provider.clone())
            .or_insert_with(|| access_level(&model.provider));
    }
    access
}

/// `buildProviderAccess`: the access level each provider has under `mode`.
pub fn build_provider_access(
    ports: &impl CatalogPorts,
    mode: Mode<'_>,
    deployment_providers: &BTreeSet<String>,
) -> Result<BTreeMap<String, Option<Access>>, CatalogError> {
    let models = list_catalog_models(ports, mode)?;
    Ok(access_from_models(
        ports,
        &models,
        mode,
        deployment_providers,
    ))
}

/// `tenantModelCredential`: who holds the credential a built-in model is billed to.
fn tenant_model_credential(
    mode: Mode<'_>,
    provider: &str,
) -> (Option<String>, Option<&'static str>) {
    let Mode::Tenant(records) = mode else {
        return (None, None);
    };
    if is_deployment_model_provider(provider) {
        return (None, Some("deployment"));
    }
    match granting_record(records, get_auth_provider_id(provider)) {
        None => (None, None),
        Some(record) => {
            let credential_type = match &record.credential {
                TenantCredential::OAuth => "oauth",
                TenantCredential::ApiKey { .. } => "api_key",
                TenantCredential::Other(kind) => kind.as_str(),
            };
            let holder = match record.scope {
                TenantScope::User => "personal",
                TenantScope::Org => "organization",
            };
            (credential_label(provider, credential_type), Some(holder))
        }
    }
}

/// `buildModelCatalog`: the models usable with `mode`'s credentials, built-in models first
/// (sorted by provider, then id), then custom provider models not already listed.
pub fn build_model_catalog(
    ports: &impl CatalogPorts,
    mode: Mode<'_>,
    deployment_providers: &BTreeSet<String>,
) -> Result<Vec<CatalogModel>, CatalogError> {
    let models = list_catalog_models(ports, mode)?;
    let access = access_from_models(ports, &models, mode, deployment_providers);
    let usable = |provider: &str| access.get(provider).copied().flatten().is_some();
    let codex_oauth = access.get("openai").copied().flatten() == Some(Access::OAuth);

    let built_in: Vec<CatalogModel> = models
        .iter()
        .filter(|m| usable(&m.provider))
        .map(|m| built_in_model(ports, mode, m))
        .collect();
    let mut catalog = with_codex_fast_models(built_in, codex_oauth);

    let mut known: BTreeSet<String> = catalog.iter().map(|m| m.id.clone()).collect();
    if let Ok(records) = ports.custom_providers() {
        for record in records {
            push_custom_models(&mut catalog, &mut known, mode, record);
        }
    }

    let collation = collator()?;
    catalog.sort_by(|a, b| catalog_order(collation, &a.provider, &a.id, &b.provider, &b.id));
    Ok(catalog)
}

fn built_in_model(ports: &impl CatalogPorts, mode: Mode<'_>, model: &ModelEntry) -> CatalogModel {
    let (credential_label, credential_holder) = tenant_model_credential(mode, &model.provider);
    CatalogModel {
        id: model.id.clone(),
        provider: model.provider.clone(),
        model_name: model.model_name.clone(),
        release_date: model.release_date.clone(),
        has_api_key: true,
        reasoning_options: ports.reasoning_options(&model.id),
        credential_label,
        credential_holder,
    }
}

/// The holder of a custom provider's models: org-wide records have no `user_id`.
fn custom_holder(mode: Mode<'_>, record: &CustomProviderRecord) -> Option<&'static str> {
    match mode {
        Mode::Tenant(_) => Some(if record.user_id.is_none() {
            "organization"
        } else {
            "personal"
        }),
        Mode::Local => None,
    }
}

fn push_custom_models(
    catalog: &mut Vec<CatalogModel>,
    known: &mut BTreeSet<String>,
    mode: Mode<'_>,
    record: CustomProviderRecord,
) {
    let holder = custom_holder(mode, &record);
    for model in record.models {
        let id = format!("{}/{}", record.provider_id, model);
        if !known.insert(id.clone()) {
            continue;
        }
        catalog.push(CatalogModel {
            id,
            provider: record.provider_id.clone(),
            model_name: model,
            release_date: None,
            has_api_key: true,
            reasoning_options: None,
            credential_label: None,
            credential_holder: holder,
        });
    }
}
