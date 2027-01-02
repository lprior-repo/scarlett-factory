use crate::pg::factory_dispatch_cycle::{
    ClaimAudience, ClaimScope, CycleClaims, CycleLease, claim_cycle_for, cycle_delay_ms,
};
use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, Slot};
use scarlett_core::contracts::factory_dispatch_policy::DispatchLimits;
pub use scarlett_core::contracts::factory_dispatch_policy::LEASE_MS;
use scarlett_core::contracts::factory_dispatch_policy::SlotsInUse;
use scarlett_core::contracts::factory_dispatch_wake::{DispatchLoop, WakeAction};
use sqlx::PgPool;

use crate::dispatcher::pause::DispatchPause;
use crate::dispatcher::slots::{RunSlots, SlotsLedger};

#[derive(Debug)]
pub struct Dispatcher {
    owner: String,
    pool: PgPool,
    limits: DispatchLimits,
    ledger: SlotsLedger,
    loop_state: DispatchLoop,
    supported_only: bool,
    pause: DispatchPause,
}

impl Dispatcher {
    pub fn new(owner: impl Into<String>, pool: PgPool) -> Self {
        Self::with_limits(owner, pool, DispatchLimits::DEFAULT)
    }

    pub fn with_limits(owner: impl Into<String>, pool: PgPool, limits: DispatchLimits) -> Self {
        Self::with_ledger(owner, pool, limits, SlotsLedger::new())
    }

    pub fn with_ledger(
        owner: impl Into<String>,
        pool: PgPool,
        limits: DispatchLimits,
        ledger: SlotsLedger,
    ) -> Self {
        Self {
            owner: owner.into(),
            pool,
            limits,
            ledger,
            loop_state: DispatchLoop::default(),
            supported_only: false,
            pause: DispatchPause::disabled(),
        }
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn supported_claims_enabled(&self) -> bool {
        self.supported_only
    }

    pub fn with_supported_claims(mut self) -> Self {
        self.supported_only = true;
        self
    }

    pub fn with_pause(mut self, pause: DispatchPause) -> Self {
        self.pause = pause;
        self
    }

    /// Whether the pause switch held claims at its last check.
    pub fn paused(&self) -> bool {
        self.pause.is_paused()
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn limits(&self) -> DispatchLimits {
        self.limits
    }

    pub fn ledger(&self) -> &SlotsLedger {
        &self.ledger
    }

    pub fn slots(&self) -> SlotsInUse {
        self.ledger.snapshot()
    }

    pub fn run_slots(&self) -> RunSlots {
        RunSlots::new(&self.ledger, self.limits)
    }

    pub fn start(&mut self) {
        self.loop_state.start();
    }

    pub fn stop(&mut self) {
        self.loop_state.stop();
    }

    pub fn wake(&mut self) -> WakeAction {
        self.loop_state.wake()
    }

    pub fn finish_cycle(&mut self) -> bool {
        self.loop_state.finish_cycle()
    }

    pub async fn run_cycle(&mut self, now_ms: i64) -> Result<CycleClaims, sqlx::Error> {
        // A paused cycle still claims what it needs to settle or recover runs
        // that already executed.
        let scope = if self.pause.refresh().await {
            ClaimScope::ExecutedRuns
        } else {
            ClaimScope::All
        };
        let reservation = self.ledger.reserve_cycle(self.limits).ok_or_else(|| {
            sqlx::Error::Protocol("could not reserve dispatcher claim slots".to_owned())
        })?;
        let in_use = reservation.in_use();
        let claims = claim_cycle_for(
            &self.pool,
            self.cycle_lease(now_ms),
            in_use,
            self.limits,
            if self.supported_only { ClaimAudience::Supported } else { ClaimAudience::Unfiltered },
            scope,
        )
        .await?;
        let additional = Cycle::with_limits(in_use, self.limits)
            .additions_to(claims.slots)
            .ok_or_else(|| {
                sqlx::Error::Protocol("dispatch claims exceeded lane credit caps".to_owned())
            })?;
        if !reservation.commit(additional) {
            return Err(sqlx::Error::Protocol(
                "dispatch claims exceeded reserved slot capacity".to_owned(),
            ));
        }
        Ok(claims)
    }

    pub fn release(&self, slot: Slot) {
        self.ledger.release(slot);
    }

    pub async fn next_delay_ms(
        &self,
        now_ms: i64,
        busy: bool,
        reconcile_due_ms: Option<i64>,
    ) -> Result<i64, sqlx::Error> {
        cycle_delay_ms(&self.pool, now_ms, busy, reconcile_due_ms).await
    }

    pub fn cycle_lease(&self, now_ms: i64) -> CycleLease<'_> {
        CycleLease {
            owner_id: self.owner.as_str(),
            now_ms,
            lease_expires_at_ms: now_ms.checked_add(LEASE_MS).unwrap_or(i64::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Dispatcher, LEASE_MS};
    use sqlx::postgres::PgPoolOptions;

    #[tokio::test]
    async fn cycle_lease_expiry_does_not_wrap_at_integer_bounds() {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://localhost/scarlett")
            .unwrap();
        let dispatcher = Dispatcher::new("owner", pool);
        assert_eq!(
            dispatcher.cycle_lease(i64::MAX).lease_expires_at_ms,
            i64::MAX
        );
        assert_eq!(
            dispatcher.cycle_lease(i64::MIN).lease_expires_at_ms,
            i64::MIN + LEASE_MS
        );
    }
}
