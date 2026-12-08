//! Sequential claim planner for one dispatcher cycle. Ported from `#claimAndStart` and `#cycle` in
//! `rules/dispatcher.js`: the four claim stages run in order, and each stage's limit is computed from
//! the slots already held when that stage runs, including the rows the earlier stages just claimed.
//!
//! The original's `full` flag (a claim returned its whole limit) is not kept: a claimed row is tracked
//! in a slot at once, so a full claim always leaves `busy` true through the slot count.

use crate::factory_dispatch_policy::{
    BATCH_SIZE, BOOKKEEPING_MAX_IN_FLIGHT, DEFAULT_MAX_IN_FLIGHT, DecisionLane,
    MAX_INTERACTIVE_IN_FLIGHT, SlotsInUse,
};

/// The claim stages, in the order `#claimAndStart` runs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// `claimPendingStarts`: kickoffs, always held in the run lane.
    PendingStarts,
    /// Interactive decisions: the reserve first, then spare run slots.
    Interactive,
    /// Automated run-bearing decisions: the run lane.
    Automated,
    /// Everything else: the bookkeeping lane.
    Bookkeeping,
}

pub const STAGES: [Stage; 4] = [
    Stage::PendingStarts,
    Stage::Interactive,
    Stage::Automated,
    Stage::Bookkeeping,
];

impl Stage {
    /// The deferred-decision lane this stage claims, or `None` for pending starts.
    pub fn decision_lane(self) -> Option<DecisionLane> {
        match self {
            Stage::PendingStarts => None,
            Stage::Interactive => Some(DecisionLane::Interactive),
            Stage::Automated => Some(DecisionLane::Automated),
            Stage::Bookkeeping => Some(DecisionLane::Bookkeeping),
        }
    }
}

/// One claim the cycle asks the store for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub stage: Stage,
    pub limit: usize,
}

/// The slot a claimed row is held in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Run,
    Interactive,
    Bookkeeping,
}

/// Slot accounting for one cycle. Create it from the slots this process holds, then for each stage in
/// [`STAGES`] order call [`Cycle::request`] and, if it is `Some`, [`Cycle::record`] with what the store
/// returned. [`Cycle::busy`] then gives the `#cycle` busy test.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cycle {
    in_use: SlotsInUse,
}

/// Free interactive reserve slots at this instant.
fn interactive_reserve(in_use: SlotsInUse) -> usize {
    MAX_INTERACTIVE_IN_FLIGHT.saturating_sub(in_use.interactive)
}

impl Cycle {
    pub fn new(in_use: SlotsInUse) -> Self {
        Self { in_use }
    }

    pub fn slots(&self) -> SlotsInUse {
        self.in_use
    }

    /// The claim this stage asks for right now, or `None` when the stage has no capacity.
    pub fn request(&self, stage: Stage) -> Option<Request> {
        let run_free = DEFAULT_MAX_IN_FLIGHT.saturating_sub(self.in_use.run);
        let capacity = match stage {
            Stage::PendingStarts | Stage::Automated => run_free,
            Stage::Interactive => interactive_reserve(self.in_use) + run_free,
            Stage::Bookkeeping => BOOKKEEPING_MAX_IN_FLIGHT.saturating_sub(self.in_use.bookkeeping),
        };
        (capacity > 0).then(|| Request {
            stage,
            limit: capacity.min(BATCH_SIZE),
        })
    }

    /// Records that `request` returned `claimed` rows and returns the slot each row now holds.
    /// Interactive rows take the reserve first (judged before this claim), the rest go to run slots.
    pub fn record(&mut self, request: Request, claimed: usize) -> Vec<Slot> {
        let reserve = match request.stage {
            Stage::Interactive => interactive_reserve(self.in_use),
            _ => 0,
        };
        (0..claimed)
            .map(|index| {
                let slot = match request.stage {
                    Stage::PendingStarts | Stage::Automated => Slot::Run,
                    Stage::Bookkeeping => Slot::Bookkeeping,
                    Stage::Interactive if index < reserve => Slot::Interactive,
                    Stage::Interactive => Slot::Run,
                };
                self.hold(slot);
                slot
            })
            .collect()
    }

    fn hold(&mut self, slot: Slot) {
        match slot {
            Slot::Run => self.in_use.run += 1,
            Slot::Interactive => self.in_use.interactive += 1,
            Slot::Bookkeeping => self.in_use.bookkeeping += 1,
        }
    }

    /// `busy` in `#cycle`: any slot is held, so the next cycle polls soon.
    pub fn busy(&self) -> bool {
        self.in_use.run > 0 || self.in_use.interactive > 0 || self.in_use.bookkeeping > 0
    }
}

impl SlotsInUse {
    /// Gives back the slot a settled decision held. Never goes below zero.
    pub fn release(&mut self, slot: Slot) {
        let count = match slot {
            Slot::Run => &mut self.run,
            Slot::Interactive => &mut self.interactive,
            Slot::Bookkeeping => &mut self.bookkeeping,
        };
        *count = count.saturating_sub(1);
    }
}

/// The pool a tracked dispatch was added to (`#track`). Background passes such as the tool-result
/// reconcile hold no slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pool {
    Run,
    Interactive,
    Bookkeeping,
    Background,
}

impl Cycle {
    /// `#track`'s settle handler: gives back the slot a dispatch held, then reports whether the loop
    /// is woken. Every pool wakes the loop except background, which never does.
    pub fn settle(&mut self, pool: Pool) -> bool {
        let slot = match pool {
            Pool::Run => Some(Slot::Run),
            Pool::Interactive => Some(Slot::Interactive),
            Pool::Bookkeeping => Some(Slot::Bookkeeping),
            Pool::Background => None,
        };
        if let Some(slot) = slot {
            self.in_use.release(slot);
        }
        pool != Pool::Background
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(cycle: &mut Cycle, stage: Stage, claimed: usize) -> Vec<Slot> {
        match cycle.request(stage) {
            Some(request) => cycle.record(request, claimed),
            None => Vec::new(),
        }
    }

    fn limit(cycle: &Cycle, stage: Stage) -> Option<usize> {
        cycle.request(stage).map(|request| request.limit)
    }

    #[test]
    fn idle_cycle_requests_every_stage_at_its_cap() {
        let cycle = Cycle::new(SlotsInUse::default());
        assert_eq!(limit(&cycle, Stage::PendingStarts), Some(BATCH_SIZE));
        assert_eq!(limit(&cycle, Stage::Interactive), Some(BATCH_SIZE));
        assert_eq!(limit(&cycle, Stage::Automated), Some(BATCH_SIZE));
        assert_eq!(
            limit(&cycle, Stage::Bookkeeping),
            Some(BOOKKEEPING_MAX_IN_FLIGHT)
        );
        assert!(!cycle.busy());
    }

    #[test]
    fn interactive_cap_is_recomputed_after_pending_starts_fill_the_run_lane() {
        let mut cycle = Cycle::new(SlotsInUse::default());
        assert_eq!(
            claim(&mut cycle, Stage::PendingStarts, BATCH_SIZE).len(),
            BATCH_SIZE
        );
        assert_eq!(limit(&cycle, Stage::Interactive), Some(2));
        assert_eq!(limit(&cycle, Stage::Automated), None);
        assert!(cycle.busy());
    }

    #[test]
    fn automated_cap_shrinks_by_the_overflow_the_interactive_claim_put_in_run_slots() {
        let mut cycle = Cycle::new(SlotsInUse::default());
        assert_eq!(
            claim(&mut cycle, Stage::Interactive, 3),
            vec![Slot::Interactive, Slot::Interactive, Slot::Run]
        );
        assert_eq!(cycle.slots().interactive, 2);
        assert_eq!(limit(&cycle, Stage::Automated), Some(9));
        assert_eq!(limit(&cycle, Stage::Interactive), Some(9));
    }

    #[test]
    fn saturated_run_lane_blocks_starts_and_automated_claims() {
        let cycle = Cycle::new(SlotsInUse {
            run: DEFAULT_MAX_IN_FLIGHT,
            interactive: 0,
            bookkeeping: 0,
        });
        assert_eq!(limit(&cycle, Stage::PendingStarts), None);
        assert_eq!(limit(&cycle, Stage::Automated), None);
        assert_eq!(limit(&cycle, Stage::Interactive), Some(2));
    }

    #[test]
    fn bookkeeping_claim_at_cap_leaves_no_bookkeeping_capacity() {
        let mut cycle = Cycle::new(SlotsInUse::default());
        claim(&mut cycle, Stage::Bookkeeping, BOOKKEEPING_MAX_IN_FLIGHT);
        assert_eq!(limit(&cycle, Stage::Bookkeeping), None);
        assert!(cycle.busy());
    }
}
