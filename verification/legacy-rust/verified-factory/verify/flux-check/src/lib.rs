#![no_std]
#![forbid(unsafe_code)]

// Flux's bundled standard Option specs are unavailable in this isolated proof target. This
// narrow extern declaration captures only the Option discriminant; Flux still checks guards.rs.
#[flux_rs::extern_spec]
#[flux_rs::refined_by(is_some: bool)]
enum Option<T> {
    #[flux_rs::variant(Option<T>[false])]
    None,
    #[flux_rs::variant((T) -> Option<T>[true])]
    Some(T),
}

// Include the exact production implementation, so Flux checks the same guards used at runtime.
#[path = "../../../../../crates/scarlett-core/src/guards.rs"]
pub mod guards;

/// Compile-time refinement proof: monotonic fencing never overflows when guarded.
#[flux_rs::sig(fn(current: u64{current < u64::MAX}) -> u64{v: v == current + 1 && v > current})]
pub fn verified_next_fence(current: u64) -> u64 {
    current + 1
}

/// Compile-time refinement proof: index is strictly in bounds of slice length.
#[flux_rs::sig(fn(slots: &[u64][@len], idx: usize{idx < len}) -> u64)]
pub fn verified_slot_read(slots: &[u64], idx: usize) -> u64 {
    slots[idx]
}

/// Compile-time refinement proof: tenant match guard ensures authorization check.
#[flux_rs::sig(fn(owner_tenant: u16, caller_tenant: u16) -> bool[owner_tenant == caller_tenant])]
pub fn verified_tenant_authorized(owner_tenant: u16, caller_tenant: u16) -> bool {
    owner_tenant == caller_tenant
}

/// Prove that production eligibility rejects unfinished dependencies and insufficient credits.
#[flux_rs::sig(fn(remaining: u32, cost: u32, available: u32) -> bool[remaining == 0 && cost > 0 && cost <= available])]
pub fn verified_eligible(remaining: u32, cost: u32, available: u32) -> bool {
    guards::eligible(remaining, cost, available)
}

/// Prove that production generation checks reject zero and mismatched fences.
#[flux_rs::sig(fn(expected: u64, supplied: u64) -> bool[expected > 0 && expected == supplied])]
pub fn verified_current(expected: u64, supplied: u64) -> bool {
    guards::current(expected, supplied)
}

/// Prove that production publication requires a current fence and both verification guards.
#[flux_rs::sig(fn(expected: u64, supplied: u64, verified: bool, same_tree: bool) -> bool[expected > 0 && expected == supplied && verified && same_tree])]
pub fn verified_publish(expected: u64, supplied: u64, verified: bool, same_tree: bool) -> bool {
    guards::publish(expected, supplied, verified, same_tree)
}

/// Prove that a successful production generation increment is strictly increasing.
#[flux_rs::sig(fn(previous: u64) -> Option<u64[previous + 1]>[previous < u64::MAX])]
pub fn verified_next_generation(previous: u64) -> Option<u64> {
    guards::next_generation(previous)
}

#[flux_rs::sig(fn(value: bool[true]))]
fn require_true(_value: bool) {}

#[flux_rs::sig(fn(value: Option<u64>[true]))]
fn require_some(_value: Option<u64>) {}

#[flux_rs::sig(fn(value: u64, previous: u64{previous < value}))]
fn require_increasing(_value: u64, _previous: u64) {}

#[flux_rs::sig(fn(previous: u64{previous < u64::MAX}) -> u64[previous + 1])]
fn require_next(previous: u64) -> u64 {
    match verified_next_generation(previous) {
        Some(generation) => generation,
        None => previous,
    }
}

/// Positive witnesses ensure all production contracts have an accepted caller.
pub fn accepts_production_guards() {
    require_true(verified_eligible(0, 1, 1));
    require_true(verified_current(1, 1));
    require_true(verified_publish(1, 1, true, true));
    let next = require_next(0);
    require_increasing(next, 0);
}

/// Flux must reject this caller: a task with pending dependencies is not eligible.
#[flux_rs::should_fail]
pub fn rejects_pending_dependencies() {
    require_true(verified_eligible(1, 1, 1));
}

/// Flux must reject this caller: zero-cost work is not eligible.
#[flux_rs::should_fail]
pub fn rejects_zero_cost() {
    require_true(verified_eligible(0, 0, 1));
}

/// Flux must reject this caller: its cost exceeds the available credits.
#[flux_rs::should_fail]
pub fn rejects_insufficient_credits() {
    require_true(verified_eligible(0, 2, 1));
}

/// Flux must reject this caller: the supplied fence does not match the current generation.
#[flux_rs::should_fail]
pub fn rejects_stale_generation() {
    require_true(verified_current(2, 1));
}

/// Flux must reject this caller: the current generation must be nonzero.
#[flux_rs::should_fail]
pub fn rejects_zero_generation() {
    require_true(verified_current(0, 0));
}

/// Flux must reject this caller: publication without independent verification is forbidden.
#[flux_rs::should_fail]
pub fn rejects_unverified_publication() {
    require_true(verified_publish(1, 1, false, true));
}

/// Flux must reject this caller: publication for a different tree is forbidden.
#[flux_rs::should_fail]
pub fn rejects_different_tree_publication() {
    require_true(verified_publish(1, 1, true, false));
}

/// Flux must reject this caller: the maximal generation cannot produce a successor.
#[flux_rs::should_fail]
pub fn rejects_generation_overflow() {
    require_some(verified_next_generation(u64::MAX));
}
