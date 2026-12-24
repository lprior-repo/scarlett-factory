//! Dispatch cycle planning: whatever the slots in use and the configured
//! limits, a cycle never plans past a lane cap, and the dispatcher's slot
//! ledger arithmetic (`additions_to`, `can_reserve`) agrees with it.

use crate::contracts::factory_dispatch_cycle::{Cycle, Slot, Stage, STAGES};
use crate::contracts::factory_dispatch_policy::{
    DispatchLimits, SlotsInUse, BATCH_SIZE, BOOKKEEPING_MAX_IN_FLIGHT,
};

const RUN_BOUND: usize = 24;
const INTERACTIVE_BOUND: usize = 6;

fn any_limits() -> DispatchLimits {
    let limits = DispatchLimits {
        max_in_flight: kani::any(),
        max_interactive_in_flight: kani::any(),
    };
    kani::assume(limits.max_in_flight <= RUN_BOUND);
    kani::assume(limits.max_interactive_in_flight <= INTERACTIVE_BOUND);
    limits
}

fn any_slots() -> SlotsInUse {
    let slots = SlotsInUse {
        run: kani::any(),
        interactive: kani::any(),
        bookkeeping: kani::any(),
    };
    kani::assume(slots.run <= RUN_BOUND + 2);
    kani::assume(slots.interactive <= INTERACTIVE_BOUND + 2);
    kani::assume(slots.bookkeeping <= BOOKKEEPING_MAX_IN_FLIGHT + 2);
    slots
}

fn within_caps(slots: SlotsInUse, limits: DispatchLimits) -> bool {
    slots.run <= limits.max_in_flight
        && slots.interactive <= limits.max_interactive_in_flight
        && slots.bookkeeping <= BOOKKEEPING_MAX_IN_FLIGHT
}

/// No lane grows past its cap, and a lane already over its cap (after the
/// limits were lowered) does not grow at all.
fn no_lane_overbooked(before: SlotsInUse, after: SlotsInUse, limits: DispatchLimits) -> bool {
    let lane =
        |was: usize, now: usize, cap: usize| now <= cap.max(was) && (was < cap || now == was);
    lane(before.run, after.run, limits.max_in_flight)
        && lane(
            before.interactive,
            after.interactive,
            limits.max_interactive_in_flight,
        )
        && lane(
            before.bookkeeping,
            after.bookkeeping,
            BOOKKEEPING_MAX_IN_FLIGHT,
        )
}

/// The dispatcher's reservation plan: every stage claims its whole request.
#[kani::proof]
#[kani::unwind(12)]
fn full_cycle_plan_never_overbooks_a_lane() {
    let limits = any_limits();
    let in_use = any_slots();
    let mut planned = Cycle::with_limits(in_use, limits);
    for stage in STAGES {
        if let Some(request) = planned.request(stage) {
            assert!(request.limit <= BATCH_SIZE);
            planned.record_batch(request, request.limit);
        }
    }
    let after = planned.slots();
    assert!(no_lane_overbooked(in_use, after, limits));
    if within_caps(in_use, limits) {
        assert!(within_caps(after, limits));
        // The ledger can always reserve what the plan holds.
        let additions = Cycle::with_limits(in_use, limits).additions_to(after);
        assert!(additions.is_some());
    }
    kani::cover!(
        after.interactive > in_use.interactive && after.run > in_use.run,
        "interactive work overflows into run slots"
    );
}

/// Claims that come back short of a request (the database found less work)
/// still respect every cap, whatever order and size they arrive in.
#[kani::proof]
#[kani::unwind(12)]
fn partial_claims_never_overbook_a_lane() {
    let limits = any_limits();
    let in_use = any_slots();
    let mut cycle = Cycle::with_limits(in_use, limits);
    for stage in [
        Stage::Interactive,
        Stage::PendingStarts,
        Stage::Automated,
        Stage::Bookkeeping,
    ] {
        let claimed: usize = kani::any();
        kani::assume(claimed <= BATCH_SIZE + 3);
        if let Some(request) = cycle.request(stage) {
            let batch = cycle.record_batch(request, claimed);
            assert!(batch.len() <= request.limit);
            assert!(batch.len() <= claimed);
        }
    }
    assert!(no_lane_overbooked(in_use, cycle.slots(), limits));
}

/// `can_reserve` admits exactly the additions that keep every lane within
/// its cap, and `additions_to` returns exactly the difference it checked.
#[kani::proof]
fn reservation_checks_match_the_caps() {
    let limits = any_limits();
    let in_use = any_slots();
    kani::assume(within_caps(in_use, limits));
    let additions = SlotsInUse {
        run: kani::any(),
        interactive: kani::any(),
        bookkeeping: kani::any(),
    };
    kani::assume(additions.run <= RUN_BOUND);
    kani::assume(additions.interactive <= INTERACTIVE_BOUND);
    kani::assume(additions.bookkeeping <= BOOKKEEPING_MAX_IN_FLIGHT + 1);
    let cycle = Cycle::with_limits(in_use, limits);
    let target = SlotsInUse {
        run: in_use.run + additions.run,
        interactive: in_use.interactive + additions.interactive,
        bookkeeping: in_use.bookkeeping + additions.bookkeeping,
    };
    assert_eq!(cycle.can_reserve(additions), within_caps(target, limits));
    match cycle.additions_to(target) {
        Some(found) => assert!(found == additions && within_caps(target, limits)),
        None => assert!(!within_caps(target, limits)),
    }
}

/// Releasing a slot never underflows and lowers only its own lane.
#[kani::proof]
fn release_lowers_only_its_lane_without_underflow() {
    let mut slots = any_slots();
    let before = slots;
    let slot = match kani::any::<u8>() % 3 {
        0 => Slot::Run,
        1 => Slot::Interactive,
        _ => Slot::Bookkeeping,
    };
    slots.release(slot);
    let lowered = |was: usize, now: usize| now == was.saturating_sub(1);
    match slot {
        Slot::Run => assert!(
            lowered(before.run, slots.run)
                && slots.interactive == before.interactive
                && slots.bookkeeping == before.bookkeeping
        ),
        Slot::Interactive => assert!(
            lowered(before.interactive, slots.interactive)
                && slots.run == before.run
                && slots.bookkeeping == before.bookkeeping
        ),
        Slot::Bookkeeping => assert!(
            lowered(before.bookkeeping, slots.bookkeeping)
                && slots.run == before.run
                && slots.interactive == before.interactive
        ),
    }
}
