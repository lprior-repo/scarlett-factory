use chrono::{Local, NaiveDateTime, TimeZone, Utc};
use scarlett_runtime::processors::message_list::created_at::CreatedAt;
use scarlett_runtime::processors::message_list::types::ScarlettDbMessage;
use serde_json::{Value, json};





#[test]
fn offset_timestamp_is_written_back_as_utc_through_message_round_trip() -> Result<(), String> {
    let wire = json!({
        "id": "m1",
        "role": "user",
        "createdAt": "2026-01-02T04:04:05+01:00",
        "content": { "format": 2, "parts": [] }
    });
    let message = ScarlettDbMessage::from_value(&wire)?;
    assert_eq!(message.to_value()["createdAt"], "2026-01-02T03:04:05.000Z");
    Ok(())
}

#[test]
fn offset_less_time_of_day_is_read_as_host_local_time() -> Result<(), String> {
    let naive = NaiveDateTime::parse_from_str("2026-01-02T04:04:05", "%Y-%m-%dT%H:%M:%S")
        .map_err(|error| error.to_string())?;
    let local = Local
        .from_local_datetime(&naive)
        .earliest()
        .ok_or("local time does not exist")?;
    let expected = local
        .with_timezone(&Utc)
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string();
    let wire = json!({
        "id": "m1",
        "role": "user",
        "createdAt": "2026-01-02T04:04:05",
        "content": { "format": 2, "parts": [] }
    });
    let message = ScarlettDbMessage::from_value(&wire)?;
    assert_eq!(message.to_value()["createdAt"], expected);
    Ok(())
}

#[test]
fn offset_less_extended_year_is_accepted_beyond_chrono_calendar() -> Result<(), String> {
    let wall = CreatedAt::parse("+262144-01-01T00:00:00").ok_or("should parse")?;
    let utc = CreatedAt::parse("+262144-01-01T00:00:00Z").ok_or("Z form should parse")?;
    assert!((wall.epoch_ms() - utc.epoch_ms()).abs() <= 14 * 3_600_000);
    Ok(())
}

#[test]
fn unparseable_created_at_is_rejected_by_message_from_value() {
    let wire = json!({
        "id": "m1",
        "role": "user",
        "createdAt": "not a date",
        "content": { "format": 2, "parts": [] }
    });
    assert!(ScarlettDbMessage::from_value(&wire).is_err());
}
