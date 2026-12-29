//! Pure eligibility and fencing guards shared by production code and verification crates.

use std::collections::BTreeSet;

/// The largest representable attempt generation.
pub const MAX_GENERATION: u32 = u32::MAX;

/// An attempt's absorbing terminal outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalOutcome {
    TerminalGenerationExhausted,
    TerminalBudgetExhausted,
}

/// Result of advancing an attempt generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerationTransition {
    Advanced(u32),
    Terminal(TerminalOutcome),
}

/// Result of charging an attempt's remaining budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetTransition {
    Remaining(u32),
    Terminal(TerminalOutcome),
}

/// Advance a generation without allowing `u32::MAX` to wrap.
#[inline]
pub fn advance_generation(previous: u32) -> GenerationTransition {
    match previous.checked_add(1) {
        Some(next) => GenerationTransition::Advanced(next),
        None => GenerationTransition::Terminal(TerminalOutcome::TerminalGenerationExhausted),
    }
}

/// Charge a budget without allowing the remaining balance to underflow.
#[inline]
pub fn charge_budget(remaining: u32, cost: u32) -> BudgetTransition {
    match remaining.checked_sub(cost) {
        Some(next) => BudgetTransition::Remaining(next),
        None => BudgetTransition::Terminal(TerminalOutcome::TerminalBudgetExhausted),
    }
}

/// A bounded slot allocator whose retired slots are permanently quarantined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotPool {
    capacity: usize,
    next: usize,
    free: Vec<usize>,
    quarantined: BTreeSet<usize>,
}

impl SlotPool {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            next: 0,
            free: Vec::with_capacity(capacity),
            quarantined: BTreeSet::new(),
        }
    }

    /// Allocate a slot, reusing only slots that were released normally.
    pub fn allocate(&mut self) -> Option<usize> {
        self.free.pop().or_else(|| {
            if self.next >= self.capacity {
                return None;
            }
            let slot = self.next;
            self.next = self.next.checked_add(1)?;
            Some(slot)
        })
    }

    /// Return an active slot to the reusable pool.
    pub fn release(&mut self, slot: usize) {
        if slot < self.next && !self.quarantined.contains(&slot) && !self.free.contains(&slot) {
            self.free.push(slot);
        }
    }

    /// Permanently retire a slot so it can never be allocated again.
    pub fn quarantine(&mut self, slot: usize) -> bool {
        if slot >= self.next {
            return false;
        }
        self.free.retain(|candidate| *candidate != slot);
        self.quarantined.insert(slot)
    }

    #[must_use]
    pub fn is_quarantined(&self, slot: usize) -> bool {
        self.quarantined.contains(&slot)
    }
}

/// Whether work with `cost` credits is eligible once all dependencies are satisfied.
#[inline]
#[cfg_attr(flux, flux_rs::sig(fn(remaining: u32, cost: u32, available: u32) -> bool[remaining == 0 && cost > 0 && cost <= available]))]
pub fn eligible(remaining: u32, cost: u32, available: u32) -> bool {
    remaining == 0 && cost > 0 && cost <= available
}

/// Whether a supplied fencing generation is the current, nonzero generation.
#[inline]
#[cfg_attr(flux, flux_rs::sig(fn(expected: u64, supplied: u64) -> bool[expected > 0 && expected == supplied]))]
pub fn current(expected: u64, supplied: u64) -> bool {
    expected > 0 && expected == supplied
}

/// Whether a result may be published for the current generation and matching verified tree.
#[inline]
#[cfg_attr(flux, flux_rs::sig(fn(expected: u64, supplied: u64, verified: bool, same_tree: bool) -> bool[(expected > 0 && expected == supplied) && verified && same_tree]))]
pub fn publish(expected: u64, supplied: u64, verified: bool, same_tree: bool) -> bool {
    current(expected, supplied) && verified && same_tree
}

/// Return the next fencing generation, or `None` when incrementing would overflow.
#[inline]
#[cfg_attr(flux, flux_rs::sig(fn(previous: u64) -> Option<u64[previous + 1]>[previous + 1 <= u64::MAX]))]
pub fn next_generation(previous: u64) -> Option<u64> {
    if previous < u64::MAX {
        Some(previous + 1)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_generation_becomes_absorbing_terminal() {
        assert_eq!(
            advance_generation(MAX_GENERATION),
            GenerationTransition::Terminal(TerminalOutcome::TerminalGenerationExhausted)
        );
        assert_eq!(
            advance_generation(MAX_GENERATION - 1),
            GenerationTransition::Advanced(MAX_GENERATION)
        );
    }

    #[test]
    fn budget_underflow_becomes_absorbing_terminal() {
        assert_eq!(charge_budget(3, 3), BudgetTransition::Remaining(0));
        assert_eq!(
            charge_budget(2, 3),
            BudgetTransition::Terminal(TerminalOutcome::TerminalBudgetExhausted)
        );
    }

    #[test]
    fn quarantined_slots_are_never_reallocated() {
        let mut pool = SlotPool::new(2);
        let first = pool.allocate().expect("first slot");
        let second = pool.allocate().expect("second slot");
        assert_eq!((first, second), (0, 1));
        assert!(pool.quarantine(first));
        pool.release(first);
        pool.release(second);
        assert_eq!(pool.allocate(), Some(second));
        assert_eq!(pool.allocate(), None);
        assert!(pool.is_quarantined(first));
    }
}
