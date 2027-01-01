use vstd::prelude::*;

macro_rules! assert {
    ($condition:expr) => {
        verus_exec_expr!({
            let condition = $condition;
            assert(condition);
        })
    };
}

include!("guards.rs");

verus! {

pub fn fits(used: usize, add: usize, cap: usize) -> (result: bool)
    ensures
        result == (used as int + add as int <= cap as int),
{
    workflow_fits!(used, add, cap)
}

pub fn may_fire(fired: bool, forced: bool, present: u32, needed: u32) -> (result: bool)
    ensures
        result == (!fired && (forced || present >= needed)),
{
    workflow_may_fire!(fired, forced, present, needed)
}

pub fn can_start(admitted: bool, held: bool, killed: bool, finished: bool) -> (result: bool)
    ensures
        result == (admitted && held && !killed && !finished),
{
    workflow_can_start!(admitted, held, killed, finished)
}

pub fn can_route(killed: bool, finished: bool) -> (result: bool)
    ensures
        result == (!killed && !finished),
{
    workflow_can_route!(killed, finished)
}

pub fn within_budget(count: u32, max: u32) -> (result: bool)
    ensures
        result == (count < max),
{
    workflow_within_budget!(count, max)
}

}
fn main() {}
