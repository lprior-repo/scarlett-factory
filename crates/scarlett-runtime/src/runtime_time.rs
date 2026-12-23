use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Current Unix timestamp in milliseconds, saturating values outside `i64` and using zero
/// when the system clock predates the Unix epoch.
pub(crate) fn unix_epoch_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, millis_since_epoch)
}

pub(crate) fn millis_since_epoch(elapsed: Duration) -> i64 {
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::millis_since_epoch;
    use std::time::Duration;

    #[test]
    fn epoch_milliseconds_truncate_and_saturate() {
        assert_eq!(millis_since_epoch(Duration::from_nanos(999_999)), 0);
        assert_eq!(millis_since_epoch(Duration::from_nanos(1_000_000)), 1);
        assert_eq!(millis_since_epoch(Duration::from_nanos(1_999_999)), 1);
        assert_eq!(
            millis_since_epoch(Duration::from_millis(u64::MAX)),
            i64::MAX
        );
    }
}
