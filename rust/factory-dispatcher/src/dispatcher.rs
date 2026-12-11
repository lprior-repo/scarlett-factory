use mastra_contracts::factory_dispatch_cycle::Slot;
use mastra_contracts::factory_dispatch_policy::DispatchLimits;
pub use mastra_contracts::factory_dispatch_policy::LEASE_MS;
use mastra_contracts::factory_dispatch_policy::SlotsInUse;
use mastra_contracts::factory_dispatch_wake::{DispatchLoop, WakeAction};
use mastra_pg::factory_dispatch_cycle::{
    CycleClaims, CycleLease, claim_cycle_with_limits, cycle_delay_ms,
};
use sqlx::PgPool;

use crate::slots::{RunSlots, SlotsLedger};

#[derive(Debug)]
pub struct Dispatcher {
    owner: String,
    pool: PgPool,
    limits: DispatchLimits,
    ledger: SlotsLedger,
    loop_state: DispatchLoop,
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
        }
    }

    pub fn owner(&self) -> &str {
        &self.owner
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
        let claims = claim_cycle_with_limits(
            &self.pool,
            self.cycle_lease(now_ms),
            self.ledger.snapshot(),
            self.limits,
        )
        .await?;
        self.ledger.adopt(claims.slots);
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
            lease_expires_at_ms: now_ms + LEASE_MS,
        }
    }
}
