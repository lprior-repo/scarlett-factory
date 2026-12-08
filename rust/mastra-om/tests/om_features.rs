//! Replays `@mastra/memory` dist outputs (`fixtures/om-features-dist-vectors.json`, extracted by
//! `fixtures/dump-om-features-vectors.mjs`) against the observe-side ports: temporal-gap reminders,
//! attachment filtering, `<thread-title>` parsing, title resolution, and the observer system prompt.

use mastra_om::observe::attachments::{
    AttachmentFilter, ObserverFilePart, PartKind, parse_observe_attachments,
    resolve_attachment_filter, resolve_mime_type, should_include_attachment,
};
use mastra_om::observe::degenerate::{describe_degenerate_output, detect_degenerate_repetition};
use mastra_om::observe::observation_lines::sanitize_observation_lines;
use mastra_om::observe::observer_output::{
    ParsedObserverOutput, parse_multi_thread_observer_output, parse_observer_output,
};
use mastra_om::observe::prompt::{PromptExtractor, build_observer_system_prompt};
use mastra_om::observe::temporal::{TemporalMessage, format_temporal_gap, plan_temporal_gap};
use mastra_om::observe::thread_title::{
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

/// The config string the original's raw value maps to: `undefined` (null here) means all.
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
        // Timestamp text comes from `Intl`, which the planner receives injected; the expected text
        // is that injection, so the test covers the planner's gating and attributes.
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

/// Extractor sets as the dump named them: `observerPrompts` carries each set's extractors, and
/// `batchRequired` is `withoutRequiredSections(requiredCurrentTask)`.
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
        // The dist's JSON.parse message is V8 text; serde_json words the same failure differently.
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
