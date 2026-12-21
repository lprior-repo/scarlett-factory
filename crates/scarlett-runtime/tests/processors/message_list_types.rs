use scarlett_runtime::processors::message_list::types::{ScarlettDbMessage, MessageSource};
use serde_json::Value;

const VECTOR: &str = include_str!("fixtures/scarlett-db-message-vector.json");

#[test]
fn scarlett_db_message_round_trips_dist_shape() -> Result<(), String> {
    let vector: Value = serde_json::from_str(VECTOR).map_err(|error| error.to_string())?;
    let message = ScarlettDbMessage::from_value(&vector["input"])?;
    assert_eq!(message.id, "m1");
    assert_eq!(message.to_value(), vector["output"]);
    Ok(())
}

#[test]
fn message_source_accepts_every_dist_variant() {
    for (wire, expected) in [
        ("memory", MessageSource::Memory),
        ("response", MessageSource::Response),
        ("input", MessageSource::Input),
        ("system", MessageSource::System),
        ("context", MessageSource::Context),
        ("user", MessageSource::User),
    ] {
        assert_eq!(MessageSource::parse(wire), Some(expected), "wire {wire}");
    }
    assert_eq!(MessageSource::parse("bogus"), None);
}
