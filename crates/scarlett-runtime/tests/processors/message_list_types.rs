use scarlett_runtime::processors::message_list::types::{ScarlettDbMessage, MessageSource};
use serde_json::Value;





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
