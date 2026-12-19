use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, Slot};
use scarlett_core::contracts::factory_dispatch_policy::DispatchLimits;
use scarlett_core::contracts::factory_dispatch_policy::SlotsInUse;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LaneSlots {
    #[serde(rename = "inUse")]
    pub in_use: usize,
    pub cap: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct RunSlots {
    #[serde(rename = "inUse")]
    pub in_use: usize,
    pub cap: usize,
    pub interactive: LaneSlots,
}

impl RunSlots {
    pub fn new(ledger: &SlotsLedger, limits: DispatchLimits) -> Self {
        let slots = ledger.snapshot();
        Self {
            in_use: slots.run,
            cap: limits.max_in_flight,
            interactive: LaneSlots {
                in_use: slots.interactive,
                cap: limits.max_interactive_in_flight,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct LedgerState {
    slots: SlotsInUse,
}

#[derive(Clone, Debug, Default)]
pub struct SlotsLedger(Arc<Mutex<LedgerState>>);

fn lock(state: &Mutex<LedgerState>) -> MutexGuard<'_, LedgerState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SlotsLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> SlotsInUse {
        lock(&self.0).slots
    }

    pub fn adopt(&self, slots: SlotsInUse) {
        lock(&self.0).slots = slots;
    }

    pub fn add_claims(&self, claimed: SlotsInUse) {
        let mut state = lock(&self.0);
        state.slots.run = state.slots.run.saturating_add(claimed.run);
        state.slots.interactive = state.slots.interactive.saturating_add(claimed.interactive);
        state.slots.bookkeeping = state.slots.bookkeeping.saturating_add(claimed.bookkeeping);
    }

    pub fn reserve_additions(&self, additions: SlotsInUse, limits: DispatchLimits) -> bool {
        let mut state = lock(&self.0);
        let cycle = Cycle::with_limits(state.slots, limits);
        if !cycle.can_reserve(additions) {
            return false;
        }
        let (Some(run), Some(interactive), Some(bookkeeping)) = (
            state.slots.run.checked_add(additions.run),
            state.slots.interactive.checked_add(additions.interactive),
            state.slots.bookkeeping.checked_add(additions.bookkeeping),
        ) else {
            return false;
        };
        state.slots = SlotsInUse {
            run,
            interactive,
            bookkeeping,
        };
        true
    }

    pub fn release(&self, slot: Slot) {
        lock(&self.0).slots.release(slot);
    }

    pub fn clear(&self) {
        lock(&self.0).slots = SlotsInUse::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn ledger_tracks_release_and_snapshot() {
        let ledger = SlotsLedger::new();
        assert_eq!(ledger.snapshot(), SlotsInUse::default());
        ledger.adopt(SlotsInUse {
            run: 2,
            interactive: 1,
            bookkeeping: 1,
        });
        assert_eq!(ledger.snapshot().run, 2);
        ledger.release(Slot::Run);
        ledger.release(Slot::Interactive);
        assert_eq!(
            ledger.snapshot(),
            SlotsInUse {
                run: 1,
                interactive: 0,
                bookkeeping: 1,
            }
        );
        ledger.clear();
        assert_eq!(ledger.snapshot(), SlotsInUse::default());
    }

    #[test]
    fn run_slots_reports_live_usage_and_caps() {
        let ledger = SlotsLedger::new();
        ledger.adopt(SlotsInUse {
            run: 3,
            interactive: 1,
            bookkeeping: 0,
        });
        let limits = DispatchLimits {
            max_in_flight: 8,
            max_interactive_in_flight: 2,
        };
        let slots = RunSlots::new(&ledger, limits);
        assert_eq!(slots.in_use, 3);
        assert_eq!(slots.cap, 8);
        assert_eq!(slots.interactive.in_use, 1);
        assert_eq!(slots.interactive.cap, 2);
        ledger.release(Slot::Run);
        let slots = RunSlots::new(&ledger, limits);
        assert_eq!(slots.in_use, 2);
    }

    #[test]
    fn cycle_claim_reservation_does_not_restore_a_concurrent_release() {
        let ledger = SlotsLedger::new();
        let limits = DispatchLimits {
            max_in_flight: 2,
            max_interactive_in_flight: 1,
        };
        let initial = SlotsInUse {
            run: 1,
            ..SlotsInUse::default()
        };
        ledger.adopt(initial);

        let claimed = SlotsInUse { run: 2, ..initial };
        let additions = Cycle::with_limits(initial, limits)
            .additions_to(claimed)
            .expect("one returned run claim is within the cap");

        ledger.release(Slot::Run);
        assert!(ledger.reserve_additions(additions, limits));
        assert_eq!(ledger.snapshot().run, 1);
    }

    #[test]
    fn reserved_claim_additions_respect_lane_caps_atomically() {
        let ledger = SlotsLedger::new();
        let limits = DispatchLimits {
            max_in_flight: 2,
            max_interactive_in_flight: 1,
        };
        assert!(ledger.reserve_additions(
            SlotsInUse {
                run: 2,
                interactive: 1,
                bookkeeping: 4
            },
            limits
        ));
        let full = ledger.snapshot();
        assert!(!ledger.reserve_additions(
            SlotsInUse {
                run: 1,
                interactive: 0,
                bookkeeping: 0
            },
            limits
        ));
        assert_eq!(ledger.snapshot(), full);
        assert!(!ledger.reserve_additions(
            SlotsInUse {
                run: 0,
                interactive: 1,
                bookkeeping: 0
            },
            limits
        ));
        assert_eq!(ledger.snapshot(), full);
    }

    #[test]
    fn concurrent_reservations_admit_only_one_for_the_final_run_slot() {
        let ledger = SlotsLedger::new();
        let limits = DispatchLimits {
            max_in_flight: 1,
            max_interactive_in_flight: 1,
        };
        let start = Arc::new(Barrier::new(3));
        let additions = SlotsInUse {
            run: 1,
            ..SlotsInUse::default()
        };

        let workers = (0..2)
            .map(|_| {
                let ledger = ledger.clone();
                let start = Arc::clone(&start);
                thread::spawn(move || {
                    start.wait();
                    ledger.reserve_additions(additions, limits)
                })
            })
            .collect::<Vec<_>>();

        start.wait();
        let admitted = workers
            .into_iter()
            .map(|worker| worker.join().expect("reservation worker should finish"))
            .filter(|admitted| *admitted)
            .count();

        assert_eq!(admitted, 1);
        assert_eq!(
            ledger.snapshot(),
            SlotsInUse {
                run: 1,
                ..SlotsInUse::default()
            }
        );
    }

    #[test]
    fn competing_multilane_reservations_are_atomic() {
        let ledger = SlotsLedger::new();
        let limits = DispatchLimits {
            max_in_flight: 1,
            max_interactive_in_flight: 1,
        };
        let start = Arc::new(Barrier::new(3));
        let requests = [
            SlotsInUse {
                run: 1,
                interactive: 1,
                bookkeeping: 0,
            },
            SlotsInUse {
                run: 1,
                interactive: 0,
                bookkeeping: 1,
            },
        ];
        let workers = requests.map(|additions| {
            let ledger = ledger.clone();
            let start = Arc::clone(&start);
            thread::spawn(move || {
                start.wait();
                let admitted = ledger.reserve_additions(additions, limits);
                (admitted, additions)
            })
        });

        start.wait();
        let outcomes =
            workers.map(|worker| worker.join().expect("reservation worker should finish"));
        assert_eq!(outcomes.iter().filter(|(admitted, _)| *admitted).count(), 1);
        let winner = outcomes
            .iter()
            .find(|(admitted, _)| *admitted)
            .map(|(_, additions)| *additions)
            .expect("one reservation should be admitted");
        assert_eq!(
            ledger.snapshot(),
            SlotsInUse {
                run: 1,
                interactive: winner.interactive,
                bookkeeping: winner.bookkeeping,
            }
        );
    }

    #[test]
    fn zero_claims_succeed_and_database_cycle_releases_stay_released() {
        let ledger = SlotsLedger::new();
        let limits = DispatchLimits {
            max_in_flight: 1,
            max_interactive_in_flight: 1,
        };
        ledger.adopt(SlotsInUse {
            run: 1,
            interactive: 0,
            bookkeeping: 0,
        });
        let snapshot = ledger.snapshot();
        ledger.release(Slot::Run);
        assert!(
            Cycle::with_limits(snapshot, limits)
                .additions_to(snapshot)
                .is_some()
        );
        assert!(ledger.reserve_additions(SlotsInUse::default(), limits));
        assert_eq!(ledger.snapshot(), SlotsInUse::default());
    }
}
