use std::time::{SystemTime, UNIX_EPOCH};

pub use mastra_contracts::factory_dispatch_settle::Settled;
pub use mastra_pg::factory_dispatch_settle::{
    DecisionEffects, DecisionStore, DispatchAttempt, Outcome, PgDecisionStore, SettleError,
    WriteClock, dispatch_decision,
};

pub const CLOCK_EPOCH_WARNING: &str = "[Factory] system clock is before the unix epoch";

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl SystemClock {
    pub fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as i64)
    }
}

impl WriteClock for SystemClock {
    fn now_ms(&self) -> i64 {
        Self::now_ms()
    }
}
