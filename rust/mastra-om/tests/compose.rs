//! `compose` (`dist/src-CHDmfrJu.js:34497`), `buildMessageRange` (`:37946`) and
//! `messageHasVisibleContent` (`:37933`), checked against vectors executed from the dist by
//! `fixtures/dump-compose-vectors.mjs`. No database is involved.

use std::error::Error;

use mastra_memory::om::message::OmMessage;
use mastra_om::observe::compose::{
    ComposeError, ComposeInput, build_message_range, compose, message_has_visible_content,
};
use mastra_om::observe::observer_output::ParsedObserverOutput;
use mastra_om::observe::thread_metadata::ExtractorSlot;
use mastra_om::observe::thread_tag::ObservationScope;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/compose-dist-vectors.json");
/// Clock fallback for messages without `createdAt`; every oracle message carries one.
const NOW_MS: i64 = 42;
const COMPOSE_CASES: usize = 85;
const RANGE_CASES: usize = 7;

fn str_field<'v>(value: &'v Value, key: &str) -> Result<&'v str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field {key}").into())
}

fn array<'v>(value: &'v Value, key: &str) -> Result<&'v Vec<Value>, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing array field {key}").into())
}

fn opt_str(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

fn message(raw: &Value) -> Result<OmMessage, Box<dyn Error>> {
    Ok(OmMessage {
        id: str_field(raw, "id")?.to_owned(),
        role: str_field(raw, "role")?.to_owned(),
        message_type: None,
        created_at_ms: raw.get("createdAt").and_then(Value::as_i64),
        content: raw.get("content").cloned().unwrap_or(Value::Null),
    })
}

fn messages(raw: &Value) -> Result<Vec<OmMessage>, Box<dyn Error>> {
    array(raw, "messages")?.iter().map(message).collect()
}

fn scope(raw: &str) -> Result<ObservationScope, Box<dyn Error>> {
    match raw {
        "resource" => Ok(ObservationScope::Resource),
        "thread" => Ok(ObservationScope::Thread),
        other => Err(format!("unknown scope {other}").into()),
    }
}

/// The `extractors` echo: `null` is the dist's `undefined`; `metadataKeyPath: false` is `None`.
type Extractors = Vec<(String, Option<String>)>;
fn extractors(raw: Option<&Value>) -> Result<Option<Extractors>, Box<dyn Error>> {
    let Some(list) = raw.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let mut owned = Vec::new();
    for slot in list.as_array().ok_or("extractors")? {
        let key = slot
            .get("metadataKeyPath")
            .and_then(Value::as_str)
            .map(str::to_owned);
        owned.push((str_field(slot, "slug")?.to_owned(), key));
    }
    Ok(Some(owned))
}

fn check_compose(case: &Value, anchor_id: &str) -> Result<(), Box<dyn Error>> {
    let set = str_field(case, "messageSet")?;
    let output_raw = case.get("output").ok_or("missing output")?;
    let output = ParsedObserverOutput {
        observations: str_field(output_raw, "observations")?.to_owned(),
        current_task: opt_str(output_raw.get("currentTask")),
        suggested_continuation: opt_str(output_raw.get("suggestedContinuation")),
        thread_title: opt_str(output_raw.get("threadTitle")),
        extracted_values: Vec::new(),
        extraction_failures: Vec::new(),
        degenerate: false,
    };
    let raw_messages = messages(case)?;
    let existing = opt_str(case.get("existingObservations"));
    let base_ids = case
        .get("baseRecord")
        .and_then(|record| record.get("observedMessageIds"))
        .cloned();
    let thread_id = str_field(case, "threadId")?;
    let owned_extractors = extractors(output_raw.get("extractors"))?;
    let slots: Option<Vec<ExtractorSlot>> = owned_extractors.as_ref().map(|list| {
        list.iter()
            .map(|(slug, key)| ExtractorSlot {
                slug: slug.as_str(),
                metadata_key_path: key.as_deref(),
            })
            .collect()
    });
    let processed = compose(ComposeInput {
        output,
        observer_extractors: slots.as_deref(),
        existing_observations: existing.as_deref(),
        base_observed_message_ids: base_ids,
        thread_id,
        messages: &raw_messages,
        scope: scope(str_field(case, "scope")?)?,
        retrieval: case
            .get("retrieval")
            .and_then(Value::as_bool)
            .ok_or("retrieval")?,
        obscure_thread_ids: case
            .get("obscureThreadIds")
            .and_then(Value::as_bool)
            .ok_or("obscureThreadIds")?,
        anchor_id,
        now_ms: NOW_MS,
    })?;

    let expected = case.get("expected").ok_or("missing expected")?;
    let ctx = format!(
        "compose case {set} {}",
        case.get("scope").unwrap_or(&Value::Null)
    );
    let expected_extractors = extractors(expected.get("extractors"))?;
    let actual_extractors = processed.extractors.map(|slots| {
        slots
            .iter()
            .map(|slot| {
                (
                    slot.slug.to_owned(),
                    slot.metadata_key_path.map(str::to_owned),
                )
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(actual_extractors, expected_extractors, "{ctx}: extractors");
    assert_eq!(
        processed.composed.observations,
        str_field(expected, "observations")?,
        "{ctx}: observations"
    );
    let expected_tokens = expected
        .get("observationTokens")
        .and_then(Value::as_u64)
        .ok_or("observationTokens")?;
    assert_eq!(
        processed.composed.observation_tokens, expected_tokens as f64,
        "{ctx}: observationTokens"
    );
    let expected_cycle = expected
        .get("cycleObservationTokens")
        .and_then(Value::as_u64)
        .ok_or("cycleObservationTokens")?;
    assert_eq!(
        processed.cycle_observation_tokens, expected_cycle,
        "{ctx}: cycleObservationTokens"
    );
    assert_eq!(
        &processed.composed.observed_message_ids,
        expected
            .get("observedMessageIds")
            .ok_or("observedMessageIds")?,
        "{ctx}: observedMessageIds"
    );
    assert_eq!(
        processed.last_observed_at_iso,
        str_field(expected, "lastObservedAt")?,
        "{ctx}: lastObservedAt"
    );
    match expected.get("newObservationGroup") {
        None | Some(Value::Null) => assert!(
            processed.new_observation_group.is_none(),
            "{ctx}: newObservationGroup should be absent"
        ),
        Some(group) => {
            let actual = processed
                .new_observation_group
                .as_ref()
                .ok_or("newObservationGroup should be present")?;
            assert_eq!(actual.id, str_field(group, "id")?, "{ctx}: group id");
            assert_eq!(
                actual.range,
                str_field(group, "range")?,
                "{ctx}: group range"
            );
            assert_eq!(
                actual.content,
                str_field(group, "content")?,
                "{ctx}: group content"
            );
        }
    }
    assert_eq!(
        processed.suggested_continuation,
        opt_str(expected.get("suggestedContinuation")),
        "{ctx}: suggestedContinuation"
    );
    assert_eq!(
        processed.current_task,
        opt_str(expected.get("currentTask")),
        "{ctx}: currentTask"
    );
    assert_eq!(
        processed.thread_title,
        opt_str(expected.get("threadTitle")),
        "{ctx}: threadTitle"
    );
    Ok(())
}

#[test]
fn compose_matches_dist_vectors() -> Result<(), Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let anchor_id = str_field(&fixture, "anchorId")?;
    let cases = array(&fixture, "compose")?;
    assert_eq!(cases.len(), COMPOSE_CASES, "oracle case count");
    for case in cases {
        check_compose(case, anchor_id)?;
    }
    Ok(())
}

#[test]
fn message_range_and_visibility_match_dist_vectors() -> Result<(), Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let ranges = array(&fixture, "ranges")?;
    assert_eq!(ranges.len(), RANGE_CASES, "oracle range case count");
    for case in ranges {
        let set = str_field(case, "messageSet")?;
        let raw_messages = messages(case)?;
        assert_eq!(
            build_message_range(&raw_messages)?,
            str_field(case, "messageRange")?,
            "range {set}"
        );
        let visible = array(case, "visible")?
            .iter()
            .map(|flag| flag.as_bool().ok_or("visible flag"))
            .collect::<Result<Vec<bool>, _>>()?;
        let actual = raw_messages
            .iter()
            .map(message_has_visible_content)
            .collect::<Result<Vec<bool>, ComposeError>>()?;
        assert_eq!(actual, visible, "visibility {set}");
    }
    Ok(())
}

#[test]
fn message_range_of_no_messages_is_an_error() {
    assert_eq!(build_message_range(&[]), Err(ComposeError::NoMessages));
}
