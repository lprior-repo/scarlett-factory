use scarlett_core::contracts::models_dev::models_dev_catalog;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;




fn golden_field<'a>(golden: &'a Value, key: &str) -> Result<&'a Value, String> {
    golden
        .get(key)
        .ok_or_else(|| format!("golden missing {key}"))
}



#[test]
fn null_body_fails_like_object_entries_of_null() {
    assert!(models_dev_catalog(&Value::Null).is_err());
}
