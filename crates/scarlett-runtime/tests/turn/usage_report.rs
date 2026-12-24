use scarlett_runtime::turn::controller_chat::usage_report;
use serde_json::json;

#[test]
fn usage_report_accepts_only_quiet_or_usage_only_chunks() {
    let usage = json!({"total_tokens": 7, "cost_usd": null});
    let report =
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": null}], "usage": usage});
    assert_eq!(usage_report(&report), Some(&usage));
    let bare = json!({"choices": [{"index": 0, "delta": {}}], "usage": usage});
    assert_eq!(usage_report(&bare), Some(&usage));
    for tail in [
        json!({"choices": [], "usage": usage}),
        json!({"usage": usage}),
    ] {
        assert_eq!(usage_report(&tail), Some(&usage), "{tail}");
    }
    for chunk in [
        json!({"choices": [{"index": 0, "delta": {"content": "hi"}}], "usage": usage}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": usage}),
        json!({"choices": [{"index": 0, "delta": {}}, {"index": 1, "delta": {}}], "usage": usage}),
        json!({"choices": [{"index": 0, "delta": {}}], "usage": 7}),
        json!({"choices": [{"index": 0, "delta": {}}]}),
    ] {
        assert_eq!(usage_report(&chunk), None, "{chunk}");
    }
}
