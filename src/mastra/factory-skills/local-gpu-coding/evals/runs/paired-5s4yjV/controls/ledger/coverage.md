# Ledger Test Coverage

## Contract Clause to Test Mapping

| Contract Clause | Test Name(s) |
|---|---|
| Constructor initializes balances and revision | `constructor_initializes_balances_and_revision` |
| Check expected_revision equals current revision FIRST (step 1) | `stale_revision_detected_before_any_processing`, `stale_revision_detected_for_empty_batch` |
| Empty batch returns current revision, no increment (step 2) | `empty_batch_returns_current_revision_without_incrementing`, `empty_batch_at_max_revision_does_not_overflow` |
| Nonempty batch at revision u64::MAX returns RevisionOverflow (step 3) | `revision_overflow_for_nonempty_batch_at_max_revision`, `error_precedence_overflow_before_account_validation`, `u64_max_to_u64_max_minus_one_revision_overflow` |
| Both account IDs must be valid (step 4) | `invalid_account_id_detected`, `invalid_destination_account_id_detected`, `boundary_account_id_seven_is_valid`, `boundary_account_id_eight_is_invalid`, `error_precedence_account_validation_before_funds` |
| InvalidAccount includes zero-based operation index (step 4) | `invalid_account_detected_at_correct_operation_index` |
| Self-transfer is no-op regardless of amount (step 5) | `self_transfer_is_noop`, `self_transfer_with_zero_balance_is_noop`, `self_transfer_with_u64_max_amount_is_noop`, `no_op_batch_at_revision_u64_max_minus_one` |
| Do not check funds or overflow for self-transfers (step 5) | `self_transfer_with_zero_balance_is_noop`, `self_transfer_with_u64_max_amount_is_noop` |
| Check source balance >= amount first (step 6) | `insufficient_funds_detected`, `insufficient_funds_detected_at_correct_operation_index`, `error_precedence_funds_before_overflow` |
| Check destination addition for overflow (step 6) | `balance_overflow_detected_on_credit`, `balance_overflow_detected_at_correct_operation_index` |
| Zero amount is valid for non-self transfers (step 6) | `zero_amount_transfer_is_valid` |
| On ANY error, original balances unchanged (step 7) | `rollback_preserves_balances_on_error`, `rollback_preserves_balances_on_invalid_account_error`, `rollback_preserves_balances_on_overflow_error` |
| On ANY error, original revision unchanged (step 7) | `stale_revision_detected_before_any_processing`, `revision_overflow_for_nonempty_batch_at_max_revision`, `rollback_preserves_balances_on_error` |
| On success, commit balances and increment revision once (step 8) | `valid_transfer_updates_balances_and_revision`, `revision_increments_by_one_per_batch`, `repeated_successful_batches_increment_revision` |
| Nonempty batch of only no-ops increments revision (step 8) | `nonempty_batch_of_only_self_transfers_increments_revision`, `batch_with_self_transfer_then_real_transfer`, `batch_with_real_transfer_then_self_transfer` |
| Operations process in slice order (step 4) | `multiple_valid_transfers_in_one_batch`, `transfer_a_to_b_decreases_a_increases_b`, `multiple_transfers_chain_correctly` |
| Earlier transfers can fund later ones | `earlier_transfers_can_fund_later_ones`, `earlier_transfers_fund_later_successfully` |
| Duplicate transfers are independent | `duplicate_transfers_are_independent_operations` |
| All account IDs valid (0..=7) | `boundary_account_id_seven_is_valid`, `boundary_account_id_eight_is_invalid` |
| Balance overflow only on credit, not debit | `balance_overflow_detected_on_credit` |
| Transfer full balance | `transfer_covers_full_balance` |
| Max amount transfer | `max_amount_transfer` |
| Large batch all valid | `large_batch_all_valid` |

## Error Precedence Tests

| Precedence Rule | Test Name |
|---|---|
| StaleRevision before RevisionOverflow | `error_precedence_stale_before_overflow` |
| RevisionOverflow before account validation | `error_precedence_overflow_before_account_validation` |
| Account validation before funds check | `error_precedence_account_validation_before_funds` |
| Funds check before overflow check | `error_precedence_funds_before_overflow` |

## Boundary Tests

| Boundary | Test Name |
|---|---|
| All balances zero | `all_balances_at_zero` |
| All balances at u64::MAX | `all_balances_at_u64_max` |
| Revision at u64::MAX | `empty_batch_at_max_revision_does_not_overflow`, `revision_overflow_for_nonempty_batch_at_max_revision` |
| Revision at u64::MAX - 1 | `u64_max_to_u64_max_minus_one_revision_overflow`, `no_op_batch_at_revision_u64_max_minus_one` |
| Transfer amount u64::MAX | `max_amount_transfer`, `self_transfer_with_u64_max_amount_is_noop` |
| Destination at u64::MAX - small amount | `balance_overflow_detected_on_credit`, `balance_overflow_detected_at_correct_operation_index` |

## Negative Control

The `reference.rs` implementation includes `cfg!(feature = "negative-control")` that causes the reference to publish tentative balances after each successful operation rather than only after the entire batch succeeds.

Expected failing assertions under negative control:
- `rollback_preserves_balances_on_error` - would see partial balance changes from earlier valid operations
- `rollback_preserves_balances_on_invalid_account_error` - would see balance changes from first operation
- `rollback_preserves_balances_on_overflow_error` - would see balance changes from first operation

All other tests should pass under negative control because they either succeed completely (no error to trigger rollback) or fail on the first operation (no prior operations to leak).

## Assumptions and Uncertainty

- Tests assume `bench_subject` exports `Transfer`, `ApplyError`, and `Ledger` with the exact API shown in the contract.
- Tests assume `Transfer` fields `from`, `to`, `amount` are `u8`, `u8`, `u64` respectively.
- Tests assume `ApplyError` variants are exactly `StaleRevision`, `RevisionOverflow`, `InvalidAccount`, `InsufficientFunds`, `BalanceOverflow`.
- No external crates used; tests are self-contained with `use bench_subject::{...}`.
- Tests use `assert_eq!` on error variants with fields to verify operation indices.
- All expected values are independently calculated mathematically, not derived from the reference implementation.
