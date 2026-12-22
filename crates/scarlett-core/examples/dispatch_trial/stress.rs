//! Bounded stress stimulus for the dispatch trial: 100 commands driven to exactly
//! 100 completions, then 1000 further arrivals through the same kernel. The
//! parent module documents the invariants asserted here.
use super::{
    AGENT_IN_FLIGHT_CAP, Command, MAX_ACTIVE_SLOTS, Mismatches, RETRYABLE_CODES, Replay, Rng,
    SEED_BASE, SettlementRecord, VIRTUAL_EPOCH_MS, draw_command, replay_settlement, stage_idx,
};
use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, Pool, STAGES, Slot};
use scarlett_core::contracts::factory_dispatch_errors::MAX_ATTEMPTS;
use scarlett_core::contracts::factory_dispatch_policy::{
    BOOKKEEPING_MAX_IN_FLIGHT, DispatchLimits, DispatchOutcome, Settlement, SlotsInUse, settle,
};
use scarlett_core::contracts::factory_dispatch_settle::{AttemptError, Settled, settle_attempt};
use scarlett_core::contracts::factory_dispatch_wake::{DispatchLoop, WakeAction};
use serde_json::{Value, json};
use std::time::Instant;

const STRESS_COMPLETIONS: usize = 100;
const STRESS_ARRIVALS: usize = 1000;
const SEED_STRESS: u64 = SEED_BASE ^ 0x5757_C0DE_5AFE_0001;

/// Agents driving the stress stimulus. Their combined in-flight cap (16 x 2) is
/// twice the dispatch slot budget, so the kernel saturates and refuses grants.
const STRESS_AGENTS: usize = 16;
/// Scheduler-pass ceiling per phase: a stalled phase panics instead of spinning.
const STRESS_MAX_PASSES: u64 = 200_000;
/// Virtual-time ceiling per phase (one hour): the stimulus is bounded by construction.
const STRESS_VIRTUAL_BUDGET_MS: i64 = 3_600_000;

/// Which settlements may end a command in a stress phase.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Finals {
    /// Only completion ends a command: a draw that would end it any other way
    /// (supersession, terminal failure) completes it instead.
    CompletionsOnly,
    /// Completion, supersession and terminal failure all end a command.
    Any,
}

/// Kernel state carried across both stress phases: one cycle, one wake loop,
/// one generator and one virtual clock.
struct StressKernel {
    cycle: Cycle,
    dispatch_loop: DispatchLoop,
    rng: Rng,
    now_ms: i64,
}

/// Accounting for one stress phase. Every grant, rejection and settlement lands
/// in exactly one counter, so the conservation invariants are exact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StressCounts {
    submitted: u64,
    granted: u64,
    completed: u64,
    superseded: u64,
    terminal_failed: u64,
    /// Non-terminal failure re-grants.
    retries: u64,
    /// Postponed re-grants (renewals).
    postpones: u64,
    /// Retries whose failure advanced the delivery generation (renewals).
    delivery_generation_advances: u64,
    settle_calls: u64,
    /// Stage passes with queued commands in which the kernel granted no slot.
    stage_rejections: u64,
    /// Queued commands left ungranted after a pass, summed over passes.
    deferred_command_passes: u64,
    /// Driver steps where an arrival was due but its agent was at the in-flight cap.
    cap_deferrals: u64,
    max_attempts_seen: i64,
    passes: u64,
    peak: [usize; 3],
    virtual_ms: i64,
    replays: u64,
    mismatches: Mismatches,
}

/// Draw the settlement of one finished attempt. The mix matches the tiers: 6%
/// failure, 2% postponement, 1% supersession, 91% completion. Under
/// `Finals::CompletionsOnly` a draw that would end the command any other way
/// completes it instead. A failure is `executed` half the time; only failures
/// that did not execute advance the delivery generation.
fn draw_settlement(rng: &mut Rng, cmd: &Command, now_ms: i64, finals: Finals) -> Replay {
    let r = rng.range(100);
    if r < 8 {
        let (error, executed) = if r < 6 {
            let code = RETRYABLE_CODES[rng.range(RETRYABLE_CODES.len() as u64) as usize];
            let executed = rng.range(2) == 0;
            (
                AttemptError::Failed {
                    code,
                    rule_rejected_settled: false,
                    message: "dispatch_trial synthetic failure".to_owned(),
                },
                executed,
            )
        } else {
            (
                AttemptError::Postponed {
                    available_at_ms: None,
                },
                true,
            )
        };
        let settled = settle_attempt(error.clone(), cmd.attempts, now_ms, executed)
            .expect("static redaction patterns compile");
        let ends_command = matches!(&settled, Settled::Failed(failure) if failure.terminal);
        if !(ends_command && finals == Finals::CompletionsOnly) {
            return Replay::Attempt(error, cmd.attempts, now_ms, executed, settled);
        }
    } else if r == 8 && finals == Finals::Any {
        let outcome = DispatchOutcome::Superseded;
        return Replay::Outcome(outcome, cmd.attempts, settle(outcome, cmd.attempts));
    }
    let outcome = DispatchOutcome::Completed;
    Replay::Outcome(outcome, cmd.attempts, settle(outcome, cmd.attempts))
}

/// Drive `cmds` through the kernel until every command is finally settled.
/// Agents submit under the per-agent in-flight cap, queued commands compete for
/// the kernel's slots, and each due grant settles through the real `settle` /
/// `settle_attempt`. Retries and postponements re-queue the command; the phase
/// ends when the last command reaches a final state and every slot is free.
fn drive_phase(kernel: &mut StressKernel, cmds: &mut [Command], finals: Finals) -> StressCounts {
    let total = cmds.len();
    let start_ms = kernel.now_ms;
    let mut counts = StressCounts::default();
    let mut in_flight = [0u16; STRESS_AGENTS];
    let mut next_submit = [start_ms; STRESS_AGENTS];
    let mut agent_head = [0usize; STRESS_AGENTS];
    let mut agent_count = [0usize; STRESS_AGENTS];
    for (a, count) in agent_count.iter_mut().enumerate() {
        *count = if a < total {
            (total - a).div_ceil(STRESS_AGENTS)
        } else {
            0
        };
    }
    let mut stage_queue: [Vec<u32>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let mut stage_head = [0usize; 4];
    let mut active: Vec<(i64, u32, Pool)> = Vec::with_capacity(MAX_ACTIVE_SLOTS);
    let mut records: Vec<SettlementRecord> = Vec::with_capacity(total * 2);
    let mut finished = 0usize;

    kernel.dispatch_loop.start();
    loop {
        counts.passes += 1;
        assert!(
            counts.passes <= STRESS_MAX_PASSES,
            "stress phase exceeded its scheduler-pass budget"
        );
        match kernel.dispatch_loop.wake() {
            WakeAction::StartCycle | WakeAction::Coalesced => {}
            WakeAction::Ignored => panic!("a started dispatch loop must not ignore a wake"),
        }
        kernel.dispatch_loop.begin_cycle();
        let now_ms = kernel.now_ms;
        let mut worked = false;
        let mut submitted_any = false;

        // Arrivals: each agent submits while it is under its in-flight cap.
        for a in 0..STRESS_AGENTS {
            while in_flight[a] < AGENT_IN_FLIGHT_CAP
                && agent_head[a] < agent_count[a]
                && next_submit[a] <= now_ms
            {
                // Agent a owns command indices a, a+STRESS_AGENTS, a+2*STRESS_AGENTS, ...
                let k = a + agent_head[a] * STRESS_AGENTS;
                cmds[k].submit_ms = now_ms;
                stage_queue[stage_idx(cmds[k].stage)].push(k as u32);
                agent_head[a] += 1;
                in_flight[a] += 1;
                counts.submitted += 1;
                submitted_any = true;
                next_submit[a] = now_ms + cmds[k].interval_ms;
            }
            if in_flight[a] >= AGENT_IN_FLIGHT_CAP
                && agent_head[a] < agent_count[a]
                && next_submit[a] <= now_ms
            {
                counts.cap_deferrals += 1;
            }
        }

        // Scheduler pass: each stage claims what the kernel has capacity for.
        for &stage in STAGES.iter() {
            let si = stage_idx(stage);
            let pending = stage_queue[si].len() - stage_head[si];
            if pending == 0 {
                continue;
            }
            let Some(request) = kernel.cycle.request(stage) else {
                counts.stage_rejections += 1;
                counts.deferred_command_passes += pending as u64;
                continue;
            };
            let batch = kernel
                .cycle
                .record_batch(request, pending.min(request.limit));
            counts.deferred_command_passes += (pending - batch.len()) as u64;
            for slot in batch.iter() {
                let k = stage_queue[si][stage_head[si]] as usize;
                stage_head[si] += 1;
                let pool = match slot {
                    Slot::Run => Pool::Run,
                    Slot::Interactive => Pool::Interactive,
                    Slot::Bookkeeping => Pool::Bookkeeping,
                };
                active.push((now_ms + cmds[k].duration_ms, k as u32, pool));
                counts.granted += 1;
                counts.max_attempts_seen = counts.max_attempts_seen.max(cmds[k].attempts);
                worked = true;
            }
            let slots = kernel.cycle.slots();
            counts.peak[0] = counts.peak[0].max(slots.run);
            counts.peak[1] = counts.peak[1].max(slots.interactive);
            counts.peak[2] = counts.peak[2].max(slots.bookkeeping);
        }

        // Settle every grant whose virtual deadline has passed.
        let mut i = 0;
        while i < active.len() {
            let (deadline, k, pool) = active[i];
            if deadline > now_ms {
                i += 1;
                continue;
            }
            worked = true;
            let ki = k as usize;
            assert!(
                kernel.cycle.settle(pool),
                "every active grant holds a releasable slot"
            );
            counts.settle_calls += 1;
            let replay = draw_settlement(&mut kernel.rng, &cmds[ki], now_ms, finals);
            let agent = cmds[ki].agent as usize;
            let mut ended = false;
            match &replay {
                Replay::Attempt(_, _, _, _, Settled::Superseded) => {
                    counts.superseded += 1;
                    ended = true;
                }
                Replay::Attempt(_, _, _, _, Settled::Postponed { available_at_ms }) => {
                    counts.postpones += 1;
                    stage_queue[stage_idx(cmds[ki].stage)].push(k);
                    next_submit[agent] = next_submit[agent].max(*available_at_ms);
                }
                Replay::Attempt(_, _, _, _, Settled::Failed(failure)) if failure.terminal => {
                    counts.terminal_failed += 1;
                    ended = true;
                }
                Replay::Attempt(_, _, _, _, Settled::Failed(failure)) => {
                    counts.retries += 1;
                    cmds[ki].attempts += 1;
                    assert!(
                        cmds[ki].attempts <= MAX_ATTEMPTS,
                        "a retry must stay within MAX_ATTEMPTS"
                    );
                    stage_queue[stage_idx(cmds[ki].stage)].push(k);
                    next_submit[agent] = next_submit[agent].max(failure.available_at_ms);
                    if failure.advance_delivery_generation {
                        counts.delivery_generation_advances += 1;
                    }
                }
                Replay::Outcome(_, _, Settlement::Completed) => {
                    counts.completed += 1;
                    ended = true;
                }
                Replay::Outcome(_, _, Settlement::Superseded) => {
                    counts.superseded += 1;
                    ended = true;
                }
                Replay::Outcome(..) => {
                    unreachable!("Completed/Superseded outcomes settle to themselves")
                }
            }
            records.push(SettlementRecord {
                k: ki,
                lane: cmds[ki].lane,
                replay,
            });
            // in_flight tracks submitted-not-finally-settled; retried and
            // postponed commands stay in flight until their final settlement.
            if ended {
                finished += 1;
                in_flight[agent] -= 1;
            }
            active.swap_remove(i);
        }

        let _again = kernel.dispatch_loop.finish_cycle();

        if finished == total && active.is_empty() {
            assert!(
                !kernel.cycle.busy(),
                "slots must drain to zero when a phase ends"
            );
            kernel.dispatch_loop.stop();
            break;
        }

        // Advance the virtual clock to the next deterministic event.
        let mut next_event = active.iter().fold(i64::MAX, |m, e| m.min(e.0));
        for a in 0..STRESS_AGENTS {
            if agent_head[a] < agent_count[a]
                && in_flight[a] < AGENT_IN_FLIGHT_CAP
                && next_submit[a] > now_ms
            {
                next_event = next_event.min(next_submit[a]);
            }
        }
        // Queued commands need another scheduler pass without advancing the clock.
        if (0..4).any(|si| stage_head[si] < stage_queue[si].len()) {
            next_event = next_event.min(now_ms);
        }
        assert!(
            next_event != i64::MAX,
            "stress phase stalled with unsettled commands"
        );
        if next_event > now_ms {
            kernel.now_ms = next_event;
        } else if !worked && !submitted_any {
            // Queued work waits on slots held by grants that finish later.
            let nearest = active.iter().fold(i64::MAX, |m, e| m.min(e.0));
            assert!(
                nearest != i64::MAX,
                "stress phase stalled with queued commands and no active grant"
            );
            kernel.now_ms = now_ms.max(nearest);
        }
        assert!(
            kernel.now_ms - start_ms <= STRESS_VIRTUAL_BUDGET_MS,
            "stress phase exceeded its virtual-time budget"
        );
    }

    // Per-event decision/settlement equivalence on the recorded inputs.
    let mut mismatches: Mismatches = [0; 3];
    for rec in records.iter() {
        replay_settlement(&cmds[rec.k], rec, &mut mismatches);
    }
    counts.replays = records.len() as u64;
    counts.mismatches = mismatches;
    counts.virtual_ms = kernel.now_ms - start_ms;
    counts
}

/// Conservation invariants of one finished stress phase over `commands` arrivals.
fn assert_stress_conserved(
    label: &str,
    counts: &StressCounts,
    commands: u64,
    limits: DispatchLimits,
) {
    let finals = counts.completed + counts.superseded + counts.terminal_failed;
    assert_eq!(
        counts.submitted, commands,
        "{label}: every arrival is submitted"
    );
    assert_eq!(
        finals, commands,
        "{label}: every command reaches exactly one final state"
    );
    assert_eq!(
        counts.granted,
        finals + counts.retries + counts.postpones,
        "{label}: grants = final settlements + retries + postpones"
    );
    assert_eq!(
        counts.settle_calls, counts.granted,
        "{label}: one settle call per grant"
    );
    assert_eq!(
        counts.replays, counts.settle_calls,
        "{label}: every settlement replays exactly once"
    );
    assert_eq!(
        counts.mismatches, [0; 3],
        "{label}: decision and settlement equivalence"
    );
    assert!(
        counts.delivery_generation_advances <= counts.retries,
        "{label}: only retries advance the delivery generation"
    );
    assert!(
        counts.max_attempts_seen <= MAX_ATTEMPTS,
        "{label}: attempts stay within MAX_ATTEMPTS"
    );
    assert!(
        counts.peak[0] <= limits.max_in_flight,
        "{label}: run lane peak within limits"
    );
    assert!(
        counts.peak[1] <= limits.max_interactive_in_flight,
        "{label}: interactive peak within limits"
    );
    assert!(
        counts.peak[2] <= BOOKKEEPING_MAX_IN_FLIGHT,
        "{label}: bookkeeping peak within limits"
    );
}

fn phase_json(counts: &StressCounts, commands: usize) -> Value {
    json!({
        "commands": commands,
        "commands_submitted": counts.submitted,
        "commands_granted": counts.granted,
        "commands_completed": counts.completed,
        "commands_superseded": counts.superseded,
        "commands_failed_terminal": counts.terminal_failed,
        "commands_retried": counts.retries,
        "commands_postponed": counts.postpones,
        "delivery_generation_advances": counts.delivery_generation_advances,
        "settle_calls": counts.settle_calls,
        "dispatch_rejections": {
            "stage_passes_without_capacity": counts.stage_rejections,
            "queued_command_passes_deferred": counts.deferred_command_passes,
            "agent_cap_admission_deferrals": counts.cap_deferrals,
        },
        "max_attempts_seen": counts.max_attempts_seen,
        "scheduler_passes": counts.passes,
        "virtual_elapsed_ms": counts.virtual_ms,
        "peak_in_flight": {
            "run": counts.peak[0],
            "interactive": counts.peak[1],
            "bookkeeping": counts.peak[2],
        },
        "decision_equivalence": {
            "lane_recompute_mismatches": counts.mismatches[0],
            "stage_lane_mismatches": counts.mismatches[1],
            "settlement_replay_mismatches": counts.mismatches[2],
            "settlement_replays": counts.replays,
        },
    })
}

/// One deterministic pass of the stress stimulus; no wall-clock value enters it.
fn stress_pass() -> Value {
    let limits = DispatchLimits::DEFAULT;
    let mut kernel = StressKernel {
        cycle: Cycle::new(SlotsInUse::default()),
        dispatch_loop: DispatchLoop::default(),
        rng: Rng(SEED_STRESS),
        now_ms: VIRTUAL_EPOCH_MS,
    };

    // Phase 1: 100 commands, every one driven to a completion.
    let mut initial: Vec<Command> = (0..STRESS_COMPLETIONS)
        .map(|k| draw_command(&mut kernel.rng, (k % STRESS_AGENTS) as u32))
        .collect();
    let first = drive_phase(&mut kernel, &mut initial, Finals::CompletionsOnly);
    assert_stress_conserved(
        "completion phase",
        &first,
        STRESS_COMPLETIONS as u64,
        limits,
    );
    assert_eq!(
        first.completed, STRESS_COMPLETIONS as u64,
        "completion phase: exactly 100 completions"
    );
    assert_eq!(
        first.superseded + first.terminal_failed,
        0,
        "completion phase: no other final state"
    );

    // Phase 2: 1000 further arrivals through the same kernel, all due at once so
    // only the per-agent in-flight cap paces their admission.
    let mut arrivals: Vec<Command> = (0..STRESS_ARRIVALS)
        .map(|k| {
            let mut cmd = draw_command(&mut kernel.rng, (k % STRESS_AGENTS) as u32);
            cmd.interval_ms = 0;
            cmd
        })
        .collect();
    let second = drive_phase(&mut kernel, &mut arrivals, Finals::Any);
    assert_stress_conserved("arrival phase", &second, STRESS_ARRIVALS as u64, limits);

    let submitted = first.submitted + second.submitted;
    assert_eq!(
        submitted,
        (STRESS_COMPLETIONS + STRESS_ARRIVALS) as u64,
        "submissions = 100 + 1000 arrivals"
    );
    assert!(
        !kernel.cycle.busy(),
        "slots drained to zero after both phases"
    );
    assert!(
        kernel.now_ms - VIRTUAL_EPOCH_MS <= STRESS_VIRTUAL_BUDGET_MS * 2,
        "stimulus within its virtual-time budget"
    );

    json!({
        "seed": SEED_STRESS,
        "agents": STRESS_AGENTS,
        "agent_in_flight_cap": AGENT_IN_FLIGHT_CAP,
        "completion_phase": phase_json(&first, STRESS_COMPLETIONS),
        "arrival_phase": phase_json(&second, STRESS_ARRIVALS),
        "totals": {
            "commands_submitted": submitted,
            "commands_granted": first.granted + second.granted,
            "final_settlements": first.completed
                + second.completed
                + second.superseded
                + second.terminal_failed,
            "commands_retried": first.retries + second.retries,
            "commands_postponed": first.postpones + second.postpones,
            "settle_calls": first.settle_calls + second.settle_calls,
            "virtual_elapsed_ms": kernel.now_ms - VIRTUAL_EPOCH_MS,
            "slots_drained_to_zero": !kernel.cycle.busy(),
        },
    })
}

/// Bounded stress stimulus: 100 commands driven to exactly 100 completions, then
/// 1000 further arrivals injected through the same kernel, every rejection,
/// retry, renewal and settlement accounted, invariants asserted. The stimulus
/// runs twice and the run aborts unless both passes agree exactly.
pub(super) fn run_stress() -> Value {
    let started = Instant::now();
    let result = stress_pass();
    let wall_ns = started.elapsed().as_nanos() as u64;
    assert_eq!(
        result,
        stress_pass(),
        "stress stimulus must reproduce itself exactly on one seed"
    );
    json!({
        "stimulus": "100 commands driven to 100 completions, then 1000 arrivals through the same kernel",
        "reproduced_on_replay": true,
        "wall_ns": wall_ns,
        "definitions": {
            "stage_passes_without_capacity": "scheduler passes in which a stage had queued commands and Cycle::request refused a slot",
            "queued_command_passes_deferred": "queued commands left ungranted after a scheduler pass, summed over passes",
            "agent_cap_admission_deferrals": "driver steps in which an arrival was due but its agent was already at the per-agent in-flight cap",
            "commands_retried": "non-terminal failure re-grants",
            "commands_postponed": "postponed re-grants (renewals)",
            "delivery_generation_advances": "retries whose failed attempt did not execute (renewals)",
        },
        "result": result,
    })
}
