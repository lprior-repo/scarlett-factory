use scarlett_runtime::observation::observe::attachments::{
    AttachmentFilter, ObserverFilePart, PartKind, parse_observe_attachments,
    resolve_attachment_filter, resolve_mime_type, should_include_attachment,
};
use scarlett_runtime::observation::observe::degenerate::{
    describe_degenerate_output, detect_degenerate_repetition,
};
use scarlett_runtime::observation::observe::observation_lines::{
    MAX_OBSERVATION_LINE_UNITS, sanitize_observation_lines,
};
use scarlett_runtime::observation::observe::observer_output::{
    ParsedObserverOutput, parse_multi_thread_observer_output, parse_observer_output,
};
use scarlett_runtime::observation::observe::prompt::{
    PromptExtractor, build_observer_system_prompt,
};
use scarlett_runtime::observation::observe::temporal::{
    TemporalMessage, format_temporal_gap, format_timestamp_text, plan_temporal_gap,
};
use scarlett_runtime::observation::observe::thread_metadata::{
    ExtractorSlot, InvalidTimestamp, ObservedCursor, ThreadOmUpdate,
    build_thread_metadata_from_extracted_values, get_thread_om_metadata,
    last_observed_message_cursor, set_thread_om_metadata, thread_update_marker,
};
use scarlett_runtime::observation::observe::thread_title::{
    ThreadState, parse_thread_block_title, parse_thread_title, resolve_thread_title_update,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;



fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing array {key}"))
}

fn raw_config(filter: &Value) -> String {
    match filter {
        Value::Null => "true".to_owned(),
        other => other.to_string(),
    }
}

fn observer_part(value: &Value) -> ObserverFilePart<'_> {
    ObserverFilePart {
        kind: match value.get("type").and_then(Value::as_str) {
            Some("image") => PartKind::Image,
            Some("file") => PartKind::File,
            _ => PartKind::Other,
        },
        mime_type: value.get("mimeType").and_then(Value::as_str),
        data: value.get("data").and_then(Value::as_str),
        filename: value.get("filename").and_then(Value::as_str),
    }
}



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









fn temporal_message(value: &Value) -> Result<TemporalMessage, String> {
    Ok(TemporalMessage {
        id: value
            .get("id")
            .and_then(Value::as_str)
            .ok_or("message id")?
            .to_owned(),
        created_at_ms: value
            .get("createdAt")
            .and_then(Value::as_f64)
            .ok_or("createdAt")?,
        part_created_at_ms: value
            .pointer("/content/parts")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|part| part.get("createdAt").and_then(Value::as_f64))
                    .collect()
            })
            .unwrap_or_default(),
        metadata: value
            .pointer("/content/metadata")
            .cloned()
            .unwrap_or(Value::Null),
    })
}



fn prompt_extractor(value: &Value) -> Result<PromptExtractor<'_>, &'static str> {
    Ok(PromptExtractor {
        slug: value.get("slug").and_then(Value::as_str).ok_or("slug")?,
        inline: value.get("mode").and_then(Value::as_str) == Some("inline"),
        instructions: value
            .get("instructions")
            .and_then(Value::as_str)
            .ok_or("instructions")?,
        required: value
            .get("required")
            .and_then(Value::as_bool)
            .ok_or("required")?,
    })
}



fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string {key}"))
}

fn opt_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn extractor_set<'a>(vectors: &'a Value, name: &str) -> Result<Vec<PromptExtractor<'a>>, String> {
    if name == "batchRequired" {
        let mut list = extractor_set(vectors, "requiredCurrentTask")?;
        for extractor in &mut list {
            extractor.required = false;
        }
        return Ok(list);
    }
    array(vectors, "observerPrompts")?
        .iter()
        .find(|case| {
            case.get("extractorSet").and_then(Value::as_str) == Some(name)
                && case.get("extractors").is_some_and(Value::is_array)
        })
        .and_then(|case| case.get("extractors").and_then(Value::as_array))
        .ok_or_else(|| format!("no extractor set {name}"))?
        .iter()
        .map(|value| prompt_extractor(value).map_err(str::to_owned))
        .collect()
}

fn assert_parsed(actual: &ParsedObserverOutput, expected: &Value, label: &str) -> TestResult {
    assert_eq!(
        actual.observations,
        str_field(expected, "observations")?,
        "observations: {label}"
    );
    assert_eq!(
        actual.current_task.as_deref(),
        opt_str(expected, "currentTask"),
        "currentTask: {label}"
    );
    assert_eq!(
        actual.suggested_continuation.as_deref(),
        opt_str(expected, "suggestedContinuation"),
        "suggestedContinuation: {label}"
    );
    assert_eq!(
        actual.thread_title.as_deref(),
        opt_str(expected, "threadTitle"),
        "threadTitle: {label}"
    );
    let values = array(expected, "extractedValues")?
        .iter()
        .map(|pair| -> Result<(String, String), String> {
            let items = pair.as_array().ok_or("extracted pair")?;
            let slug = items
                .first()
                .and_then(Value::as_str)
                .ok_or("extracted slug")?;
            let value = items
                .get(1)
                .and_then(Value::as_str)
                .ok_or("extracted value")?;
            Ok((slug.to_owned(), value.to_owned()))
        })
        .collect::<Result<Vec<_>, String>>()?;
    assert_eq!(actual.extracted_values, values, "extractedValues: {label}");
    let failures = array(expected, "extractionFailures")?;
    assert_eq!(
        actual.extraction_failures.len(),
        failures.len(),
        "failure count: {label}"
    );
    for (got, want) in actual.extraction_failures.iter().zip(failures) {
        let want_slug = str_field(want, "slug")?;
        let want_error = str_field(want, "error")?;
        assert_eq!(got.slug, want_slug, "failure slug: {label}");
        if !want_error.contains("in JSON at position") {
            assert_eq!(got.error, want_error, "failure error: {label}");
        }
    }
    let degenerate = expected
        .get("degenerate")
        .and_then(Value::as_bool)
        .ok_or("degenerate")?;
    assert_eq!(actual.degenerate, degenerate, "degenerate: {label}");
    Ok(())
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







fn undefined_or_value(value: &Value) -> Option<&Value> {
    match value {
        Value::String(text) if text == "<undefined>" => None,
        other => Some(other),
    }
}



fn observed_cursor(value: &Value) -> Result<ObservedCursor, String> {
    Ok(ObservedCursor {
        created_at: str_field(value, "createdAt")?.to_owned(),
        id: str_field(value, "id")?.to_owned(),
    })
}





fn cursor_message(value: &Value) -> Result<TemporalMessage, String> {
    Ok(TemporalMessage {
        id: str_field(value, "id")?.to_owned(),
        created_at_ms: value
            .get("createdAtMs")
            .and_then(Value::as_f64)
            .ok_or("createdAtMs")?,
        part_created_at_ms: Vec::new(),
        metadata: Value::Null,
    })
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




