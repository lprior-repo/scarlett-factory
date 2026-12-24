use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use rig_core::catalog::ModelSpec;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::agents::model_catalog::{CatalogError, resolve_rig_model_spec};

const ENABLED_GATEWAYS: [&str; 2] = ["models.dev", "netlify"];

const BEDROCK_REGION_PREFIXES: [&str; 8] = [
    "global.", "us-gov.", "us.", "eu.", "apac.", "jp.", "au.", "in.",
];

const BEDROCK_VENDORS: [&str; 9] = [
    "anthropic",
    "xai",
    "meta",
    "amazon",
    "cohere",
    "mistral",
    "ai21",
    "deepseek",
    "openai",
];

const BEDROCK_VENDOR_BY_PREFIX: [(&str, &str); 11] = [
    ("claude", "anthropic"),
    ("grok", "xai"),
    ("llama", "meta"),
    ("nova", "amazon"),
    ("titan", "amazon"),
    ("command", "cohere"),
    ("mistral", "mistral"),
    ("mixtral", "mistral"),
    ("pixtral", "mistral"),
    ("jamba", "ai21"),
    ("deepseek", "deepseek"),
];

#[derive(Deserialize)]
struct RegistryFile {
    providers: HashMap<String, RegistryProvider>,
}

#[derive(Deserialize)]
struct RegistryProvider {
    gateway: Option<String>,
    #[serde(default)]
    models: Vec<String>,
}

type CapabilityCache = Mutex<HashMap<String, Option<Arc<Map<String, Value>>>>>;

#[derive(Debug)]
pub struct ReasoningCatalog {
    capabilities_dir: PathBuf,
    listed: HashMap<String, HashSet<String>>,
    capabilities: CapabilityCache,
}

impl ReasoningCatalog {
    pub fn load(dist_dir: &Path) -> Result<Self, CatalogError> {
        let generation = crate::provider_registry_sync::write::resolve_generation(dist_dir)
            .map_err(|error| CatalogError(format!("{}: {error}", dist_dir.display())))?;
        let path = generation.join("provider-registry.json");
        let text = fs::read_to_string(&path)
            .map_err(|error| CatalogError(format!("{}: {error}", path.display())))?;
        let registry: RegistryFile = serde_json::from_str(&text)
            .map_err(|error| CatalogError(format!("{}: {error}", path.display())))?;
        let listed = registry
            .providers
            .into_iter()
            .filter(|(_, provider)| {
                provider
                    .gateway
                    .as_deref()
                    .is_some_and(|gateway| ENABLED_GATEWAYS.contains(&gateway))
            })
            .map(|(id, provider)| (id, provider.models.into_iter().collect()))
            .collect();
        Ok(Self {
            capabilities_dir: generation.join("capabilities"),
            listed,
            capabilities: Mutex::new(HashMap::new()),
        })
    }

    pub fn reasoning_options(&self, model_router_id: &str) -> Option<Value> {
        let (provider, model_id) = parse_model_string(model_router_id)?;
        let provider = if provider == "amazon-bedrock" {
            "aws-bedrock"
        } else {
            provider
        };
        let local = if provider == "aws-bedrock" {
            self.bedrock_options(model_id)
        } else {
            let mut sources = vec![(provider.to_owned(), model_id.to_owned())];
            if let Some((nested_provider, nested_model)) = split_nested_model(model_id) {
                sources.push((
                    format!("{provider}/{nested_provider}"),
                    nested_model.to_owned(),
                ));
                sources.push((nested_provider.to_owned(), nested_model.to_owned()));
            }
            self.first_answer(&sources)
        };
        local.or_else(|| resolve_rig_model_spec(model_router_id).map(reasoning_options_from_spec))
    }

    fn bedrock_options(&self, model_id: &str) -> Option<Value> {
        let without_region = strip_bedrock_region(model_id);
        let (vendor, short_id) = resolve_bedrock_vendor_model(without_region);
        let mut sources = vec![
            ("aws-bedrock".to_owned(), model_id.to_owned()),
            ("aws-bedrock".to_owned(), short_id.to_owned()),
        ];
        if let Some(vendor) = vendor {
            sources.push((vendor.to_owned(), short_id.to_owned()));
        }
        self.first_answer(&sources)
    }

    fn first_answer(&self, sources: &[(String, String)]) -> Option<Value> {
        sources
            .iter()
            .find_map(|(provider, model)| self.answer(provider, model))
    }

    fn answer(&self, provider: &str, model_id: &str) -> Option<Value> {
        let reasoning = self.reasoning_for(provider)?;
        let listed = self
            .listed
            .get(provider)
            .is_some_and(|models| models.contains(model_id));
        match reasoning.get(model_id) {
            Some(options) if !options.is_null() => Some(options.clone()),
            Some(_) => Some(json!([])),
            None if listed => Some(json!([])),
            None => None,
        }
    }

    fn reasoning_for(&self, provider: &str) -> Option<Arc<Map<String, Value>>> {
        let mut cache = self
            .capabilities
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = cache.get(provider) {
            return entry.clone();
        }
        let file = self
            .capabilities_dir
            .join(format!("{}.json", encode_uri_component(provider)));
        let entry = read_reasoning(&file).map(Arc::new);
        cache.insert(provider.to_owned(), entry.clone());
        entry
    }
}

/// Convert a `rig_core::catalog::ModelSpec`'s `ReasoningSupport` into Scarlett's
/// `reasoningOptions` JSON array shape (`effort`, `budget_tokens`, `toggle`).
pub fn reasoning_options_from_spec(spec: &ModelSpec) -> Value {
    let mut options = Vec::new();
    if let Some(levels) = spec.reasoning.levels()
        && !levels.is_empty()
    {
        let values: Vec<&'static str> = levels.iter().map(|level| level.as_str()).collect();
        options.push(json!({
            "type": "effort",
            "values": values,
        }));
    }
    if let Some(budget) = spec.reasoning.budget() {
        let mut entry = Map::new();
        entry.insert("type".to_owned(), json!("budget_tokens"));
        entry.insert("min".to_owned(), json!(*budget.start()));
        if *budget.end() < u32::MAX {
            entry.insert("max".to_owned(), json!(*budget.end()));
        }
        options.push(Value::Object(entry));
    }
    if spec.reasoning.can_disable() == Some(true) {
        options.push(json!({ "type": "toggle" }));
    }
    Value::Array(options)
}

fn read_reasoning(file: &Path) -> Option<Map<String, Value>> {
    let text = fs::read_to_string(file).ok()?;
    match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(mut root) => match root.remove("reasoning") {
            Some(Value::Object(reasoning)) => Some(reasoning),
            _ => None,
        },
        _ => None,
    }
}

fn parse_model_string(model: &str) -> Option<(&str, &str)> {
    let (provider, model_id) = model.split_once('/')?;
    (!provider.is_empty() && !model_id.is_empty()).then_some((provider, model_id))
}

fn split_nested_model(model_id: &str) -> Option<(&str, &str)> {
    let (provider, nested) = model_id.split_once('/')?;
    (!provider.is_empty() && !nested.is_empty()).then_some((provider, nested))
}

fn strip_bedrock_region(model_id: &str) -> &str {
    BEDROCK_REGION_PREFIXES
        .iter()
        .find_map(|prefix| model_id.strip_prefix(prefix))
        .unwrap_or(model_id)
}

fn resolve_bedrock_vendor_model(model_id: &str) -> (Option<&'static str>, &str) {
    if !model_id.starts_with("openai.gpt-oss-")
        && let Some((segment, short_id)) = model_id.split_once('.')
        && !short_id.is_empty()
        && let Some(vendor) = BEDROCK_VENDORS.iter().find(|vendor| **vendor == segment)
    {
        return (Some(vendor), short_id);
    }
    let vendor = BEDROCK_VENDOR_BY_PREFIX
        .iter()
        .find(|(prefix, _)| model_id.starts_with(prefix))
        .map(|(_, vendor)| *vendor);
    (vendor, model_id)
}

fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::path::PathBuf;

    use serde_json::json;

    use super::{ReasoningCatalog, encode_uri_component, resolve_bedrock_vendor_model};

    type TestResult = Result<(), Box<dyn Error>>;

    struct Dist(PathBuf);

    impl Dist {
        fn new(
            name: &str,
            registry: &str,
            capabilities: &[(&str, &str)],
        ) -> Result<Self, Box<dyn Error>> {
            let root =
                std::env::temp_dir().join(format!("model-reasoning-{name}-{}", std::process::id()));
            std::fs::create_dir_all(root.join("capabilities"))?;
            std::fs::write(root.join("provider-registry.json"), registry)?;
            for (file, body) in capabilities {
                std::fs::write(root.join("capabilities").join(file), body)?;
            }
            Ok(Self(root))
        }
    }

    impl Drop for Dist {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn registry() -> &'static str {
        r#"{
            "version": "test",
            "providers": {
                "openai": {"gateway": "models.dev", "models": ["gpt-5", "gpt-4o"]},
                "openrouter": {"gateway": "netlify", "models": ["openai/gpt-5.6", "anthropic/claude-x"]},
                "openrouter/openai": {"gateway": "models.dev", "models": ["gpt-5.6"]},
                "hidden": {"gateway": "scarlett", "models": ["listed-only"]},
                "aws-bedrock": {"gateway": "models.dev", "models": ["anthropic.claude-sonnet-5"]}
            }
        }"#
    }

    fn capabilities() -> Vec<(&'static str, &'static str)> {
        vec![
            (
                "openai.json",
                r#"{"reasoning": {"gpt-5": [{"type": "effort", "values": ["low", "high"]}], "gpt-4o": null}}"#,
            ),
            (
                "openrouter%2Fopenai.json",
                r#"{"reasoning": {"gpt-5.6": [{"type": "toggle"}]}}"#,
            ),
            (
                "aws-bedrock.json",
                r#"{"reasoning": {"claude-sonnet-5": [{"type": "budget_tokens", "min": 1024}]}}"#,
            ),
            (
                "anthropic.json",
                r#"{"reasoning": {"claude-sonnet-5": []}}"#,
            ),
            (
                "hidden.json",
                r#"{"reasoning": {"listed-only": [{"type": "toggle"}]}}"#,
            ),
        ]
    }

    fn catalog(name: &str) -> Result<(Dist, ReasoningCatalog), Box<dyn Error>> {
        let dist = Dist::new(name, registry(), &capabilities())?;
        let catalog = ReasoningCatalog::load(&dist.0).map_err(|error| error.0)?;
        Ok((dist, catalog))
    }

    #[test]
    fn direct_provider_answers_with_published_controls() -> TestResult {
        let (_dist, catalog) = catalog("direct")?;
        assert_eq!(
            catalog.reasoning_options("openai/gpt-5"),
            Some(json!([{"type": "effort", "values": ["low", "high"]}]))
        );
        Ok(())
    }

    #[test]
    fn listed_model_without_controls_answers_empty() -> TestResult {
        let (_dist, catalog) = catalog("empty")?;
        assert_eq!(catalog.reasoning_options("openai/gpt-4o"), Some(json!([])));
        Ok(())
    }

    #[test]
    fn unknown_model_has_no_answer() -> TestResult {
        let (_dist, catalog) = catalog("unknown")?;
        assert_eq!(catalog.reasoning_options("openai/no-such"), None);
        assert_eq!(catalog.reasoning_options("unqualified"), None);
        Ok(())
    }

    #[test]
    fn gateway_provider_is_read_from_encoded_capability_file() -> TestResult {
        let (_dist, catalog) = catalog("gateway")?;
        assert_eq!(
            catalog.reasoning_options("openrouter/openai/gpt-5.6"),
            Some(json!([{"type": "toggle"}]))
        );
        Ok(())
    }

    #[test]
    fn capabilities_are_not_gateway_filtered() -> TestResult {
        let (_dist, catalog) = catalog("gated")?;
        assert_eq!(
            catalog.reasoning_options("hidden/listed-only"),
            Some(json!([{"type": "toggle"}]))
        );
        Ok(())
    }

    #[test]
    fn bedrock_region_prefix_resolves_to_the_vendor_source() -> TestResult {
        let (_dist, catalog) = catalog("bedrock")?;
        assert_eq!(
            catalog.reasoning_options("amazon-bedrock/us.anthropic.claude-sonnet-5"),
            Some(json!([{"type": "budget_tokens", "min": 1024}]))
        );
        Ok(())
    }

    #[test]
    fn bedrock_vendor_is_inferred_from_short_id() {
        assert_eq!(
            resolve_bedrock_vendor_model("claude-sonnet-5"),
            (Some("anthropic"), "claude-sonnet-5")
        );
        assert_eq!(
            resolve_bedrock_vendor_model("openai.gpt-oss-120b"),
            (None, "openai.gpt-oss-120b")
        );
    }

    #[test]
    fn capability_encoding_matches_encode_uri_component() {
        assert_eq!(
            encode_uri_component("openrouter/openai"),
            "openrouter%2Fopenai"
        );
        assert_eq!(encode_uri_component("a b~c"), "a%20b~c");
    }

    #[test]
    fn rig_catalog_fallback_resolves_effort_and_toggle_for_missing_dist_models() -> TestResult {
        let (_dist, catalog) = catalog("rig-fallback-openai")?;
        let expected = json!([
            {"type": "effort", "values": ["low", "medium", "high", "xhigh"]},
            {"type": "toggle"}
        ]);
        assert_eq!(
            catalog.reasoning_options("openai/gpt-5.4"),
            Some(expected.clone())
        );
        assert_eq!(
            catalog.reasoning_options("openai/gpt-5.4:fast"),
            Some(expected)
        );
        Ok(())
    }

    #[test]
    fn rig_catalog_fallback_resolves_budget_tokens_and_bedrock_aliases() -> TestResult {
        let (_dist, catalog) = catalog("rig-fallback-anthropic")?;
        assert_eq!(
            catalog.reasoning_options("anthropic/claude-haiku-4-5"),
            Some(json!([
                {"type": "budget_tokens", "min": 1024, "max": 64000},
                {"type": "toggle"}
            ]))
        );
        assert_eq!(
            catalog.reasoning_options("amazon-bedrock/us.anthropic.claude-opus-4-6-v1"),
            Some(json!([
                {"type": "effort", "values": ["low", "medium", "high", "max"]},
                {"type": "budget_tokens", "min": 1024, "max": 128000},
                {"type": "toggle"}
            ]))
        );
        Ok(())
    }

    #[test]
    fn rig_catalog_fallback_returns_empty_for_non_reasoning_models() -> TestResult {
        let (_dist, catalog) = catalog("rig-fallback-non-reasoning")?;
        assert_eq!(catalog.reasoning_options("openai/gpt-4.1"), Some(json!([])));
        Ok(())
    }
}
