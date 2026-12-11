
use serde_json::{Map, Value};

pub struct GatewayFetch {
    pub gateway_id: String,
    pub enabled: bool,
    pub providers: Option<Map<String, Value>>,
    pub attachment: Option<Map<String, Value>>,
    pub temperature: Option<Map<String, Value>>,
    pub structured_output: Option<Map<String, Value>>,
    pub reasoning: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeError {
    InvalidModels { provider: String },
}
impl std::fmt::Display for MergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidModels { provider } => {
                write!(f, "provider {provider} has a non-string models list")
            }
        }
    }
}

impl std::error::Error for MergeError {}

#[derive(Debug, Default)]
pub struct MergedRegistry {
    pub providers: Map<String, Value>,
    pub models: Map<String, Value>,
    pub attachment: Map<String, Value>,
    pub temperature: Map<String, Value>,
    pub structured_output: Map<String, Value>,
    pub reasoning: Map<String, Value>,
    pub failed_gateways: Vec<String>,
}

const PROVIDER_REGISTRY_ID: &str = "models.dev";

pub fn merge_gateway_fetches(fetches: Vec<GatewayFetch>) -> Result<MergedRegistry, MergeError> {
    let mut merged = MergedRegistry::default();
    for fetch in fetches.into_iter().filter(|fetch| fetch.enabled) {
        let Some(mut providers) = fetch.providers else {
            merged.failed_gateways.push(fetch.gateway_id);
            continue;
        };
        let is_registry = fetch.gateway_id == PROVIDER_REGISTRY_ID;
        for (provider_id, config) in providers.iter_mut() {
            let type_id = if is_registry {
                provider_id.clone()
            } else if *provider_id == fetch.gateway_id {
                fetch.gateway_id.clone()
            } else {
                format!("{}/{provider_id}", fetch.gateway_id)
            };
            let models = sorted_models(&type_id, config)?;
            merged.models.insert(type_id.clone(), models);
            insert_truthy(
                &mut merged.attachment,
                &fetch.attachment,
                provider_id,
                &type_id,
            );
            insert_truthy(
                &mut merged.temperature,
                &fetch.temperature,
                provider_id,
                &type_id,
            );
            insert_truthy(
                &mut merged.structured_output,
                &fetch.structured_output,
                provider_id,
                &type_id,
            );
            insert_truthy(
                &mut merged.reasoning,
                &fetch.reasoning,
                provider_id,
                &type_id,
            );
            merged.providers.insert(type_id, config.clone());
        }
    }
    Ok(merged)
}

fn sorted_models(provider: &str, config: &mut Value) -> Result<Value, MergeError> {
    let invalid = || MergeError::InvalidModels {
        provider: provider.to_owned(),
    };
    let models = config
        .get_mut("models")
        .and_then(Value::as_array_mut)
        .ok_or_else(invalid)?;
    let mut names = Vec::with_capacity(models.len());
    for model in models.iter() {
        names.push(model.as_str().ok_or_else(invalid)?.to_owned());
    }
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let sorted: Vec<Value> = names.into_iter().map(Value::String).collect();
    *models = sorted.clone();
    Ok(Value::Array(sorted))
}

fn insert_truthy(
    target: &mut Map<String, Value>,
    caps: &Option<Map<String, Value>>,
    provider_id: &str,
    type_id: &str,
) {
    let value = caps.as_ref().and_then(|caps| caps.get(provider_id));
    if let Some(value) = value.filter(|value| is_truthy(value)) {
        target.insert(type_id.to_owned(), value.clone());
    }
}

pub(crate) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
