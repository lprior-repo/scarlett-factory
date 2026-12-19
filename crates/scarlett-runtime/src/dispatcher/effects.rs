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
    fn write_clock_matches_inherent_now_ms() {
        assert_eq!(
            <SystemClock as WriteClock>::now_ms(&SystemClock),
            SystemClock::now_ms()
        );
    }
}

impl WriteClock for SystemClock {
    fn now_ms(&self) -> i64 {
        Self::now_ms()
    }
}
