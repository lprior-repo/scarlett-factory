use chrono_tz::TZ_VARIANTS;
use scarlett_runtime::observation::observe::observer_datetime::{
    ObserverZone, format_observer_date, format_observer_time, observer_zone_in, parse_zone,
};
use scarlett_runtime::observation::observe::zone_footer::footer;
use serde_json::Value;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;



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
