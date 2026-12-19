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

fn vectors() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("fixtures/om-features-dist-vectors.json"))
}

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
fn attachment_mime_and_inclusion_match_dist() -> TestResult {
    let vectors = vectors()?;
    let filters = array(&vectors, "attachmentFilters")?;
    let parts = array(&vectors, "parts")?;
    for entry in array(&vectors, "attachments")? {
        let index = entry
            .get("partIndex")
            .and_then(Value::as_u64)
            .ok_or("partIndex")? as usize;
        let part = parts.get(index).ok_or("part index out of range")?;
        let observer = observer_part(part);
        assert_eq!(
            Some(resolve_mime_type(&observer).as_str()),
            entry.get("mimeType").and_then(Value::as_str),
            "mime for part {index}"
        );
        let included = array(entry, "included")?;
        for (filter_value, expected) in filters.iter().zip(included) {
            let config = parse_observe_attachments(&raw_config(filter_value))?;
            let filter = resolve_attachment_filter(&config, None);
            assert_eq!(
                should_include_attachment(&observer, &filter),
                expected.as_bool() == Some(true),
                "part {index} with filter {filter_value}"
            );
        }
    }
    Ok(())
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

#[test]
fn single_thread_titles_match_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors, "singleThread")? {
        let output = entry
            .get("output")
            .and_then(Value::as_str)
            .ok_or("output")?;
        let expected = entry.get("threadTitle").and_then(Value::as_str);
        assert_eq!(parse_thread_title(output), expected, "output: {output}");
    }
    Ok(())
}

#[test]
fn multi_thread_titles_match_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors, "multiThread")? {
        let output = entry
            .get("output")
            .and_then(Value::as_str)
            .ok_or("output")?;
        let threads = entry
            .get("threads")
            .and_then(Value::as_object)
            .ok_or("threads")?;
        for (id, thread) in threads {
            let open = format!("<thread id=\"{id}\">");
            let start = output.find(&open).ok_or("thread block open tag")?;
            let block = &output[start..];
            let end = block.find("</thread>").ok_or("thread block close tag")?;
            assert_eq!(
                parse_thread_block_title(&block[..end]),
                thread.get("threadTitle").and_then(Value::as_str),
                "thread {id}"
            );
        }
    }
    Ok(())
}

#[test]
fn thread_title_updates_match_dist() -> TestResult {
    let vectors = vectors()?;
    let no_metadata = Value::Null;
    for entry in array(&vectors, "titleUpdates")? {
        let thread = entry.get("thread").ok_or("thread")?;
        let state = ThreadState {
            title: thread.get("title").and_then(Value::as_str),
            metadata: thread.get("metadata").unwrap_or(&no_metadata),
        };
        let generated = entry.get("generated").and_then(Value::as_str);
        let expected = entry.get("update").and_then(Value::as_str);
        assert_eq!(
            resolve_thread_title_update(state, generated),
            expected,
            "{entry}"
        );
    }
    Ok(())
}

#[test]
fn temporal_gap_text_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors, "formatTemporalGap")? {
        let gap = entry.get("gapMs").and_then(Value::as_f64).ok_or("gapMs")?;
        let expected = entry.get("gapText").and_then(Value::as_str);
        assert_eq!(format_temporal_gap(gap).as_deref(), expected, "gap {gap}");
    }
    Ok(())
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

#[test]
fn temporal_gap_signals_match_dist() -> TestResult {
    let vectors = vectors()?;
    for scenario in array(&vectors, "temporalGaps")? {
        let name = scenario.get("name").and_then(Value::as_str).ok_or("name")?;
        let all = array(scenario, "all")?
            .iter()
            .map(temporal_message)
            .collect::<Result<Vec<_>, _>>()?;
        let latest_id = scenario
            .get("latest")
            .and_then(Value::as_str)
            .ok_or("latest")?;
        let latest = all
            .iter()
            .find(|message| message.id == latest_id)
            .ok_or("latest message")?;
        let expected = array(scenario, "signals")?.first();
        let expected_text = expected
            .and_then(|signal| signal.pointer("/attributes/timestamp"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let got = plan_temporal_gap(&all, latest, &|_: f64| expected_text.to_owned());
        match (got, expected) {
            (None, None) => {}
            (Some(signal), Some(expected)) => {
                assert_eq!(
                    Some(signal.contents.as_str()),
                    expected.get("contents").and_then(Value::as_str),
                    "{name}"
                );
                assert_eq!(
                    Some(signal.created_at_ms),
                    expected.get("createdAt").and_then(Value::as_f64),
                    "{name}"
                );
                assert_eq!(
                    Some(signal.accepted_at_ms),
                    expected.get("acceptedAt").and_then(Value::as_f64),
                    "{name}"
                );
                assert_eq!(
                    Some(&signal.attributes),
                    expected.get("attributes"),
                    "{name}"
                );
                assert_eq!(Some(&signal.metadata), expected.get("metadata"), "{name}");
                assert_eq!(
                    Some(signal.signal_type),
                    expected.get("type").and_then(Value::as_str),
                    "{name}"
                );
                assert_eq!(
                    Some(signal.tag_name),
                    expected.get("tagName").and_then(Value::as_str),
                    "{name}"
                );
                assert_eq!(
                    Some(signal.id_prefix),
                    expected
                        .get("idPrefix")
                        .and_then(Value::as_str)
                        .map(|prefix| prefix.trim_end_matches("<uuid>")),
                    "{name}"
                );
            }
            (got, expected) => {
                return Err(format!("{name}: got {got:?}, expected {expected:?}").into());
            }
        }
    }
    Ok(())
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

#[test]
fn observer_system_prompt_matches_dist() -> TestResult {
    let vectors = vectors()?;
    let cases = array(&vectors, "observerPrompts")?;
    assert!(!cases.is_empty());
    for case in cases {
        let multi = case.get("multiThread").and_then(Value::as_str) == Some("multi");
        let instruction = case.get("instruction").and_then(Value::as_str);
        let include_title = case
            .get("includeThreadTitle")
            .and_then(Value::as_bool)
            .ok_or("includeThreadTitle")?;
        let extractors = match case.get("extractors").and_then(Value::as_array) {
            None => None,
            Some(list) => Some(
                list.iter()
                    .map(prompt_extractor)
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        };
        let expected = case.get("prompt").and_then(Value::as_str).ok_or("prompt")?;
        let actual =
            build_observer_system_prompt(multi, instruction, include_title, extractors.as_deref());
        let label = format!(
            "{} instruction={} title={include_title} extractors={}",
            case["multiThread"], case["instructionName"], case["extractorSet"]
        );
        assert!(actual == expected, "observer prompt differs: {label}");
    }
    Ok(())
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
fn observer_output_matches_turn_vectors() -> TestResult {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../turn/fixtures/om_observer_parse.json"))?;
    assert!(!cases.is_empty());
    for case in cases {
        let input = str_field(&case, "input")?;
        let expected = &case["expected"];
        let actual = parse_observer_output(input, &[]);
        assert_eq!(
            actual.observations,
            expected["observations"].as_str().unwrap_or_default(),
            "{input}"
        );
        assert_eq!(
            actual.current_task.as_deref(),
            expected["currentTask"].as_str(),
            "{input}"
        );
        assert_eq!(
            actual.suggested_continuation.as_deref(),
            expected["suggestedContinuation"].as_str(),
            "{input}"
        );
        assert_eq!(
            actual.thread_title.as_deref(),
            expected["threadTitle"].as_str(),
            "{input}"
        );
    }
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

#[test]
fn observer_output_parsing_matches_dist() -> TestResult {
    let vectors = vectors()?;
    let cases = array(&vectors, "observerParse")?;
    assert!(!cases.is_empty());
    for case in cases {
        let output = str_field(case, "output")?;
        let set = str_field(case, "extractorSet")?;
        let extractors = extractor_set(&vectors, set)?;
        let actual = parse_observer_output(output, &extractors);
        let expected = case.get("result").ok_or("result")?;
        assert_parsed(&actual, expected, &format!("single/{set}: {output:?}"))?;
    }
    Ok(())
}

#[test]
fn multi_thread_observer_output_matches_dist() -> TestResult {
    let vectors = vectors()?;
    let cases = array(&vectors, "observerParseMulti")?;
    assert!(!cases.is_empty());
    for case in cases {
        let output = str_field(case, "output")?;
        let set = str_field(case, "extractorSet")?;
        let extractors = extractor_set(&vectors, set)?;
        let actual = parse_multi_thread_observer_output(output, &extractors);
        let label = format!("multi/{set}: {output:?}");
        let degenerate = case
            .get("degenerate")
            .and_then(Value::as_bool)
            .ok_or("degenerate")?;
        assert_eq!(actual.degenerate, degenerate, "degenerate: {label}");
        let threads = array(case, "threads")?;
        assert_eq!(actual.threads.len(), threads.len(), "thread count: {label}");
        for ((id, parsed), want) in actual.threads.iter().zip(threads) {
            let items = want.as_array().ok_or("thread entry")?;
            let want_id = items.first().and_then(Value::as_str).ok_or("thread id")?;
            let want_parsed = items.get(1).ok_or("thread parsed")?;
            assert_eq!(id, want_id, "thread id: {label}");
            assert_parsed(parsed, want_parsed, &format!("{label} thread {id}"))?;
        }
    }
    Ok(())
}

#[test]
fn degenerate_detection_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors, "degenerateDescriptions")? {
        let text = str_field(entry, "text")?;
        let expected = entry
            .get("degenerate")
            .and_then(Value::as_bool)
            .ok_or("degenerate")?;
        let actual = detect_degenerate_repetition(&sanitize_observation_lines(text));
        assert_eq!(actual, expected, "detection: {text:?}");
        let description = str_field(entry, "description")?;
        assert_eq!(
            describe_degenerate_output(text),
            description,
            "description: {text:?}"
        );
    }
    Ok(())
}

fn undefined_or_value(value: &Value) -> Option<&Value> {
    match value {
        Value::String(text) if text == "<undefined>" => None,
        other => Some(other),
    }
}

#[test]
fn thread_metadata_from_extractors_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors, "extractorMetadata")? {
        let name = str_field(entry, "name")?;
        let specs = array(entry, "extractors")?
            .iter()
            .map(|slot| -> Result<(String, Option<String>), String> {
                let key_path = match slot.get("metadataKeyPath") {
                    Some(Value::Bool(false)) | None => None,
                    Some(value) => Some(value.as_str().ok_or("metadataKeyPath")?.to_owned()),
                };
                Ok((str_field(slot, "slug")?.to_owned(), key_path))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let slots: Vec<ExtractorSlot<'_>> = specs
            .iter()
            .map(|(slug, key_path)| ExtractorSlot {
                slug,
                metadata_key_path: key_path.as_deref(),
            })
            .collect();
        let values: Vec<(String, Value)> = match entry.get("values") {
            Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => Vec::new(),
        };
        match (
            entry.get("error").and_then(Value::as_str),
            build_thread_metadata_from_extracted_values(&slots, &values),
        ) {
            (Some(message), Err(error)) => assert_eq!(error.to_string(), message, "{name}"),
            (None, Ok(metadata)) => assert_eq!(
                Value::Object(metadata),
                *entry.get("metadata").ok_or("metadata")?,
                "{name}"
            ),
            (expected, actual) => {
                return Err(format!("{name}: expected {expected:?}, got {actual:?}").into());
            }
        }
    }
    Ok(())
}

fn observed_cursor(value: &Value) -> Result<ObservedCursor, String> {
    Ok(ObservedCursor {
        created_at: str_field(value, "createdAt")?.to_owned(),
        id: str_field(value, "id")?.to_owned(),
    })
}

#[test]
fn thread_om_metadata_write_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors, "omMetadata")? {
        let name = str_field(entry, "name")?;
        let metadata = undefined_or_value(entry.get("metadata").ok_or("metadata")?);
        let om = entry.get("om").ok_or("om")?;
        let update = ThreadOmUpdate {
            suggested_response: om.get("suggestedResponse").cloned(),
            current_task: om.get("currentTask").cloned(),
            thread_title: om.get("threadTitle").cloned(),
            extracted: om
                .get("extracted")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            last_observed_message_cursor: om
                .get("lastObservedMessageCursor")
                .map(observed_cursor)
                .transpose()?,
        };
        assert_eq!(
            set_thread_om_metadata(metadata, &update),
            *entry.get("set").ok_or("set")?,
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn thread_om_metadata_read_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors, "omReads")? {
        let metadata = undefined_or_value(entry.get("metadata").ok_or("metadata")?);
        let expected = undefined_or_value(entry.get("om").ok_or("om")?);
        let actual = get_thread_om_metadata(metadata).map(|om| Value::Object(om.clone()));
        assert_eq!(actual.as_ref(), expected, "{:?}", entry.get("metadata"));
    }
    Ok(())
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
fn last_observed_message_cursor_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors, "cursors")? {
        let name = str_field(entry, "name")?;
        let messages = array(entry, "messages")?
            .iter()
            .map(cursor_message)
            .collect::<Result<Vec<_>, String>>()?;
        let actual = last_observed_message_cursor(&messages)?;
        match (actual, entry.get("cursor").ok_or("cursor")?) {
            (None, Value::Null) => {}
            (Some(cursor), expected) => {
                assert_eq!(
                    cursor.created_at,
                    str_field(expected, "createdAt")?,
                    "{name}"
                );
                assert_eq!(cursor.id, str_field(expected, "id")?, "{name}");
            }
            (actual, expected) => {
                return Err(format!("{name}: expected {expected}, got {actual:?}").into());
            }
        }
    }
    Ok(())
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

#[test]
fn thread_update_marker_matches_dist() -> TestResult {
    let vectors = vectors()?;
    for entry in array(&vectors, "threadUpdateMarkers")? {
        let data = entry.get("data").ok_or("data")?;
        let marker = thread_update_marker(
            str_field(data, "cycleId")?,
            str_field(data, "threadId")?,
            data.get("oldTitle").and_then(Value::as_str),
            str_field(data, "newTitle")?,
            "2026-01-01T00:00:00.000Z",
        );
        assert_eq!(marker.get("type"), entry.get("type"));
        let mut actual_data = marker.get("data").cloned().ok_or("data")?;
        if let Some(object) = actual_data.as_object_mut() {
            object.remove("timestamp");
        }
        assert_eq!(actual_data, *data);
    }
    Ok(())
}

#[test]
fn timestamp_text_invalid_dates_match_dist() -> TestResult {
    let vectors = vectors()?;
    let render = |ms: i64| format!("rendered:{ms}");
    let mut invalid_vectors = 0;
    for entry in array(&vectors, "timestamps")? {
        if entry.get("ms").and_then(Value::as_str) == Some("NaN") {
            let text = entry.get("text").and_then(Value::as_str).ok_or("text")?;
            assert_eq!(format_timestamp_text(f64::NAN, &render), text);
            invalid_vectors += 1;
        }
    }
    assert_eq!(invalid_vectors, 1);
    assert_eq!(
        format_timestamp_text(8.64e15 + 1.0, &render),
        "Invalid Date"
    );
    assert_eq!(
        format_timestamp_text(-8.64e15 - 1.0, &render),
        "Invalid Date"
    );
    assert_eq!(format_timestamp_text(1.9, &render), "rendered:1");
    Ok(())
}
