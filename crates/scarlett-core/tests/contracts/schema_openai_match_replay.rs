use scarlett_core::contracts::schema_openai_match::{
    is_openai_compatible_model, json_values_equal, schema_values_equal,
};
use serde_json::Value;

#[test]
fn replays_pinned_openai_schema_helper_cases() -> Result<(), Box<dyn std::error::Error>> {
    for (line_number, line) in include_str!("fixtures/schema_openai_match.jsonl")
        .lines()
        .enumerate()
    {
        let case: Value = serde_json::from_str(line)?;
        let function = case["function"].as_str().ok_or("missing function")?;
        let expected = case["expected"]
            .as_bool()
            .ok_or("missing boolean expectation")?;
        let actual = match function {
            "isOpenAICompatibleModel" => {
                let input = case["input"]
                    .as_object()
                    .ok_or("model input is not an object")?;
                is_openai_compatible_model(
                    input.get("provider").and_then(Value::as_str),
                    input.get("modelId").and_then(Value::as_str),
                )
            }
            "jsonValuesEqual" => json_values_equal(
                case.get("left").ok_or("missing left value")?,
                case.get("right").ok_or("missing right value")?,
            ),
            "schemaValuesEqual" => schema_values_equal(
                case.get("left").ok_or("missing left value")?,
                case.get("right").ok_or("missing right value")?,
                case.get("keyword").and_then(Value::as_str),
            ),
            other => {
                return Err(
                    format!("unknown function at line {}: {other}", line_number + 1).into(),
                );
            }
        };
        assert_eq!(actual, expected, "case line {}: {line}", line_number + 1);
    }
    Ok(())
}
