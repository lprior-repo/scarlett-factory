use serde_json::{Map, Value, json};

const TYPES_HEADER: &str = "/**
 * THIS FILE IS AUTO-GENERATED - DO NOT EDIT
 * Generated from model gateway providers
 */

export type ProviderModelsMap = {
";

const TYPES_FOOTER: &str = "
};

export type Provider = keyof ProviderModelsMap;

export interface ProviderModels {
  [key: string]: string[];
}

export type ModelRouterModelId =
  | {
      [P in Provider]: `${P}/${ProviderModelsMap[P][number]}`;
    }[Provider]
  | `mastra/${ProviderModelsMap['openrouter'][number]}`
  | (string & {});

export type ModelForProvider<P extends Provider> = ProviderModelsMap[P][number];
";

const SINGLE_LINE_LIMIT: usize = 120;
const CAPABILITY_KEYS: [&str; 4] = ["attachment", "temperature", "structuredOutput", "reasoning"];

pub fn capability_file_name(provider: &str) -> String {
    let mut name = String::with_capacity(provider.len() + 5);
    for byte in provider.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => name.push(char::from(byte)),
            _ => {
                name.push('%');
                name.push(hex_digit(byte >> 4));
                name.push(hex_digit(byte & 0x0f));
            }
        }
    }
    name.push_str(".json");
    name
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        _ => char::from(b'A' + nibble - 10),
    }
}

fn is_plain_identifier(provider: &str) -> bool {
    let mut chars = provider.chars();
    let starts_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$');
    starts_ok && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn provider_model_lines(models: &[(String, Vec<String>)]) -> String {
    models
        .iter()
        .map(|(provider, list)| {
            let key = if is_plain_identifier(provider) {
                provider.clone()
            } else {
                format!("'{provider}'")
            };
            let quoted: Vec<String> = list.iter().map(|model| format!("'{model}'")).collect();
            let single = format!("  readonly {key}: readonly [{}];", quoted.join(", "));
            if utf16_len(&single) <= SINGLE_LINE_LIMIT {
                return single;
            }
            let wrapped: Vec<String> = quoted.iter().map(|model| format!("    {model},")).collect();
            format!("  readonly {key}: readonly [\n{}\n  ];", wrapped.join("\n"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn generate_types_content(models: &[(String, Vec<String>)]) -> String {
    let mut out = String::with_capacity(TYPES_HEADER.len() + TYPES_FOOTER.len() + 256);
    out.push_str(TYPES_HEADER);
    out.push_str(&provider_model_lines(models));
    out.push_str(TYPES_FOOTER);
    out
}

pub fn registry_json(
    providers: &Map<String, Value>,
    models: Option<&Map<String, Value>>,
) -> Result<String, serde_json::Error> {
    let mut root = Map::new();
    root.insert("providers".to_owned(), Value::Object(providers.clone()));
    if let Some(models) = models {
        root.insert("models".to_owned(), Value::Object(models.clone()));
    }
    root.insert("version".to_owned(), json!("1.0.0"));
    serde_json::to_string_pretty(&Value::Object(root))
}

pub fn capability_files(
    attachment: &Map<String, Value>,
    temperature: &Map<String, Value>,
    structured_output: &Map<String, Value>,
    reasoning: &Map<String, Value>,
) -> Result<Vec<(String, String)>, serde_json::Error> {
    let maps: [&Map<String, Value>; 4] = [attachment, temperature, structured_output, reasoning];
    let mut providers: Vec<&str> = Vec::new();
    for map in maps {
        for provider in map.keys() {
            if !providers.contains(&provider.as_str()) {
                providers.push(provider);
            }
        }
    }
    providers
        .into_iter()
        .map(|provider| {
            let mut data = Map::new();
            for (key, map) in CAPABILITY_KEYS.iter().zip(maps) {
                if let Some(value) = map.get(provider) {
                    data.insert((*key).to_owned(), value.clone());
                }
            }
            Ok((
                capability_file_name(provider),
                serde_json::to_string_pretty(&Value::Object(data))?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_file_name_percent_encodes_like_encode_uri_component() {
        assert_eq!(capability_file_name("openai"), "openai.json");
        assert_eq!(capability_file_name("moonshotai/x"), "moonshotai%2Fx.json");
        assert_eq!(capability_file_name("a b~(c)!*'"), "a%20b~(c)!*'.json");
    }

    #[test]
    fn types_content_matches_original_generator_bytes() {
        let models = vec![
            (
                "openai".to_owned(),
                vec!["gpt-4o".to_owned(), "gpt-4o-mini".to_owned()],
            ),
            ("my-provider".to_owned(), vec!["a".to_owned()]),
            (
                "moonshotai/x".to_owned(),
                vec!["m1".to_owned(), "m2".to_owned()],
            ),
            (
                "long-provider".to_owned(),
                (0..12).map(|i| format!("model-number-{i}")).collect(),
            ),
        ];
        assert_eq!(
            generate_types_content(&models),
            include_str!("provider_registry_golden/provider-types.generated.d.ts")
        );
    }

    fn oracle_providers() -> Map<String, Value> {
        json!({
            "openai": {"name": "OpenAI", "models": ["gpt-4o", "gpt-4o-mini"], "gateway": "models.dev", "url": "https://api.openai.com/v1"},
            "my-provider": {"name": "Mine", "models": ["a"], "gateway": "netlify"},
            "moonshotai/x": {"name": "X", "models": ["m1", "m2"], "gateway": "models.dev"},
            "long-provider": {"name": "Long", "models": (0..12).map(|i| format!("model-number-{i}")).collect::<Vec<_>>(), "gateway": "models.dev"}
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    fn oracle_models() -> Map<String, Value> {
        json!({
            "openai": ["gpt-4o", "gpt-4o-mini"],
            "my-provider": ["a"],
            "moonshotai/x": ["m1", "m2"],
            "long-provider": (0..12).map(|i| format!("model-number-{i}")).collect::<Vec<_>>()
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    #[test]
    fn registry_json_matches_original_writer_bytes() {
        let rendered = registry_json(&oracle_providers(), Some(&oracle_models()));
        assert_eq!(
            rendered.ok().as_deref(),
            Some(include_str!(
                "provider_registry_golden/provider-registry.json"
            ))
        );
    }

    #[test]
    fn capability_files_match_original_writer_bytes() {
        let att = json!({"openai": ["gpt-4o"]})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let temp = json!({"moonshotai/x": ["m1"]})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let so = Map::new();
        let rsn = json!({"openai": {"gpt-4o": [{"id": "low"}, {"id": "high"}]}})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let files = capability_files(&att, &temp, &so, &rsn).unwrap_or_default();
        let openai = files
            .iter()
            .find(|(name, _)| name == "openai.json")
            .map(|(_, c)| c.as_str());
        let moon = files
            .iter()
            .find(|(name, _)| name == "moonshotai%2Fx.json")
            .map(|(_, c)| c.as_str());
        assert_eq!(
            openai,
            Some(include_str!(
                "provider_registry_golden/capability-openai.json"
            ))
        );
        assert_eq!(
            moon,
            Some(include_str!(
                "provider_registry_golden/capability-temperature.json"
            ))
        );
        assert_eq!(files.len(), 2);
mod api_key_env;
pub mod js;
pub mod mastra;
mod model_fields;
pub mod models_dev;
pub mod netlify;
pub mod reasoning;
mod registry_output;
pub mod render;
pub mod types;

pub use registry_output::{
    capability_file_name, capability_files, generate_types_content, registry_json,
};

use crate::js_json::sort_js_strings;
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransformError(pub &'static str);

impl std::fmt::Display for TransformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for TransformError {}

#[derive(Default)]
pub struct Capabilities {
    pub attachment: Map<String, Value>,
    pub temperature: Map<String, Value>,
    pub structured_output: Map<String, Value>,
    pub reasoning: Map<String, Value>,
}

pub struct Gateway {
    pub id: &'static str,
    pub providers: Vec<(String, Map<String, Value>)>,
    pub capabilities: Capabilities,
}

#[derive(Default)]
pub struct Registry {
    pub providers: Map<String, Value>,
    pub models: Map<String, Value>,
    pub capabilities: Capabilities,
}

pub fn merge(gateways: Vec<Gateway>) -> Registry {
    let mut registry = Registry::default();
    for gateway in gateways {
        for (provider_id, mut config) in gateway.providers {
            let type_id = if gateway.id == "models.dev" {
                provider_id.clone()
            } else if provider_id == gateway.id {
                gateway.id.to_owned()
            } else {
                format!("{}/{provider_id}", gateway.id)
            };
            let mut models = models_of(&config);
            sort_js_strings(&mut models);
            let sorted = Value::Array(models.iter().cloned().map(Value::String).collect());
            config.insert("models".to_owned(), sorted.clone());
            registry.models.insert(type_id.clone(), sorted);
            registry
                .providers
                .insert(type_id.clone(), Value::Object(config));
            let source = &gateway.capabilities;
            copy_capability(
                &source.attachment,
                &provider_id,
                &type_id,
                &mut registry.capabilities.attachment,
            );
            copy_capability(
                &source.temperature,
                &provider_id,
                &type_id,
                &mut registry.capabilities.temperature,
            );
            copy_capability(
                &source.structured_output,
                &provider_id,
                &type_id,
                &mut registry.capabilities.structured_output,
            );
            copy_capability(
                &source.reasoning,
                &provider_id,
                &type_id,
                &mut registry.capabilities.reasoning,
            );
        }
    }
    registry
}

pub fn refresh(models_dev: &Value, netlify: &Value) -> Result<Registry, TransformError> {
    let models_dev = models_dev::fetch_providers(models_dev)?;
    let netlify = netlify::fetch_providers(netlify)?;
    Ok(merge(vec![models_dev, netlify]))
}

fn models_of(config: &Map<String, Value>) -> Vec<String> {
    match config.get("models") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn copy_capability(
    source: &Map<String, Value>,
    from: &str,
    to: &str,
    target: &mut Map<String, Value>,
) {
    if let Some(value) = source.get(from) {
        target.insert(to.to_owned(), value.clone());
    }
}
