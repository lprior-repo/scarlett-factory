#![no_std]
#![forbid(unsafe_code)]

#[path = "../../crates/scarlett-runtime/src/flow/owner/api/fence.rs"]
mod fence;

#[flux_rs::sig(fn(value: bool[true]))]
fn require_true(_value: bool) {}

#[flux_rs::sig(fn(fenced: bool, expected: i32, actual: i32) -> bool[actual >= 0 && (!fenced || expected == actual)])]
fn checked_permits(fenced: bool, expected: i32, actual: i32) -> bool {
    fence::permits(fenced, expected, actual)
}

pub fn accepts_boundaries() {
    require_true(checked_permits(false, i32::MIN, 0));
    require_true(checked_permits(false, i32::MIN, i32::MAX));
    require_true(checked_permits(true, 0, 0));
    require_true(checked_permits(true, i32::MAX, i32::MAX));
}

#[flux_rs::should_fail]
pub fn rejects_negative_unfenced() {
    require_true(checked_permits(false, 0, -1));
}

#[flux_rs::should_fail]
pub fn rejects_negative_matching_fence() {
    require_true(checked_permits(true, i32::MIN, i32::MIN));
}

#[flux_rs::should_fail]
pub fn rejects_stale_fence() {
    require_true(checked_permits(true, 0, 1));
}

#[flux_rs::should_fail]
pub fn rejects_future_fence() {
    require_true(checked_permits(true, 1, 0));
}

#[flux_rs::should_fail]
pub fn rejects_independent_false() {
    require_true(false);
}
