#[path = "common/mod.rs"]
mod common;

use common::{TestResult, ensure_eq, load_fixture};
use scarlett_runtime::stream::event::decode;
use scarlett_runtime::stream::first_capture::{FirstCapture, SessionAuditEffect};
use serde_json::json;

#[test]
fn typed_session_frames_emit_only_original_audit_stamps() -> TestResult {
    let natural = load_fixture("controller-events.jsonl")?;
    let cases = load_fixture("first-audit.jsonl")?;
    for case in cases {
        let name = case["name"].as_str().ok_or("missing case name")?;
        let frames = case["frames"].as_array().ok_or("missing frames")?;
        let expected = case["stamps"].as_array().ok_or("missing stamps")?;
        let mut capture = FirstCapture::default();
        let mut actual = Vec::new();
        let frames = frames.iter().flat_map(|frame| {
            if frame.as_str() == Some("controller-events") {
                natural.as_slice()
            } else {
                std::slice::from_ref(frame)
            }
        });
        for (frame, payload) in frames.enumerate() {
            let kind = match capture.on_event(&decode(payload)?) {
                Some(SessionAuditEffect::FirstMessage(_)) => "message",
                Some(SessionAuditEffect::FirstMeaningfulExec(_)) => "exec",
                None => continue,
            };
            actual.push(json!({"frame":frame,"kind":kind}));
        }
        ensure_eq(name, &actual.as_slice(), &expected.as_slice())?;
    }
    Ok(())
}
