use vstd::prelude::*;

macro_rules! assert {
    ($condition:expr) => {
        verus_exec_expr!({
            let condition = $condition;
            assert(condition);
        })
    };
}

include!("../../../crates/scarlett-runtime/src/flow/owner/api/fence_body.rs");

verus! {

pub fn permits(fenced: bool, expected: i32, actual: i32) -> (result: bool)
    ensures
        result == (actual >= 0 && (!fenced || expected == actual)),
        result && fenced ==> expected >= 0,
        actual < 0 ==> !result,
{
    workflow_permits!(fenced, expected, actual)
}

}
fn main() {}
