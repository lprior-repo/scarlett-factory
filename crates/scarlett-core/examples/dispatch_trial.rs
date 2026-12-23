//! M7 dispatch trial: repeatable benchmark of scarlett-core's pure dispatch kernel.
//!
//! Methodology
//! -----------
//! Each tier drives `BATCH_COMMANDS` commands through the real scheduler API:
//! `Cycle::plan` / `Cycle::request` / `Cycle::record_batch` / `Cycle::settle`, decision
//! routing via `decision_lane`, failure settlement via `settle_attempt`, outcome
//! settlement via the policy `settle`, and wake coalescing via `DispatchLoop`.
//!
//! Logical agents pace submissions with a deterministic per-agent in-flight cap;
//! completion latencies, failure codes and outcomes are synthetic splitmix64 draws on a
//! virtual clock, so the workload is byte-for-byte reproducible per seed. The virtual
//! clock only ever advances to the next deterministic event (deadline or submission
//! pacing), never to wall time.
//!
//! Measured samples per tier:
//! - `dispatch_iteration_ns`: wall-clock nanoseconds of the scheduler call sequence per
//!   productive iteration (plan + per-stage requests + record_batch + due settlements).
//!   Includes `Instant` timer overhead and queue bookkeeping glue; compare tiers
//!   relatively, do not read absolute numbers as hardware claims.
//! - `command_wait_ms`: virtual time from first submission to final settlement.
//! - `batch_virtual_ms`: virtual duration of one 64-command batch to full drain.
//! - `batch_wall_ns`: wall-clock nanoseconds of the whole 64-command batch loop on this
//!   host (grants, settlements, clock advancement and driver glue included).
//! - `individual_command_op_ns`: wall-clock nanoseconds of one standalone per-command
//!   pure-core operation (lane routing, fresh idle-cycle grant, settle, settlement replay)
//!   on the same recorded inputs.
//! - `individual_batch_sum_ns`: per-batch sum of the standalone operation wall-clocks.
//! - `batch_over_individual_permille`: `batch_wall_ns * 1000 / individual_batch_sum_ns`.
//!
//! Decision equivalence is asserted per settlement event: `decision_lane` recomputed from
//! the recorded provenance must equal the routed lane, `Stage::decision_lane` must agree
//! with that lane (PendingStarts is an Automated sub-stage), and `settle_attempt` /
//! `settle` replayed on the recorded inputs must equal the batch-path result.
//!
//! Percentiles are nearest-rank on sorted samples. No absolute speed assertion is made;
//! per-batch conservation invariants are asserted (grants == settlements, slots drain
//! to zero, peaks within dispatch limits).
//!
//! Bounded stress stimulus
//! -----------------------
//! After the per-tier benchmarks, a deterministic stress phase drives 100 commands
//! to exactly 100 completions, then injects 1000 further arrivals through the same
//! kernel under the same per-agent in-flight caps. Every dispatch rejection (no
//! slot capacity), retry (non-terminal failure re-grant), renewal (postponed
//! re-grant and delivery-generation advance) and final settlement is accounted,
//! and conservation invariants are asserted: submissions == 100 + 1000 arrivals,
//! grants == final settlements + retries + postpones, settle calls == grants,
//! peaks within dispatch limits, slots drained to zero, attempts <= MAX_ATTEMPTS,
//! and per-event decision/settlement equivalence. The whole stimulus runs on one
//! seed with a virtual-time budget, so it is byte-for-byte reproducible.
//!
//! Run: `cargo run --release -p scarlett-core --example dispatch_trial`

use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, Pool, STAGES, Slot, Stage};
use scarlett_core::contracts::factory_dispatch_errors::FailureCode;
use scarlett_core::contracts::factory_dispatch_policy::{
    BOOKKEEPING_MAX_IN_FLIGHT, DEFAULT_MAX_IN_FLIGHT, DecisionLane, DecisionProvenance,
    DispatchLimits, DispatchOutcome, MAX_INTERACTIVE_IN_FLIGHT, Settlement, SlotsInUse,
    decision_lane, settle,
};
use scarlett_core::contracts::factory_dispatch_settle::{AttemptError, Settled, settle_attempt};
use scarlett_core::contracts::factory_dispatch_shadow::{
    Input as ShadowInput, compare as compare_shadow_scheduler,
};
use scarlett_core::contracts::factory_dispatch_wake::{DispatchLoop, WakeAction};
use serde_json::{Value, json};
use std::time::Instant;

// The stress stimulus lives beside this file; `#[path]` keeps Cargo from
// discovering it as a separate example target.
#[path = "dispatch_trial/stress.rs"]
mod stress;

const BATCH_COMMANDS: usize = 64;
const AGENT_TIERS: [usize; 4] = [1, 8, 32, 100];
const AGENT_IN_FLIGHT_CAP: u16 = 2;
const BATCHES_PER_TIER: usize = 400;
const WARMUP_ITERATIONS: usize = 32;
const SEED_BASE: u64 = 0x4D37_5F41_5443_4821;
const VIRTUAL_EPOCH_MS: i64 = 1_796_644_800_000;
const MAX_ACTIVE_SLOTS: usize =
    DEFAULT_MAX_IN_FLIGHT + MAX_INTERACTIVE_IN_FLIGHT + BOOKKEEPING_MAX_IN_FLIGHT;

const DECISION_TYPES: [&str; 4] = ["invokeSkill", "sendMessage", "signalActivity", "transition"];
const RETRYABLE_CODES: [FailureCode; 5] = [
    FailureCode::SessionUnavailable,
    FailureCode::RunIncomplete,
    FailureCode::Unknown,
    FailureCode::RepositoryCloneFailed,
    FailureCode::NotificationDeliveryFailed,
];

struct Command {
    agent: u32,
    stage: Stage,
    attempts: i64,
    duration_ms: i64,
    interval_ms: i64,
    submit_ms: i64,
    prov: DecisionProvenance,
    decision_type: &'static str,
    idle_behavior: Option<&'static str>,
    lane: DecisionLane,
}

/// One settlement event, replayed standalone through the same pure functions.
#[derive(Clone)]
enum Replay {
    /// `settle_attempt(error, attempts, now_ms, executed)` and its batch-path result.
    Attempt(AttemptError, i64, i64, bool, Settled),
    /// `settle(outcome, attempts)` and its batch-path result.
    Outcome(DispatchOutcome, i64, Settlement),
}

#[derive(Clone)]
struct SettlementRecord {
    k: usize,
    lane: DecisionLane,
    replay: Replay,
}

/// splitmix64: deterministic, allocation-free, no external crate needed.
struct Rng(u64);

impl Rng {
    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    fn range(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
}

#[inline]
fn stage_idx(stage: Stage) -> usize {
    match stage {
        Stage::PendingStarts => 0,
        Stage::Interactive => 1,
        Stage::Automated => 2,
        Stage::Bookkeeping => 3,
    }
}

#[inline]
fn pool_idx(pool: Pool) -> usize {
    match pool {
        Pool::Run => 0,
        Pool::Interactive => 1,
        Pool::Bookkeeping => 2,
        Pool::Background => 3,
    }
}

#[inline]
fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((p * sorted.len() as f64).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[idx]
}

#[inline]
fn mean(sorted: &[u64]) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.iter().sum::<u64>() as f64 / sorted.len() as f64
}

fn stats(sorted: &[u64]) -> Value {
    json!({
        "samples": sorted.len(),
        "mean": mean(sorted),
        "p50": percentile(sorted, 0.50),
        "p95": percentile(sorted, 0.95),
        "p99": percentile(sorted, 0.99),
    })
}

/// Draw one synthetic command (provenance, lane, stage, pacing) from `rng`.
/// The draw order is part of the trial's reproducibility contract.
fn draw_command(rng: &mut Rng, agent: u32) -> Command {
    let provenance = DecisionProvenance {
        github_actor: rng.range(2) == 0,
        human: rng.range(2) == 0,
        trusted: rng.range(2) == 0,
        factory_authored: rng.range(8) == 0,
        root_event: rng.range(2) == 0,
    };
    let idle_behavior: Option<&'static str> = if rng.range(4) == 0 {
        Some("persist")
    } else {
        None
    };
    let decision_type = DECISION_TYPES[rng.range(DECISION_TYPES.len() as u64) as usize];
    let lane = decision_lane(decision_type, idle_behavior, &provenance);
    let stage = match lane {
        DecisionLane::Interactive => Stage::Interactive,
        DecisionLane::Bookkeeping => Stage::Bookkeeping,
        DecisionLane::Automated => {
            if rng.range(4) == 0 {
                Stage::PendingStarts
            } else {
                Stage::Automated
            }
        }
    };
    Command {
        agent,
        stage,
        attempts: 1 + rng.range(4) as i64,
        duration_ms: 250 + rng.range(1_750) as i64,
        interval_ms: 50 + rng.range(450) as i64,
        submit_ms: i64::MIN,
        prov: provenance,
        decision_type,
        idle_behavior,
        lane,
    }
}

/// Mismatch ledger: [lane recompute, stage lane agreement, settlement replay].
type Mismatches = [u64; 3];

/// Standalone replay of one recorded settlement through the same pure functions:
/// lane recompute, stage agreement, a fresh idle-cycle grant + settle, and the
/// recorded settlement input fed back through `settle_attempt`/`settle`. Returns
/// the operation wall-clock in nanoseconds and accumulates mismatches.
fn replay_settlement(cmd: &Command, rec: &SettlementRecord, mism: &mut Mismatches) -> u64 {
    let t0 = Instant::now();
    let recomputed_lane = decision_lane(cmd.decision_type, cmd.idle_behavior, &cmd.prov);
    if recomputed_lane != rec.lane {
        mism[0] += 1;
    }
    let stage_lane_agrees = match cmd.stage {
        Stage::PendingStarts => rec.lane == DecisionLane::Automated,
        _ => cmd.stage.decision_lane() == Some(rec.lane),
    };
    if !stage_lane_agrees {
        mism[1] += 1;
    }
    let mut ind_cycle = Cycle::new(SlotsInUse::default());
    let request = ind_cycle
        .request(cmd.stage)
        .expect("fresh idle cycle always has capacity");
    let grant = ind_cycle.record_batch(request, 1);
    debug_assert_eq!(grant.len(), 1);
    let pool = match grant.into_iter().next().expect("single-slot grant") {
        Slot::Run => Pool::Run,
        Slot::Interactive => Pool::Interactive,
        Slot::Bookkeeping => Pool::Bookkeeping,
    };
    assert!(ind_cycle.settle(pool));
    match &rec.replay {
        Replay::Attempt(error, attempts, now_ms, executed, expected) => {
            let got = settle_attempt(error.clone(), *attempts, *now_ms, *executed)
                .expect("static redaction patterns compile");
            if &got != expected {
                mism[2] += 1;
            }
        }
        Replay::Outcome(outcome, attempts, expected) => {
            if settle(*outcome, *attempts) != *expected {
                mism[2] += 1;
            }
        }
    }
    t0.elapsed().as_nanos() as u64
}

fn run_tier(agents: usize, seed: u64) -> Value {
    let mut rng = Rng(seed);
    let limits = DispatchLimits::DEFAULT;

    let mut cmds = [const {
        Command {
            agent: 0,
            stage: Stage::PendingStarts,
            attempts: 1,
            duration_ms: 0,
            interval_ms: 0,
            submit_ms: 0,
            prov: DecisionProvenance {
                github_actor: false,
                human: false,
                trusted: false,
                factory_authored: false,
                root_event: false,
            },
            decision_type: DECISION_TYPES[0],
            idle_behavior: None,
            lane: DecisionLane::Bookkeeping,
        }
    }; BATCH_COMMANDS];
    let mut in_flight = [0u16; 100];
    let mut next_submit = [0i64; 100];
    let mut agent_head = [0u32; 100];
    let mut agent_count = [0usize; 100];
    let mut stage_queue: [Vec<u32>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let mut stage_head = [0usize; 4];
    let mut stage_len = [0usize; 4];
    let mut active: [(i64, u32, Pool); MAX_ACTIVE_SLOTS] = [(0, 0, Pool::Run); MAX_ACTIVE_SLOTS];
    let mut active_len = 0usize;
    debug_assert_eq!(active_len, 0, "trial starts with no active commands");

    let mut cycle = Cycle::new(SlotsInUse::default());
    debug_assert!(!cycle.busy(), "trial starts with an idle kernel");
    let mut dispatch_loop = DispatchLoop::default();

    let mut submitted = 0u64;
    let mut granted = 0u64;
    let mut completed = 0u64;
    let mut superseded = 0u64;
    let mut terminal_failed = 0u64;
    let mut retries = 0u64;
    let mut postpones = 0u64;
    let mut settle_calls = 0u64;
    let mut advance_gen = 0u64;
    let mut pending_left = 0u64;
    let mut grants_per_pool = [0u64; 4];
    let mut peak = [0usize; 3];
    let mut wake_counts = [0u64; 3];
    let mut batch_end_slots_zero = true;
    let mut settle_replays = 0u64;
    let mut lane_mismatches = 0u64;
    let mut stage_lane_mismatches = 0u64;
    let mut settle_mismatches = 0u64;
    let mut shadow_scheduler_samples = 0u64;
    let mut shadow_scheduler_mismatches = 0u64;

    let mut iter_ns: Vec<u64> = Vec::with_capacity(BATCHES_PER_TIER * 160);
    let mut waits_ms: Vec<u64> = Vec::with_capacity(BATCHES_PER_TIER * BATCH_COMMANDS);
    let mut batch_ms: Vec<u64> = Vec::with_capacity(BATCHES_PER_TIER);
    let mut batch_records: Vec<SettlementRecord> = Vec::with_capacity(BATCHES_PER_TIER * 320);
    let mut batch_wall_ns: Vec<u64> = Vec::with_capacity(BATCHES_PER_TIER);
    let mut individual_ops_ns: Vec<u64> =
        Vec::with_capacity(BATCHES_PER_TIER * (BATCH_COMMANDS + 256));
    let mut individual_batch_ns: Vec<u64> = Vec::with_capacity(BATCHES_PER_TIER);

    let mut now_ms = VIRTUAL_EPOCH_MS;
    let mut worked_iterations = 0usize;

    for _batch in 0..BATCHES_PER_TIER {
        // Deterministic command generation for this batch (draw order unchanged).
        for (k, cmd_slot) in cmds.iter_mut().enumerate() {
            *cmd_slot = draw_command(&mut rng, (k % agents) as u32);
        }

        // Reset per-batch state (buffers are reused, no per-batch allocation).
        cycle = Cycle::new(SlotsInUse::default());
        batch_records.clear();
        active_len = 0;
        for si in 0..4 {
            stage_queue[si].clear();
            stage_head[si] = 0;
            stage_len[si] = 0;
        }
        for a in 0..agents {
            in_flight[a] = 0;
            next_submit[a] = now_ms;
            agent_head[a] = 0;
            agent_count[a] = if a < BATCH_COMMANDS {
                (BATCH_COMMANDS - a).div_ceil(agents)
            } else {
                0
            };
        }
        let batch_start_ms = now_ms;
        let mut batch_granted = 0u64;
        let mut batch_settled_final = 0u64;
        let mut batch_regrants = 0u64;
        let mut plan_checked = false;

        let t_batch = Instant::now();
        dispatch_loop.start();
        loop {
            let action = dispatch_loop.wake();
            match action {
                WakeAction::StartCycle => wake_counts[0] += 1,
                WakeAction::Coalesced => wake_counts[1] += 1,
                WakeAction::Ignored => {
                    wake_counts[2] += 1;
                    break;
                }
            }
            dispatch_loop.begin_cycle();

            let mut worked = false;
            let mut submitted_any = false;

            // --- measured scheduler iteration ---
            let shadow_input = ShadowInput {
                slots: cycle.slots(),
                limits,
                queued: std::array::from_fn(|si| stage_len[si].saturating_sub(stage_head[si])),
            };
            let shadow_comparison = compare_shadow_scheduler(shadow_input);
            let t0 = Instant::now();
            let plan = cycle.plan();
            if !plan_checked {
                // Cross-check plan() against request() once per batch.
                for &stage in STAGES.iter() {
                    let from_request = cycle.request(stage).map(|r| r.limit);
                    let from_plan = match stage {
                        Stage::PendingStarts => plan.pending_starts,
                        Stage::Interactive => plan.interactive,
                        Stage::Automated => plan.automated,
                        Stage::Bookkeeping => plan.bookkeeping,
                    };
                    debug_assert_eq!(from_request, from_plan);
                }
                plan_checked = true;
            }

            let mut actual_stage_grants = [0usize; 4];
            for &stage in STAGES.iter() {
                let si = stage_idx(stage);
                let pending = stage_len[si].saturating_sub(stage_head[si]);
                if pending == 0 {
                    continue;
                }
                let capacity = match stage {
                    Stage::PendingStarts => plan.pending_starts,
                    Stage::Interactive => plan.interactive,
                    Stage::Automated => plan.automated,
                    Stage::Bookkeeping => plan.bookkeeping,
                };
                let Some(limit) = capacity.filter(|&l| l > 0) else {
                    continue;
                };
                let Some(request) = cycle.request(stage) else {
                    continue;
                };
                let claimed = limit.min(pending).min(request.limit);
                if claimed == 0 {
                    continue;
                }
                let batch = cycle.record_batch(request, claimed);
                actual_stage_grants[si] = batch.len();
                debug_assert_eq!(batch.len(), claimed);
                for slot in batch.iter() {
                    let k = stage_queue[si][stage_head[si]] as usize;
                    stage_head[si] += 1;
                    let pool = match slot {
                        Slot::Run => Pool::Run,
                        Slot::Interactive => Pool::Interactive,
                        Slot::Bookkeeping => Pool::Bookkeeping,
                    };
                    active[active_len] = (now_ms + cmds[k].duration_ms, k as u32, pool);
                    active_len += 1;
                    debug_assert!(active_len <= MAX_ACTIVE_SLOTS);
                    grants_per_pool[pool_idx(pool)] += 1;
                    granted += 1;
                    batch_granted += 1;
                    worked = true;
                }
                let slots = cycle.slots();
                if slots.run > peak[0] {
                    peak[0] = slots.run;
                }
                if slots.interactive > peak[1] {
                    peak[1] = slots.interactive;
                }
                if slots.bookkeeping > peak[2] {
                    peak[2] = slots.bookkeeping;
                }
            }
            let slots_after_claims = cycle.slots();

            // Settle every command whose virtual deadline has passed.
            let mut i = 0;
            while i < active_len {
                let (deadline, k, pool) = active[i];
                if deadline > now_ms {
                    i += 1;
                    continue;
                }
                worked = true;
                let ki = k as usize;
                let released = cycle.settle(pool);
                debug_assert!(released);
                settle_calls += u64::from(released);

                let r = rng.range(100);
                let mut is_final = false;
                if r < 8 {
                    let error = if r < 6 {
                        AttemptError::Failed {
                            code: RETRYABLE_CODES[rng.range(RETRYABLE_CODES.len() as u64) as usize],
                            rule_rejected_settled: false,
                            message: "dispatch_trial synthetic failure".to_owned(),
                        }
                    } else {
                        AttemptError::Postponed {
                            available_at_ms: None,
                        }
                    };
                    let settled = settle_attempt(error.clone(), cmds[ki].attempts, now_ms, true)
                        .expect("static redaction patterns compile");
                    batch_records.push(SettlementRecord {
                        k: ki,
                        lane: cmds[ki].lane,
                        replay: Replay::Attempt(
                            error,
                            cmds[ki].attempts,
                            now_ms,
                            true,
                            settled.clone(),
                        ),
                    });
                    settle_replays += 1;
                    match settled {
                        Settled::Superseded => {
                            superseded += 1;
                            batch_settled_final += 1;
                            is_final = true;
                            waits_ms.push((now_ms - cmds[ki].submit_ms).max(0) as u64);
                        }
                        Settled::Postponed { available_at_ms } => {
                            postpones += 1;
                            batch_regrants += 1;
                            let si = stage_idx(cmds[ki].stage);
                            stage_queue[si].push(ki as u32);
                            stage_len[si] += 1;
                            let a = cmds[ki].agent as usize;
                            if next_submit[a] < available_at_ms {
                                next_submit[a] = available_at_ms;
                            }
                        }
                        Settled::Failed(f) => {
                            if f.terminal {
                                terminal_failed += 1;
                                batch_settled_final += 1;
                                is_final = true;
                                waits_ms.push((now_ms - cmds[ki].submit_ms).max(0) as u64);
                            } else {
                                retries += 1;
                                batch_regrants += 1;
                                cmds[ki].attempts += 1;
                                let si = stage_idx(cmds[ki].stage);
                                stage_queue[si].push(ki as u32);
                                stage_len[si] += 1;
                                let a = cmds[ki].agent as usize;
                                if next_submit[a] < f.available_at_ms {
                                    next_submit[a] = f.available_at_ms;
                                }
                                if f.advance_delivery_generation {
                                    advance_gen += 1;
                                }
                            }
                        }
                    }
                } else {
                    let outcome = if r < 9 {
                        DispatchOutcome::Superseded
                    } else {
                        DispatchOutcome::Completed
                    };
                    let settled_outcome = settle(outcome, cmds[ki].attempts);
                    batch_records.push(SettlementRecord {
                        k: ki,
                        lane: cmds[ki].lane,
                        replay: Replay::Outcome(outcome, cmds[ki].attempts, settled_outcome),
                    });
                    settle_replays += 1;
                    match settled_outcome {
                        Settlement::Completed => {
                            completed += 1;
                            batch_settled_final += 1;
                            is_final = true;
                            waits_ms.push((now_ms - cmds[ki].submit_ms).max(0) as u64);
                        }
                        Settlement::Superseded => {
                            superseded += 1;
                            batch_settled_final += 1;
                            is_final = true;
                            waits_ms.push((now_ms - cmds[ki].submit_ms).max(0) as u64);
                        }
                        _ => unreachable!("Completed/Superseded outcomes settle to themselves"),
                    }
                }

                // in_flight tracks submitted-not-finally-settled; retried and
                // postponed commands stay in flight until their final settlement.
                if is_final {
                    in_flight[cmds[ki].agent as usize] -= 1;
                }
                active[i] = active[active_len - 1];
                active_len -= 1;
            }

            let dt_ns = t0.elapsed().as_nanos() as u64;
            shadow_scheduler_samples += 1;
            if !shadow_comparison.matches()
                || shadow_comparison.production.grants_by_stage != actual_stage_grants
                || shadow_comparison.production.slots_after != slots_after_claims
            {
                shadow_scheduler_mismatches += 1;
            }
            if worked {
                worked_iterations += 1;
                if worked_iterations > WARMUP_ITERATIONS {
                    iter_ns.push(dt_ns);
                }
            }

            // Occasional external wake, coalesced by the real DispatchLoop.
            if rng.range(4) == 0 {
                match dispatch_loop.wake() {
                    WakeAction::StartCycle => wake_counts[0] += 1,
                    WakeAction::Coalesced => wake_counts[1] += 1,
                    WakeAction::Ignored => wake_counts[2] += 1,
                }
            }
            let _again = dispatch_loop.finish_cycle();

            // Workload driver (unmeasured): submit eligible agent commands.
            for a in 0..agents {
                if agent_head[a] >= agent_count[a] as u32 {
                    continue;
                }
                while in_flight[a] < AGENT_IN_FLIGHT_CAP
                    && agent_head[a] < agent_count[a] as u32
                    && next_submit[a] <= now_ms
                {
                    // Agent a owns command indices a, a+agents, a+2*agents, ...
                    let k = a + agent_head[a] as usize * agents;
                    debug_assert!(k < BATCH_COMMANDS);
                    cmds[k].submit_ms = now_ms;
                    let si = stage_idx(cmds[k].stage);
                    stage_queue[si].push(k as u32);
                    stage_len[si] += 1;
                    agent_head[a] += 1;
                    in_flight[a] += 1;
                    submitted += 1;
                    submitted_any = true;
                    next_submit[a] = now_ms + cmds[k].interval_ms;
                }
            }

            if batch_settled_final == BATCH_COMMANDS as u64 && active_len == 0 && !cycle.busy() {
                let slots = cycle.slots();
                if slots != SlotsInUse::default() {
                    batch_end_slots_zero = false;
                }
                debug_assert_eq!(batch_granted, BATCH_COMMANDS as u64 + batch_regrants);
                dispatch_loop.stop();
                break;
            }

            // Advance the virtual clock to the next deterministic event.
            let mut next_event = active[..active_len]
                .iter()
                .fold(i64::MAX, |m, e| m.min(e.0));
            for a in 0..agents {
                if agent_head[a] < agent_count[a] as u32
                    && in_flight[a] < AGENT_IN_FLIGHT_CAP
                    && next_submit[a] > now_ms
                {
                    next_event = next_event.min(next_submit[a]);
                }
            }
            // Queued commands need another scheduler pass without advancing the clock.
            if (0..4).any(|si| stage_head[si] < stage_len[si]) {
                next_event = next_event.min(now_ms);
            }
            if next_event == i64::MAX {
                let unsubmitted: u32 = (0..agents)
                    .map(|a| agent_count[a].saturating_sub(agent_head[a] as usize))
                    .sum::<usize>() as u32;
                let queued: u32 = (0..4)
                    .map(|si| (stage_len[si] - stage_head[si]) as u32)
                    .sum();
                pending_left += u64::from(unsubmitted + queued);
                dispatch_loop.stop();
                break;
            }
            if next_event > now_ms {
                now_ms = next_event;
            } else if !worked && !submitted_any {
                // Clock cannot advance and nothing moved: force progress via the
                // nearest active deadline, or declare the batch stuck.
                if active_len > 0 {
                    let nearest = active[..active_len]
                        .iter()
                        .fold(i64::MAX, |m, e| m.min(e.0));
                    now_ms = now_ms.max(nearest);
                } else {
                    let unsubmitted: u32 = (0..agents)
                        .map(|a| agent_count[a].saturating_sub(agent_head[a] as usize))
                        .sum::<usize>() as u32;
                    let queued: u32 = (0..4)
                        .map(|si| (stage_len[si] - stage_head[si]) as u32)
                        .sum();
                    pending_left += u64::from(unsubmitted + queued);
                    dispatch_loop.stop();
                    break;
                }
            }
        }

        batch_wall_ns.push(t_batch.elapsed().as_nanos() as u64);
        batch_ms.push((now_ms - batch_start_ms) as u64);

        // Standalone equivalent operations for this batch: per-command lane routing,
        // fresh idle-cycle grant, settle, and settlement replay on the recorded inputs.
        let mut tier_mism = [lane_mismatches, stage_lane_mismatches, settle_mismatches];
        let mut ind_batch_ns = 0u64;
        for rec in batch_records.iter() {
            let op_ns = replay_settlement(&cmds[rec.k], rec, &mut tier_mism);
            individual_ops_ns.push(op_ns);
            ind_batch_ns += op_ns;
        }
        lane_mismatches = tier_mism[0];
        stage_lane_mismatches = tier_mism[1];
        settle_mismatches = tier_mism[2];
        individual_batch_ns.push(ind_batch_ns);
    }

    // Tier-level conservation invariants (correctness, not speed).
    let final_settled = completed + superseded + terminal_failed;
    assert_eq!(
        submitted, final_settled,
        "every command must reach a final state"
    );
    assert!(granted >= submitted, "re-grants only add to initial grants");
    assert_eq!(
        granted,
        final_settled + retries + postpones,
        "grants = final settlements + re-grants from retries/postpones"
    );
    assert_eq!(submitted, (BATCHES_PER_TIER * BATCH_COMMANDS) as u64);
    assert_eq!(
        grants_per_pool[0] + grants_per_pool[1] + grants_per_pool[2],
        granted,
        "pool grants must sum to total grants"
    );
    assert_eq!(settle_calls, granted, "settle calls must match grants");
    assert_eq!(pending_left, 0, "no command may be left unsubmitted");
    assert!(batch_end_slots_zero, "slots must drain to zero each batch");
    assert!(
        peak[0] <= limits.max_in_flight,
        "run lane peak within limits"
    );
    assert!(
        peak[1] <= limits.max_interactive_in_flight,
        "interactive peak within limits"
    );
    assert!(
        peak[2] <= BOOKKEEPING_MAX_IN_FLIGHT,
        "bookkeeping peak within limits"
    );
    assert_eq!(batch_ms.len(), BATCHES_PER_TIER);
    assert!(!iter_ns.is_empty());
    assert_eq!(
        settle_replays, settle_calls,
        "every settlement event must replay exactly once"
    );
    assert!(
        shadow_scheduler_samples >= BATCHES_PER_TIER as u64,
        "shadow scheduler must compare every batch pass"
    );
    assert_eq!(
        shadow_scheduler_mismatches, 0,
        "shadow scheduler must match production decisions"
    );
    assert_eq!(
        lane_mismatches, 0,
        "decision_lane recomputation must match the routed lane"
    );
    assert_eq!(
        stage_lane_mismatches, 0,
        "Stage::decision_lane must agree with the routed lane"
    );
    assert_eq!(
        settle_mismatches, 0,
        "standalone settlement replay must equal the batch-path result"
    );
    assert_eq!(batch_wall_ns.len(), BATCHES_PER_TIER);
    assert_eq!(individual_batch_ns.len(), BATCHES_PER_TIER);
    assert!(!individual_ops_ns.is_empty());
    assert!(
        batch_wall_ns.iter().all(|&ns| ns > 0),
        "batch wall-clock must be measurable"
    );
    assert!(
        individual_batch_ns.iter().all(|&ns| ns > 0),
        "individual operation sums must be measurable"
    );

    let ratio_permille: Vec<u64> = batch_wall_ns
        .iter()
        .zip(individual_batch_ns.iter())
        .map(|(&wall, &sum)| {
            if sum == 0 {
                0
            } else {
                wall.saturating_mul(1000) / sum
            }
        })
        .collect();

    let mut iter_sorted = iter_ns;
    iter_sorted.sort_unstable();
    let mut waits_sorted = waits_ms;
    waits_sorted.sort_unstable();
    let mut batch_sorted = batch_ms;
    batch_sorted.sort_unstable();
    let mut batch_wall_sorted = batch_wall_ns;
    batch_wall_sorted.sort_unstable();
    let mut ops_sorted = individual_ops_ns;
    ops_sorted.sort_unstable();
    let mut ind_batch_sorted = individual_batch_ns;
    ind_batch_sorted.sort_unstable();
    let mut ratio_sorted = ratio_permille;
    ratio_sorted.sort_unstable();

    json!({
        "logical_agents": agents,
        "seed": seed,
        "batches": BATCHES_PER_TIER,
        "commands_per_batch": BATCH_COMMANDS,
        "agent_in_flight_cap": AGENT_IN_FLIGHT_CAP,
        "commands_submitted": submitted,
        "commands_granted": granted,
        "commands_completed": completed,
        "commands_superseded": superseded,
        "commands_failed_terminal": terminal_failed,
        "commands_retried": retries,
        "commands_postponed": postpones,
        "delivery_generation_advances": advance_gen,
        "grants_per_pool": {
            "run": grants_per_pool[0],
            "interactive": grants_per_pool[1],
            "bookkeeping": grants_per_pool[2],
        },
        "peak_in_flight": {
            "run": peak[0],
            "interactive": peak[1],
            "bookkeeping": peak[2],
        },
        "wake_actions": {
            "start_cycle": wake_counts[0],
            "coalesced": wake_counts[1],
            "ignored": wake_counts[2],
        },
        "dispatch_iteration_ns": stats(&iter_sorted),
        "command_wait_ms": stats(&waits_sorted),
        "batch_virtual_ms": stats(&batch_sorted),
        "batch_wall_ns": stats(&batch_wall_sorted),
        "individual_command_op_ns": stats(&ops_sorted),
        "individual_batch_sum_ns": stats(&ind_batch_sorted),
        "batch_over_individual_permille": stats(&ratio_sorted),
        "shadow_scheduler_comparison": {
            "samples": shadow_scheduler_samples,
            "mismatches": shadow_scheduler_mismatches,
            "matches": shadow_scheduler_mismatches == 0,
        },
        "decision_equivalence": {
            "lane_recompute_mismatches": lane_mismatches,
            "stage_lane_mismatches": stage_lane_mismatches,
            "settlement_replay_mismatches": settle_mismatches,
            "settlement_replays": settle_replays,
        },
    })
}

fn main() {
    let mut tiers = Vec::with_capacity(AGENT_TIERS.len());
    for (i, &agents) in AGENT_TIERS.iter().enumerate() {
        let seed = SEED_BASE ^ (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        tiers.push(run_tier(agents, seed));
    }
    let stress_report = stress::run_stress();

    let report = json!({
        "trial": "dispatch_trial",
        "kernel": "scarlett_core::contracts::factory_dispatch_cycle (pure dispatch kernel)",
        "batches_per_tier": BATCHES_PER_TIER,
        "batch_commands": BATCH_COMMANDS,
        "agent_tiers": AGENT_TIERS,
        "agent_in_flight_cap": AGENT_IN_FLIGHT_CAP,
        "warmup_iterations_dropped": WARMUP_ITERATIONS,
        "percentile_method": "nearest-rank on sorted samples",
        "dispatch_limits": {
            "max_in_flight": DEFAULT_MAX_IN_FLIGHT,
            "max_interactive_in_flight": MAX_INTERACTIVE_IN_FLIGHT,
            "bookkeeping_max_in_flight": BOOKKEEPING_MAX_IN_FLIGHT,
        },
        "batch_wall_clock_comparison": {
            "method": "Per batch: wall-clock of the whole 64-command scheduler loop (batch_wall_ns) versus the sum of standalone per-command pure-core operations over the same recorded inputs (individual_command_op_ns / individual_batch_sum_ns); batch_over_individual_permille = batch_wall * 1000 / individual_batch_sum.",
            "decision_equivalence_asserted": "Per settlement event: decision_lane recomputed from recorded provenance equals the routed lane; Stage::decision_lane agrees with the lane (PendingStarts is an Automated sub-stage); settle_attempt/settle replayed on recorded inputs equals the batch-path result. Any mismatch aborts the run.",
            "shadow_scheduler_asserted": "At every scheduler pass, an independent pure shadow policy receives the exact in-use slots, limits and queued counts from the production loop before claims; per-stage grants and resulting slots are compared. No database, lease, dispatch, persistence or external mutation is reachable from the shadow path.",
            "shadow_scheduler_comparison_timing": "shadow work is outside dispatch_iteration_ns but included in batch_wall_ns; batch wall-clock therefore includes pure shadow-analysis overhead and is not a production dispatch cost measurement.",
            "boundaries": [
                "Individual operations run each command through a fresh idle Cycle with a single-command grant: no slot contention, no queueing, no wake coalescing. The batch pass includes all of those plus virtual-clock advancement and settlement-branch glue, so the permille ratio is not a clean speedup claim.",
                "batch_wall_ns includes per-batch command generation, state reset, driver submission loop and clock advancement; individual_command_op_ns includes fresh Cycle construction and regex redaction inside settle_attempt for failure draws.",
                "Settlement replay feeds recorded inputs back through the same pure functions and compares to the batch-path result: it verifies wiring and function application, not independent synthetic draw generation.",
                "Single-threaded, single-run wall-clock on this host; Instant overhead dominates per-command samples; compare distributions relatively only.",
                "Virtual-clock metrics (command_wait_ms, batch_virtual_ms) are deterministic and independent of host wall-clock noise; the two timing families must not be conflated.",
            ],
        },
        "tiers": tiers,
        "stress": stress_report,
        "limitations": [
            "In-process pure-kernel timing: measures scarlett-core dispatch calls (plan/request/record_batch/settle) on one thread; excludes real agent I/O, provider latency, persistence and network wake delivery.",
            "Virtual completion latencies, failure codes and outcomes are synthetic splitmix64 draws; they characterize scheduler accounting, not production workloads.",
            "dispatch_iteration_ns includes Instant timer overhead (tens of ns) and queue bookkeeping glue; use tier-relative comparison only, no absolute hardware claim is made.",
            "Percentiles are nearest-rank on sorted samples of a single run; no confidence intervals or run-to-run variance is reported.",
            "All tiers share the default dispatch limits (10 run / 2 interactive / 4 bookkeeping); tier differences reflect logical-agent submission pacing and slot contention only.",
            "Retry/postpone settlement uses real settle_attempt/postpone paths with bounded attempts; production retry semantics (rule rejection, terminal classification per code) are exercised only as configured by the synthetic draws.",
            "The stress stimulus (100 completions, then 1000 arrivals) is a single-threaded virtual-time rehearsal of the same pure kernel on one seed: its counters are exact and replay-identical, but wall_ns is one unrepeated measurement and no throughput claim is made. Rejections count kernel capacity refusals and per-agent in-flight cap deferrals, not provider or network failures.",
        ],
    });

    println!(
        "{}",
        serde_json::to_string(&report).expect("JSON serialization is infallible")
    );
}
