#![no_std]
#![forbid(unsafe_code)]

pub mod domain;

#[path = "../../../../../crates/scarlett-core/src/lease.rs"]
mod lease;
pub use lease::*;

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
