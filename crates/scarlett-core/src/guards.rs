//! Pure eligibility and fencing guards shared by production code and verification crates.
//!
//! These helpers intentionally use only `core` functionality so the module remains usable
//! from `no_std` callers.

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
