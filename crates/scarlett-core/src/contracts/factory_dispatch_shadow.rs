use crate::contracts::factory_dispatch_cycle::{Cycle, STAGES, Stage};
use crate::contracts::factory_dispatch_policy::{
    BATCH_SIZE, BOOKKEEPING_MAX_IN_FLIGHT, ClaimPlan, DispatchLimits, SlotsInUse,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input {
    pub slots: SlotsInUse,
    pub limits: DispatchLimits,
    pub queued: [usize; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub grants_by_stage: [usize; 4],
    pub slots_after: SlotsInUse,
}

impl Outcome {
    const EMPTY: Self = Self {
        grants_by_stage: [0; 4],
        slots_after: SlotsInUse {
            run: 0,
            interactive: 0,
            bookkeeping: 0,
        },
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub production: Outcome,
    pub shadow: Outcome,
}

impl Comparison {
    pub fn matches(self) -> bool {
        self.production == self.shadow
    }
}

fn stage_index(stage: Stage) -> usize {
    match stage {
        Stage::PendingStarts => 0,
        Stage::Interactive => 1,
        Stage::Automated => 2,
        Stage::Bookkeeping => 3,
    }
}

fn planned(in_use: SlotsInUse, limits: DispatchLimits) -> ClaimPlan {
    let run_free = limits.max_in_flight.saturating_sub(in_use.run);
    let interactive_reserve = limits
        .max_interactive_in_flight
        .saturating_sub(in_use.interactive);
    let bookkeeping_free = BOOKKEEPING_MAX_IN_FLIGHT.saturating_sub(in_use.bookkeeping);
    ClaimPlan {
        pending_starts: eligible_request(run_free),
        interactive: eligible_request(interactive_reserve.saturating_add(run_free)),
        interactive_reserve,
        automated: eligible_request(run_free),
        bookkeeping: eligible_request(bookkeeping_free),
    }
}

fn eligible_request(capacity: usize) -> Option<usize> {
    let bounded = capacity.min(BATCH_SIZE);
    let credits = match u32::try_from(bounded) {
        Ok(credits) => credits,
        Err(_) => return None,
    };
    crate::guards::eligible(0, 1, credits).then_some(bounded)
}

fn production(input: Input) -> Outcome {
    let mut cycle = Cycle::with_limits(input.slots, input.limits);
    let plan = cycle.plan();
    let mut outcome = Outcome::EMPTY;
    for stage in STAGES {
        let index = stage_index(stage);
        let Some(capacity) = stage_capacity(plan, stage) else {
            continue;
        };
        let Some(request) = cycle.request(stage) else {
            continue;
        };
        let (Some(queued), Some(grants)) = (
            input.queued.get(index),
            outcome.grants_by_stage.get_mut(index),
        ) else {
            continue;
        };
        let granted = (*queued).min(capacity).min(request.limit);
        *grants = cycle.record_batch(request, granted).len();
    }
    outcome.slots_after = cycle.slots();
    outcome
}

fn shadow(input: Input) -> Outcome {
    let mut slots = input.slots;
    let plan = planned(slots, input.limits);
    let planned = [
        match plan.pending_starts {
            Some(grants) => grants,
            None => 0,
        },
        match plan.interactive {
            Some(grants) => grants,
            None => 0,
        },
        match plan.automated {
            Some(grants) => grants,
            None => 0,
        },
        match plan.bookkeeping {
            Some(grants) => grants,
            None => 0,
        },
    ];
    let mut outcome = Outcome::EMPTY;
    for stage in STAGES {
        let index = stage_index(stage);
        let run_free = input
            .limits
            .max_in_flight
            .saturating_sub(slots.run)
            .min(BATCH_SIZE);
        let interactive_free = input
            .limits
            .max_interactive_in_flight
            .saturating_sub(slots.interactive);
        let live = match stage {
            Stage::PendingStarts | Stage::Automated => run_free,
            Stage::Interactive => interactive_free.saturating_add(run_free).min(BATCH_SIZE),
            Stage::Bookkeeping => BOOKKEEPING_MAX_IN_FLIGHT
                .saturating_sub(slots.bookkeeping)
                .min(BATCH_SIZE),
        };
        let (Some(queued), Some(planned), Some(grants)) = (
            input.queued.get(index),
            planned.get(index),
            outcome.grants_by_stage.get_mut(index),
        ) else {
            continue;
        };
        let granted = (*queued).min(*planned).min(live);
        *grants = granted;
        match stage {
            Stage::PendingStarts | Stage::Automated => slots.run += granted,
            Stage::Interactive => {
                let interactive = granted.min(interactive_free);
                slots.interactive += interactive;
                slots.run += granted - interactive;
            }
            Stage::Bookkeeping => slots.bookkeeping += granted,
        }
    }
    outcome.slots_after = slots;
    outcome
}

fn stage_capacity(plan: ClaimPlan, stage: Stage) -> Option<usize> {
    match stage {
        Stage::PendingStarts => plan.pending_starts,
        Stage::Interactive => plan.interactive,
        Stage::Automated => plan.automated,
        Stage::Bookkeeping => plan.bookkeeping,
    }
}

pub fn compare(input: Input) -> Comparison {
    Comparison {
        production: production(input),
        shadow: shadow(input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(slots: SlotsInUse, queued: [usize; 4]) -> Input {
        Input {
            slots,
            limits: DispatchLimits::DEFAULT,
            queued,
        }
    }

    #[test]
    fn both_policies_consume_the_same_production_inputs_without_effects() {
        let comparison = compare(input(
            SlotsInUse {
                run: 8,
                interactive: 1,
                bookkeeping: 3,
            },
            [9, 5, 8, 4],
        ));
        assert!(comparison.matches());
        assert_eq!(comparison.production.grants_by_stage, [2, 1, 0, 1]);
        assert_eq!(
            comparison.production.slots_after,
            SlotsInUse {
                run: 10,
                interactive: 2,
                bookkeeping: 4,
            }
        );
    }

    #[test]
    fn both_policies_match_with_contended_shared_run_capacity() {
        let comparison = compare(input(SlotsInUse::default(), [8, 8, 8, 0]));
        assert!(comparison.matches());
        assert_eq!(comparison.production.grants_by_stage, [8, 4, 0, 0]);
        assert_eq!(comparison.production.slots_after.run, 10);
    }

    #[test]
    fn both_policies_respect_zero_run_limits_and_bounded_batches() {
        let mut input = input(SlotsInUse::default(), [usize::MAX; 4]);
        input.limits = DispatchLimits {
            max_in_flight: 0,
            max_interactive_in_flight: 0,
        };
        let comparison = compare(input);
        assert!(comparison.matches());
        assert_eq!(
            comparison.production.grants_by_stage,
            [0, 0, 0, BOOKKEEPING_MAX_IN_FLIGHT]
        );
        assert_eq!(
            comparison.production.slots_after,
            SlotsInUse {
                run: 0,
                interactive: 0,
                bookkeeping: BOOKKEEPING_MAX_IN_FLIGHT,
            }
        );
    }
}
