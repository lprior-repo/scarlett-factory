//! Pure projection of the shipped GatewayManager catalog and AgentController reducer.
//!
//! Provider authentication and environment-variable selection are inputs: this module does not
//! inspect credentials, fetch gateways, or perform transport. Gateway order is retained; provider
//! keys follow JavaScript own-key order (integer-index keys first, then insertion order).

use std::collections::HashMap;

use serde_json::{Map, Value};

/// A provider as returned by one gateway, with auth already resolved for its first model.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(serde::Deserialize), serde(rename_all = "camelCase"))]
pub struct GatewayProvider {
    /// Provider identifier returned by the gateway.
    pub id: String,
    /// Model names in the provider's declared order.
    pub models: Vec<String>,
    /// Release dates keyed by model name. Missing dates are omitted from model objects.
    pub release_dates: HashMap<String, String>,
    /// Already-selected first API-key environment variable; empty values are omitted.
    pub api_key_env_var: Option<String>,
    /// Result of the gateway manager's one auth check for this provider.
    pub has_api_key: bool,
}

/// Ordered provider results from one gateway.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(serde::Deserialize), serde(rename_all = "camelCase"))]
pub struct GatewayProviders {
    /// Gateway identifier used in provider catalog keys.
    pub gateway_id: String,
    /// Providers in the gateway's source enumeration order.
    pub providers: Vec<GatewayProvider>,
}

/// A catalog model emitted by GatewayManager before use-count projection.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(serde::Deserialize), serde(rename_all = "camelCase"))]
pub struct GatewayModel {
    pub id: String,
    pub provider: String,
    pub model_name: String,
    pub release_date: Option<String>,
    pub has_api_key: bool,
    pub api_key_env_var: Option<String>,
}

/// Controller projection of a typed gateway model, including its assigned use count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerModel {
    pub id: String,
    pub provider: String,
    pub model_name: String,
    pub release_date: Option<String>,
    pub has_api_key: bool,
    pub api_key_env_var: Option<String>,
    pub use_count: Value,
}

/// Flattens ordered gateway provider catalogs. Duplicate catalog provider keys use the first
/// gateway's full provider configuration, matching GatewayManager.mergeProviders.
pub fn assemble_gateway_models(gateways: &[GatewayProviders]) -> Vec<GatewayModel> {
    let mut registry = HashMap::new();
    for gateway in gateways {
        let mut source_order: Vec<_> = gateway.providers.iter().enumerate().collect();
        source_order.sort_by_key(|(index, config)| js_object_key_order(&config.id, *index));
        for (_, config) in source_order {
            let key = provider_key(&gateway.gateway_id, &config.id);
            if !is_object_prototype_property(&key) {
                let ordinal = registry.len();
                registry.entry(key).or_insert((ordinal, config));
            }
        }
    }
    let mut providers: Vec<_> = registry.into_iter().collect();
    providers.sort_by_key(|(key, (ordinal, _))| js_object_key_order(key, *ordinal));

    providers
        .into_iter()
        .flat_map(|(provider, (_, config))| {
            let has_api_key =
                config.has_api_key && config.models.first().is_some_and(|name| !name.is_empty());
            let api_key_env_var = config
                .api_key_env_var
                .as_deref()
                .filter(|value| !value.is_empty());
            config.models.iter().map(move |model_name| GatewayModel {
                id: format!("{provider}/{model_name}"),
                provider: provider.clone(),
                model_name: model_name.clone(),
                release_date: config.release_dates.get(model_name).cloned(),
                has_api_key,
                api_key_env_var: api_key_env_var.map(str::to_owned),
            })
        })
        .collect()
}
/// Emits the gateway's JSON catalog shape. Optional release and environment fields stay absent
/// rather than becoming JSON null.
pub fn assemble_gateway_catalog(gateways: &[GatewayProviders]) -> Vec<Value> {
    assemble_gateway_models(gateways)
        .into_iter()
        .map(|model| {
            let mut value = Map::from_iter([
                ("id".to_owned(), Value::String(model.id)),
                ("provider".to_owned(), Value::String(model.provider)),
                ("modelName".to_owned(), Value::String(model.model_name)),
                ("hasApiKey".to_owned(), Value::Bool(model.has_api_key)),
            ]);
            if let Some(release_date) = model.release_date {
                value.insert("releaseDate".to_owned(), Value::String(release_date));
            }
            if let Some(api_key_env_var) = model.api_key_env_var {
                value.insert("apiKeyEnvVar".to_owned(), Value::String(api_key_env_var));
            }
            Value::Object(value)
        })
        .collect()
}

fn provider_key(gateway_id: &str, provider_id: &str) -> String {
    if gateway_id == "models.dev" || gateway_id == provider_id {
        provider_id.to_owned()
    } else {
        format!("{gateway_id}/{provider_id}")
    }
}
/// ECMAScript own-key enumeration puts array-index property names first, numerically.
fn js_object_key_order(key: &str, insertion_position: usize) -> (u8, u32, usize) {
    let canonical = key == "0"
        || key
            .as_bytes()
            .first()
            .is_some_and(|c| matches!(c, b'1'..=b'9'));
    let index = canonical
        .then(|| key.parse::<u32>().ok())
        .flatten()
        .filter(|index| *index != u32::MAX);
    match index {
        Some(index) => (0, index, insertion_position),
        None => (1, 0, insertion_position),
    }
}

/// `mergeProviders` uses `key in registry` on a plain object, so inherited keys are skipped.
fn is_object_prototype_property(key: &str) -> bool {
    matches!(
        key,
        "__proto__"
            | "constructor"
            | "toString"
            | "toLocaleString"
            | "valueOf"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
    )
}

/// Applies AgentController.listAvailableModels' invalid-entry filtering, last-payload-wins
/// deduplication (retaining first insertion position), and use-count assignment.
///
/// The typed input is the GatewayManager catalog contract: identifiers and required names are
/// strings, and optional release/auth-environment fields are already resolved. This avoids
/// inventing JavaScript coercion for values GatewayManager never emits.
pub fn project_controller_models(
    catalog: &[GatewayModel],
    use_counts: &Map<String, Value>,
) -> Vec<ControllerModel> {
    let (mut positions, mut ordered) = (HashMap::<&str, usize>::new(), Vec::new());
    for model in catalog.iter().filter(|model| {
        !model.id.is_empty() && !model.provider.is_empty() && !model.model_name.is_empty()
    }) {
        match positions.entry(&model.id) {
            std::collections::hash_map::Entry::Occupied(position) => {
                ordered[*position.get()] = model;
            }
            std::collections::hash_map::Entry::Vacant(position) => {
                position.insert(ordered.len());
                ordered.push(model);
            }
        }
    }
    ordered
        .into_iter()
        .map(|model| ControllerModel {
            id: model.id.clone(),
            provider: model.provider.clone(),
            model_name: model.model_name.clone(),
            release_date: model.release_date.clone(),
            has_api_key: model.has_api_key,
            api_key_env_var: model.api_key_env_var.clone(),
            use_count: use_counts
                .get(&model.id)
                .filter(|value| !value.is_null())
                .map_or_else(|| Value::from(0), Clone::clone),
        })
        .collect()
}

/// Emits the controller's model object while retaining omitted optional fields.
pub fn controller_model_value(model: &ControllerModel) -> Value {
    let mut value = Map::from_iter([
        ("id".to_owned(), Value::String(model.id.clone())),
        ("provider".to_owned(), Value::String(model.provider.clone())),
        (
            "modelName".to_owned(),
            Value::String(model.model_name.clone()),
        ),
        ("hasApiKey".to_owned(), Value::Bool(model.has_api_key)),
        ("useCount".to_owned(), model.use_count.clone()),
    ]);
    if let Some(release_date) = &model.release_date {
        value.insert(
            "releaseDate".to_owned(),
            Value::String(release_date.clone()),
        );
    }
    if let Some(api_key_env_var) = &model.api_key_env_var {
        value.insert(
            "apiKeyEnvVar".to_owned(),
            Value::String(api_key_env_var.clone()),
        );
    }
    Value::Object(value)
}

#[cfg(test)]
mod tests {
    use super::{
        GatewayModel, GatewayProvider, GatewayProviders, assemble_gateway_catalog,
        assemble_gateway_models, controller_model_value, project_controller_models,
    };
    use serde_json::{Map, Value, json};
    use std::collections::HashMap;

    #[test]
    fn model_catalog_matches_installed_gateway_and_controller() -> Result<(), serde_json::Error> {
        use serde::Deserialize;

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Receipt {
            gateways: Vec<GatewayProviders>,
            gateway_models: Vec<Value>,
            controller_input: Vec<GatewayModel>,
            use_counts: Map<String, Value>,
            controller_models: Vec<Value>,
        }

        let receipt: Receipt = serde_json::from_str(include_str!(
            "../parity/controller_catalog_projection_receipt.json"
        ))?;
        assert_eq!(
            assemble_gateway_catalog(&receipt.gateways),
            receipt.gateway_models
        );
        let models = project_controller_models(&receipt.controller_input, &receipt.use_counts);
        assert_eq!(
            models
                .iter()
                .map(controller_model_value)
                .collect::<Vec<_>>(),
            receipt.controller_models
        );
        Ok(())
    }

    #[test]
    fn gateway_merge_keeps_first_provider_config_and_omits_missing_fields() {
        let gateways = [
            GatewayProviders {
                gateway_id: "mastra".to_owned(),
                providers: vec![GatewayProvider {
                    id: "openai".to_owned(),
                    models: vec!["first".to_owned(), "second".to_owned()],
                    release_dates: HashMap::from([("first".to_owned(), "2025-01-01".to_owned())]),
                    api_key_env_var: Some("OPENAI_API_KEY".to_owned()),
                    has_api_key: true,
                }],
            },
            GatewayProviders {
                gateway_id: "models.dev".to_owned(),
                providers: vec![GatewayProvider {
                    id: "mastra/openai".to_owned(),
                    models: vec!["ignored".to_owned()],
                    release_dates: HashMap::new(),
                    api_key_env_var: Some(String::new()),
                    has_api_key: false,
                }],
            },
        ];
        let models = assemble_gateway_models(&gateways);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "mastra/openai/first");
        assert_eq!(models[0].release_date.as_deref(), Some("2025-01-01"));
        assert!(models[0].has_api_key);
        assert_eq!(models[1].id, "mastra/openai/second");
        let catalog = assemble_gateway_catalog(&gateways);
        assert_eq!(catalog[1].get("releaseDate"), None);
        assert_eq!(
            catalog[1].get("apiKeyEnvVar").and_then(Value::as_str),
            Some("OPENAI_API_KEY")
        );
    }

    #[test]
    fn empty_first_model_disables_provider_auth_for_every_catalog_model() {
        let gateways = [GatewayProviders {
            gateway_id: "models.dev".to_owned(),
            providers: vec![GatewayProvider {
                id: "p".to_owned(),
                models: vec![String::new(), "later".to_owned()],
                release_dates: HashMap::new(),
                api_key_env_var: None,
                has_api_key: true,
            }],
        }];
        let models = assemble_gateway_models(&gateways);
        assert_eq!(models.len(), 2);
        assert!(!models[0].has_api_key);
        assert!(!models[1].has_api_key);
    }

    #[test]
    fn provider_enumeration_orders_integer_keys_and_skips_inherited_object_keys() {
        let gateways = [
            GatewayProviders {
                gateway_id: "alpha".to_owned(),
                providers: vec![GatewayProvider {
                    id: "openai".to_owned(),
                    models: vec!["x".to_owned()],
                    release_dates: HashMap::new(),
                    api_key_env_var: None,
                    has_api_key: false,
                }],
            },
            GatewayProviders {
                gateway_id: "models.dev".to_owned(),
                providers: ["b", "2", "1", "a", "constructor"]
                    .into_iter()
                    .map(|id| GatewayProvider {
                        id: id.to_owned(),
                        models: vec!["m".to_owned()],
                        release_dates: HashMap::new(),
                        api_key_env_var: None,
                        has_api_key: false,
                    })
                    .collect(),
            },
        ];
        let models = assemble_gateway_models(&gateways);
        assert_eq!(
            models
                .iter()
                .map(|model| model.provider.as_str())
                .collect::<Vec<_>>(),
            ["1", "2", "alpha/openai", "b", "a"]
        );
    }

    #[test]
    fn controller_projection_filters_empty_fields_and_keeps_last_payload_position() {
        let catalog = [
            gateway_model("a", "p", "original", Some("old"), true),
            gateway_model("", "p", "invalid", None, false),
            gateway_model("b", "p", "two", None, false),
            gateway_model("a", "p", "replacement", None, false),
            gateway_model("c", "p", "", None, false),
        ];
        let use_counts =
            Map::from_iter([("a".to_owned(), json!(7)), ("b".to_owned(), Value::Null)]);
        let projected = project_controller_models(&catalog, &use_counts);
        assert_eq!(projected.len(), 2);
        assert_eq!(projected[0].model_name, "replacement");
        assert_eq!(projected[0].use_count, json!(7));
        assert_eq!(projected[0].release_date, None);
        assert_eq!(projected[1].id, "b");
        assert_eq!(projected[1].use_count, json!(0));
        assert_eq!(
            controller_model_value(&projected[1]),
            json!({
                "id": "b",
                "provider": "p",
                "modelName": "two",
                "hasApiKey": false,
                "useCount": 0
            })
        );
    }

    fn gateway_model(
        id: &str,
        provider: &str,
        model_name: &str,
        release_date: Option<&str>,
        has_api_key: bool,
    ) -> GatewayModel {
        GatewayModel {
            id: id.to_owned(),
            provider: provider.to_owned(),
            model_name: model_name.to_owned(),
            release_date: release_date.map(str::to_owned),
            has_api_key,
            api_key_env_var: None,
        }
    }
}
