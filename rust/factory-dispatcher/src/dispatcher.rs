//! The stateful dispatcher coordinator: one lease identity, the live slot counters and the wake
//! coalescing state, driving [`claim_cycle`] one cycle at a time.

use mastra_contracts::factory_dispatch_cycle::Slot;
use mastra_contracts::factory_dispatch_policy::SlotsInUse;
pub use mastra_contracts::factory_dispatch_policy::LEASE_MS;
use mastra_contracts::factory_dispatch_wake::{DispatchLoop, WakeAction};
use mastra_pg::factory_dispatch_cycle::{CycleClaims, CycleLease, claim_cycle, cycle_delay_ms};
use sqlx::PgPool;

/// One dispatcher worker: a stable `owner_id`, the PostgreSQL pool it claims against, the slots it
/// currently holds and the [`DispatchLoop`] that coalesces wakes.
///
/// A host drives it by calling [`Dispatcher::run_cycle`] to claim a batch, executing the claimed
/// work, then [`Dispatcher::release`] for each settled row. [`Dispatcher::wake`] records that new
/// work is available; [`Dispatcher::next_delay_ms`] gives the bounded poll interval for the next
/// idle cycle. Expired leases are reclaimed by the next [`Dispatcher::run_cycle`] from any worker,
/// so a killed worker's work is recovered without a separate cleanup pass.
#[derive(Debug)]
pub struct Dispatcher {
    owner: String,
    pool: PgPool,
    slots: SlotsInUse,
    loop_state: DispatchLoop,
}

impl Dispatcher {
    /// Builds a dispatcher for `owner` against `pool`, holding no slots and not yet started.
    pub fn new(owner: impl Into<String>, pool: PgPool) -> Self {
        Self {
            owner: owner.into(),
            pool,
            slots: SlotsInUse::default(),
            loop_state: DispatchLoop::default(),
        }
    }

    /// The identity stamped on every lease this dispatcher claims.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// The pool the dispatcher claims against.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The slots this dispatcher currently holds, across run, interactive and bookkeeping lanes.
    pub fn slots(&self) -> SlotsInUse {
        self.slots
    }

    /// Marks the loop started so wakes begin a cycle.
    pub fn start(&mut self) {
        self.loop_state.start();
    }

    /// Marks the loop stopping; later wakes are dropped and the current cycle finishes first.
    pub fn stop(&mut self) {
        self.loop_state.stop();
    }

    /// `wake()`: records that work is available. `StartCycle` means the loop was idle and a cycle
    /// should start now; `Coalesced` means a cycle is running and will run once more; `Ignored` means
    /// the dispatcher is not started or is stopping.
    pub fn wake(&mut self) -> WakeAction {
        self.loop_state.wake()
    }

    /// Called after each cycle. `true` means another cycle runs immediately because a wake arrived
    /// while this one ran; `false` means the loop goes idle.
    pub fn finish_cycle(&mut self) -> bool {
        self.loop_state.finish_cycle()
    }

    /// Runs one claim cycle from the slots this dispatcher currently holds, storing the resulting
    /// slot counters. Rows are leased to this dispatcher until `now_ms + LEASE_MS`.
    pub async fn run_cycle(&mut self, now_ms: i64) -> Result<CycleClaims, sqlx::Error> {
        let claims = claim_cycle(&self.pool, self.cycle_lease(now_ms), self.slots).await?;
        self.slots = claims.slots;
        Ok(claims)
    }

    /// Gives back the slot a settled row held, so the next cycle can claim more work.
    pub fn release(&mut self, slot: Slot) {
        self.slots.release(slot);
    }

    /// The bounded delay before the next cycle (`#cycle`): `POLL_MS` while busy, otherwise the
    /// earliest next claimable time (and an owed reconcile due time), clamped to the idle recheck
    /// window.
    pub async fn next_delay_ms(
        &self,
        now_ms: i64,
        busy: bool,
        reconcile_due_ms: Option<i64>,
    ) -> Result<i64, sqlx::Error> {
        cycle_delay_ms(&self.pool, now_ms, busy, reconcile_due_ms).await
    }

    /// Builds the [`CycleLease`] this dispatcher uses for a cycle at `now_ms`, for hosts that drive
    /// the claim stages themselves.
    pub fn cycle_lease(&self, now_ms: i64) -> CycleLease<'_> {
        CycleLease {
            owner_id: self.owner.as_str(),
            now_ms,
            lease_expires_at_ms: now_ms + LEASE_MS,
        }
    }
}