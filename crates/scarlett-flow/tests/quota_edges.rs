use scarlett_flow::primitives::quota::{QuotaError, QuotaGuard, QuotaLimits};

#[test]
fn counter_overflow_is_rejected_without_poisoning_other_charges() {
    let mut guard = QuotaGuard::new(QuotaLimits::new(u64::MAX, 2, 10));
    assert_eq!(guard.charge_payload(u64::MAX), Ok(()));
    let before = guard.usage();

    assert_eq!(guard.charge_payload(1), Err(QuotaError::CounterOverflow));
    assert_eq!(guard.usage(), before);
    assert_eq!(guard.charge_log(1, 10), Ok(()));
    assert_eq!(guard.usage().log_records(), 1);
    assert_eq!(guard.usage().log_bytes(), 10);
}

#[test]
fn exhausted_budget_charge_is_transactional_and_preserves_later_eligibility() {
    let mut guard = QuotaGuard::new(QuotaLimits::new(10, 2, 10));
    assert_eq!(guard.charge(4, 1, 4), Ok(()));
    let before = guard.usage();

    assert_eq!(
        guard.charge(7, 1, 7),
        Err(QuotaError::LogBytes {
            requested: 11,
            limit: 10,
        })
    );
    assert_eq!(guard.usage(), before);

    assert_eq!(guard.charge(6, 0, 6), Ok(()));
    assert_eq!(guard.usage().payload_bytes(), 10);
    assert_eq!(guard.usage().log_records(), 1);
    assert_eq!(guard.usage().log_bytes(), 10);
}

#[test]
fn denied_record_charge_does_not_reduce_future_record_capacity() {
    let mut guard = QuotaGuard::new(QuotaLimits::new(10, 2, 10));
    assert_eq!(guard.charge_log(1, 4), Ok(()));
    let before = guard.usage();

    assert_eq!(
        guard.charge_log(2, 1),
        Err(QuotaError::LogRecords {
            requested: 3,
            limit: 2,
        })
    );
    assert_eq!(guard.usage(), before);
    assert_eq!(guard.charge_log(1, 6), Ok(()));
    assert_eq!(guard.usage().log_records(), 2);
    assert_eq!(guard.usage().log_bytes(), 10);
}
