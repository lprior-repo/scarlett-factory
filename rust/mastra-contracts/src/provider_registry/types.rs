//! `provider-types.generated.d.ts` (registry-generator-DZqo-E_s.js:124-180, `generateTypesContent`). Model and provider
//! names are inserted verbatim: the original does not escape quotes or backslashes in them.

use crate::js_json::{CodePoint, JsStr, ordered_entries};
use serde_json::{Map, Value};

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
  | `mastra/${ProviderModelsMap['openrouter'][number]}`
  | (string & {});

/**
 * Extract the model part from a ModelRouterModelId for a specific provider
 * Dynamically derived from ProviderModelsMap
 * Example: ModelForProvider<'openai'> = 'gpt-4o' | 'gpt-4-turbo' | ...
 */
export type ModelForProvider<P extends Provider> = ProviderModelsMap[P][number];
"#;

/// `models` is the registry's `providerId -> sorted model IDs` map, in the order `Object.entries` yields it.
pub fn types_content(models: &Map<String, Value>) -> String {
    let lines: Vec<String> = ordered_entries(models)
        .into_iter()
        .map(|(provider, list)| provider_line(provider, list))
        .collect();
    let mut out = String::with_capacity(HEAD.len() + TAIL.len() + lines.len() * 64);
    out.push_str(HEAD);
    out.push_str(&lines.join("\n"));
    out.push('\n');
    out.push_str(TAIL);
    JsStr::new(&out).to_utf8_lossy().into_owned()
}

/// One `readonly <provider>: readonly [...]` member. A list over 120 UTF-16 units is printed one model per line.
fn provider_line(provider: &str, list: &Value) -> String {
    let models: Vec<&str> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let key = if is_identifier(provider) {
        provider.to_owned()
    } else {
        format!("'{provider}'")
    };
    let quoted: Vec<String> = models.iter().map(|model| format!("'{model}'")).collect();
    let single = format!("  readonly {key}: readonly [{}];", quoted.join(", "));
    if JsStr::new(&single).utf16_len() > 120 {
        let lines: Vec<String> = quoted.iter().map(|model| format!("    {model},")).collect();
        format!("  readonly {key}: readonly [\n{}\n  ];", lines.join("\n"))
    } else {
        single
    }
}

/// `/^[a-zA-Z_$][a-zA-Z0-9_$]*$/`.
fn is_identifier(name: &str) -> bool {
    let mut points = JsStr::new(name).code_points();
    match points.next() {
        Some(CodePoint::Scalar(first)) if first.is_ascii_alphabetic() || first == '_' || first == '$' => {
            points.all(|point| {
                matches!(point, CodePoint::Scalar(ch) if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
            })
        }
        _ => false,
    }
}
