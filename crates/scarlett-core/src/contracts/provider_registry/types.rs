use crate::contracts::js_json::{js_utf16_len, lone_surrogates_as_replacement, ordered_entries};
use serde_json::{Map, Value};
use std::borrow::Cow;

const HEAD: &str = "/**
 * THIS FILE IS AUTO-GENERATED - DO NOT EDIT
 * Generated from model gateway providers
 */

/**
 * Provider models mapping type
 * This is derived from the JSON data and provides type-safe access
 */
export type ProviderModelsMap = {
";

const TAIL: &str = r#"};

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
 * Full provider/model paths (e.g., "openai/gpt-4o", "anthropic/claude-3-5-sonnet-20241022")
 */
export type ModelRouterModelId =
  | {
      [P in Provider]: `${P}/${ProviderModelsMap[P][number]}`;
    }[Provider]
  | `agent_api/${ProviderModelsMap['openrouter'][number]}`
  | (string & {});

/**
 * Extract the model part from a ModelRouterModelId for a specific provider
 * Dynamically derived from ProviderModelsMap
 * Example: ModelForProvider<'openai'> = 'gpt-4o' | 'gpt-4-turbo' | ...
 */
export type ModelForProvider<P extends Provider> = ProviderModelsMap[P][number];
"#;

pub fn types_content(models: &Map<String, Value>) -> String {
    let out = render(ordered_entries(models).into_iter().map(|(provider, list)| {
        let models = list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        provider_line(provider, models, js_utf16_len)
    }));
    lone_surrogates_as_replacement(&out).into_owned()
}

pub fn generate_types_content(models: &[(String, Vec<String>)]) -> String {
    render(models.iter().map(|(provider, list)| {
        provider_line(provider, list.iter().map(String::as_str), |s| {
            s.encode_utf16().count()
        })
    }))
}

fn render(lines: impl Iterator<Item = String>) -> String {
    let lines = lines.collect::<Vec<_>>().join("\n");
    format!("{HEAD}{lines}\n{TAIL}")
}

fn provider_line<'a>(
    provider: &str,
    models: impl Iterator<Item = &'a str>,
    length: fn(&str) -> usize,
) -> String {
    let key: Cow<'_, str> = if is_identifier(provider) {
        Cow::Borrowed(provider)
    } else {
        Cow::Owned(format!("'{provider}'"))
    };
    let quoted: Vec<String> = models.map(|model| format!("'{model}'")).collect();
    let single = format!("  readonly {key}: readonly [{}];", quoted.join(", "));
    if length(&single) > 120 {
        let lines: Vec<String> = quoted.iter().map(|model| format!("    {model},")).collect();
        format!("  readonly {key}: readonly [\n{}\n  ];", lines.join("\n"))
    } else {
        single
    }
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' || first == '$' => {
            chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
        }
        _ => false,
    }
}
