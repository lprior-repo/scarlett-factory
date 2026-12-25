use scarlett_core::contracts::provider_model_id::{
    parse_model_string, resolve_bedrock_vendor_model,
};
use serde_json::Value;

#[test]
fn replays_pinned_provider_model_cases() -> Result<(), Box<dyn std::error::Error>> {
    for (line_number, line) in include_str!("fixtures/provider_model_id.jsonl")
        .lines()
        .enumerate()
    {
        let case: Value = serde_json::from_str(line)?;
        let function = case["function"].as_str().ok_or("missing function")?;
        let input = case["input"].as_str().ok_or("missing input")?;
        let provider = case["provider"].as_str();
        let model = case["model"].as_str().ok_or("missing model")?;
        let actual = match function {
            "parseModelString" => parse_model_string(input),
            "resolveBedrockVendorModel" => resolve_bedrock_vendor_model(input),
            other => {
                return Err(
                    format!("unknown function at line {}: {other}", line_number + 1).into(),
                );
            }
        };
        assert_eq!(
            actual,
            (provider, model),
            "case line {}: {input}",
            line_number + 1
        );
    }
    Ok(())
}
