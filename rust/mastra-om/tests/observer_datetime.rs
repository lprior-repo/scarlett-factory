//! Replays `@mastra/memory` dist outputs (`fixtures/observer-datetime-dist-vectors.json`, extracted by
//! `fixtures/dump-observer-datetime-vectors.mjs` under the host time zone recorded in the file) against
//! `observer_zone_in`, `format_observer_date` and `format_observer_time`. `cases` covers zone resolution and the
//! instants around 2026; `zoneCases` covers every zone's footer rule at instants after 2037.

use chrono_tz::TZ_VARIANTS;
use mastra_om::observe::observer_datetime::{
    ObserverZone, format_observer_date, format_observer_time, observer_zone_in, parse_zone,
};
use mastra_om::observe::zone_footer::footer;
use serde_json::Value;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

fn vectors() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(include_str!(
        "fixtures/observer-datetime-dist-vectors.json"
    ))?)
}

fn text<'v>(value: &'v Value, what: &str) -> Result<&'v str, Box<dyn Error>> {
    value
        .as_str()
        .ok_or_else(|| format!("{what} is not a string").into())
}

fn integer(value: &Value, what: &str) -> Result<i64, Box<dyn Error>> {
    value
        .as_i64()
        .ok_or_else(|| format!("{what} is not an integer").into())
}

fn rows<'v>(value: &'v Value, what: &str) -> Result<&'v Vec<Value>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or_else(|| format!("{what} is not an array").into())
}

fn report(mismatches: &[String], what: &str) -> TestResult {
    if mismatches.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} {what} mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    )
    .into())
}

#[test]
fn observer_datetime_matches_dist_vectors() -> TestResult {
    let vectors = vectors()?;
    let host = text(&vectors["hostTimeZone"], "hostTimeZone")?;
    let process = parse_zone(host).ok_or("host time zone is recognised")?;
    let cases = rows(&vectors["cases"], "cases")?;
    if cases.is_empty() {
        return Err("no cases".into());
    }
    let mut mismatches = Vec::new();
    for case in cases {
        let label = text(&case["name"], "case name")?;
        let ms = integer(&case["ms"], "ms")?;
        let requested = case["timeZone"].as_str();
        let zone = observer_zone_in(requested, process);
        if let Some(requested) = requested {
            let recognised = case["resolvedTimeZone"].is_string();
            if parse_zone(requested).is_some() != recognised {
                mismatches.push(format!("{label}: zone recognition"));
            }
        }
        let date = format_observer_date(ms, zone);
        let time = format_observer_time(ms, zone);
        if Some(date.as_str()) != case["date"].as_str() {
            mismatches.push(format!("{label}: date {date:?} vs {:?}", case["date"]));
        }
        if Some(time.as_str()) != case["time"].as_str() {
            mismatches.push(format!("{label}: time {time:?} vs {:?}", case["time"]));
        }
    }
    report(&mismatches, "case")
}

#[test]
fn observer_zone_footers_match_dist_after_tabulated_span() -> TestResult {
    let vectors = vectors()?;
    let rows = rows(&vectors["zoneCases"], "zoneCases")?;
    if rows.is_empty() {
        return Err("no zone cases".into());
    }
    let mut mismatches = Vec::new();
    for row in rows {
        let zone = text(&row[0], "zone")?;
        let ms = integer(&row[1], "ms")?;
        let resolved =
            parse_zone(zone).ok_or_else(|| format!("{zone}: footer zones are recognised"))?;
        if !matches!(resolved, ObserverZone::Named(_)) {
            mismatches.push(format!("{zone}: not a named zone"));
            continue;
        }
        let date = format_observer_date(ms, resolved);
        let time = format_observer_time(ms, resolved);
        if date != row[2] || time != row[3] {
            mismatches.push(format!(
                "{zone} at {ms}: {date:?} {time:?} vs {:?} {:?}",
                row[2], row[3]
            ));
        }
    }
    report(&mismatches, "zone footer")
}

#[test]
fn every_chrono_tz_zone_has_a_footer() -> TestResult {
    let missing: Vec<&str> = TZ_VARIANTS
        .iter()
        .map(|tz| tz.name())
        .filter(|name| footer(name).is_none())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!("zones without a footer: {missing:?}").into())
}
