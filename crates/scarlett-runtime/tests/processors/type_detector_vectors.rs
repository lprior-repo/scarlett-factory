use scarlett_runtime::processors::message_list::detect::TypeDetector;
use serde_json::{Map, Value, json};

const VECTORS: &str = include_str!("fixtures/type-detector-vectors.json");

type Predicate = fn(&Map<String, Value>) -> Result<bool, String>;

const PREDICATES: [(&str, Predicate); 13] = [
    ("isScarlettDBMessage", TypeDetector::is_scarlett_db_message),
    ("isScarlettMessageV1", TypeDetector::is_scarlett_message_v1),
    ("isScarlettMessage", TypeDetector::is_scarlett_message),
    ("isAIV4UIMessage", TypeDetector::is_aiv4_ui_message),
    ("isAIV6UIMessage", TypeDetector::is_aiv6_ui_message),
    ("isAIV5UIMessage", TypeDetector::is_aiv5_ui_message),
    ("isAIV4CoreMessage", TypeDetector::is_aiv4_core_message),
    ("isAIV6CoreMessage", TypeDetector::is_aiv6_core_message),
    ("isAIV5CoreMessage", TypeDetector::is_aiv5_core_message),
    (
        "hasAIV6UIMessageCharacteristics",
        TypeDetector::has_aiv6_ui_message_characteristics,
    ),
    (
        "hasAIV5UIMessageCharacteristics",
        TypeDetector::has_aiv5_ui_message_characteristics,
    ),
    (
        "hasAIV6CoreMessageCharacteristics",
        TypeDetector::has_aiv6_core_message_characteristics,
    ),
    (
        "hasAIV5CoreMessageCharacteristics",
        TypeDetector::has_aiv5_core_message_characteristics,
    ),
];

fn outcome(result: Result<bool, String>) -> Value {
    match result {
        Ok(flag) => json!(flag),
        Err(_) => json!("throws"),
    }
}

#[test]
fn type_detector_matches_dist_for_every_vector() -> Result<(), String> {
    let vectors: Value = serde_json::from_str(VECTORS).map_err(|error| error.to_string())?;
    let cases = vectors.as_array().ok_or("fixture is not an array")?;
    assert!(!cases.is_empty());
    for case in cases {
        let input = case["input"].as_object().ok_or("input is not an object")?;
        for (name, predicate) in PREDICATES {
            assert_eq!(
                outcome(predicate(input)),
                case["predicates"][name],
                "{name} for {input:?}"
            );
        }
        match TypeDetector::get_role(input) {
            Ok(role) => {
                assert_eq!(case["roleError"], json!(false), "roleError for {input:?}");
                assert_eq!(case["role"], json!(role), "role for {input:?}");
            }
            Err(_) => {
                assert_eq!(case["roleError"], json!(true), "roleError for {input:?}");
                assert!(case["role"].is_null(), "role for {input:?}");
            }
        }
    }
    Ok(())
}
