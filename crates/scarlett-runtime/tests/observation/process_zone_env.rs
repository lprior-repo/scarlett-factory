use scarlett_runtime::observation::observe::observer_datetime::{
    ObserverZone, format_observer_date, format_observer_time, observer_zone, parse_zone,
};
use serde_json::Value;
use std::error::Error;
use std::process::Command;

const PROBE_ENV: &str = "OM_TZ_PROBE";
const MARKER: &str = "OMTZ:";

#[test]
fn public_probe() -> Result<(), Box<dyn Error>> {
    if std::env::var_os(PROBE_ENV).is_none() {
        return Ok(());
    }
    let instant = vectors()?["instantMs"]
        .as_i64()
        .ok_or("instantMs is an integer")?;
    let zone = observer_zone(None);
    println!(
        "{MARKER}{}|{}",
        format_observer_date(instant, zone),
        format_observer_time(instant, zone)
    );
    Ok(())
}

#[test]
fn public_path_matches_node_for_each_tz_value() -> Result<(), Box<dyn Error>> {
    let vectors = vectors()?;
    let instant = vectors["instantMs"]
        .as_i64()
        .ok_or("instantMs is an integer")?;
    // Only known host fallbacks vary by machine. A named zone may happen to
    // equal the recording host's zone without being a fallback.
    let host = iana_time_zone::get_timezone()
        .ok()
        .and_then(|name| parse_zone(&name))
        .unwrap_or(ObserverZone::Fixed(0));
    let exe = std::env::current_exe()?;
    let mut mismatches = Vec::new();
    for case in vectors["cases"].as_array().ok_or("cases is an array")? {
        let tz = case["tz"].as_str();
        let mut child = Command::new(&exe);
        child
            .args([
                "--exact",
                "process_zone_env::public_probe",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PROBE_ENV, "1");
        match tz {
            Some(value) => child.env("TZ", value),
            None => child.env_remove("TZ"),
        };
        let output = child.output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let got = stdout
            .lines()
            .find_map(|line| line.split_once(MARKER).map(|(_, result)| result))
            .ok_or_else(|| format!("TZ={tz:?}: probe printed no result: {stdout}"))?;
        let expected = if case["usesHostZone"].as_bool() == Some(true) {
            format!(
                "{}|{}",
                format_observer_date(instant, host),
                format_observer_time(instant, host)
            )
        } else {
            format!(
                "{}|{}",
                case["date"].as_str().ok_or("date is a string")?,
                case["time"].as_str().ok_or("time is a string")?
            )
        };
        if got != expected {
            mismatches.push(format!(
                "TZ={tz:?} (instant {instant}): got {got}, Node gave {expected}"
            ));
        }
    }
    if mismatches.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} public-path mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    )
    .into())
}

fn vectors() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(include_str!(
        "fixtures/process-tz-dist-vectors.json"
    ))?)
}
