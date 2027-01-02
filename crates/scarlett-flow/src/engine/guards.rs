include!("../../../../verification/verus/workflow/guards.rs");

#[cfg_attr(flux, flux_rs::sig(fn(used: usize, add: usize, cap: usize) -> bool[used + add <= cap]))]
pub(super) fn fits(used: usize, add: usize, cap: usize) -> bool {
    workflow_fits!(used, add, cap)
}

#[cfg_attr(flux, flux_rs::sig(fn(fired: bool, forced: bool, present: u32, needed: u32) -> bool[!fired && (forced || present >= needed)]))]
pub(super) fn may_fire(fired: bool, forced: bool, present: u32, needed: u32) -> bool {
    workflow_may_fire!(fired, forced, present, needed)
}

#[cfg_attr(flux, flux_rs::sig(fn(admitted: bool, held: bool, killed: bool, finished: bool) -> bool[admitted && held && !killed && !finished]))]
pub(super) fn can_start(admitted: bool, held: bool, killed: bool, finished: bool) -> bool {
    workflow_can_start!(admitted, held, killed, finished)
}

#[cfg_attr(flux, flux_rs::sig(fn(killed: bool, finished: bool) -> bool[!killed && !finished]))]
pub(super) fn can_route(killed: bool, finished: bool) -> bool {
    workflow_can_route!(killed, finished)
}

#[cfg_attr(flux, flux_rs::sig(fn(count: u32, max: u32) -> bool[count < max]))]
pub(super) fn within_budget(count: u32, max: u32) -> bool {
    workflow_within_budget!(count, max)
}
