//! Replays `parity/om/thresholds.json`, recorded from the threshold helpers in `@mastra/memory`,
//! against `mastra_memory::om::thresholds`. A JSON `null` output is a JS `undefined`.
use std::error::Error;

use mastra_memory::om::thresholds::{
    BufferTokens, Threshold, calculate_dynamic_threshold, resolve_activation_ratio,
    resolve_block_after, resolve_buffer_tokens, resolve_retention_floor,
};
use serde_json::Value;

const CASES: &str = include_str!("../parity/om/thresholds.json");

fn threshold(value: &Value) -> Result<Threshold, Box<dyn Error>> {
    if let Some(number) = value.as_f64() {
        return Ok(Threshold::Fixed(number));
    }
    let min = value["min"].as_f64().ok_or("range needs min")?;
    let max = value["max"].as_f64().ok_or("range needs max")?;
    Ok(Threshold::Range { min, max })
}

fn number(value: &Value) -> Result<f64, Box<dyn Error>> {
    value
        .as_f64()
        .ok_or_else(|| format!("expected a number, got {value}").into())
}

fn buffer(value: &Value) -> Result<Option<BufferTokens>, Box<dyn Error>> {
    match value {
        Value::Null => Ok(None),
        Value::Bool(false) => Ok(Some(BufferTokens::Disabled)),
        other => Ok(Some(BufferTokens::Tokens(number(other)?))),
    }
}

fn optional(value: &Value) -> Result<Option<f64>, Box<dyn Error>> {
    match value {
        Value::Null => Ok(None),
        other => Ok(Some(number(other)?)),
    }
}

fn run(case: &Value) -> Result<Option<f64>, Box<dyn Error>> {
    let args = case["args"].as_array().ok_or("args must be an array")?;
    let arg = |index: usize| args.get(index).ok_or("missing argument");
    let result = match case["fn"].as_str().ok_or("fn must be a string")? {
        "calculateDynamicThreshold" => Some(calculate_dynamic_threshold(
            threshold(arg(0)?)?,
            number(arg(1)?)?,
        )),
        "resolveBufferTokens" => resolve_buffer_tokens(buffer(arg(0)?)?, threshold(arg(1)?)?),
        "resolveBlockAfter" => resolve_block_after(optional(arg(0)?)?, threshold(arg(1)?)?),
        "resolveRetentionFloor" => {
            Some(resolve_retention_floor(number(arg(0)?)?, number(arg(1)?)?))
        }
        "resolveActivationRatio" => {
            Some(resolve_activation_ratio(number(arg(0)?)?, number(arg(1)?)?))
        }
        other => return Err(format!("unknown fn {other}").into()),
    };
    Ok(result)
}

#[test]
fn thresholds_match_recorded_original() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(CASES)?;
    if cases.is_empty() {
        return Err("thresholds.json has no cases".into());
    }
    for case in cases {
        let expected = optional(&case["output"])?;
        let actual = run(&case)?;
        assert_eq!(actual, expected, "case {case}");
    }
    Ok(())
}
