use super::*;

#[test]
fn external_source_key_formats_numbers_like_javascript() {
    let source = serde_json::json!({
        "integrationId": "github",
        "type": "issue",
        "externalId": 1556640815942203.3_f64
    });
    assert_eq!(
        external_source_key(Some(&source)),
        Some("github:issue:1556640815942203.2".to_owned())
    );
    assert_eq!(js_string(Some(&serde_json::json!(1e21))), "1e+21");
    assert_eq!(js_string(Some(&serde_json::json!(-0.0))), "0");
}
