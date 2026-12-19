use scarlett_runtime::observation::observe::observer_datetime::{
    format_observer_date, format_observer_time, parse_zone, process_zone_from,
};
use scarlett_runtime::observation::observe::zone_footer::PosixZone;
use serde_json::Value;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

fn vectors() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(include_str!(
        "fixtures/process-tz-dist-vectors.json"
    ))?)
}

#[test]
fn process_zone_matches_node_for_each_tz_value() -> TestResult {
    let vectors = vectors()?;
    let host = vectors["hostTimeZone"]
        .as_str()
        .and_then(parse_zone)
        .ok_or("host time zone is recognised")?;
    let instant = vectors["instantMs"]
        .as_i64()
        .ok_or("instantMs is an integer")?;
    let cases = vectors["cases"].as_array().ok_or("cases is an array")?;
    if cases.is_empty() {
        return Err("no cases".into());
    }
    let mut mismatches = Vec::new();
    for case in cases {
        let tz = case["tz"].as_str();
        let zone = process_zone_from(tz, || host);
        let date = format_observer_date(instant, zone);
        let time = format_observer_time(instant, zone);
        let expected_date = case["date"].as_str().ok_or("date is a string")?;
        let expected_time = case["time"].as_str().ok_or("time is a string")?;
        if date != expected_date || time != expected_time {
            mismatches.push(format!(
                "TZ={tz:?}: got {date} {time}, Node gave {expected_date} {expected_time}"
            ));
        }
    }
    if mismatches.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} process-zone mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    )
    .into())
}

#[test]
fn only_host_fallbacks_follow_a_different_non_utc_host() -> TestResult {
    let vectors = vectors()?;
    let instant = vectors["instantMs"]
        .as_i64()
        .ok_or("instantMs is an integer")?;
    let host = parse_zone("Europe/Paris").ok_or("Paris is a recognized zone")?;
    for case in vectors["cases"].as_array().ok_or("cases is an array")? {
        let tz = case["tz"].as_str();
        let zone = process_zone_from(tz, || host);
        let (date, time) = if case["usesHostZone"].as_bool() == Some(true) {
            ("Jul 4 2026", "2:00 PM")
        } else {
            (
                case["date"].as_str().ok_or("date is a string")?,
                case["time"].as_str().ok_or("time is a string")?,
            )
        };
        assert_eq!(format_observer_date(instant, zone), date, "TZ={tz:?}");
        assert_eq!(format_observer_time(instant, zone), time, "TZ={tz:?}");
    }
    Ok(())
}

#[test]
fn oversized_posix_offsets_are_rejected() {
    assert!(PosixZone::parse("EST167").is_some());
    assert!(PosixZone::parse("EST5EDT,M3.2.0,M11.1.0").is_some());
    assert!(PosixZone::parse("EST168").is_none());
    assert!(PosixZone::parse("EST9999999999999999999999").is_none());
    assert!(PosixZone::parse("EST5EDT,M3.2.0/9999999999999999999999,M11.1.0").is_none());
}
