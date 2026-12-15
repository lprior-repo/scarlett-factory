#![no_std]
#![forbid(unsafe_code)]

pub mod domain;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseError {
    InvalidNode,
    AlreadyHeld,
    NotOwner,
    FenceExhausted,
}

/// Zero-allocation, deterministic fenced lease pool for `N` fixed nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeasePool<const N: usize> {
    owner: Option<usize>,
    fence: u64,
    last_seen: [u64; N],
}

impl<const N: usize> LeasePool<N> {
    pub const fn new() -> Self {
        Self {
            owner: None,
            fence: 0,
            last_seen: [0; N],
        }
    }

    #[inline]
    pub const fn owner(&self) -> Option<usize> {
        self.owner
    }

    #[inline]
    pub const fn fence(&self) -> u64 {
        self.fence
    }

    #[inline]
    pub const fn last_seen_all(&self) -> &[u64; N] {
        &self.last_seen
    }

    /// Acquire the exclusive lease for `node`, returning a strictly monotonic fencing token.
    pub fn acquire(&mut self, node: usize) -> Result<u64, LeaseError> {
        if node >= N {
            return Err(LeaseError::InvalidNode);
        }
        if self.owner.is_some() {
            return Err(LeaseError::AlreadyHeld);
        }
        let next_fence = next_monotonic_fence(self.fence).ok_or(LeaseError::FenceExhausted)?;

        self.owner = Some(node);
        self.fence = next_fence;
        self.last_seen[node] = next_fence;
        Ok(next_fence)
    }

    /// Release the lease; only the current owner may release it.
    pub fn release(&mut self, node: usize) -> Result<(), LeaseError> {
        if node >= N {
            return Err(LeaseError::InvalidNode);
        }
        if self.owner != Some(node) {
            return Err(LeaseError::NotOwner);
        }
        self.owner = None;
        Ok(())
    }

    /// Expire / revoke an active lease (e.g., on heartbeat timeout).
    pub fn force_revoke(&mut self) -> bool {
        if self.owner.is_some() {
            self.owner = None;
            true
        } else {
            false
        }
    }

    /// Runtime invariant mirroring `specs/lease_pool.qnt::safety`.
    pub fn check_invariant(&self) -> bool {
        let valid_owner = match self.owner {
            None => true,
            Some(id) => id < N,
        };
        if !valid_owner {
            return false;
        }
        let mut i = 0;
        while i < N {
            if self.last_seen[i] > self.fence {
                return false;
            }
            i += 1;
        }
        match self.owner {
            None => true,
            Some(id) => self.fence > 0 && self.last_seen[id] == self.fence,
        }
    }
}

impl<const N: usize> Default for LeasePool<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Checked monotonic fence increment (never overflows or panics).
#[inline]
pub const fn next_monotonic_fence(current: u64) -> Option<u64> {
    current.checked_add(1)
}

/// Safe bounds-checked slot reader.
#[inline]
pub const fn read_slot(slots: &[u64], idx: usize) -> Option<u64> {
    if idx < slots.len() {
        Some(slots[idx])
    } else {
        None
    }
}

// ============================================================================
// Kani Bounded Verification Harnesses (Concrete Playback Enabled)
// ============================================================================
#[cfg(kani)]
mod kani_proofs {
    use super::*;
    use crate::domain::{ControlCmd, ControlError, ControlPlaneEngine, VerifiedStateMachine};

    #[kani::proof]
    #[kani::unwind(9)]
    fn verify_lease_pool_arbitrary_sequence() {
        let mut pool = LeasePool::<3>::new();
        assert!(pool.check_invariant());

        for _ in 0..8 {
            let op: u8 = kani::any();
            let node: usize = kani::any();
            let old_fence = pool.fence();

            match op % 3 {
                0 => {
                    if let Ok(tok) = pool.acquire(node) {
                        assert!(tok > old_fence);
                        assert!(pool.owner() == Some(node));
                    }
                }
                1 => {
                    let _ = pool.release(node);
                }
                _ => {
                    let _ = pool.force_revoke();
                }
            }

            assert!(pool.fence() >= old_fence);
            assert!(pool.check_invariant());
        }
    }

    #[kani::proof]
    #[kani::unwind(7)]
    fn verify_control_plane_isolation_and_stale_fence() {
        let mut eng = ControlPlaneEngine::<4>::new();
        assert!(eng.check_invariant());

        for _ in 0..6 {
            let op: u8 = kani::any();
            let tenant_id: u16 = kani::any();
            let slot: u16 = kani::any();
            let arg64: u64 = kani::any();
            let old_fence = eng.global_fence();

            let cmd = match op % 4 {
                0 => ControlCmd::Submit {
                    tenant_id,
                    idem_key: arg64,
                },
                1 => ControlCmd::Start { tenant_id, slot },
                2 => ControlCmd::Complete {
                    tenant_id,
                    slot,
                    fence: arg64,
                },
                _ => ControlCmd::Revoke { tenant_id, slot },
            };

            let before = eng.slot(slot as usize);
            let res = eng.apply(cmd);

            // Explicit RBAC & fencing assertions for Kani
            if let (
                ControlCmd::Complete {
                    tenant_id: t,
                    fence: f,
                    ..
                },
                Some(prev),
            ) = (cmd, before)
            {
                if prev.status == crate::domain::JobStatus::Running && prev.tenant_id != t {
                    assert!(res == Err(ControlError::TenantMismatch));
                } else if prev.status == crate::domain::JobStatus::Running && prev.fence != f {
                    assert!(res == Err(ControlError::StaleFence));
                }
            }

            assert!(eng.global_fence() >= old_fence);
            assert!(eng.check_invariant());
        }
    }
}
