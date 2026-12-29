#![no_std]
#![forbid(unsafe_code)]

#[path = "../../crates/scarlett-runtime/src/workflow/history_budget.rs"]
mod history_budget;

#[flux_rs::sig(fn(used: usize, additional: usize, limit: usize) -> bool[used + additional <= limit])]
fn verified_fits_history(used: usize, additional: usize, limit: usize) -> bool {
    history_budget::fits_history(used, additional, limit)
}

#[flux_rs::sig(fn(value: bool[true]))]
fn require_true(_value: bool) {}

pub fn accepts_boundary_cases() {
    require_true(verified_fits_history(usize::MAX, 0, usize::MAX));
    require_true(verified_fits_history(0, usize::MAX, usize::MAX));
}

#[flux_rs::should_fail]
pub fn rejects_overflowing_sum() {
    require_true(verified_fits_history(usize::MAX, 1, usize::MAX));
}
