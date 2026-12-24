use review_approval_rs::port::approves_current_head;
use serde_json::Value;

fn optional_string(value: &Value) -> Option<String> {
    if value.is_null() || value.get("$undefined").is_some() {
        None
    } else {
        Some(value.as_str().expect("recorded string argument").to_owned())
    }
}

fn optional_number(value: &Value) -> Option<f64> {
    if value.is_null() || value.get("$undefined").is_some() {
        return None;
    }
    if let Some(special) = value.get("$num").and_then(Value::as_str) {
        return Some(match special {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            "-0" => -0.0,
            _ => panic!("unknown recorded number marker: {special}"),
        });
    }
    Some(value.as_f64().expect("recorded number argument"))
}

#[test]
fn recorded_original_cases_match_native_behavior() {
    let mut count = 0;
    for (line_number, line) in include_str!("../cases.jsonl").lines().enumerate() {
        let case: Value = serde_json::from_str(line).expect("valid recorded JSON line");
        assert_eq!(case["fn"], "approvesCurrentHead", "case {line_number}");
        let args = case["args"].as_array().expect("recorded argument list");
        assert_eq!(args.len(), 6, "case {line_number}");
        let stages = args[5]
            .as_array()
            .expect("recorded stages list")
            .iter()
            .map(|stage| stage.as_str().expect("recorded stage string").to_owned())
            .collect();
        let actual = approves_current_head(
            optional_string(&args[0]),
            optional_number(&args[1]),
            optional_number(&args[2]),
            optional_string(&args[3]),
            optional_string(&args[4]),
            stages,
        )
        .expect("approval eligibility evaluation");
        assert_eq!(
            actual,
            case["ok"].as_bool().expect("recorded boolean result"),
            "case {line_number}"
        );
        count += 1;
    }
    assert_eq!(count, 289);
}
