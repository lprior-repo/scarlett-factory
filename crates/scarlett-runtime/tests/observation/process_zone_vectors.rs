use scarlett_runtime::observation::observe::observer_datetime::{
    format_observer_date, format_observer_time, parse_zone, process_zone_from,
};
use scarlett_runtime::observation::observe::zone_footer::PosixZone;
use serde_json::Value;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;







#[test]
fn oversized_posix_offsets_are_rejected() {
    assert!(PosixZone::parse("EST167").is_some());
    assert!(PosixZone::parse("EST5EDT,M3.2.0,M11.1.0").is_some());
    assert!(PosixZone::parse("EST168").is_none());
    assert!(PosixZone::parse("EST9999999999999999999999").is_none());
    assert!(PosixZone::parse("EST5EDT,M3.2.0/9999999999999999999999,M11.1.0").is_none());
}
