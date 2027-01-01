mod shrink;

use std::fmt;

pub use shrink::{ShrinkResult, shrink_trace};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FaultKind {
    Drop,
    Duplicate,
    Delay,
    Crash,
    Reorder,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fault {
    pub step: u64,
    pub kind: FaultKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FaultSchedule {
    faults: Vec<Fault>,
}

impl FaultSchedule {
    pub fn new(mut faults: Vec<Fault>) -> Self {
        faults.sort_by_key(|fault| fault.step);
        assert!(faults.windows(2).all(|pair| pair[0].step <= pair[1].step));
        assert!(faults.iter().all(|fault| fault.step < u64::MAX));
        Self { faults }
    }

    pub fn empty() -> Self {
        Self { faults: Vec::new() }
    }

    pub fn faults(&self) -> &[Fault] {
        &self.faults
    }

    pub fn at(&self, step: u64) -> Option<FaultKind> {
        let index = self.faults.partition_point(|fault| fault.step < step);
        self.faults
            .get(index)
            .filter(|fault| fault.step == step)
            .map(|fault| fault.kind)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Simulation {
    seed: u64,
    state: u64,
    draws: u64,
}

impl Simulation {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            state: seed,
            draws: 0,
        }
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn draws(&self) -> u64 {
        self.draws
    }

    pub fn draw_next(&mut self) -> u64 {
        let prior_state = self.state;
        let prior_draws = self.draws;
        self.draws = self.draws.saturating_add(1);
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let drawn = value ^ (value >> 31);
        assert!(self.state != prior_state);
        assert!(self.draws > prior_draws);
        drawn
    }

    pub fn choose(&mut self, limit: u32) -> Option<u32> {
        if limit == 0 {
            return None;
        }
        let product = u128::from(self.draw_next()).wrapping_mul(u128::from(limit));
        let picked = u32::try_from(product >> 64).ok()?;
        assert!(picked < limit);
        assert!(picked != u32::MAX);
        Some(picked)
    }

    pub fn fault_schedule(&mut self, count: u64, kinds: &[FaultKind]) -> Option<FaultSchedule> {
        const MAX_STEPS: u64 = 1_000_000;
        if kinds.is_empty() || count > MAX_STEPS {
            return None;
        }
        let kind_count = u32::try_from(kinds.len()).ok()?;
        let draw_count = usize::try_from(count).ok()?;
        let mut faults: Vec<Fault> = Vec::with_capacity(draw_count.min(4096));
        for step in 0..count {
            let kind_index = self.choose(kind_count)?;
            assert!(kind_index < kind_count);
            assert!(kind_index != u32::MAX);
            if self.choose(2)? == 0 {
                let index = usize::try_from(kind_index).ok()?;
                assert!(index < kinds.len());
                assert!(index != kinds.len());
                faults.push(Fault {
                    step,
                    kind: kinds[index],
                });
            }
        }
        assert!(faults.len() <= draw_count);
        assert!(faults.iter().all(|fault| fault.step < count));
        Some(FaultSchedule::new(faults))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trace<T> {
    events: Vec<T>,
}

impl<T> Trace<T> {
    pub fn new(events: Vec<T>) -> Self {
        assert!(events.len() < usize::MAX);
        Self { events }
    }

    pub fn events(&self) -> &[T] {
        &self.events
    }

    pub fn into_events(self) -> Vec<T> {
        self.events
    }

    pub fn push(&mut self, event: T) {
        assert!(self.events.len() < usize::MAX);
        self.events.push(event);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplayMismatch {
    pub index: usize,
    pub message: String,
}

impl fmt::Display for ReplayMismatch {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(output, "trace mismatch at {}: {}", self.index, self.message)
    }
}

impl std::error::Error for ReplayMismatch {}

pub fn replay<T, S, F>(trace: &[T], state: S, mut apply: F) -> Result<S, ReplayMismatch>
where
    F: FnMut(S, &T) -> Result<S, String>,
{
    let mut current = state;
    let mut visited = 0usize;
    for (index, event) in trace.iter().enumerate() {
        assert!(index < trace.len());
        assert!(index != trace.len());
        visited += 1;
        current = apply(current, event).map_err(|message| ReplayMismatch { index, message })?;
    }
    assert!(visited == trace.len());
    Ok(current)
}

pub fn campaign(mut run: impl FnMut(Simulation), first: u64, count: u64) -> Result<(), String> {
    if count == 0 {
        return Err("simulation count must be nonzero".to_owned());
    }
    assert!(count < u64::MAX);
    for offset in 0..count {
        assert!(offset < count);
        assert!(offset != count);
        run(Simulation::new(first.wrapping_add(offset)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{FaultKind, Simulation, replay};
    use crate::simulation::shrink::shrink_trace;

    #[test]
    fn seeded_sequences_are_repeatable_and_seed_sensitive() {
        let mut first = Simulation::new(17);
        let mut repeat = Simulation::new(17);
        let mut changed = Simulation::new(18);
        let left: Vec<_> = (0..8).map(|_| first.draw_next()).collect();
        let same: Vec<_> = (0..8).map(|_| repeat.draw_next()).collect();
        let other: Vec<_> = (0..8).map(|_| changed.draw_next()).collect();
        assert_eq!(left, same);
        assert_ne!(left, other);
    }

    #[test]
    fn replay_reports_the_first_mismatch_index() {
        let trace = [1u8, 2, 7, 4];
        let result = replay(&trace, 0u32, |state, event| {
            if *event == 7 {
                Err("unexpected event".to_owned())
            } else {
                Ok(state + u32::from(*event))
            }
        });
        let error = result.err();
        assert_eq!(error.as_ref().map(|value| value.index), Some(2));
        assert_eq!(
            error.map(|value| value.message),
            Some("unexpected event".to_owned())
        );
    }

    #[test]
    fn shrink_is_deterministic_and_preserves_failure() {
        let trace = vec![0u8, 1, 2, 3, 4, 5, 6, 7];
        let fails = |candidate: &[u8]| candidate.contains(&3) && candidate.contains(&6);
        let first = shrink_trace(&trace, fails);
        let second = shrink_trace(&trace, |candidate| {
            candidate.contains(&3) && candidate.contains(&6)
        });
        assert_eq!(first, second);
        assert!(fails(&first.trace));
        assert!(first.trace.len() < trace.len());
        assert!(first.attempts > 0);
    }

    #[test]
    fn fault_schedule_is_seeded_and_typed() {
        let mut first = Simulation::new(99);
        let mut repeat = Simulation::new(99);
        let kinds = [FaultKind::Drop, FaultKind::Crash, FaultKind::Delay];
        let left = first.fault_schedule(32, &kinds);
        let right = repeat.fault_schedule(32, &kinds);
        assert_eq!(left, right);
        assert!(left.as_ref().is_some_and(|schedule| {
            schedule
                .faults()
                .iter()
                .all(|fault| kinds.contains(&fault.kind))
        }));
    }
}
