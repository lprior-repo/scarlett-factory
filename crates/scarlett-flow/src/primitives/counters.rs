#![forbid(unsafe_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundedCounter {
    current: u64,
    limit: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterLimitError {
    pub current: u64,
    pub requested: u64,
    pub limit: u64,
}

impl BoundedCounter {
    #[must_use]
    pub const fn new(limit: u64) -> Self {
        Self { current: 0, limit }
    }

    #[must_use]
    pub const fn current(self) -> u64 {
        self.current
    }

    #[must_use]
    pub const fn used(self) -> u64 {
        self.current
    }

    #[must_use]
    pub const fn limit(self) -> u64 {
        self.limit
    }

    #[must_use]
    pub const fn remaining(self) -> u64 {
        self.limit.saturating_sub(self.current)
    }

    pub fn try_add(&mut self, amount: u64) -> Result<(), CounterLimitError> {
        let Some(next) = self.current.checked_add(amount) else {
            return Err(self.error(amount));
        };
        if next > self.limit {
            return Err(self.error(amount));
        }
        self.current = next;
        Ok(())
    }

    pub fn try_increment(&mut self) -> Result<(), CounterLimitError> {
        self.try_add(1)
    }

    pub fn reset(&mut self) {
        self.current = 0;
    }

    const fn error(self, requested: u64) -> CounterLimitError {
        CounterLimitError {
            current: self.current,
            requested,
            limit: self.limit,
        }
    }
}

pub type UsageCounter = BoundedCounter;
pub type AdmissionCounter = BoundedCounter;
pub type StepSlotCounter = BoundedCounter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterSnapshot {
    pub usage: u64,
    pub admissions: u64,
    pub step_slots: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowCounters {
    usage: UsageCounter,
    admissions: AdmissionCounter,
    step_slots: StepSlotCounter,
}

impl FlowCounters {
    #[must_use]
    pub const fn new(usage_limit: u64, admissions_limit: u64, step_slots_limit: u64) -> Self {
        Self {
            usage: BoundedCounter::new(usage_limit),
            admissions: BoundedCounter::new(admissions_limit),
            step_slots: BoundedCounter::new(step_slots_limit),
        }
    }

    #[must_use]
    pub const fn usage(&self) -> &UsageCounter {
        &self.usage
    }

    #[must_use]
    pub const fn admissions(&self) -> &AdmissionCounter {
        &self.admissions
    }

    #[must_use]
    pub const fn step_slots(&self) -> &StepSlotCounter {
        &self.step_slots
    }

    pub fn admit(&mut self) -> Result<(), CounterLimitError> {
        self.admissions.try_increment()
    }

    pub fn add_usage(&mut self, amount: u64) -> Result<(), CounterLimitError> {
        self.usage.try_add(amount)
    }

    pub fn allocate_step_slot(&mut self) -> Result<(), CounterLimitError> {
        self.step_slots.try_increment()
    }

    #[must_use]
    pub const fn snapshot(&self) -> CounterSnapshot {
        CounterSnapshot {
            usage: self.usage.current(),
            admissions: self.admissions.current(),
            step_slots: self.step_slots.current(),
        }
    }

    pub fn reset(&mut self) {
        self.usage.reset();
        self.admissions.reset();
        self.step_slots.reset();
    }
}

pub type Counters = FlowCounters;

#[cfg(test)]
mod tests {
    use super::{BoundedCounter, CounterLimitError, FlowCounters};
    #[test]
    fn counter_starts_empty() {
        let counter = BoundedCounter::new(3);
        assert_eq!(counter.current(), 0);
        assert_eq!(counter.remaining(), 3);
    }
    #[test]
    fn add_is_monotonic_and_bounded() {
        let mut counter = BoundedCounter::new(3);
        assert_eq!(counter.try_add(2), Ok(()));
        assert_eq!(counter.try_increment(), Ok(()));
        assert_eq!(
            counter.try_increment(),
            Err(CounterLimitError {
                current: 3,
                requested: 1,
                limit: 3
            })
        );
    }
    #[test]
    fn overflow_is_rejected_without_mutation() {
        let mut counter = BoundedCounter::new(u64::MAX);
        assert_eq!(counter.try_add(u64::MAX), Ok(()));
        assert_eq!(
            counter.try_add(1),
            Err(CounterLimitError {
                current: u64::MAX,
                requested: 1,
                limit: u64::MAX
            })
        );
        assert_eq!(counter.current(), u64::MAX);
    }
    #[test]
    fn grouped_counters_track_dimensions() {
        let mut counters = FlowCounters::new(10, 2, 4);
        assert_eq!(counters.admit(), Ok(()));
        assert_eq!(counters.add_usage(7), Ok(()));
        assert_eq!(counters.allocate_step_slot(), Ok(()));
        assert_eq!(
            counters.snapshot(),
            super::CounterSnapshot {
                usage: 7,
                admissions: 1,
                step_slots: 1
            }
        );
    }
    #[test]
    fn reset_clears_dimensions() {
        let mut counters = FlowCounters::new(2, 2, 2);
        assert_eq!(counters.add_usage(1), Ok(()));
        assert_eq!(counters.admit(), Ok(()));
        assert_eq!(counters.allocate_step_slot(), Ok(()));
        counters.reset();
        assert_eq!(
            counters.snapshot(),
            super::CounterSnapshot {
                usage: 0,
                admissions: 0,
                step_slots: 0
            }
        );
    }
}
