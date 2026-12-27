use chrono_tz::TZ_VARIANTS;
use scarlett_runtime::observation::observe::zone_footer::footer;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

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
