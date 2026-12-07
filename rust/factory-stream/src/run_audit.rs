//! The per-run usage record the original writes into each
//! `factory.run.ended` audit entry (`session/run-audit.js`: `usageCounts`,
//! `runUsage`, and the end-reason rule of `recordRunEnds`).
//!
//! Counts are `f64`, as the original's `typeof value === "number"` keeps any
//! JSON number: fractions and negatives included.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

/// Largest JSON size of the kept per-step list (`FACTORY_RUN_USAGE_STEPS_JSON_BUDGET`).
pub const STEPS_JSON_BUDGET: usize = 2400;

/// Usage fields the run audit sums (`USAGE_FIELDS`), in the original's order.
pub const USAGE_FIELDS: [&str; 8] = [
    "promptTokens",
    "completionTokens",
    "totalTokens",
    "reasoningTokens",
    "cachedInputTokens",
    "cacheCreationInputTokens",
    "cacheCreationInputTokens5m",
    "cacheCreationInputTokens1h",
];

/// One model step's counts (`usageCounts`): the listed fields that are numbers.
pub fn usage_counts(usage: &Value) -> Vec<(String, f64)> {
    USAGE_FIELDS
        .iter()
        .filter_map(|field| {
            usage
                .get(*field)
                .and_then(Value::as_f64)
                .map(|value| ((*field).to_owned(), value))
        })
        .collect()
}

/// `agent_end` reasons that record a run end. A `suspended` end leaves the
/// run open (`recordRunEnds` returns early for it).
pub fn end_is_recorded(reason: &str) -> bool {
    reason != "suspended"
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunUsage {
    /// No model step reported usage.
    Unreported,
    Recorded {
        step_count: usize,
        totals: BTreeMap<String, f64>,
        /// The leading steps that fit the JSON budget.
        steps: Vec<Vec<(String, f64)>>,
        steps_truncated: usize,
    },
}

/// `runUsage(steps)`: per-field totals over every step, and the leading
/// steps kept while their JSON size stays within `STEPS_JSON_BUDGET`.
pub fn run_usage(steps: &[Vec<(String, f64)>]) -> RunUsage {
    if steps.is_empty() {
        return RunUsage::Unreported;
    }
    let mut totals = BTreeMap::new();
    for step in steps {
        for (field, value) in step {
            *totals.entry(field.clone()).or_insert(0.0) += value;
        }
    }
    let mut length = 2;
    let mut kept = Vec::new();
    for step in steps {
        length += counts_json_len(step) + 1;
        if length > STEPS_JSON_BUDGET {
            break;
        }
        kept.push(step.clone());
    }
    RunUsage::Recorded {
        step_count: steps.len(),
        totals,
        steps_truncated: steps.len() - kept.len(),
        steps: kept,
    }
}

/// Byte length of `JSON.stringify` of one step's counts object: braces, and
/// per field its quoted key, colon and number, with commas between fields.
fn counts_json_len(counts: &[(String, f64)]) -> usize {
    let body: usize = counts
        .iter()
        .map(|(key, value)| key.len() + 2 + 1 + js_number(*value).len())
        .sum();
    2 + body + counts.len().saturating_sub(1)
}

/// `Number.prototype.toString` for a finite number, as `JSON.stringify`
/// writes it: no exponent in `[1e-6, 1e21)`, otherwise `e+N`/`e-N`. A
/// non-finite number is `null`, as `JSON.stringify` writes it.
pub fn js_number(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_owned();
    }
    let magnitude = value.abs();
    if value == 0.0 {
        "0".to_owned()
    } else if (1e-6..1e21).contains(&magnitude) {
        format!("{value}")
    } else {
        let scientific = format!("{value:e}");
        match scientific.split_once('e') {
            Some((mantissa, exponent)) if !exponent.starts_with('-') => {
                format!("{mantissa}e+{exponent}")
            }
            Some((mantissa, exponent)) => format!("{mantissa}e{exponent}"),
            None => scientific,
        }
    }
}

/// The JSON value `JSON.stringify` writes for `value`: an integer when it has
/// no fraction, so an audit entry compares equal to its captured form.
fn js_value(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

impl RunUsage {
    /// The audit entry's `usage` value, in the shape `run-audit.js` writes.
    pub fn to_json(&self) -> Value {
        match self {
            RunUsage::Unreported => json!({ "status": "unreported" }),
            RunUsage::Recorded {
                step_count,
                totals,
                steps,
                steps_truncated,
            } => {
                let mut record = Map::new();
                record.insert("status".to_owned(), json!("recorded"));
                record.insert("stepCount".to_owned(), json!(step_count));
                record.insert("totals".to_owned(), counts_object(totals.iter()));
                record.insert(
                    "steps".to_owned(),
                    Value::Array(
                        steps
                            .iter()
                            .map(|step| counts_object(step.iter().map(|(k, v)| (k, v))))
                            .collect(),
                    ),
                );
                if *steps_truncated > 0 {
                    record.insert("stepsTruncated".to_owned(), json!(steps_truncated));
                }
                Value::Object(record)
            }
        }
    }
}

fn counts_object<'a>(entries: impl Iterator<Item = (&'a String, &'a f64)>) -> Value {
    Value::Object(
        entries
            .map(|(key, value)| (key.clone(), js_value(*value)))
            .collect(),
    )
}
