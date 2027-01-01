use super::guards;
use super::state::{Fired, Phase};
use crate::catch_up;
use crate::check;
use crate::graph::{Graph, Node, NodeId};
use crate::start;

#[kani::proof]
fn proof_fits_matches_checked_capacity() {
    let used: usize = kani::any();
    let add: usize = kani::any();
    let cap: usize = kani::any();
    let expected = used.checked_add(add).is_some_and(|total| total <= cap);
    kani::assert(
        guards::fits(used, add, cap) == expected,
        "capacity predicate disagrees",
    );
    kani::cover!(used == 0);
    kani::cover!(add == 0);
    kani::cover!(used <= cap && add <= cap.saturating_sub(used));
}

#[kani::proof]
fn proof_may_fire_handles_forced_and_duplicate_delivery() {
    let fired: bool = kani::any();
    let forced: bool = kani::any();
    let present: u32 = kani::any();
    let needed: u32 = kani::any();
    let expected = !fired && (forced || present >= needed);
    kani::assert(
        guards::may_fire(fired, forced, present, needed) == expected,
        "eligibility predicate disagrees",
    );
    kani::cover!(forced);
    kani::cover!(fired);
    kani::cover!(present >= needed);
    kani::cover!(present < needed);
}

#[kani::proof]
#[kani::unwind(1)]
fn proof_regrowth_preserves_generation_and_admission_fences() {
    let first = u32::from(kani::any::<u8>() % 64);
    let next = u32::from(kani::any::<u8>() % 64);
    let count = kani::any::<u32>();
    let cap = kani::any::<u32>();
    kani::assume(guards::within_budget(count, cap));
    let mut history = Fired::default();
    history.insert(first);
    let present = u32::from(kani::any::<u8>());
    let needed = u32::from(kani::any::<u8>()) + 1;
    let forced = kani::any::<bool>();
    let admitted = kani::any::<bool>();
    let held = kani::any::<bool>();
    let killed = kani::any::<bool>();
    let finished = kani::any::<bool>();
    let withdrawn = kani::any::<bool>();
    let eligible = !withdrawn
        && guards::may_fire(history.contains(&next), forced, present, needed)
        && guards::within_budget(count + 1, cap);
    let started = eligible && guards::can_start(admitted, held, killed, finished);
    if started {
        history.insert(next);
        kani::assert(first != next, "a consumed generation must survive growth");
        kani::assert(forced || present >= needed, "regrowth bypassed the join");
        kani::assert(
            admitted && held && !killed && !finished && !withdrawn,
            "unfenced start",
        );
        kani::assert(count + 2 <= cap, "carried budget exceeded");
        kani::assert(history.contains(&next), "second generation missing");
    }
    kani::assert(history.contains(&first), "growth lost prior history");
    kani::cover!(started && forced && present < needed);
    kani::cover!(!started && first == next && admitted && held);
}

#[kani::proof]
fn proof_can_start_requires_lifecycle_and_scope() {
    let admitted: bool = kani::any();
    let held: bool = kani::any();
    let killed: bool = kani::any();
    let finished: bool = kani::any();
    let expected = admitted && held && !killed && !finished;
    kani::assert(
        guards::can_start(admitted, held, killed, finished) == expected,
        "start predicate disagrees",
    );
    kani::cover!(admitted && held && !killed && !finished);
    kani::cover!(!admitted || !held || killed || finished);
}

#[kani::proof]
fn proof_can_route_fences_terminal_kill() {
    let killed: bool = kani::any();
    let finished: bool = kani::any();
    let expected = !killed && !finished;
    kani::assert(
        guards::can_route(killed, finished) == expected,
        "route predicate disagrees",
    );
    kani::cover!(killed);
    kani::cover!(finished);
    kani::cover!(!killed && !finished);
}

#[kani::proof]
fn proof_within_budget_is_monotone_boundary() {
    let count: u32 = kani::any();
    let max: u32 = kani::any();
    let expected = count < max;
    kani::assert(
        guards::within_budget(count, max) == expected,
        "budget predicate disagrees",
    );
    kani::cover!(count == max);
    kani::cover!(count < max);
    kani::cover!(count > max);
}

#[kani::proof]
#[kani::unwind(5)]
fn proof_delivery_sequence_fences_firing_and_budget() {
    let edge_0: u8 = kani::any();
    let edge_1: u8 = kani::any();
    let edge_2: u8 = kani::any();
    let edge_3: u8 = kani::any();
    let forced_0: bool = kani::any();
    let forced_1: bool = kani::any();
    let forced_2: bool = kani::any();
    let forced_3: bool = kani::any();
    let cancelled_0: bool = kani::any();
    let cancelled_1: bool = kani::any();
    let cancelled_2: bool = kani::any();
    let cancelled_3: bool = kani::any();
    let all_required: bool = kani::any();
    let withdrawn: bool = kani::any();
    let killed: bool = kani::any();
    let finished: bool = kani::any();
    let admitted: bool = kani::any();
    let held: bool = kani::any();
    let carried_count: u32 = kani::any();
    let cap: u32 = kani::any();
    let edges = [edge_0, edge_1, edge_2, edge_3];
    let forced_flags = [forced_0, forced_1, forced_2, forced_3];
    let cancelled_flags = [cancelled_0, cancelled_1, cancelled_2, cancelled_3];
    let needed = if all_required { 2_u32 } else { 1_u32 };
    let mut admitted_ref = [false; 2];
    let mut fired_ref = [false; 2];
    let mut completion = [0_u8; 2];
    let mut pending = [0_u8; 2];
    let mut present = [0_u8; 2];
    let mut budget_ref = carried_count;
    let mut index = 0_usize;
    while index < 4 {
        let generation = index / 2;
        let edge = edges[index] % 2;
        let bit = 1_u8 << edge;
        let duplicate = pending[generation] & bit != 0;
        let incoming = pending[generation] | bit;
        let distinct_count = u32::from(incoming.count_ones());
        let forced = forced_flags[index];
        let cancelled = cancelled_flags[index];
        let joined = forced || distinct_count >= needed;
        let eligible = guards::may_fire(fired_ref[generation], forced, distinct_count, needed);
        let within = guards::within_budget(budget_ref, cap);
        let may_start = guards::can_start(admitted, held, killed, finished);
        let may_route = guards::can_route(killed, finished);
        let active = !withdrawn && !killed && !finished;
        let fresh_join = active && !duplicate && eligible && joined;
        let cancelled_completion = fresh_join && cancelled;
        let budget_error = fresh_join && !cancelled && !within;
        let may_admit = fresh_join && !cancelled && within && may_start && may_route;
        let prior_pending = pending[generation];
        let prior_present = present[generation];
        let prior_budget = budget_ref;
        let prior_admitted = admitted_ref[generation];
        let prior_completion = completion[generation];
        kani::assert(!may_admit || joined, "start requires join or force");
        kani::assert(!may_admit || !duplicate, "duplicate delivery admitted");
        kani::assert(
            !(cancelled_completion && budget_error),
            "cancelled is not budget error",
        );
        kani::assert(!may_admit || may_start, "forbidden start");
        kani::assert(!may_admit || may_route, "forbidden route");
        if active && !duplicate && !fired_ref[generation] {
            pending[generation] = incoming;
        }
        if fresh_join {
            fired_ref[generation] = true;
        }
        if fresh_join && within {
            budget_ref += 1;
        }
        if cancelled_completion {
            completion[generation] = 1;
            present[generation] = incoming;
        } else if budget_error {
            completion[generation] = 2;
            present[generation] = incoming;
        } else if may_admit {
            kani::assert(
                !admitted_ref[generation],
                "accepted delivery admitted twice",
            );
            admitted_ref[generation] = true;
            completion[generation] = 3;
            present[generation] = incoming;
        }
        if duplicate || prior_completion != 0 {
            kani::assert(
                budget_ref == prior_budget,
                "replayed delivery changed budget",
            );
            kani::assert(
                admitted_ref[generation] == prior_admitted,
                "replayed delivery changed admission",
            );
            kani::assert(
                pending[generation] == prior_pending,
                "replayed delivery changed pending",
            );
            kani::assert(
                present[generation] == prior_present,
                "replayed delivery changed presence",
            );
        }
        if prior_completion != 0 {
            kani::assert(
                fired_ref[generation],
                "completed generation lost fired fence",
            );
            kani::assert(
                completion[generation] == prior_completion,
                "completed generation changed completion",
            );
        }
        if fresh_join && prior_budget < cap {
            kani::assert(
                budget_ref == prior_budget + 1,
                "permitted generation did not consume budget",
            );
        }
        if fresh_join && !within {
            kani::assert(
                budget_ref == prior_budget,
                "exhausted generation consumed budget",
            );
            kani::assert(
                cancelled_completion || budget_error,
                "exhausted generation lacked completion",
            );
        }
        if prior_budget <= cap {
            kani::assert(budget_ref <= cap, "aggregate budget exceeded");
        }
        kani::cover!(cancelled_completion);
        kani::cover!(budget_error);
        kani::cover!(may_admit);
        kani::cover!(duplicate && prior_pending != 0);
        kani::cover!(fresh_join && within && cancelled);
        kani::cover!(killed);
        index += 1;
    }
}

#[kani::proof]
#[kani::unwind(1)]
fn proof_fired_duplicate_preserves_exact_inline_state() {
    let inline = u32::from(kani::any::<u8>() & 63);
    let mut fired = Fired::default();
    kani::assert(fired.is_empty(), "new fired set is not empty");
    fired.insert(inline);
    kani::assert(
        fired.contains(&inline),
        "inline generation was not inserted",
    );
    fired.insert(inline);
    kani::assert(fired.contains(&inline), "duplicate inline insert was lost");
    kani::assert(
        fired.only_inline(1_u64 << inline),
        "unexpected inline or spilled bit",
    );
    kani::cover!(inline == 0);
    kani::cover!(inline == 63);
}

#[kani::proof]
fn proof_fits_no_overflow_monotone() {
    let used: usize = kani::any();
    let add: usize = kani::any();
    let cap: usize = kani::any();
    kani::assume(cap < usize::MAX);
    if guards::fits(used, add, cap) {
        kani::assert(
            used.checked_add(add).is_some_and(|total| total <= cap),
            "fits admitted an overflowing total",
        );
        kani::assert(
            guards::fits(used, add, cap + 1),
            "fits is not monotone in cap",
        );
    }
    kani::assert(
        guards::fits(used, 0, cap) == (used <= cap),
        "fits with zero add disagrees",
    );
    kani::cover!(guards::fits(used, add, cap));
    kani::cover!(!guards::fits(used, add, cap));
}

#[kani::proof]
fn proof_state_finished_quiescence_and_empty_prefix() {
    let mut state = start_state();
    let phase_index = kani::any::<u8>() % 4;
    let phase = match phase_index {
        0 => Phase::New,
        1 => Phase::Admitting,
        2 => Phase::Live,
        _ => Phase::Finished,
    };
    state.phase = phase;
    kani::assert(
        state.finished() == (phase == Phase::Finished),
        "finished disagrees",
    );
    let mut initial = start_state();
    initial.phase = phase;
    let replayed = match catch_up(initial, &[]) {
        Ok(state) => state,
        Err(_) => panic!("empty replay must succeed"),
    };
    kani::assert(
        replayed.finished() == (phase == Phase::Finished),
        "empty replay changed finished",
    );
    kani::assert(
        replayed.record_count() == 0,
        "empty replay changed record count",
    );
    if state.finished() {
        kani::assert(
            !guards::can_start(true, true, false, true),
            "finished state admits a start",
        );
        kani::assert(
            !guards::can_route(false, true),
            "finished state admits a route",
        );
    }
    kani::cover!(phase == Phase::Finished);
    kani::cover!(phase == Phase::New);
}

fn start_state() -> super::state::State {
    let graph = match check(Graph {
        nodes: vec![Node::new("root")],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    }) {
        Ok(graph) => graph,
        Err(_) => panic!("single node graph checks"),
    };
    start(graph)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Engine(u8),
    Host(u8),
}

fn forward_log(steps: &[Step; 3]) -> [u8; 3] {
    let mut log = [0_u8; 3];
    let mut index = 0_usize;
    while index < 3 {
        log[index] = match steps[index] {
            Step::Engine(kind) => kind % 128,
            Step::Host(kind) => 128 + (kind % 128),
        };
        index += 1;
    }
    log
}

fn replay_prefix_ok(expected: &[u8; 3], actual: &[u8; 3]) -> (bool, usize) {
    let mut index = 0_usize;
    while index < 3 {
        if expected[index] != actual[index] {
            return (false, index);
        }
        index += 1;
    }
    (true, 3)
}

#[kani::proof]
#[kani::unwind(4)]
fn proof_replay_prefix_equivalence_model() {
    let steps = [
        Step::Engine(kani::any::<u8>()),
        Step::Host(kani::any::<u8>()),
        Step::Engine(kani::any::<u8>()),
    ];
    let forward = forward_log(&steps);
    let (ok, consumed) = replay_prefix_ok(&forward, &forward);
    kani::assert(ok, "replay of the forward log must succeed");
    kani::assert(consumed == 3, "replay consumed a partial prefix");
    kani::assert(
        forward.iter().zip(forward.iter()).all(|(a, b)| a == b),
        "replay log differs from forward log",
    );
    kani::cover!(steps[0] == Step::Engine(255));
    kani::cover!(steps[1] == Step::Host(1));
}

#[kani::proof]
#[kani::unwind(4)]
fn proof_replay_rejects_corrupted_model() {
    let steps = [
        Step::Engine(kani::any::<u8>()),
        Step::Host(kani::any::<u8>()),
        Step::Engine(kani::any::<u8>()),
    ];
    let forward = forward_log(&steps);
    let mut actual = forward;
    let index = usize::from(kani::any::<u8>() % 3);
    let delta = kani::any::<u8>() % 127 + 1;
    actual[index] = actual[index].wrapping_add(delta);
    let (ok, bad) = replay_prefix_ok(&forward, &actual);
    kani::assert(!ok, "corrupted replay must fail");
    kani::assert(bad == index, "replay reported the wrong index");
    kani::assert(bad < 3, "replay accepted a truncated prefix");
    kani::cover!(index == 0);
    kani::cover!(index == 2);
}

#[kani::proof]
#[kani::unwind(128)]
fn proof_replay_terminal_host_is_suppressed() {
    let mut state = start_state();
    state.phase = Phase::Finished;
    state.log_count = crate::limits::MAX_LOG_RECORDS;
    state.log_bytes = crate::limits::MAX_LOG_RECORDS;
    let kill = kani::any::<bool>();
    let event = if kill {
        super::Event::Kill(super::Target::Root)
    } else {
        super::Event::Cancel(super::Target::Root)
    };
    let result = catch_up(state, &[super::Record::Host(event)]);
    kani::assert(
        matches!(result, Err(crate::ReplayMismatch::SuppressedHost { index: 0 })),
        "terminal full log must reject the suppressed host at index zero",
    );
    kani::cover!(kill);
    kani::cover!(!kill);
}

#[kani::proof]
#[kani::unwind(4)]
fn proof_fired_insert_contains_bounded_generations() {
    let inline = u32::from(kani::any::<u8>() & 63);
    let higher = u32::from(kani::any::<u8>());
    let probe = u32::from(kani::any::<u8>());
    kani::assume(higher >= 64);
    let mut fired = Fired::from_inline(1_u64 << inline);
    fired.insert(higher);
    kani::assert(fired.contains(&inline), "inline generation was lost");
    kani::assert(
        fired.contains(&higher),
        "higher generation was not inserted",
    );
    kani::assert(
        fired.contains(&probe) == (probe == inline || probe == higher),
        "contains reports an uninserted generation",
    );
    kani::cover!(inline == 0);
    kani::cover!(inline == 63);
    kani::cover!(higher == 64);
    kani::cover!(higher >= 128);
    kani::cover!(probe != inline && probe != higher);
}
