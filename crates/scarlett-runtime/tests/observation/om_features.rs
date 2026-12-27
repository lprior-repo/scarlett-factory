use scarlett_runtime::observation::observe::attachments::{
    AttachmentFilter, parse_observe_attachments, resolve_attachment_filter,
};
use scarlett_runtime::observation::observe::observation_lines::{
    MAX_OBSERVATION_LINE_UNITS, sanitize_observation_lines,
};
use scarlett_runtime::observation::observe::temporal::TemporalMessage;
use scarlett_runtime::observation::observe::thread_metadata::{
    InvalidTimestamp, ObservedCursor, last_observed_message_cursor,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn auto_attachments_follow_model_capability() -> TestResult {
    let auto = parse_observe_attachments("auto")?;
    assert_eq!(
        resolve_attachment_filter(&auto, Some(false)),
        AttachmentFilter::Nothing
    );
    assert_eq!(
        resolve_attachment_filter(&auto, Some(true)),
        AttachmentFilter::All
    );
    assert_eq!(
        resolve_attachment_filter(&auto, None),
        AttachmentFilter::All
    );
    Ok(())
}

#[test]
fn invalid_attachment_config_is_rejected() {
    assert!(parse_observe_attachments("maybe").is_err());
    assert!(parse_observe_attachments("[1]").is_err());
}

#[test]
fn long_line_is_cut_to_whole_characters_within_budget() {
    let prefix = "a".repeat(MAX_OBSERVATION_LINE_UNITS - 1);
    let line = format!("{prefix}\u{1F600}");
    assert_eq!(
        sanitize_observation_lines(&line),
        format!("{prefix} \u{2026} [truncated]")
    );
}

#[test]
fn last_observed_message_cursor_nan_time_rules() {
    let message = |id: &str, created_at_ms: f64| TemporalMessage {
        id: id.to_owned(),
        created_at_ms,
        part_created_at_ms: Vec::new(),
        metadata: Value::Null,
    };
    assert_eq!(
        last_observed_message_cursor(&[message("a", f64::NAN), message("b", 1000.0)]),
        Err(InvalidTimestamp)
    );
    assert_eq!(
        last_observed_message_cursor(&[message("a", 1000.0), message("b", f64::NAN)]),
        Ok(Some(ObservedCursor {
            created_at: "1970-01-01T00:00:01.000Z".to_owned(),
            id: "a".to_owned(),
        }))
    );
}
