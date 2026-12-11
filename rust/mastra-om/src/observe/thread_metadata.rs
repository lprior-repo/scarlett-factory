//! Thread metadata written after an observer cycle.
//!
//! Ports `buildThreadMetadataFromExtractedValues`, `isPresentExtractedValue`,
//! `getMetadataPathSegments` and `setValueAtPath` (`@mastra/memory`
//! `dist/src-CHDmfrJu.js:24649-24744`), `getLastObservedMessageCursor` (`:30632`),
//! `createThreadUpdateMarker` (`:33627`), and the `extracted` merge and metadata
//! write in `persist` (`:34520-34575`). `getThreadOMMetadata` and `setThreadOMMetadata`
//! are from `@mastra/core` (`dist/stream-DuYKlc4x.js`, `getThreadOMMetadata` and
//! `setThreadOMMetadata`).
//!
//! Patching the thread row (`storage.patchThread`) is not ported here.

use serde_json::{Map, Value, json};

use super::temporal::{TemporalMessage, time_clip};

const UNSAFE_PATH_SEGMENTS: [&str; 3] = ["__proto__", "constructor", "prototype"];
const MS_PER_DAY: i64 = 86_400_000;
const MS_PER_HOUR: i64 = 3_600_000;
const MS_PER_MINUTE: i64 = 60_000;
const MS_PER_SECOND: i64 = 1_000;

/// An extractor's slot in thread metadata. `metadata_key_path: None` is the dist's `false`,
/// under which the extractor writes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtractorSlot<'a> {
    pub slug: &'a str,
    pub metadata_key_path: Option<&'a str>,
}

/// `getMetadataPathSegments` throws for these segments.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("Extractor metadataKeyPath \"{key_path}\" contains an unsafe path segment.")]
pub struct UnsafeMetadataPath {
    pub key_path: String,
}

/// `Date.prototype.toISOString` throws `RangeError` on a non-finite time value.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("Invalid time value")]
pub struct InvalidTimestamp;

/// `isPresentExtractedValue`: anything but `undefined`, `null` and `""`.
fn is_present(value: &Value) -> bool {
    !value.is_null() && value.as_str() != Some("")
}

/// `getMetadataPathSegments`: dotted segments with the empty ones dropped.
fn metadata_path_segments(key_path: &str) -> Result<Vec<&str>, UnsafeMetadataPath> {
    let segments: Vec<&str> = key_path
        .split('.')
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments
        .iter()
        .any(|segment| UNSAFE_PATH_SEGMENTS.contains(segment))
    {
        return Err(UnsafeMetadataPath {
            key_path: key_path.to_owned(),
        });
    }
    Ok(segments)
}

/// `setValueAtPath`: a non-object intermediate is replaced by `{}`, and the leaf is overwritten.
fn set_at_path(map: &mut Map<String, Value>, segments: &[&str], value: Value) {
    match segments {
        [] => {}
        [last] => {
            map.insert((*last).to_owned(), value);
        }
        [first, rest @ ..] => {
            let child = map
                .entry((*first).to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            if !child.is_object() {
                *child = Value::Object(Map::new());
            }
            if let Value::Object(child_map) = child {
                set_at_path(child_map, rest, value);
            }
        }
    }
}

/// `buildThreadMetadataFromExtractedValues`. Walks the extractors in order and writes each
/// present value at its slot's path. `values` is the object `Object.fromEntries` builds, so a
/// repeated slug keeps its last present value.
pub fn build_thread_metadata_from_extracted_values(
    slots: &[ExtractorSlot<'_>],
    values: &[(String, Value)],
) -> Result<Map<String, Value>, UnsafeMetadataPath> {
    let mut metadata = Map::new();
    for slot in slots {
        let Some(key_path) = slot.metadata_key_path else {
            continue;
        };
        let Some((_, value)) = values
            .iter()
            .rev()
            .find(|(slug, value)| slug == slot.slug && is_present(value))
        else {
            continue;
        };
        let segments = metadata_path_segments(key_path)?;
        set_at_path(&mut metadata, &segments, value.clone());
    }
    Ok(metadata)
}

/// `getThreadOMMetadata`: `metadata.mastra.om`, when both levels are plain objects.
pub fn get_thread_om_metadata(thread_metadata: Option<&Value>) -> Option<&Map<String, Value>> {
    thread_metadata?
        .as_object()?
        .get("mastra")?
        .as_object()?
        .get("om")?
        .as_object()
}

/// The `mastra.om` fields that `persist` writes. `None` removes the key, which is what the
/// dist's `undefined` becomes once JSON serialisation drops it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThreadOmUpdate {
    pub suggested_response: Option<Value>,
    pub current_task: Option<Value>,
    pub thread_title: Option<Value>,
    /// Values from this cycle. They are merged over the stored `extracted`.
    pub extracted: Map<String, Value>,
    pub last_observed_message_cursor: Option<ObservedCursor>,
}

/// `getLastObservedMessageCursor` result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedCursor {
    /// ISO-8601 UTC, as `Date.prototype.toISOString` writes it.
    pub created_at: String,
    pub id: String,
}

/// `setThreadOMMetadata` with `persist`'s `extracted` merge. Sibling keys of `metadata`
/// and of `mastra` are kept. The five `mastra.om` keys named in `update` are replaced, and
/// the ones set to `None` are removed.
pub fn set_thread_om_metadata(thread_metadata: Option<&Value>, update: &ThreadOmUpdate) -> Value {
    let mut metadata = thread_metadata
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut mastra = metadata
        .get("mastra")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut om = mastra
        .get("om")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let mut extracted = get_thread_om_metadata(thread_metadata)
        .and_then(|om| om.get("extracted"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    extracted.extend(update.extracted.clone());

    put(
        &mut om,
        "suggestedResponse",
        update.suggested_response.clone(),
    );
    put(&mut om, "currentTask", update.current_task.clone());
    put(&mut om, "threadTitle", update.thread_title.clone());
    om.insert("extracted".to_owned(), Value::Object(extracted));
    put(
        &mut om,
        "lastObservedMessageCursor",
        update
            .last_observed_message_cursor
            .as_ref()
            .map(cursor_value),
    );

    mastra.insert("om".to_owned(), Value::Object(om));
    metadata.insert("mastra".to_owned(), Value::Object(mastra));
    Value::Object(metadata)
}

fn put(map: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    match value {
        Some(value) => {
            map.insert(key.to_owned(), value);
        }
        None => {
            map.remove(key);
        }
    }
}

fn cursor_value(cursor: &ObservedCursor) -> Value {
    json!({ "createdAt": cursor.created_at, "id": cursor.id })
}

/// `getLastObservedMessageCursor`. A message with an empty id is skipped. A later message
/// replaces the latest only when its time is strictly greater, so a `NaN` time never replaces
/// one. The first eligible message is kept while its time is `NaN`, and `toISOString` then
/// throws.
pub fn last_observed_message_cursor(
    messages: &[TemporalMessage],
) -> Result<Option<ObservedCursor>, InvalidTimestamp> {
    let mut latest: Option<(f64, &str)> = None;
    for message in messages {
        if message.id.is_empty() {
            continue;
        }
        let time = time_clip(message.created_at_ms);
        if latest.is_none_or(|(best, _)| time > best) {
            latest = Some((time, &message.id));
        }
    }
    let Some((time, id)) = latest else {
        return Ok(None);
    };
    Ok(Some(ObservedCursor {
        created_at: iso_timestamp(time).ok_or(InvalidTimestamp)?,
        id: id.to_owned(),
    }))
}

/// `Date.prototype.toISOString` for a clipped time value. `None` for a non-finite value.
pub(crate) fn iso_timestamp(time: f64) -> Option<String> {
    if !time.is_finite() {
        return None;
    }
    let ms = time as i64;
    let (year, month, day) = civil_from_days(ms.div_euclid(MS_PER_DAY));
    let ms_of_day = ms.rem_euclid(MS_PER_DAY);
    let hour = ms_of_day / MS_PER_HOUR;
    let minute = (ms_of_day / MS_PER_MINUTE) % 60;
    let second = (ms_of_day / MS_PER_SECOND) % 60;
    let millis = ms_of_day % MS_PER_SECOND;
    let year_text = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    };
    Some(format!(
        "{year_text}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"
    ))
}

/// Days since 1970-01-01 to (year, month, day) in the proleptic Gregorian calendar.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

/// `createThreadUpdateMarker`. `timestamp` is the dist's `new Date().toISOString()`, which the
/// caller supplies.
pub fn thread_update_marker(
    cycle_id: &str,
    thread_id: &str,
    old_title: Option<&str>,
    new_title: &str,
    timestamp: &str,
) -> Value {
    let mut data = Map::new();
    data.insert("cycleId".to_owned(), Value::String(cycle_id.to_owned()));
    data.insert("threadId".to_owned(), Value::String(thread_id.to_owned()));
    put(
        &mut data,
        "oldTitle",
        old_title.map(|title| Value::String(title.to_owned())),
    );
    data.insert("newTitle".to_owned(), Value::String(new_title.to_owned()));
    data.insert("timestamp".to_owned(), Value::String(timestamp.to_owned()));
    json!({ "type": "data-om-thread-update", "data": data })
}
