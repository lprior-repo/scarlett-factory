use super::check;
use serde_json::json;

#[test]
fn exactly_ninety_percent_passes_but_rounding_up_does_not() {
    let mut report = json!({
        "caught": 9, "missed": 1, "unviable": 5, "success": 0,
        "total_mutants": 15, "timeout": 0, "end_time": "2026-12-01T00:00:00Z"
    });
    assert!(check(&report, 15).unwrap());
    report["caught"] = json!(899);
    report["missed"] = json!(101);
    report["total_mutants"] = json!(1005);
    assert!(!check(&report, 1005).unwrap());
    assert!(check(&report, 1006).is_err());
    report["end_time"] = json!(null);
    assert!(check(&report, 1005).is_err());
}

#[test]
fn empty_discovery_cannot_pass() {
    assert!(!check(&serde_json::Value::Null, 0).unwrap());
}

#[test]
fn an_unviable_batch_or_a_timeout_cannot_pass() {
    let mut report = json!({
        "caught": 0, "missed": 0, "unviable": 1, "success": 0,
        "total_mutants": 1, "timeout": 0, "end_time": "2026-12-01T00:00:00Z"
    });
    assert!(!check(&report, 1).unwrap());
    report["caught"] = json!(99);
    report["timeout"] = json!(1);
    report["total_mutants"] = json!(101);
    assert!(check(&report, 101).is_err());
}
