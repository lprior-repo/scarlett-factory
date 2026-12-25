use scarlett_core::contracts::{
    schema_gemini_enum::{GeminiEnumState, to_gemini_enum},
    schema_gemini_nullable::fix_aisdk_nullable_union_types,
    schema_gemini_refs::inline_refs_and_drop_definitions,
};
use serde_json::Value;
use std::error::Error;

fn invoke(name: &str, input: &Value) -> Result<(Value, Option<bool>), &'static str> {
    let mut node = input.clone();
    match name {
        "fixAISDKNullableUnionTypes" => Ok((fix_aisdk_nullable_union_types(&node), None)),
        "toGeminiEnum" => {
            let mut state = GeminiEnumState::default();
            to_gemini_enum(&mut node, &mut state);
            Ok((node, Some(state.carries_allowed_values_note())))
        }
        "inlineRefsAndDropDefinitions" => {
            inline_refs_and_drop_definitions(&mut node);
            Ok((node, None))
        }
        _ => Err("unknown schema helper"),
    }
}

#[test]
fn google_schema_helpers_replay_pinned_original_outputs() -> Result<(), Box<dyn Error>> {
    let fixture_count = include_str!("fixtures/schema_google.jsonl")
        .lines()
        .enumerate()
        .try_fold(0usize, |count, (index, line)| -> Result<_, Box<dyn Error>> {
            let case: Value = serde_json::from_str(line)?;
            let name = case["fn"].as_str().ok_or("fixture has no helper name")?;
            let input = case["args"]
                .as_array()
                .and_then(|args| args.first())
                .ok_or("fixture has no first argument")?;
            let (actual, noted) = invoke(name, input)?;
            let expected = case.get("ok").ok_or("fixture has no expected output")?;
            if &actual != expected {
                return Err(format!(
                    "fixture {} ({name}) mismatch: expected {expected}, got {actual}",
                    index + 1
                )
                .into());
            }
            if let Some(expected_noted) = case.get("noted") {
                let expected_noted = expected_noted
                    .as_bool()
                    .ok_or("fixture note flag is not a boolean")?;
                if noted != Some(expected_noted) {
                    return Err(format!(
                        "fixture {} ({name}) WeakSet note mismatch: expected {expected_noted}, got {noted:?}",
                        index + 1
                    )
                    .into());
                }
            }
            Ok(count + 1)
        })?;
    assert_eq!(fixture_count, 24, "every pinned Google case must replay");
    Ok(())
}
