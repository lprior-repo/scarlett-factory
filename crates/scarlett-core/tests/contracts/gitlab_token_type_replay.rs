use scarlett_core::contracts::gitlab_token_type::{
    scarlett_access_token_type, sdk_access_token_type,
};
use serde_json::Value;

#[test]
fn gitlab_token_type_decisions_match_original_sources() -> Result<(), Box<dyn std::error::Error>> {
    let mut sdk_cases = 0;
    let mut stage_cases = 0;
    for (index, line) in include_str!("fixtures/gitlab_token_type.jsonl")
        .lines()
        .enumerate()
    {
        let case: Value = serde_json::from_str(line)?;
        match case["kind"].as_str() {
            Some("sdk") => {
                sdk_cases += 1;
                let explicit = case["explicit"].as_str();
                let environment = case["environment"].as_str();
                match sdk_access_token_type(explicit, environment) {
                    Ok(actual) => assert_eq!(actual.as_str(), case["ok"], "case {index}: {line}"),
                    Err(error) => {
                        assert_eq!(error.to_string(), case["error"], "case {index}: {line}")
                    }
                }
            }
            Some("stage") => {
                stage_cases += 1;
                let value = case["value"].as_str();
                assert_eq!(
                    scarlett_access_token_type(value).as_str(),
                    case["ok"],
                    "case {index}: {line}"
                );
            }
            None if case.get("provenance").is_some() => {}
            _ => return Err("unexpected fixture kind".into()),
        }
    }
    assert_eq!(sdk_cases, 9);
    assert_eq!(stage_cases, 9);
    Ok(())
}
