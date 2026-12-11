//! Pure outputs of the provider registry refresh: the registry JSON, the
//! generated `.d.ts`, and per-provider capability files. The filesystem shell
//! lives in the parity crate; these functions only compute bytes.

use serde_json::{Map, Value, json};

const TYPES_HEADER: &str = "/**
 * THIS FILE IS AUTO-GENERATED - DO NOT EDIT
 * Generated from model gateway providers
 */

/**
 * Provider models mapping type
 * This is derived from the JSON data and provides type-safe access
 */
export type ProviderModelsMap = {
";

const TYPES_FOOTER: &str = "
};

/**
 * Union type of all registered provider IDs
 */
export type Provider = keyof ProviderModelsMap;

/**
 * Provider models mapping interface
 */
export interface ProviderModels {
  [key: string]: string[];
}

/**
 * OpenAI-compatible model ID type
 * Dynamically derived from ProviderModelsMap
 * Full provider/model paths (e.g., \"openai/gpt-4o\", \"anthropic/claude-3-5-sonnet-20241022\")
 */
export type ModelRouterModelId =
  | {
      [P in Provider]: `${P}/${ProviderModelsMap[P][number]}`;
    }[Provider]
  | `mastra/${ProviderModelsMap['openrouter'][number]}`
  | (string & {});

/**
 * Extract the model part from a ModelRouterModelId for a specific provider
 * Dynamically derived from ProviderModelsMap
 * Example: ModelForProvider<'openai'> = 'gpt-4o' | 'gpt-4-turbo' | ...
 */
export type ModelForProvider<P extends Provider> = ProviderModelsMap[P][number];
";

const SINGLE_LINE_LIMIT: usize = 120;
const CAPABILITY_KEYS: [&str; 4] = ["attachment", "temperature", "structuredOutput", "reasoning"];

/// Lowercase-free `encodeURIComponent` for a capability file stem, plus `.json`.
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

/// Render the `ProviderModelsMap` body. Each provider is one line unless that
/// line would exceed 120 UTF-16 units, in which case the models wrap one per line.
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

/// The generated `provider-types.generated.d.ts` for the given provider model lists.
pub fn generate_types_content(models: &[(String, Vec<String>)]) -> String {
    let mut out = String::with_capacity(TYPES_HEADER.len() + TYPES_FOOTER.len() + 256);
    out.push_str(TYPES_HEADER);
    out.push_str(&provider_model_lines(models));
    out.push_str(TYPES_FOOTER);
    out
}

/// `JSON.stringify(value, null, 2)` for the registry file. Keys keep insertion order.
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

/// One capability file per provider present in any of the four maps, as
/// `(file name, contents)`. Empty when no map has entries.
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
            include_str!("../provider_registry_golden/provider-types.generated.d.ts")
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
                "../provider_registry_golden/provider-registry.json"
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
                "../provider_registry_golden/capability-openai.json"
            ))
        );
        assert_eq!(
            moon,
            Some(include_str!(
                "../provider_registry_golden/capability-temperature.json"
            ))
        );
        assert_eq!(files.len(), 2);
    }
}
