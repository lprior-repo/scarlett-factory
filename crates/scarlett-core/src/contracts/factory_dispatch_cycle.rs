use crate::contracts::factory_dispatch_policy::{
    BATCH_SIZE, BOOKKEEPING_MAX_IN_FLIGHT, ClaimPlan, DecisionLane, DispatchLimits, SlotsInUse,
};

#[path = "factory_dispatch_cycle/maintenance.rs"]
mod maintenance;
pub use maintenance::{MAINTENANCE_LANES, MaintenanceLane, MaintenancePlan};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotBatch {
    slots: [Option<Slot>; BATCH_SIZE],
    len: usize,
}

impl SlotBatch {
    pub fn iter(&self) -> impl Iterator<Item = Slot> + '_ {
        self.slots.iter().take(self.len).flatten().copied()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn into_vec(self) -> Vec<Slot> {
        self.into_iter().collect()
    }
}

impl IntoIterator for SlotBatch {
    type Item = Slot;
    type IntoIter =
        std::iter::Flatten<std::iter::Take<std::array::IntoIter<Option<Slot>, BATCH_SIZE>>>;

    fn into_iter(self) -> Self::IntoIter {
        self.slots.into_iter().take(self.len).flatten()
    }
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
    pub fn plan(&self) -> ClaimPlan {
        let pending_starts = self
            .request(Stage::PendingStarts)
            .map(|request| request.limit);
        let interactive = self
            .request(Stage::Interactive)
            .map(|request| request.limit);
        let automated = self.request(Stage::Automated).map(|request| request.limit);
        let bookkeeping = self
            .request(Stage::Bookkeeping)
            .map(|request| request.limit);
        ClaimPlan {
            pending_starts,
            interactive,
            interactive_reserve: interactive_reserve(self.in_use, self.limits),
            automated,
            bookkeeping,
        }
    }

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

    pub fn can_reserve(&self, additions: SlotsInUse) -> bool {
        additions.run <= self.limits.max_in_flight.saturating_sub(self.in_use.run)
            && additions.interactive
                <= self
                    .limits
                    .max_interactive_in_flight
                    .saturating_sub(self.in_use.interactive)
            && additions.bookkeeping
                <= BOOKKEEPING_MAX_IN_FLIGHT.saturating_sub(self.in_use.bookkeeping)
    }

    pub fn additions_to(&self, target: SlotsInUse) -> Option<SlotsInUse> {
        let additions = SlotsInUse {
            run: target.run.checked_sub(self.in_use.run)?,
            interactive: target.interactive.checked_sub(self.in_use.interactive)?,
            bookkeeping: target.bookkeeping.checked_sub(self.in_use.bookkeeping)?,
        };
        self.can_reserve(additions).then_some(additions)
    }

    pub fn request(&self, stage: Stage) -> Option<Request> {
        let run_free = self.limits.max_in_flight.saturating_sub(self.in_use.run);
        let capacity = match stage {
            Stage::PendingStarts | Stage::Automated => run_free,
            Stage::Interactive => {
                interactive_reserve(self.in_use, self.limits).saturating_add(run_free)
            }
            Stage::Bookkeeping => BOOKKEEPING_MAX_IN_FLIGHT.saturating_sub(self.in_use.bookkeeping),
        };
        let Ok(credits) = u32::try_from(capacity.min(BATCH_SIZE)) else {
            return None;
        };
        crate::guards::eligible(0, 1, credits).then_some(Request {
            stage,
            limit: capacity.min(BATCH_SIZE),
        })
    }

    pub fn record_batch(&mut self, request: Request, claimed: usize) -> SlotBatch {
        let stage_limit = self
            .request(request.stage)
            .map_or(0, |current| current.limit);
        let accepted = claimed.min(request.limit).min(stage_limit).min(BATCH_SIZE);
        let reserve = match request.stage {
            Stage::Interactive => interactive_reserve(self.in_use, self.limits),
            _ => 0,
        };
        let mut batch = SlotBatch {
            slots: [None; BATCH_SIZE],
            len: accepted,
        };
        for index in 0..batch.len {
            let slot = match request.stage {
                Stage::PendingStarts | Stage::Automated => Slot::Run,
                Stage::Bookkeeping => Slot::Bookkeeping,
                Stage::Interactive if index < reserve => Slot::Interactive,
                Stage::Interactive => Slot::Run,
            };
            self.hold(slot);
            if let Some(target) = batch.slots.get_mut(index) {
                *target = Some(slot);
            }
        }
        batch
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
            Some(request) => cycle.record_batch(request, claimed).into_vec(),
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
    fn run_batches_are_bounded_and_remaining_credits_are_claimable() {
        let limits = DispatchLimits {
            max_in_flight: 25,
            max_interactive_in_flight: 2,
        };
        let mut cycle = Cycle::with_limits(SlotsInUse::default(), limits);

        let first = claim(&mut cycle, Stage::Automated, usize::MAX);
        assert_eq!(first, vec![Slot::Run; BATCH_SIZE]);
        assert_eq!(cycle.slots().run, BATCH_SIZE);

        let second = claim(&mut cycle, Stage::Automated, BATCH_SIZE);
        assert_eq!(second, vec![Slot::Run; BATCH_SIZE]);
        assert_eq!(cycle.slots().run, BATCH_SIZE * 2);

        assert_eq!(limit(&cycle, Stage::Automated), Some(5));
        assert_eq!(
            claim(&mut cycle, Stage::Automated, BATCH_SIZE),
            vec![Slot::Run; 5]
        );
        assert_eq!(limit(&cycle, Stage::Automated), None);
    }

    #[test]
    fn exhausted_lanes_do_not_starve_independent_eligible_lanes() {
        let limits = DispatchLimits {
            max_in_flight: 3,
            max_interactive_in_flight: 2,
        };
        let mut cycle = Cycle::with_limits(
            SlotsInUse {
                run: 3,
                interactive: 0,
                bookkeeping: BOOKKEEPING_MAX_IN_FLIGHT,
            },
            limits,
        );

        assert_eq!(claim(&mut cycle, Stage::Automated, BATCH_SIZE), Vec::new());
        assert_eq!(
            claim(&mut cycle, Stage::Bookkeeping, BATCH_SIZE),
            Vec::new()
        );
        assert_eq!(limit(&cycle, Stage::Interactive), Some(2));
        assert_eq!(
            claim(&mut cycle, Stage::Interactive, BATCH_SIZE),
            vec![Slot::Interactive; 2]
        );
        assert_eq!(cycle.slots().run, 3);
        assert_eq!(cycle.slots().interactive, 2);
        assert_eq!(cycle.slots().bookkeeping, BOOKKEEPING_MAX_IN_FLIGHT);
    }

    #[test]
    fn one_remaining_credit_is_claimable_without_crossing_lane_caps() {
        let limits = DispatchLimits {
            max_in_flight: 1,
            max_interactive_in_flight: 1,
        };
        let mut cycle = Cycle::with_limits(
            SlotsInUse {
                run: 0,
                interactive: 0,
                bookkeeping: BOOKKEEPING_MAX_IN_FLIGHT,
            },
            limits,
        );

        let request = cycle
            .request(Stage::Automated)
            .expect("one run credit available");
        assert_eq!(request.limit, 1);
        assert_eq!(cycle.record_batch(request, 1).into_vec(), vec![Slot::Run]);
        assert_eq!(limit(&cycle, Stage::Automated), None);
        assert_eq!(limit(&cycle, Stage::PendingStarts), None);
        assert_eq!(limit(&cycle, Stage::Interactive), Some(1));
        assert_eq!(
            claim(&mut cycle, Stage::Interactive, 2),
            vec![Slot::Interactive]
        );
        assert_eq!(cycle.slots().run, 1);
        assert_eq!(cycle.slots().interactive, 1);
        assert_eq!(cycle.slots().bookkeeping, BOOKKEEPING_MAX_IN_FLIGHT);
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
    fn stale_or_oversized_requests_cannot_overclaim_slots() {
        let limits = DispatchLimits {
            max_in_flight: 2,
            max_interactive_in_flight: 1,
        };
        let mut cycle = Cycle::with_limits(SlotsInUse::default(), limits);
        let stale = cycle
            .request(Stage::Interactive)
            .expect("interactive credits exist");
        assert_eq!(stale.limit, 3);
        assert_eq!(claim(&mut cycle, Stage::Automated, 1), vec![Slot::Run]);

        let batch = cycle.record_batch(stale, BATCH_SIZE);
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.into_vec(), vec![Slot::Interactive, Slot::Run]);
        assert_eq!(cycle.slots().run, 2);
        assert_eq!(cycle.slots().interactive, 1);
        assert_eq!(cycle.request(Stage::Interactive), None);
        assert_eq!(cycle.request(Stage::Automated), None);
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

    #[test]
    fn additions_to_checks_each_lane_and_accepts_zero_claims() {
        let limits = DispatchLimits {
            max_in_flight: 2,
            max_interactive_in_flight: 1,
        };
        let initial = SlotsInUse {
            run: 1,
            interactive: 0,
            bookkeeping: BOOKKEEPING_MAX_IN_FLIGHT - 1,
        };
        let cycle = Cycle::with_limits(initial, limits);
        let target = SlotsInUse {
            run: 2,
            interactive: 1,
            bookkeeping: BOOKKEEPING_MAX_IN_FLIGHT,
        };
        assert_eq!(
            cycle.additions_to(target),
            Some(SlotsInUse {
                run: 1,
                interactive: 1,
                bookkeeping: 1
            })
        );
        assert_eq!(cycle.additions_to(initial), Some(SlotsInUse::default()));
        assert_eq!(cycle.additions_to(SlotsInUse { run: 3, ..target }), None);
        assert_eq!(
            cycle.additions_to(SlotsInUse {
                bookkeeping: BOOKKEEPING_MAX_IN_FLIGHT + 1,
                ..target
            }),
            None
        );
        assert_eq!(cycle.additions_to(SlotsInUse { run: 0, ..initial }), None);
    }
}
