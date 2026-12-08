//! Replays `parity/om/reflector_ladder.json`, captured from the pinned `@mastra/memory` dist by
//! `parity/om/gen_om_reflector_ladder.mjs`, against `mastra_memory::om::reflector_ladder`: the escalating
//! compression ladder with scripted model replies. Every attempt's prompt must match the original byte for
//! byte, and so must the committed reflection, usage and error.
use std::error::Error;

use mastra_memory::om::reflector_ladder::{LadderError, ModelReply, Usage, run_reflector_ladder};
use serde_json::Value;

const CAPTURE: &str = include_str!("../parity/om/reflector_ladder.json");

type TestResult = Result<(), Box<dyn Error>>;

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("fixture field `{key}` is not a string").into())
}

fn u64_field(value: &Value, key: &str) -> Result<u64, Box<dyn Error>> {
    value[key]
        .as_u64()
        .ok_or_else(|| format!("fixture field `{key}` is not an integer").into())
}

fn usage_of(value: &Value) -> Result<Usage, Box<dyn Error>> {
    Ok(Usage {
        input_tokens: u64_field(value, "inputTokens")?,
        output_tokens: u64_field(value, "outputTokens")?,
        total_tokens: u64_field(value, "totalTokens")?,
    })
}

fn replies_of(case_input: &Value) -> Result<Vec<ModelReply>, Box<dyn Error>> {
    let replies = case_input["replies"]
        .as_array()
        .ok_or("fixture `replies` is not an array")?;
    replies
        .iter()
        .map(|reply| {
            Ok(ModelReply {
                text: str_field(reply, "text")?.to_owned(),
                usage: usage_of(&reply["totalUsage"])?,
            })
        })
        .collect()
}

#[test]
fn ladder_matches_original_for_every_case() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    let cases = doc["cases"]
        .as_array()
        .ok_or("fixture `cases` is not an array")?;
    if cases.is_empty() {
        return Err("no ladder cases captured".into());
    }
    for case in cases {
        let name = str_field(case, "name")?;
        let input = &case["input"];
        let expected = &case["expected"];
        let observations = str_field(input, "observations")?;
        let manual_prompt = input["manualPrompt"].as_str();
        let threshold = input["threshold"]
            .as_f64()
            .ok_or_else(|| format!("{name}: threshold is not a number"))?;
        let start_level = input["startLevel"].as_u64().unwrap_or(0) as u8;
        let skip_hints = input["skipContinuationHints"].as_bool().unwrap_or(false);
        let mut replies = replies_of(input)?.into_iter();
        let mut prompts: Vec<String> = Vec::new();

        let outcome = run_reflector_ladder(
            observations,
            manual_prompt,
            skip_hints,
            threshold,
            start_level,
            |prompt| {
                prompts.push(prompt.to_owned());
                replies
                    .next()
                    .ok_or_else(|| format!("{name}: model called more times than scripted"))
            },
            || "anchor".to_owned(),
        );

        let expected_prompts = expected["prompts"]
            .as_array()
            .ok_or_else(|| format!("{name}: expected prompts missing"))?;
        let expected_prompts: Vec<&str> = expected_prompts
            .iter()
            .map(|p| p.as_str().ok_or("prompt is not a string"))
            .collect::<Result<_, _>>()?;
        if prompts.len() != expected_prompts.len() {
            return Err(format!(
                "{name}: attempts {} != expected {}",
                prompts.len(),
                expected_prompts.len()
            )
            .into());
        }
        for (index, (got, want)) in prompts.iter().zip(&expected_prompts).enumerate() {
            if got != want {
                return Err(format!("{name}: prompt #{index} differs from original").into());
            }
        }

        if let Some(error) = expected["error"].as_str() {
            match &outcome {
                Err(LadderError::Model(message)) => {
                    return Err(format!("{name}: unexpected model error {message}").into());
                }
                Err(err @ LadderError::EmptyReflection { .. }) => {
                    if err.to_string() != error {
                        return Err(format!("{name}: error `{err}` != `{error}`").into());
                    }
                }
                Ok(result) => {
                    return Err(
                        format!("{name}: expected error, got {:?}", result.observations).into(),
                    );
                }
            }
            continue;
        }

        let result = outcome.map_err(|err| format!("{name}: unexpected error {err}"))?;
        let want = &expected["result"];
        if result.observations != str_field(want, "observations")? {
            return Err(format!("{name}: observations differ from original").into());
        }
        if result.suggested_continuation.as_deref() != want["suggestedContinuation"].as_str() {
            return Err(format!("{name}: suggested continuation differs from original").into());
        }
        let want_usage = usage_of(&want["usage"])?;
        if result.usage != Some(want_usage) {
            return Err(format!("{name}: usage {:?} != {want_usage:?}", result.usage).into());
        }
    }
    Ok(())
}
