use bench_subject::{Transfer, ApplyError, Ledger};

#[test]
fn constructor_initializes_balances_and_revision() {
    let balances = [100, 200, 300, 400, 500, 600, 700, 800];
    let l = Ledger::new(balances, 42);
    assert_eq!(*l.balances(), balances);
    assert_eq!(l.revision(), 42);
}

#[test]
fn empty_batch_returns_current_revision_without_incrementing() {
    let l = Ledger::new([0; 8], 5);
    let result = l.apply(5, &[]);
    assert_eq!(result, Ok(5));
    assert_eq!(l.revision(), 5);
    assert_eq!(*l.balances(), [0; 8]);
}

#[test]
fn empty_batch_at_max_revision_does_not_overflow() {
    let l = Ledger::new([0; 8], u64::MAX);
    let result = l.apply(u64::MAX, &[]);
    assert_eq!(result, Ok(u64::MAX));
    assert_eq!(l.revision(), u64::MAX);
}

#[test]
fn stale_revision_detected_before_any_processing() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 10);
    let ops = vec![Transfer { from: 0, to: 1, amount: 50 }];
    let result = l.apply(9, &ops);
    assert_eq!(result, Err(ApplyError::StaleRevision));
    assert_eq!(l.revision(), 10);
    assert_eq!(*l.balances(), [100, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn stale_revision_detected_for_empty_batch() {
    let l = Ledger::new([0; 8], 10);
    let result = l.apply(9, &[]);
    assert_eq!(result, Err(ApplyError::StaleRevision));
    assert_eq!(l.revision(), 10);
}

#[test]
fn revision_overflow_for_nonempty_batch_at_max_revision() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], u64::MAX);
    let ops = vec![Transfer { from: 0, to: 1, amount: 50 }];
    let result = l.apply(u64::MAX, &ops);
    assert_eq!(result, Err(ApplyError::RevisionOverflow));
    assert_eq!(l.revision(), u64::MAX);
    assert_eq!(*l.balances(), [100, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn invalid_account_id_detected() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 10, to: 0, amount: 5 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InvalidAccount { operation: 0 }));
    assert_eq!(l.revision(), 0);
}

#[test]
fn invalid_destination_account_id_detected() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 0, to: 15, amount: 5 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InvalidAccount { operation: 0 }));
}

#[test]
fn invalid_account_detected_at_correct_operation_index() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 50 },
        Transfer { from: 0, to: 1, amount: 20 },
        Transfer { from: 99, to: 1, amount: 10 },
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InvalidAccount { operation: 2 }));
    // Atomicity: all balances unchanged
    assert_eq!(*l.balances(), [100, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn insufficient_funds_detected() {
    let l = Ledger::new([50, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 100 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InsufficientFunds { operation: 0 }));
    assert_eq!(*l.balances(), [50, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn insufficient_funds_detected_at_correct_operation_index() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 30 },
        Transfer { from: 0, to: 1, amount: 40 },
        Transfer { from: 0, to: 1, amount: 100 },  // only 30 left
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InsufficientFunds { operation: 2 }));
    assert_eq!(*l.balances(), [100, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn balance_overflow_detected_on_credit() {
    let l = Ledger::new([u64::MAX, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 1 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::BalanceOverflow { operation: 0 }));
    assert_eq!(*l.balances(), [u64::MAX, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn balance_overflow_detected_at_correct_operation_index() {
    let l = Ledger::new([100, u64::MAX - 10, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 5 },  // ok, 1 becomes u64::MAX-5
        Transfer { from: 0, to: 1, amount: 100 },  // 5 would overflow
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::BalanceOverflow { operation: 1 }));
    assert_eq!(*l.balances(), [100, u64::MAX - 10, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn valid_transfer_updates_balances_and_revision() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 50 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(l.revision(), 1);
    assert_eq!(*l.balances(), [50, 50, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn multiple_valid_transfers_in_one_batch() {
    let l = Ledger::new([200, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 50 },
        Transfer { from: 0, to: 2, amount: 75 },
        Transfer { from: 1, to: 3, amount: 20 },
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    // 0: 200-50-75=75, 1: 50-20=30, 2: 75, 3: 20
    assert_eq!(*l.balances(), [75, 30, 75, 20, 0, 0, 0, 0]);
}

#[test]
fn self_transfer_is_noop() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![Transfer { from: 0, to: 0, amount: 50 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [100, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn self_transfer_with_zero_balance_is_noop() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 0, to: 0, amount: 999 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [0; 8]);
}

#[test]
fn self_transfer_with_u64_max_amount_is_noop() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 0, to: 0, amount: u64::MAX }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [0; 8]);
}

#[test]
fn zero_amount_transfer_is_valid() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 0 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [100, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn nonempty_batch_of_only_self_transfers_increments_revision() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![
        Transfer { from: 0, to: 0, amount: 10 },
        Transfer { from: 1, to: 1, amount: 20 },
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [0; 8]);
}

#[test]
fn earlier_transfers_can_fund_later_ones() {
    let l = Ledger::new([50, 100, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 1, to: 0, amount: 100 },  // 0 now has 150
        Transfer { from: 0, to: 2, amount: 200 },  // needs 200, has 150 → fail
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InsufficientFunds { operation: 1 }));
    assert_eq!(*l.balances(), [50, 100, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn earlier_transfers_fund_later_successfully() {
    let l = Ledger::new([50, 100, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 1, to: 0, amount: 100 },  // 0 now has 150
        Transfer { from: 0, to: 2, amount: 150 },  // success
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [0, 0, 150, 0, 0, 0, 0, 0]);
}

#[test]
fn duplicate_transfers_are_independent_operations() {
    let l = Ledger::new([200, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 100 },
        Transfer { from: 0, to: 1, amount: 100 },
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [0, 200, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn repeated_successful_batches_increment_revision() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops1 = vec![Transfer { from: 0, to: 1, amount: 10 }];
    let ops2 = vec![Transfer { from: 0, to: 1, amount: 20 }];
    let ops3 = vec![Transfer { from: 1, to: 2, amount: 5 }];

    assert_eq!(l.apply(0, &ops1), Ok(1));
    assert_eq!(l.apply(1, &ops2), Ok(2));
    assert_eq!(l.apply(2, &ops3), Ok(3));
    assert_eq!(*l.balances(), [70, 25, 5, 0, 0, 0, 0, 0]);
}

#[test]
fn rollback_preserves_balances_on_error() {
    let l = Ledger::new([100, 50, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 30 },  // valid: 0→70, 1→80
        Transfer { from: 0, to: 1, amount: 40 },  // valid: 0→30, 1→120
        Transfer { from: 0, to: 1, amount: 100 },  // invalid: only 30 left
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InsufficientFunds { operation: 2 }));
    assert_eq!(*l.balances(), [100, 50, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn rollback_preserves_balances_on_invalid_account_error() {
    let l = Ledger::new([100, 50, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 10 },  // valid
        Transfer { from: 99, to: 1, amount: 10 },  // invalid account
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InvalidAccount { operation: 1 }));
    assert_eq!(*l.balances(), [100, 50, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn rollback_preserves_balances_on_overflow_error() {
    let l = Ledger::new([100, u64::MAX - 5, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 10 },  // would overflow
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::BalanceOverflow { operation: 0 }));
    assert_eq!(*l.balances(), [100, u64::MAX - 5, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn all_balances_at_zero() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 0 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [0; 8]);
}

#[test]
fn all_balances_at_u64_max() {
    let l = Ledger::new([u64::MAX; 8], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 0 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [u64::MAX; 8]);
}

#[test]
fn max_amount_transfer() {
    let l = Ledger::new([u64::MAX, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: u64::MAX }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [0, u64::MAX, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn error_precedence_stale_before_overflow() {
    let l = Ledger::new([0; 8], u64::MAX);
    let ops = vec![Transfer { from: 0, to: 1, amount: 0 }];
    // Wrong expected revision should trigger StaleRevision first
    let result = l.apply(u64::MAX - 1, &ops);
    assert_eq!(result, Err(ApplyError::StaleRevision));
}

#[test]
fn error_precedence_overflow_before_account_validation() {
    let l = Ledger::new([0; 8], u64::MAX);
    let ops = vec![Transfer { from: 99, to: 0, amount: 0 }];
    let result = l.apply(u64::MAX, &ops);
    assert_eq!(result, Err(ApplyError::RevisionOverflow));
}

#[test]
fn error_precedence_account_validation_before_funds() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 99, to: 1, amount: u64::MAX }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InvalidAccount { operation: 0 }));
}

#[test]
fn error_precedence_funds_before_overflow() {
    let l = Ledger::new([10, u64::MAX, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 100 }];
    // Source has only 10, destination would overflow if amount was 100
    // But insufficient funds is checked first
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InsufficientFunds { operation: 0 }));
}

// Exhaustive state transition tests with independently calculated expected results

#[test]
fn transfer_a_to_b_decreases_a_increases_b() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 40 }];
    l.apply(0, &ops).unwrap();
    // Expected: a=60, b=40 (100-40=60, 0+40=40)
    assert_eq!(*l.balances(), [60, 40, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn transfer_covers_full_balance() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 100 }];
    l.apply(0, &ops).unwrap();
    assert_eq!(*l.balances(), [0, 100, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn multiple_transfers_chain_correctly() {
    let l = Ledger::new([1000, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 300 },
        Transfer { from: 1, to: 2, amount: 100 },
        Transfer { from: 0, to: 2, amount: 500 },
    ];
    l.apply(0, &ops).unwrap();
    // Expected: 0=1000-300-500=200, 1=300-100=200, 2=100+500=600
    assert_eq!(*l.balances(), [200, 200, 600, 0, 0, 0, 0, 0]);
}

#[test]
fn mixed_valid_and_self_transfer_in_same_batch() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 50 },
        Transfer { from: 0, to: 0, amount: 1000 },  // self, noop
        Transfer { from: 1, to: 2, amount: 25 },
    ];
    l.apply(0, &ops).unwrap();
    // Expected: 0=100-50=50, 1=50-25=25, 2=25
    assert_eq!(*l.balances(), [50, 25, 25, 0, 0, 0, 0, 0]);
}

#[test]
fn batch_exercises_all_accounts() {
    let l = Ledger::new([1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 100 },
        Transfer { from: 1, to: 2, amount: 100 },
        Transfer { from: 2, to: 3, amount: 100 },
        Transfer { from: 3, to: 4, amount: 100 },
        Transfer { from: 4, to: 5, amount: 100 },
        Transfer { from: 5, to: 6, amount: 100 },
        Transfer { from: 6, to: 7, amount: 100 },
        Transfer { from: 7, to: 0, amount: 100 },
    ];
    l.apply(0, &ops).unwrap();
    // Each account loses 100 then gains 100, net zero
    assert_eq!(*l.balances(), [1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000]);
}

#[test]
fn boundary_account_id_seven_is_valid() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 0, to: 7, amount: 0 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
}

#[test]
fn boundary_account_id_eight_is_invalid() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 8, to: 0, amount: 0 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Err(ApplyError::InvalidAccount { operation: 0 }));
}

#[test]
fn transfer_between_adjacent_accounts() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 0, to: 1, amount: 0 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
}

#[test]
fn transfer_from_last_to_first_account() {
    let l = Ledger::new([0; 8], 0);
    let ops = vec![Transfer { from: 7, to: 0, amount: 0 }];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
}

#[test]
fn large_batch_all_valid() {
    let mut balances = [0; 8];
    balances[0] = 10000;
    let l = Ledger::new(balances, 0);

    let mut ops = vec![];
    for i in 0..7 {
        ops.push(Transfer { from: 0, to: i + 1, amount: 1000 });
    }
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    // 0: 10000-7000=3000, others: 1000 each
    assert_eq!(*l.balances(), [3000, 1000, 1000, 1000, 1000, 1000, 1000, 1000]);
}

#[test]
fn revision_increments_by_one_per_batch() {
    let l = Ledger::new([0; 8], 0);
    assert_eq!(l.apply(0, &[Transfer { from: 0, to: 1, amount: 0 }]), Ok(1));
    assert_eq!(l.apply(1, &[Transfer { from: 0, to: 1, amount: 0 }]), Ok(2));
    assert_eq!(l.apply(2, &[Transfer { from: 0, to: 1, amount: 0 }]), Ok(3));
    assert_eq!(l.revision(), 3);
}

#[test]
fn u64_max_to_u64_max_minus_one_revision_overflow() {
    let l = Ledger::new([0; 8], u64::MAX - 1);
    let ops = vec![Transfer { from: 0, to: 1, amount: 0 }];
    assert_eq!(l.apply(u64::MAX - 1, &ops), Ok(u64::MAX));
    // Now at u64::MAX, nonempty batch should overflow
    assert_eq!(l.apply(u64::MAX, &ops), Err(ApplyError::RevisionOverflow));
}

#[test]
fn no_op_batch_at_revision_u64_max_minus_one() {
    let l = Ledger::new([0; 8], u64::MAX - 1);
    let ops = vec![Transfer { from: 0, to: 0, amount: 100 }];
    assert_eq!(l.apply(u64::MAX - 1, &ops), Ok(u64::MAX));
    assert_eq!(l.revision(), u64::MAX);
}

#[test]
fn batch_with_self_transfer_then_real_transfer() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 0, amount: 50 },
        Transfer { from: 0, to: 1, amount: 75 },
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [25, 75, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn batch_with_real_transfer_then_self_transfer() {
    let l = Ledger::new([100, 0, 0, 0, 0, 0, 0, 0], 0);
    let ops = vec![
        Transfer { from: 0, to: 1, amount: 75 },
        Transfer { from: 0, to: 0, amount: 50 },
    ];
    let result = l.apply(0, &ops);
    assert_eq!(result, Ok(1));
    assert_eq!(*l.balances(), [25, 75, 0, 0, 0, 0, 0, 0]);
}
