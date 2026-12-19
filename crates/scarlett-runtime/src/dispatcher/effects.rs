use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use crate::pg::factory_dispatch_settle::{
    DecisionEffects, DecisionStore, DispatchAttempt, Outcome, PgDecisionStore, SettleError,
    WriteClock, dispatch_decision,
};
pub use scarlett_core::contracts::factory_dispatch_settle::Settled;

pub const CLOCK_EPOCH_WARNING: &str = "[Factory] system clock is before the unix epoch";

static PRE_EPOCH_WARNED: std::sync::Once = std::sync::Once::new();

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

fn millis_since_epoch(elapsed: Duration) -> i64 {
    // A wrapping cast would yield a negative now_ms, making settlement writes
    // precede lease expiry and falsely marking every lease lost.
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

impl SystemClock {
    pub fn now_ms() -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(elapsed) => millis_since_epoch(elapsed),
            Err(_) => {
                PRE_EPOCH_WARNED.call_once(|| log::warn!("{CLOCK_EPOCH_WARNING}"));
                0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_future_clock_saturates_instead_of_wrapping_negative() {
        assert_eq!(
            millis_since_epoch(Duration::from_millis(u64::MAX)),
            i64::MAX
        );
    }

    #[test]
    fn settlement_clock_reports_current_epoch_milliseconds() {
        let before = SystemClock::now_ms();
        let written = WriteClock::now_ms(&SystemClock);
        let after = SystemClock::now_ms();
        assert!((before.min(after)..=before.max(after)).contains(&written));
    }

    #[test]
    fn settlement_clock_truncates_submillisecond_remainders() {
        assert_eq!(millis_since_epoch(Duration::from_nanos(999_999)), 0);
        assert_eq!(millis_since_epoch(Duration::from_nanos(1_000_000)), 1);
        assert_eq!(millis_since_epoch(Duration::from_nanos(1_999_999)), 1);
    }
}

impl WriteClock for SystemClock {
    fn now_ms(&self) -> i64 {
        Self::now_ms()
    }
}
