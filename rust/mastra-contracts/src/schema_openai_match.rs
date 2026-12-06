//! Pure OpenAI model matching and JSON-schema equivalence helpers.
//!
//! Pinned source: `packages/schema-compat/src/provider-compats/openai.ts`,
//! `unorderedArraysEqual` (lines 35–49), `jsonValuesEqual` (51–72),
//! `schemaValuesEqual` (74–103), and `isOpenAICompatibleModel` (105–121).
//! The source helpers consume JavaScript unknown values/schema keyword data;
//! this port receives parsed JSON values while `Option` metadata preserves an
//! absent model field separately from an explicitly present JSON `null` value.

use serde_json::Value;

/// Reports whether optional model metadata identifies an OpenAI-compatible model.
///
/// `None` represents an absent metadata field; explicit JSON null is not a
/// string and can be passed as `None` after the metadata boundary treats it as
/// nullish, matching the source's `?? ''` behavior.
pub fn is_openai_compatible_model(provider: Option<&str>, model_id: Option<&str>) -> bool {
    let provider = provider.unwrap_or_default();
    let model_id = model_id.unwrap_or_default();
    if provider.contains("openai") || model_id.contains("openai") {
        return true;
    }
    matches!(
        provider,
        "azure.chat" | "azure.responses" | "azure.completion"
    ) && has_openai_model_token(model_id)
        && !has_excluded_model_token(model_id)
}

fn has_openai_model_token(model_id: &str) -> bool {
    has_token(model_id, |tail| {
        ["chatgpt", "gpt"]
            .iter()
            .any(|token| token_has_suffix(tail, token, true))
            || (tail.len() >= 2
                && tail
                    .as_bytes()
                    .first()
                    .is_some_and(|byte| byte.eq_ignore_ascii_case(&b'o'))
                && tail
                    .as_bytes()
                    .get(1)
                    .is_some_and(|byte| (b'1'..=b'9').contains(byte))
                && tail
                    .as_bytes()
                    .get(2)
                    .is_none_or(|byte| matches!(byte, b'-' | b'_' | b'.' | b':')))
    })
}

fn has_excluded_model_token(model_id: &str) -> bool {
    [
        "claude",
        "deepseek",
        "meta",
        "llama",
        "codellama",
        "mistral",
        "ministral",
        "mixtral",
        "codestral",
        "phi",
        "grok",
        "cohere",
    ]
    .iter()
    .any(|token| has_token(model_id, |tail| token_has_suffix(tail, token, true)))
}

fn has_token(model_id: &str, matches_tail: impl Fn(&str) -> bool) -> bool {
    model_id
        .char_indices()
        .filter(|(index, _)| {
            *index == 0
                || model_id
                    .as_bytes()
                    .get(index.saturating_sub(1))
                    .copied()
                    .is_some_and(is_token_separator)
        })
        .any(|(index, _)| model_id.get(index..).is_some_and(&matches_tail))
}

fn token_has_suffix(tail: &str, token: &str, digits_allowed: bool) -> bool {
    tail.get(..token.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(token))
        && token_suffix_allowed(tail.as_bytes().get(token.len()).copied(), digits_allowed)
}

fn token_suffix_allowed(next: Option<u8>, digits_allowed: bool) -> bool {
    next.is_none_or(is_token_separator)
        || (digits_allowed && next.is_some_and(|byte| byte.is_ascii_digit()))
}

fn is_token_separator(byte: u8) -> bool {
    matches!(byte, b'-' | b'_' | b'.' | b'/' | b':')
}

/// Compares JSON values using the OpenAI helper's strict recursive value equality.
/// Object key order is ignored, while array order is preserved.
pub fn json_values_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Number(left), Value::Number(right)) => match (left.as_f64(), right.as_f64()) {
            (Some(left), Some(right)) => left.to_bits() == right.to_bits(),
            _ => left == right,
        },
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| json_values_equal(left, right))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right
                        .get(key)
                        .is_some_and(|right_value| json_values_equal(value, right_value))
                })
        }
        _ => false,
    }
}

/// Compares schema values with the keyword-specific order rules used by OpenAI.
///
/// `const`, `default`, `example`, and `examples` use strict JSON-value equality.
/// `required`, `type`, `enum`, `allOf`, `anyOf`, and `oneOf` are unordered sets
/// with duplicate-sensitive matching; other arrays preserve order.
pub fn schema_values_equal(left: &Value, right: &Value, keyword: Option<&str>) -> bool {
    if matches!(keyword, Some("const" | "default" | "example" | "examples")) {
        return json_values_equal(left, right);
    }
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Number(left), Value::Number(right)) => match (left.as_f64(), right.as_f64()) {
            (Some(left), Some(right)) => left.to_bits() == right.to_bits(),
            _ => left == right,
        },
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Array(left), Value::Array(right)) => {
            if is_unordered_keyword(keyword) {
                unordered_values_equal(left, right, keyword)
            } else {
                left.len() == right.len()
                    && left
                        .iter()
                        .zip(right)
                        .all(|(left, right)| schema_values_equal(left, right, None))
            }
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right.get(key).is_some_and(|right_value| {
                        schema_values_equal(value, right_value, Some(key))
                    })
                })
        }
        _ => false,
    }
}

fn is_unordered_keyword(keyword: Option<&str>) -> bool {
    matches!(
        keyword,
        Some("required" | "type" | "enum" | "allOf" | "anyOf" | "oneOf")
    )
}

fn unordered_values_equal(left: &[Value], right: &[Value], keyword: Option<&str>) -> bool {
    left.len() == right.len()
        && left.iter().all(|left_item| {
            left.iter()
                .filter(|item| item_values_equal(left_item, item, keyword))
                .count()
                == right
                    .iter()
                    .filter(|item| item_values_equal(left_item, item, keyword))
                    .count()
        })
}

fn item_values_equal(left: &Value, right: &Value, keyword: Option<&str>) -> bool {
    match keyword {
        Some("required" | "type") => json_values_equal(left, right),
        Some("enum") => json_values_equal(left, right),
        Some("allOf" | "anyOf" | "oneOf") => schema_values_equal(left, right, None),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{is_openai_compatible_model, json_values_equal, schema_values_equal};

    #[test]
    fn model_matching_rejects_non_token_prefixes_and_other_families() {
        assert!(!is_openai_compatible_model(
            Some("azure.chat"),
            Some("mygpt-4")
        ));
        assert!(!is_openai_compatible_model(
            Some("azure.chat"),
            Some("production")
        ));
        assert!(!is_openai_compatible_model(
            Some("azure.chat"),
            Some("claude-o3-test")
        ));
        assert!(is_openai_compatible_model(
            Some("azure.chat"),
            Some("team_GPT5")
        ));
        assert!(is_openai_compatible_model(
            Some("azure.responses"),
            Some("o3-mini")
        ));
        assert!(is_openai_compatible_model(Some("my-openai-provider"), None));
    }

    #[test]
    fn schema_keywords_sort_only_the_supported_unordered_arrays() {
        assert!(schema_values_equal(
            &json!(["a", "b"]),
            &json!(["b", "a"]),
            Some("required")
        ));
        assert!(schema_values_equal(
            &json!(["a", "b"]),
            &json!(["b", "a"]),
            Some("type")
        ));
        assert!(schema_values_equal(
            &json!([1, {"x": 2}]),
            &json!([{"x": 2}, 1]),
            Some("enum")
        ));
        assert!(schema_values_equal(
            &json!([{"type": "string"}, {"type": "number"}]),
            &json!([{"type": "number"}, {"type": "string"}]),
            Some("allOf")
        ));
        assert!(schema_values_equal(
            &json!([{"type": "string"}, {"type": "number"}]),
            &json!([{"type": "number"}, {"type": "string"}]),
            Some("anyOf")
        ));
        assert!(schema_values_equal(
            &json!([{"type": "string"}, {"type": "number"}]),
            &json!([{"type": "number"}, {"type": "string"}]),
            Some("oneOf")
        ));
        assert!(!schema_values_equal(
            &json!(["a", "a"]),
            &json!(["a", "b"]),
            Some("required")
        ));
    }

    #[test]
    fn ordinary_and_value_arrays_keep_order() {
        assert!(!schema_values_equal(
            &json!([1, 2]),
            &json!([2, 1]),
            Some("items")
        ));
        assert!(!schema_values_equal(
            &json!([1, 2]),
            &json!([2, 1]),
            Some("examples")
        ));
        assert!(json_values_equal(
            &json!({"a": 1, "b": 2}),
            &json!({"b": 2, "a": 1})
        ));
    }

    #[test]
    fn absent_properties_differ_from_explicit_null() {
        assert!(!schema_values_equal(
            &json!({}),
            &json!({"default": null}),
            None
        ));
        assert!(schema_values_equal(
            &json!({"default": null}),
            &json!({"default": null}),
            None
        ));
    }
}
