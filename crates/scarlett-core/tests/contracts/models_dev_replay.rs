use scarlett_core::contracts::models_dev::models_dev_catalog;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIXTURE: &str = include_str!("models_dev_api.json");
const GOLDEN: &str = include_str!("models_dev_golden.json");

fn golden_field<'a>(golden: &'a Value, key: &str) -> Result<&'a Value, String> {
    golden
        .get(key)
        .ok_or_else(|| format!("golden missing {key}"))
}

#[test]
fn catalog_matches_original_models_dev_gateway() -> TestResult {
    let body: Value = serde_json::from_str(FIXTURE)?;
    let golden: Value = serde_json::from_str(GOLDEN)?;
    let catalog = models_dev_catalog(&body)?;

    let pairs = [
        ("providers", Value::Object(catalog.providers)),
        ("attachment", Value::Object(catalog.attachment)),
        ("temperature", Value::Object(catalog.temperature)),
        ("structuredOutput", Value::Object(catalog.structured_output)),
        ("reasoning", Value::Object(catalog.reasoning)),
    ];
    for (key, actual) in pairs {
        let expected = golden_field(&golden, key)?;
        assert_eq!(
            serde_json::to_string(&actual)?,
            serde_json::to_string(expected)?,
            "{key} diverges from the original gateway"
        );
    }
    Ok(())
}

#[test]
fn null_body_fails_like_object_entries_of_null() {
    assert!(models_dev_catalog(&Value::Null).is_err());
}
