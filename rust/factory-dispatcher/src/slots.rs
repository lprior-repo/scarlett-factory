use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mastra_contracts::factory_dispatch_cycle::Slot;
use mastra_contracts::factory_dispatch_policy::DispatchLimits;
use mastra_contracts::factory_dispatch_policy::SlotsInUse;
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
        state.slots.run += claimed.run;
        state.slots.interactive += claimed.interactive;
        state.slots.bookkeeping += claimed.bookkeeping;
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
    fn claims_do_not_restore_slots_released_during_database_cycle() {
        let ledger = SlotsLedger::new();
        ledger.adopt(SlotsInUse {
            run: 1,
            interactive: 0,
            bookkeeping: 0,
        });
        let _cycle_snapshot = ledger.snapshot();
        ledger.release(Slot::Run);
        ledger.add_claims(SlotsInUse {
            run: 1,
            interactive: 0,
            bookkeeping: 0,
        });
        assert_eq!(ledger.snapshot().run, 1);
    }
}
