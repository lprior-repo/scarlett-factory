use engine::domain::{
    ControlCmd, ControlError, ControlPlaneEngine, JobStatus, VerifiedStateMachine,
};
use engine::{next_monotonic_fence, read_slot, LeaseError, LeasePool};
use proptest::prelude::*;
use shell::{decode_request, decode_response, encode_request, encode_response};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
enum LeaseOp {
    Acquire(usize),
    Release(usize),
    ForceRevoke,
}

fn lease_op_strategy() -> impl Strategy<Value = LeaseOp> {
    prop_oneof![
        (0usize..5).prop_map(LeaseOp::Acquire),
        (0usize..5).prop_map(LeaseOp::Release),
        Just(LeaseOp::ForceRevoke),
    ]
}

fn control_cmd_strategy() -> impl Strategy<Value = ControlCmd> {
    prop_oneof![
        (1u16..4, 0u64..10).prop_map(|(tenant_id, idem_key)| ControlCmd::Submit {
            tenant_id,
            idem_key
        }),
        (1u16..4, 0u16..10).prop_map(|(tenant_id, slot)| ControlCmd::Start { tenant_id, slot }),
        (1u16..4, 0u16..10, 0u64..25).prop_map(|(tenant_id, slot, fence)| ControlCmd::Complete {
            tenant_id,
            slot,
            fence
        }),
        (1u16..4, 0u16..10).prop_map(|(tenant_id, slot)| ControlCmd::Revoke { tenant_id, slot }),
    ]
}

#[test]
fn boundary_overflow_and_bounds_checks() {
    assert_eq!(next_monotonic_fence(0), Some(1));
    assert_eq!(next_monotonic_fence(u64::MAX), None);
    let arr = [10u64, 20, 30];
    assert_eq!(read_slot(&arr, 0), Some(10));
    assert_eq!(read_slot(&arr, 2), Some(30));
    assert_eq!(read_slot(&arr, 3), None);
    assert_eq!(read_slot(&arr, usize::MAX), None);
}

proptest! {
    #[test]
    fn fuzz_lease_pool_invariants(ops in prop::collection::vec(lease_op_strategy(), 1..200)) {
        let mut pool = LeasePool::<3>::new();
        let mut max_observed_fence = 0u64;

        for op in ops {
            match op {
                LeaseOp::Acquire(node) => {
                    let was_held = pool.owner().is_some();
                    match pool.acquire(node) {
                        Ok(tok) => {
                            prop_assert!(node < 3);
                            prop_assert!(!was_held);
                            prop_assert!(tok > max_observed_fence);
                            max_observed_fence = tok;
                            prop_assert_eq!(pool.owner(), Some(node));
                        }
                        Err(LeaseError::InvalidNode) => prop_assert!(node >= 3),
                        Err(LeaseError::AlreadyHeld) => prop_assert!(was_held),
                        Err(e) => prop_assert!(false, "unexpected acquire error: {:?}", e),
                    }
                }
                LeaseOp::Release(node) => {
                    let prev_owner = pool.owner();
                    match pool.release(node) {
                        Ok(()) => {
                            prop_assert_eq!(prev_owner, Some(node));
                            prop_assert_eq!(pool.owner(), None);
                        }
                        Err(LeaseError::InvalidNode) => prop_assert!(node >= 3),
                        Err(LeaseError::NotOwner) => prop_assert_ne!(prev_owner, Some(node)),
                        Err(e) => prop_assert!(false, "unexpected release error: {:?}", e),
                    }
                }
                LeaseOp::ForceRevoke => {
                    let was_held = pool.owner().is_some();
                    prop_assert_eq!(pool.force_revoke(), was_held);
                    prop_assert_eq!(pool.owner(), None);
                }
            }

            prop_assert!(pool.check_invariant());
        }
    }

    #[test]
    fn fuzz_control_plane_invariants_and_idempotency(
        cmds in prop::collection::vec(control_cmd_strategy(), 1..200)
    ) {
        let mut eng = ControlPlaneEngine::<8>::new();
        let mut seen_idem: BTreeMap<(u16, u64), u16> = BTreeMap::new();
        let mut last_global_fence = 0u64;

        for cmd in cmds {
            match cmd {
                ControlCmd::Submit { tenant_id, idem_key } => {
                    let prev = seen_idem.get(&(tenant_id, idem_key)).copied();
                    match eng.apply(cmd) {
                        Ok(reply) => {
                            if let Some(expected_slot) = prev {
                                prop_assert!(reply.deduplicated);
                                prop_assert_eq!(reply.slot, expected_slot);
                            } else {
                                prop_assert!(!reply.deduplicated);
                                prop_assert!(reply.fence > last_global_fence);
                                seen_idem.insert((tenant_id, idem_key), reply.slot);
                            }
                        }
                        Err(ControlError::CapacityFull) => {
                            prop_assert!(prev.is_none());
                            prop_assert_eq!(seen_idem.len(), 8);
                        }
                        Err(e) => prop_assert!(false, "unexpected submit error: {:?}", e),
                    }
                }
                ControlCmd::Start { tenant_id, slot } => {
                    let before = eng.slot(usize::from(slot));
                    match eng.apply(cmd) {
                        Ok(reply) => {
                            let s = before.expect("valid slot");
                            prop_assert_eq!(s.tenant_id, tenant_id);
                            prop_assert_eq!(s.status, JobStatus::Queued);
                            prop_assert!(reply.fence > last_global_fence);
                        }
                        Err(ControlError::InvalidSlot) => prop_assert!(slot >= 8),
                        Err(ControlError::TenantMismatch) => {
                            let s = before.expect("valid slot");
                            prop_assert_ne!(s.tenant_id, tenant_id);
                        }
                        Err(ControlError::InvalidTransition) => {
                            let s = before.expect("valid slot");
                            prop_assert_ne!(s.status, JobStatus::Queued);
                        }
                        Err(e) => prop_assert!(false, "unexpected start error: {:?}", e),
                    }
                }
                ControlCmd::Complete { tenant_id, slot, fence } => {
                    let before = eng.slot(usize::from(slot));
                    match eng.apply(cmd) {
                        Ok(reply) => {
                            let s = before.expect("valid slot");
                            prop_assert_eq!(s.status, JobStatus::Running);
                            prop_assert_eq!(s.tenant_id, tenant_id);
                            prop_assert_eq!(s.fence, fence);
                            prop_assert_eq!(reply.fence, fence);
                        }
                        Err(ControlError::InvalidSlot) => prop_assert!(slot >= 8),
                        Err(ControlError::InvalidTransition) => {
                            prop_assert_ne!(before.unwrap().status, JobStatus::Running);
                        }
                        Err(ControlError::TenantMismatch) => {
                            prop_assert_ne!(before.unwrap().tenant_id, tenant_id);
                        }
                        Err(ControlError::StaleFence) => {
                            prop_assert_ne!(before.unwrap().fence, fence);
                        }
                        Err(e) => prop_assert!(false, "unexpected complete error: {:?}", e),
                    }
                }
                ControlCmd::Revoke { tenant_id, slot } => {
                    let before = eng.slot(usize::from(slot));
                    match eng.apply(cmd) {
                        Ok(_) => {
                            let s = before.expect("valid slot");
                            prop_assert_eq!(s.tenant_id, tenant_id);
                            prop_assert!(matches!(s.status, JobStatus::Queued | JobStatus::Running));
                        }
                        Err(ControlError::InvalidSlot) => prop_assert!(slot >= 8),
                        Err(ControlError::TenantMismatch) => {
                            prop_assert_ne!(before.unwrap().tenant_id, tenant_id);
                        }
                        Err(ControlError::InvalidTransition) => {
                            let s = before.unwrap();
                            prop_assert!(!matches!(s.status, JobStatus::Queued | JobStatus::Running));
                        }
                        Err(e) => prop_assert!(false, "unexpected revoke error: {:?}", e),
                    }
                }
            }

            prop_assert!(eng.global_fence() >= last_global_fence);
            last_global_fence = eng.global_fence();
            prop_assert!(eng.check_invariant());
        }
    }

    #[test]
    fn fuzz_wire_protocol_roundtrip_and_tamper_detection(
        cmd in control_cmd_strategy(),
        flip_idx in 0usize..24,
        flip_mask in 1u8..=255
    ) {
        let mut frame = encode_request(cmd);
        prop_assert_eq!(decode_request(&frame), Some(cmd));

        // Flipping ANY single byte in the 24-byte frame must be detected by magic/reserved/FNV-1a
        frame[flip_idx] ^= flip_mask;
        prop_assert_eq!(decode_request(&frame), None);

        // Response frame round-trip sanity
        let ok_resp = encode_response(Ok(engine::domain::ControlReply {
            slot: 3,
            fence: 42,
            deduplicated: true,
        }));
        prop_assert_eq!(
            decode_response(&ok_resp),
            Some(Ok(engine::domain::ControlReply {
                slot: 3,
                fence: 42,
                deduplicated: true,
            }))
        );
    }
}
