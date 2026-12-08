//! The PG-backed dispatch loop: `DispatchLoop` coalescing around one claim cycle and the idle delay.
//! Ported from `#runLoop` and `#cycle` in `rules/dispatcher.js`. A wake that arrives while a cycle
//! runs makes the loop run once more; otherwise the loop returns the delay before its next timer.

use crate::factory_dispatch_cycle::{CycleClaims, CycleLease, claim_cycle, cycle_delay_ms};
use mastra_contracts::factory_dispatch_policy::SlotsInUse;
use mastra_contracts::factory_dispatch_wake::DispatchLoop;
use sqlx::PgPool;

/// What one loop run did: the claims of each cycle it ran, and the delay until its next timer.
#[derive(Clone, Debug, Default)]
pub struct LoopRun {
    pub cycles: Vec<CycleClaims>,
    pub next_delay_ms: i64,
}

/// Runs cycles until no wake is pending. `wake_during_cycle(n)` is called after cycle `n` claims and
/// returns `true` when a wake arrives while it ran. The caller must have started the loop and woken it.
pub async fn run_loop(
    pool: &PgPool,
    state: &mut DispatchLoop,
    owner_id: &str,
    now_ms: i64,
    lease_ms: i64,
    mut wake_during_cycle: impl FnMut(usize) -> bool,
) -> Result<LoopRun, sqlx::Error> {
    let mut run = LoopRun::default();
    loop {
        state.begin_cycle();
        let lease = CycleLease {
            owner_id,
            now_ms,
            lease_expires_at_ms: now_ms + lease_ms,
        };
        let claims = claim_cycle(pool, lease, SlotsInUse::default()).await?;
        let busy = claims.busy;
        run.cycles.push(claims);
        if wake_during_cycle(run.cycles.len() - 1) {
            state.wake();
        }
        if !state.finish_cycle() {
            run.next_delay_ms = cycle_delay_ms(pool, now_ms, busy, None).await?;
            return Ok(run);
        }
    }
}
