use scarlett_core::contracts::factory_dispatch_policy::SlotsInUse;
use scarlett_core::contracts::factory_dispatch_wake::DispatchLoop;
use scarlett_runtime::pg::factory_dispatch_cycle::{
    CycleClaims, CycleLease, claim_cycle, cycle_delay_ms,
};
use sqlx::PgPool;

#[derive(Clone, Debug, Default)]
pub struct LoopRun {
    pub cycles: Vec<CycleClaims>,
    pub next_delay_ms: i64,
}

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
