//! Model-based tests of the dispatcher slots ledger: random sequences of
//! cycle reservations, commits, abandoned reservations, direct reservations
//! and releases, single-threaded against a model and multi-threaded against
//! the lane caps.

use super::*;
use proptest::prelude::*;
use scarlett_core::contracts::factory_dispatch_policy::BOOKKEEPING_MAX_IN_FLIGHT;
use std::sync::Barrier;
use std::thread;

#[derive(Clone, Debug)]
enum Op {
    /// Reserve a cycle, then commit the given fraction (0..=4 quarters) of
    /// each lane's reservation, or drop it when `commit` is false.
    Cycle {
        commit: bool,
        quarters: usize,
    },
    Reserve(SlotsInUse),
    Release(Slot),
}

fn slots() -> impl Strategy<Value = SlotsInUse> {
    (0usize..4, 0usize..3, 0usize..3).prop_map(|(run, interactive, bookkeeping)| SlotsInUse {
        run,
        interactive,
        bookkeeping,
    })
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (any::<bool>(), 0usize..5).prop_map(|(commit, quarters)| Op::Cycle { commit, quarters }),
        2 => slots().prop_map(Op::Reserve),
        3 => prop_oneof![Just(Slot::Run), Just(Slot::Interactive), Just(Slot::Bookkeeping)]
            .prop_map(Op::Release),
    ]
}

fn limits() -> impl Strategy<Value = DispatchLimits> {
    (0usize..8, 0usize..4).prop_map(
        |(max_in_flight, max_interactive_in_flight)| DispatchLimits {
            max_in_flight,
            max_interactive_in_flight,
        },
    )
}

fn within_caps(slots: SlotsInUse, limits: DispatchLimits) -> bool {
    slots.run <= limits.max_in_flight
        && slots.interactive <= limits.max_interactive_in_flight
        && slots.bookkeeping <= BOOKKEEPING_MAX_IN_FLIGHT
}

fn part(of: SlotsInUse, quarters: usize) -> SlotsInUse {
    SlotsInUse {
        run: of.run * quarters / 4,
        interactive: of.interactive * quarters / 4,
        bookkeeping: of.bookkeeping * quarters / 4,
    }
}

fn apply(ledger: &SlotsLedger, limits: DispatchLimits, op: &Op, model: &mut SlotsInUse) {
    match op {
        Op::Cycle { commit, quarters } => {
            let Some(reservation) = ledger.reserve_cycle(limits) else {
                return;
            };
            // While held, a reservation counts against capacity.
            let held = ledger.snapshot();
            assert!(within_caps(held, limits), "reservation overbooks: {held:?}");
            let reserved = reservation.reserved;
            if *commit {
                let additions = part(reserved, *quarters);
                assert!(
                    reservation.commit(additions),
                    "a covered commit is accepted"
                );
                *model = add_slots(*model, additions).expect("model add");
            }
        }
        Op::Reserve(additions) => {
            let fits = Cycle::with_limits(*model, limits).can_reserve(*additions);
            assert_eq!(ledger.reserve_additions(*additions, limits), fits);
            if fits {
                *model = add_slots(*model, *additions).expect("model add");
            }
        }
        Op::Release(slot) => {
            ledger.release(*slot);
            model.release(*slot);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: ProptestConfig::default().cases.max(1_000), failure_persistence: None, ..ProptestConfig::default() })]

    /// The ledger agrees with a plain counter model after every operation,
    /// holds no reservation once each cycle is done, and never exceeds a lane
    /// cap through its capacity-checked entry points.
    #[test]
    fn ledger_matches_its_model_and_respects_caps(
        limits in limits(),
        ops in prop::collection::vec(op(), 0..40),
    ) {
        let ledger = SlotsLedger::new();
        let mut model = SlotsInUse::default();
        for op in &ops {
            apply(&ledger, limits, op, &mut model);
            prop_assert_eq!(ledger.snapshot(), model);
            prop_assert!(within_caps(ledger.snapshot(), limits));
        }
    }

    /// A commit larger than the reservation is refused and leaves no trace.
    #[test]
    fn over_commit_is_refused_without_side_effects(limits in limits(), extra in slots()) {
        let ledger = SlotsLedger::new();
        let Some(reservation) = ledger.reserve_cycle(limits) else {
            return Ok(());
        };
        let reserved = reservation.reserved;
        let over = add_slots(reserved, extra).expect("add");
        let refused = !contains_slots(reserved, over);
        prop_assert_eq!(reservation.commit(over), !refused);
        if refused {
            prop_assert_eq!(ledger.snapshot(), SlotsInUse::default());
        }
    }
}

/// Many dispatchers sharing one ledger never push a lane past its cap, and
/// every reservation they abandon or commit leaves the books balanced.
#[test]
fn concurrent_cycles_and_releases_never_exceed_caps() {
    let limits = DispatchLimits {
        max_in_flight: 5,
        max_interactive_in_flight: 2,
    };
    let ledger = SlotsLedger::new();
    let threads = 8;
    let barrier = Arc::new(Barrier::new(threads));
    let handles: Vec<_> = (0..threads)
        .map(|worker| {
            let ledger = ledger.clone();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                let mut held = Vec::new();
                for round in 0..2_000usize {
                    let seed = worker * 7_919 + round * 104_729;
                    if let Some(reservation) = ledger.reserve_cycle(limits) {
                        assert!(within_caps(ledger.snapshot(), limits));
                        let take = part(reservation.reserved, seed % 5);
                        if seed % 3 == 0 {
                            drop(reservation);
                        } else if reservation.commit(take) {
                            held.extend(std::iter::repeat_n(Slot::Run, take.run));
                            held.extend(std::iter::repeat_n(Slot::Interactive, take.interactive));
                            held.extend(std::iter::repeat_n(Slot::Bookkeeping, take.bookkeeping));
                        }
                    }
                    assert!(within_caps(ledger.snapshot(), limits));
                    if seed % 2 == 0
                        && let Some(slot) = held.pop()
                    {
                        ledger.release(slot);
                    }
                }
                for slot in held {
                    ledger.release(slot);
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("worker");
    }
    assert_eq!(ledger.snapshot(), SlotsInUse::default());
}
