#![no_std]
#![forbid(unsafe_code)]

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
