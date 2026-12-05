//! Usage metrics projected for each pinned Mastra observability exporter.

use std::collections::BTreeMap;

pub type Metrics = BTreeMap<&'static str, f64>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UsageDetails {
    pub reasoning: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
    pub cache_write_5m: Option<f64>,
    pub cache_write_1h: Option<f64>,
    pub audio: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UsageStats {
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub input_details: Option<UsageDetails>,
    pub output_details: Option<UsageDetails>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LangSmithMetrics {
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub total_tokens: Option<f64>,
    pub input_token_details: Option<Metrics>,
    pub output_token_details: Option<Metrics>,
}

fn counts(usage: Option<&UsageStats>) -> (Option<f64>, Option<f64>, Option<f64>) {
    match usage {
        Some(value) => {
            let total = value
                .input_tokens
                .zip(value.output_tokens)
                .map(|(input, output)| input + output);
            (value.input_tokens, value.output_tokens, total)
        }
        None => (None, None, None),
    }
}

fn input_metric(
    usage: Option<&UsageStats>,
    field: fn(&UsageDetails) -> Option<f64>,
) -> Option<f64> {
    usage
        .and_then(|value| value.input_details.as_ref())
        .and_then(field)
}

fn output_metric(
    usage: Option<&UsageStats>,
    field: fn(&UsageDetails) -> Option<f64>,
) -> Option<f64> {
    usage
        .and_then(|value| value.output_details.as_ref())
        .and_then(field)
}

fn metrics(entries: impl IntoIterator<Item = (&'static str, Option<f64>)>) -> Metrics {
    entries
        .into_iter()
        .filter_map(|(key, value)| value.map(|number| (key, number)))
        .collect()
}

fn details_metrics(
    details: Option<&UsageDetails>,
    fields: impl IntoIterator<Item = (&'static str, Option<f64>)>,
) -> Option<Metrics> {
    details?;
    let values = fields
        .into_iter()
        .filter_map(|(key, value)| value.map(|number| (key, number)))
        .collect::<Metrics>();
    (!values.is_empty()).then_some(values)
}

/// Braintrust returns an empty object for absent usage and does not map TTL/audio details.
pub fn braintrust_usage_metrics(usage: Option<&UsageStats>) -> Metrics {
    let (input, output, total) = counts(usage);
    metrics([
        ("prompt_tokens", input),
        ("completion_tokens", output),
        ("tokens", total),
        (
            "completion_reasoning_tokens",
            output_metric(usage, |d| d.reasoning),
        ),
        (
            "prompt_cached_tokens",
            input_metric(usage, |d| d.cache_read),
        ),
        (
            "prompt_cache_creation_tokens",
            input_metric(usage, |d| d.cache_write),
        ),
    ])
}

/// Datadog returns `None` when usage is absent or has no supported numeric fields.
pub fn datadog_usage_metrics(usage: Option<&UsageStats>) -> Option<Metrics> {
    let (input, output, total) = counts(usage);
    let reasoning = output_metric(usage, |d| d.reasoning);
    let cache_read = input_metric(usage, |d| d.cache_read);
    let cache_write = input_metric(usage, |d| d.cache_write);
    if [input, output, total, reasoning, cache_read, cache_write]
        .into_iter()
        .all(|value| value.is_none())
    {
        return None;
    }
    Some(metrics([
        ("inputTokens", input),
        ("outputTokens", output),
        ("totalTokens", total),
        ("reasoningOutputTokens", reasoning),
        ("cacheReadTokens", cache_read),
        ("cacheWriteTokens", cache_write),
    ]))
}

/// LangSmith emits nested details only when at least one supported detail exists.
pub fn langsmith_usage_metrics(usage: Option<&UsageStats>) -> LangSmithMetrics {
    let (input_tokens, output_tokens, total_tokens) = counts(usage);
    let input_details = usage.and_then(|value| value.input_details.as_ref());
    let output_details = usage.and_then(|value| value.output_details.as_ref());
    LangSmithMetrics {
        input_tokens,
        output_tokens,
        total_tokens,
        input_token_details: details_metrics(
            input_details,
            [
                ("cache_read", input_details.and_then(|d| d.cache_read)),
                ("cache_write", input_details.and_then(|d| d.cache_write)),
                (
                    "cache_creation_5m",
                    input_details.and_then(|d| d.cache_write_5m),
                ),
                (
                    "cache_creation_1h",
                    input_details.and_then(|d| d.cache_write_1h),
                ),
                ("audio", input_details.and_then(|d| d.audio)),
            ],
        ),
        output_token_details: details_metrics(
            output_details,
            [
                ("reasoning_tokens", output_details.and_then(|d| d.reasoning)),
                ("audio", output_details.and_then(|d| d.audio)),
            ],
        ),
    }
}

/// OTel maps usage without calculating a combined total.
pub fn otel_usage_metrics(usage: Option<&UsageStats>) -> Metrics {
    metrics([
        (
            "gen_ai.usage.input_tokens",
            usage.and_then(|value| value.input_tokens),
        ),
        (
            "gen_ai.usage.output_tokens",
            usage.and_then(|value| value.output_tokens),
        ),
        (
            "gen_ai.usage.reasoning.output_tokens",
            output_metric(usage, |d| d.reasoning),
        ),
        (
            "gen_ai.usage.cache_read.input_tokens",
            input_metric(usage, |d| d.cache_read),
        ),
        (
            "gen_ai.usage.cache_creation.input_tokens",
            input_metric(usage, |d| d.cache_write),
        ),
        (
            "gen_ai.usage.cache_creation.5m_input_tokens",
            input_metric(usage, |d| d.cache_write_5m),
        ),
        (
            "gen_ai.usage.cache_creation.1h_input_tokens",
            input_metric(usage, |d| d.cache_write_1h),
        ),
        (
            "gen_ai.usage.audio_input_tokens",
            input_metric(usage, |d| d.audio),
        ),
        (
            "gen_ai.usage.audio_output_tokens",
            output_metric(usage, |d| d.audio),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, Value, json};

    fn number(parent: &Value, key: &str) -> Option<f64> {
        parent.get(key).and_then(Value::as_f64)
    }

    fn parse_details(value: &Value) -> Option<UsageDetails> {
        value.as_object().map(|_details| UsageDetails {
            reasoning: number(value, "reasoning"),
            cache_read: number(value, "cacheRead"),
            cache_write: number(value, "cacheWrite"),
            cache_write_5m: number(value, "cacheWrite5m"),
            cache_write_1h: number(value, "cacheWrite1h"),
            audio: number(value, "audio"),
        })
    }

    fn parse_usage(value: &Value) -> Option<UsageStats> {
        if value.is_null() {
            return None;
        }
        Some(UsageStats {
            input_tokens: number(value, "inputTokens"),
            output_tokens: number(value, "outputTokens"),
            input_details: value.get("inputDetails").and_then(parse_details),
            output_details: value.get("outputDetails").and_then(parse_details),
        })
    }

    fn metric_json(values: &Metrics) -> Value {
        Value::Object(
            values
                .iter()
                .map(|(key, value)| ((*key).to_owned(), json!(value)))
                .collect(),
        )
    }

    fn optional_metric_json(values: &Option<Metrics>) -> Value {
        values.as_ref().map_or(Value::Null, metric_json)
    }

    fn langsmith_json(value: &LangSmithMetrics) -> Value {
        let mut result = Map::new();
        [
            ("input_tokens", value.input_tokens),
            ("output_tokens", value.output_tokens),
            ("total_tokens", value.total_tokens),
        ]
        .into_iter()
        .filter_map(|(key, number)| number.map(|number| (key.to_owned(), json!(number))))
        .for_each(|(key, number)| {
            result.insert(key, number);
        });
        if let Some(details) = &value.input_token_details {
            result.insert("input_token_details".to_owned(), metric_json(details));
        }
        if let Some(details) = &value.output_token_details {
            result.insert("output_token_details".to_owned(), metric_json(details));
        }
        Value::Object(result)
    }

    fn same_json(actual: &Value, expected: &Value) -> bool {
        match (actual, expected) {
            (Value::Number(left), Value::Number(right)) => left.as_f64() == right.as_f64(),
            (Value::Object(left), Value::Object(right)) => {
                left.len() == right.len()
                    && left.iter().all(|(key, value)| {
                        right.get(key).is_some_and(|other| same_json(value, other))
                    })
            }
            (Value::Array(left), Value::Array(right)) => {
                left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same_json(a, b))
            }
            _ => actual == expected,
        }
    }

    #[test]
    fn every_formatter_matches_all_fields_from_pinned_source_oracle()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixtures: Vec<Value> =
            serde_json::from_str(include_str!("../parity/observability_usage_inputs.json"))?;
        let oracle: Value =
            serde_json::from_str(include_str!("../parity/observability_usage_original.json"))?;
        for fixture in fixtures {
            let name = fixture["name"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("usage fixture has no name"))?;
            let usage = parse_usage(&fixture["usage"]);
            let actual = json!({
                "braintrust": metric_json(&braintrust_usage_metrics(usage.as_ref())),
                "datadog": optional_metric_json(&datadog_usage_metrics(usage.as_ref())),
                "langsmith": langsmith_json(&langsmith_usage_metrics(usage.as_ref())),
                "otel": metric_json(&otel_usage_metrics(usage.as_ref())),
            });
            let expected = &oracle[name];
            assert!(
                same_json(&actual, expected),
                "case {name}: actual={actual}, expected={expected}"
            );
        }
        Ok(())
    }

    #[test]
    fn empty_details_objects_emit_no_nested_detail_metrics() {
        let usage = UsageStats {
            input_details: Some(UsageDetails::default()),
            output_details: Some(UsageDetails::default()),
            ..UsageStats::default()
        };
        let result = langsmith_usage_metrics(Some(&usage));
        assert_eq!(result.input_token_details, None);
        assert_eq!(result.output_token_details, None);
    }
}
