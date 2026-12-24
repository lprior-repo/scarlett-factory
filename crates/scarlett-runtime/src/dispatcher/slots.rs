use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, STAGES, Slot};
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
    reserved: SlotsInUse,
}

impl LedgerState {
    fn in_use(self) -> SlotsInUse {
        SlotsInUse {
            run: self.slots.run.saturating_add(self.reserved.run),
            interactive: self
                .slots
                .interactive
                .saturating_add(self.reserved.interactive),
            bookkeeping: self
                .slots
                .bookkeeping
                .saturating_add(self.reserved.bookkeeping),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SlotsLedger(Arc<Mutex<LedgerState>>);

pub(crate) struct CycleReservation {
    ledger: SlotsLedger,
    in_use: SlotsInUse,
    reserved: SlotsInUse,
    armed: bool,
}

impl CycleReservation {
    pub(crate) fn in_use(&self) -> SlotsInUse {
        self.in_use
    }

    pub(crate) fn commit(mut self, additions: SlotsInUse) -> bool {
        if !contains_slots(self.reserved, additions) {
            return false;
        }
        let mut state = lock(&self.ledger.0);
        let (Some(reserved), Some(slots)) = (
            subtract_slots(state.reserved, self.reserved),
            add_slots(state.slots, additions),
        ) else {
            return false;
        };
        state.reserved = reserved;
        state.slots = slots;
        self.armed = false;
        true
    }
}

impl Drop for CycleReservation {
    fn drop(&mut self) {
        if self.armed {
            let mut state = lock(&self.ledger.0);
            state.reserved = saturating_subtract_slots(state.reserved, self.reserved);
        }
    }
}

fn add_slots(left: SlotsInUse, right: SlotsInUse) -> Option<SlotsInUse> {
    Some(SlotsInUse {
        run: left.run.checked_add(right.run)?,
        interactive: left.interactive.checked_add(right.interactive)?,
        bookkeeping: left.bookkeeping.checked_add(right.bookkeeping)?,
    })
}

fn subtract_slots(left: SlotsInUse, right: SlotsInUse) -> Option<SlotsInUse> {
    Some(SlotsInUse {
        run: left.run.checked_sub(right.run)?,
        interactive: left.interactive.checked_sub(right.interactive)?,
        bookkeeping: left.bookkeeping.checked_sub(right.bookkeeping)?,
    })
}

fn saturating_subtract_slots(left: SlotsInUse, right: SlotsInUse) -> SlotsInUse {
    SlotsInUse {
        run: left.run.saturating_sub(right.run),
        interactive: left.interactive.saturating_sub(right.interactive),
        bookkeeping: left.bookkeeping.saturating_sub(right.bookkeeping),
    }
}

fn contains_slots(available: SlotsInUse, requested: SlotsInUse) -> bool {
    requested.run <= available.run
        && requested.interactive <= available.interactive
        && requested.bookkeeping <= available.bookkeeping
}

fn lock(state: &Mutex<LedgerState>) -> MutexGuard<'_, LedgerState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SlotsLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> SlotsInUse {
        lock(&self.0).in_use()
    }

    pub(crate) fn reserve_cycle(&self, limits: DispatchLimits) -> Option<CycleReservation> {
        let mut state = lock(&self.0);
        let in_use = state.in_use();
        let mut planned = Cycle::with_limits(in_use, limits);
        for stage in STAGES {
            if let Some(request) = planned.request(stage) {
                planned.record_batch(request, request.limit);
            }
        }
        let reserved = Cycle::with_limits(in_use, limits).additions_to(planned.slots())?;
        state.reserved = add_slots(state.reserved, reserved)?;
        Some(CycleReservation {
            ledger: self.clone(),
            in_use,
            reserved,
            armed: true,
        })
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
        if !Cycle::with_limits(state.in_use(), limits).can_reserve(additions) {
            return false;
        }
        let Some(slots) = add_slots(state.slots, additions) else {
            return false;
        };
        state.slots = slots;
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
    fn cycle_reservations_commit_only_claimed_slots_and_keep_interactive_priority() {
        use scarlett_core::contracts::factory_dispatch_cycle::Stage;

        let ledger = SlotsLedger::new();
        let limits = DispatchLimits {
            max_in_flight: 3,
            max_interactive_in_flight: 2,
        };
        let initial = SlotsInUse {
            run: 1,
            interactive: 0,
            bookkeeping: 3,
        };
        ledger.adopt(initial);

        let reservation = ledger
            .reserve_cycle(limits)
            .expect("reservation should fit");
        assert_eq!(reservation.in_use(), initial);
        assert_eq!(
            ledger.snapshot(),
            SlotsInUse {
                run: 3,
                interactive: 2,
                bookkeeping: 4,
            }
        );

        let mut cycle = Cycle::with_limits(initial, limits);
        let pending = cycle
            .request(Stage::PendingStarts)
            .expect("run capacity is available");
        assert!(cycle.record_batch(pending, 0).is_empty());
        let interactive = cycle
            .request(Stage::Interactive)
            .expect("interactive capacity is available");
        assert_eq!(interactive.limit, 4);
        assert_eq!(
            cycle
                .record_batch(interactive, interactive.limit)
                .into_vec(),
            vec![Slot::Interactive, Slot::Interactive, Slot::Run, Slot::Run]
        );
        let additions = Cycle::with_limits(initial, limits)
            .additions_to(cycle.slots())
            .expect("planned claims fit their starting capacity");
        assert_eq!(
            additions,
            SlotsInUse {
                run: 2,
                interactive: 2,
                bookkeeping: 0,
            }
        );
        assert!(reservation.commit(additions));
        assert_eq!(
            ledger.snapshot(),
            SlotsInUse {
                run: 3,
                interactive: 2,
                bookkeeping: 3,
            }
        );
    }

    #[test]
    fn competing_cycle_reservations_conserve_the_final_lane_capacity() {
        let ledger = SlotsLedger::new();
        let limits = DispatchLimits {
            max_in_flight: 1,
            max_interactive_in_flight: 1,
        };
        let start = Arc::new(Barrier::new(3));
        let workers = (0..2)
            .map(|_| {
                let ledger = ledger.clone();
                let start = Arc::clone(&start);
                thread::spawn(move || {
                    start.wait();
                    ledger
                        .reserve_cycle(limits)
                        .expect("a cycle can reserve zero slots")
                })
            })
            .collect::<Vec<_>>();

        start.wait();
        let reservations = workers
            .into_iter()
            .map(|worker| worker.join().expect("reservation worker should finish"))
            .collect::<Vec<_>>();
        let starting_slots = reservations
            .iter()
            .map(CycleReservation::in_use)
            .collect::<Vec<_>>();
        assert!(starting_slots.contains(&SlotsInUse::default()));
        assert!(starting_slots.contains(&SlotsInUse {
            run: 1,
            interactive: 1,
            bookkeeping: 4,
        }));
        assert_eq!(
            ledger.snapshot(),
            SlotsInUse {
                run: 1,
                interactive: 1,
                bookkeeping: 4,
            }
        );

        drop(reservations);
        assert_eq!(ledger.snapshot(), SlotsInUse::default());
    }

    #[tokio::test]
    async fn cancelled_cycle_releases_all_reserved_but_unclaimed_slots() {
        let ledger = SlotsLedger::new();
        let limits = DispatchLimits {
            max_in_flight: 2,
            max_interactive_in_flight: 1,
        };
        let reservation = ledger
            .reserve_cycle(limits)
            .expect("reservation should fit");
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _reservation = reservation;
            let _ = started.send(());
            std::future::pending::<()>().await;
        });
        ready.await.expect("reservation task should start");
        assert_eq!(
            ledger.snapshot(),
            SlotsInUse {
                run: 2,
                interactive: 1,
                bookkeeping: 4,
            }
        );

        task.abort();
        assert!(
            task.await
                .expect_err("task should be cancelled")
                .is_cancelled()
        );
        assert_eq!(ledger.snapshot(), SlotsInUse::default());
    }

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

#[cfg(test)]
#[path = "slots_model_tests.rs"]
mod model_tests;
