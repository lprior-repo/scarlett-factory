#![no_std]
#![forbid(unsafe_code)]

#[path = "../../crates/scarlett-flow/src/engine/guards.rs"]
mod guards;

#[flux_rs::sig(fn(value: bool[true]))]
fn require_true(_value: bool) {}

#[flux_rs::sig(fn(used: usize, add: usize, cap: usize) -> bool[used + add <= cap])]
fn checked_fits(used: usize, add: usize, cap: usize) -> bool {
    guards::fits(used, add, cap)
}

#[flux_rs::sig(fn(fired: bool, forced: bool, present: u32, needed: u32) -> bool[!fired && (forced || present >= needed)])]
fn checked_may_fire(fired: bool, forced: bool, present: u32, needed: u32) -> bool {
    guards::may_fire(fired, forced, present, needed)
}

#[flux_rs::sig(fn(admitted: bool, held: bool, killed: bool, finished: bool) -> bool[admitted && held && !killed && !finished])]
fn checked_can_start(admitted: bool, held: bool, killed: bool, finished: bool) -> bool {
    guards::can_start(admitted, held, killed, finished)
}

#[flux_rs::sig(fn(killed: bool, finished: bool) -> bool[!killed && !finished])]
fn checked_can_route(killed: bool, finished: bool) -> bool {
    guards::can_route(killed, finished)
}

#[flux_rs::sig(fn(count: u32, max: u32) -> bool[count < max])]
fn checked_within_budget(count: u32, max: u32) -> bool {
    guards::within_budget(count, max)
}

#[flux_rs::sig(fn(
    killed: bool,
    finished: bool,
    fired: bool,
    forced: bool,
    present: u32,
    needed: u32,
    admitted: bool,
    held: bool,
    count: u32,
    max: u32,
) -> bool[
    !killed
        && !finished
        && !fired
        && (forced || present >= needed)
        && admitted
        && held
        && count < max
])]
fn checked_live_admitted_firing(
    killed: bool,
    finished: bool,
    fired: bool,
    forced: bool,
    present: u32,
    needed: u32,
    admitted: bool,
    held: bool,
    count: u32,
    max: u32,
) -> bool {
    checked_can_route(killed, finished)
        && checked_may_fire(fired, forced, present, needed)
        && checked_can_start(admitted, held, killed, finished)
        && checked_within_budget(count, max)
}

pub fn accepts_boundary_cases() {
    require_true(checked_fits(0, usize::MAX, usize::MAX));
    require_true(checked_fits(usize::MAX, 0, usize::MAX));
    require_true(checked_may_fire(false, true, 0, u32::MAX));
    require_true(checked_may_fire(false, false, 3, 3));
    require_true(checked_can_start(true, true, false, false));
    require_true(checked_can_route(false, false));
    require_true(checked_within_budget(0, 1));
    require_true(checked_live_admitted_firing(
        false, false, false, false, 2, 2, true, true, 0, 1,
    ));
}

#[flux_rs::should_fail]
pub fn rejects_killed_live_firing() {
    require_true(checked_live_admitted_firing(
        true, false, false, false, 2, 2, true, true, 0, 1,
    ));
}

#[flux_rs::should_fail]
pub fn rejects_finished_live_firing() {
    require_true(checked_live_admitted_firing(
        false, true, false, false, 2, 2, true, true, 0, 1,
    ));
}

#[flux_rs::should_fail]
pub fn rejects_forced_duplicate_live_firing() {
    require_true(checked_live_admitted_firing(
        false, false, true, true, 2, 2, true, true, 0, 1,
    ));
}

#[flux_rs::should_fail]
pub fn rejects_fired_token() {
    require_true(checked_may_fire(true, true, u32::MAX, 0));
}

#[flux_rs::should_fail]
pub fn rejects_budget_limit() {
    require_true(checked_within_budget(4, 4));
}

fn independent_negative_control() -> bool {
    false
}

#[flux_rs::should_fail]
pub fn rejects_independent_negative_control() {
    require_true(independent_negative_control());
}
