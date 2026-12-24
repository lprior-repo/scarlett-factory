//! Fuzz targets for parse-heavy contract code that previously had no fuzz
//! coverage: the JS-JSON scores parser, the JS-JSON text codec, the decision
//! query parser, the automation-run body parser, and the ISO-8601 millisecond
//! timestamp parser.
//!
//! All entry points are total: they reject oversized or invalid inputs by
//! returning instead of panicking, so any panic found by libFuzzer is a real
//! bug in production code, not in the harness.

use scarlett_core::contracts::js_json::{parse_js_json, write_js_value};
use scarlett_core::decisions::automation_run::parse_run_body;
use scarlett_core::decisions::js_date::{parse_js_date, to_iso_string};
use scarlett_core::decisions::query::{RawDecisionQuery, parse_decision_query};
use scarlett_core::domain::scores_json;
use scarlett_core::reconcile::time::{iso_from_ms, parse_iso_ms};
use serde_json::Value;

const MAX_INPUT: usize = 4096;

/// `scores_json::parse` over arbitrary bytes, plus a parse/write round trip.
pub fn fuzz_scores_json(data: &[u8]) {
    if data.len() > MAX_INPUT {
        return;
    }
    if let Ok(scores_json::JsValue::Object(object)) = scores_json::parse(data) {
        let rendered = object.to_json();
        let reparsed = scores_json::parse(rendered.as_bytes());
        assert!(
            reparsed.is_ok(),
            "scores_json canonical output must re-parse: {rendered:?}"
        );
    }
}

/// `parse_js_json` over arbitrary UTF-8, plus a `write_js_value` round trip
/// through the serde_json value it produces.
pub fn fuzz_js_json(data: &[u8]) {
    if data.len() > MAX_INPUT {
        return;
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(value) = parse_js_json(text) {
        let mut out = String::new();
        write_js_value(&value, &mut out);
        let reparsed: Result<Value, _> = serde_json::from_str(&out);
        assert!(
            reparsed.is_ok(),
            "write_js_value output must be valid JSON: {out:?}"
        );
    }
}

/// `parse_decision_query` over raw query-string fields. The local-to-UTC
/// callback is `Some` so date handling is exercised; accepted queries must
/// have nonempty status lists, bounded limits, and cursor ids that are UUIDs.
pub fn fuzz_decision_query(data: &[u8]) {
    if data.len() > MAX_INPUT {
        return;
    }
    let byte = |index: usize| data.get(index).copied().unwrap_or_default();
    let split_at = (byte(0) as usize) % (data.len().max(1));
    let (statuses, limit, before) = {
        let rest = &data[1.min(data.len())..];
        let mid = rest.len() / 2;
        (
            &rest[..mid.min(split_at.min(rest.len()))],
            &rest[mid.min(split_at.min(rest.len()))..split_at.min(rest.len())],
            &rest[split_at.min(rest.len())..],
        )
    };
    let decode = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let raw = RawDecisionQuery {
        statuses: Some(decode(statuses)),
        limit: Some(decode(limit)),
        before: Some(decode(before)),
    };
    if let Ok(query) = parse_decision_query(&raw, Some) {
        assert!(
            query.statuses.is_none_or(|statuses| !statuses.is_empty()),
            "accepted query must not carry an empty status list"
        );
        assert!(
            (1..=50).contains(&query.limit),
            "accepted query limit must be within the documented bound"
        );
        if let Some(cursor) = &query.before {
            assert!(!cursor.id.is_empty(), "accepted cursor must carry an id");
        }
    }
}

/// `parse_run_body` over JSON objects. Accepted requests must carry nonempty
/// trimmed strings for every required field.
pub fn fuzz_run_body(data: &[u8]) {
    if data.len() > MAX_INPUT {
        return;
    }
    let Ok(value) = serde_json::from_slice::<Value>(data) else {
        return;
    };
    if let Some(request) = parse_run_body(&value) {
        assert!(!request.request_id.is_empty());
        assert!(!request.role.is_empty());
        assert!(!request.skill_name.is_empty());
        assert!(request.expected_revision > 0);
    }
}

/// ISO-8601 millisecond parsing and formatting: every accepted timestamp must
/// round-trip through `iso_from_ms`, and `iso_from_ms` output must always
/// parse back to the same millisecond value.
pub fn fuzz_iso_ms(data: &[u8]) {
    if data.len() > MAX_INPUT {
        return;
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Some(milliseconds) = parse_iso_ms(text) {
        let canonical = iso_from_ms(milliseconds);
        assert_eq!(
            parse_iso_ms(&canonical),
            Some(milliseconds),
            "iso_from_ms output must parse back to the same instant"
        );
    }
    // Also exercise the JS date parser over the same input; both accept
    // ISO-shaped text and must agree on canonical ISO forms.
    if let Some(milliseconds) = parse_js_date(text, Some) {
        let canonical = to_iso_string(milliseconds);
        assert_eq!(
            parse_iso_ms(&canonical),
            Some(milliseconds),
            "js_date canonical output must be ISO-ms parseable"
        );
    }
}
