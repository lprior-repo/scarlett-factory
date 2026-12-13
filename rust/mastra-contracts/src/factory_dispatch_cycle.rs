use crate::factory_dispatch_policy::{
    BATCH_SIZE, BOOKKEEPING_MAX_IN_FLIGHT, DecisionLane, DispatchLimits, SlotsInUse,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    PendingStarts,
    Interactive,
    Automated,
    Bookkeeping,
}

pub const STAGES: [Stage; 4] = [
    Stage::PendingStarts,
    Stage::Interactive,
    Stage::Automated,
    Stage::Bookkeeping,
];

impl Stage {
    pub fn decision_lane(self) -> Option<DecisionLane> {
        match self {
            Stage::PendingStarts => None,
            Stage::Interactive => Some(DecisionLane::Interactive),
            Stage::Automated => Some(DecisionLane::Automated),
            Stage::Bookkeeping => Some(DecisionLane::Bookkeeping),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub stage: Stage,
    pub limit: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Run,
    Interactive,
    Bookkeeping,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cycle {
    in_use: SlotsInUse,
    limits: DispatchLimits,
}

fn interactive_reserve(in_use: SlotsInUse, limits: DispatchLimits) -> usize {
    limits
        .max_interactive_in_flight
        .saturating_sub(in_use.interactive)
}

impl Cycle {
    pub fn new(in_use: SlotsInUse) -> Self {
        Self {
            in_use,
            limits: DispatchLimits::DEFAULT,
        }
    }

    pub fn with_limits(in_use: SlotsInUse, limits: DispatchLimits) -> Self {
        Self { in_use, limits }
    }

    pub fn limits(&self) -> DispatchLimits {
        self.limits
    }

    pub fn slots(&self) -> SlotsInUse {
        self.in_use
    }

    pub fn request(&self, stage: Stage) -> Option<Request> {
        let run_free = self.limits.max_in_flight.saturating_sub(self.in_use.run);
        let capacity = match stage {
            Stage::PendingStarts | Stage::Automated => run_free,
            Stage::Interactive => interactive_reserve(self.in_use, self.limits) + run_free,
            Stage::Bookkeeping => BOOKKEEPING_MAX_IN_FLIGHT.saturating_sub(self.in_use.bookkeeping),
        };
        (capacity > 0).then(|| Request {
            stage,
            limit: capacity.min(BATCH_SIZE),
        })
    }

    pub fn record(&mut self, request: Request, claimed: usize) -> Vec<Slot> {
        let reserve = match request.stage {
            Stage::Interactive => interactive_reserve(self.in_use, self.limits),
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

    pub fn busy(&self) -> bool {
        self.in_use.run > 0 || self.in_use.interactive > 0 || self.in_use.bookkeeping > 0
    }
}

impl SlotsInUse {
    pub fn release(&mut self, slot: Slot) {
        let count = match slot {
            Slot::Run => &mut self.run,
            Slot::Interactive => &mut self.interactive,
            Slot::Bookkeeping => &mut self.bookkeeping,
        };
        *count = count.saturating_sub(1);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pool {
    Run,
    Interactive,
    Bookkeeping,
    Background,
}

impl Cycle {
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
            run: DispatchLimits::DEFAULT.max_in_flight,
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

    #[test]
    fn configured_limits_shrink_every_run_lane() {
        let limits = DispatchLimits {
            max_in_flight: 8,
            max_interactive_in_flight: 2,
        };
        let cycle = Cycle::with_limits(SlotsInUse::default(), limits);
        assert_eq!(limit(&cycle, Stage::PendingStarts), Some(8));
        assert_eq!(limit(&cycle, Stage::Interactive), Some(BATCH_SIZE));
        assert_eq!(limit(&cycle, Stage::Automated), Some(8));
        assert_eq!(cycle.limits(), limits);
    }

    #[test]
    fn configured_limits_saturate_the_run_lane() {
        let limits = DispatchLimits {
            max_in_flight: 3,
            max_interactive_in_flight: 1,
        };
        let mut cycle = Cycle::with_limits(SlotsInUse::default(), limits);
        assert_eq!(
            claim(&mut cycle, Stage::Interactive, 2),
            vec![Slot::Interactive, Slot::Run]
        );
        assert_eq!(limit(&cycle, Stage::Automated), Some(2));
        claim(&mut cycle, Stage::Automated, 2);
        assert_eq!(limit(&cycle, Stage::PendingStarts), None);
        assert_eq!(limit(&cycle, Stage::Automated), None);
        assert_eq!(limit(&cycle, Stage::Interactive), None);
    }

    #[test]
    fn zero_interactive_limit_keeps_claims_in_the_run_lane() {
        let limits = DispatchLimits {
            max_in_flight: 4,
            max_interactive_in_flight: 0,
        };
        let mut cycle = Cycle::with_limits(SlotsInUse::default(), limits);
        assert_eq!(claim(&mut cycle, Stage::Interactive, 2), vec![Slot::Run; 2]);
        assert_eq!(cycle.slots().interactive, 0);
    }
}
