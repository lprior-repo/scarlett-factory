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

#[cfg(test)]
mod tests {
    use super::{LeaseError, LeasePool};

    #[test]
    fn revoked_lease_cannot_be_released_by_stale_owner() {
        let mut pool = LeasePool::<2>::new();
        assert_eq!(pool.acquire(0), Ok(1));
        assert!(pool.check_invariant());

        assert!(pool.force_revoke());
        assert_eq!(pool.owner(), None);
        assert!(pool.check_invariant());

        assert_eq!(pool.acquire(1), Ok(2));
        assert!(pool.check_invariant());
        let before_stale_release = pool.clone();
        assert_eq!(pool.release(0), Err(LeaseError::NotOwner));
        assert_eq!(pool, before_stale_release);
        assert!(pool.check_invariant());

        assert_eq!(pool.release(1), Ok(()));
        assert_eq!(pool.owner(), None);
        assert!(pool.check_invariant());
    }

    #[test]
    fn exhausted_fence_does_not_mutate_a_released_pool() {
        let mut pool = LeasePool::<2>::new();
        pool.fence = u64::MAX - 1;

        assert_eq!(pool.acquire(0), Ok(u64::MAX));
        assert!(pool.check_invariant());
        assert_eq!(pool.release(0), Ok(()));
        assert!(pool.check_invariant());

        let before_exhausted_acquire = pool.clone();
        assert_eq!(pool.acquire(1), Err(LeaseError::FenceExhausted));
        assert_eq!(pool, before_exhausted_acquire);
        assert!(pool.check_invariant());
    }

    #[test]
    fn reacquiring_by_same_worker_advances_fence() {
        let mut pool = LeasePool::<1>::new();
        let first_fence = pool.acquire(0).unwrap();
        assert!(pool.check_invariant());
        assert_eq!(pool.release(0), Ok(()));
        assert!(pool.check_invariant());

        let second_fence = pool.acquire(0).unwrap();
        assert_eq!(second_fence, first_fence + 1);
        assert!(pool.check_invariant());
    }
}
