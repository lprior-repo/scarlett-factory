use scarlett_flow::primitives::retry::{Attempt, AttemptBound, RetryPolicy, RetryPolicyError};

#[test]
fn zero_attempt_values_are_rejected() {
    assert_eq!(Attempt::new(0), None);
    assert_eq!(AttemptBound::new(0), None);
}

#[test]
fn attempt_bounds_accept_one_and_reject_later_attempts() {
    let Some(one) = AttemptBound::new(1) else {
        panic!("one is a valid attempt bound");
    };
    let Some(first) = Attempt::new(1) else {
        panic!("one is a valid attempt");
    };
    let Some(second) = Attempt::new(2) else {
        panic!("two is a valid attempt");
    };
    let policy = RetryPolicy::new(one, 100, 2, 1_000);

    assert!(policy.allows(first));
    assert!(!policy.allows(second));
    assert_eq!(policy.delay_for_attempt(first), Ok(100));
    assert_eq!(
        policy.delay_for_attempt(second),
        Err(RetryPolicyError::AttemptExceeded)
    );
}

#[test]
fn delay_grows_by_factor_and_is_capped_at_maximum() {
    let Some(bound) = AttemptBound::new(5) else {
        panic!("five is a valid attempt bound");
    };
    let policy = RetryPolicy::new(bound, 100, 2, 350);
    let Some(first) = Attempt::new(1) else {
        panic!("one is a valid attempt");
    };
    let Some(second) = Attempt::new(2) else {
        panic!("two is a valid attempt");
    };
    let Some(third) = Attempt::new(3) else {
        panic!("three is a valid attempt");
    };
    let Some(fourth) = Attempt::new(4) else {
        panic!("four is a valid attempt");
    };

    assert_eq!(policy.delay_ms(first), Ok(100));
    assert_eq!(policy.delay_ms(second), Ok(200));
    assert_eq!(policy.delay_ms(third), Ok(350));
    assert_eq!(policy.delay_ms(fourth), Ok(350));
}

#[test]
fn initial_delay_is_limited_by_max_delay() {
    let Some(bound) = AttemptBound::new(2) else {
        panic!("two is a valid attempt bound");
    };
    let Some(first) = Attempt::new(1) else {
        panic!("one is a valid attempt");
    };
    let policy = RetryPolicy::new(bound, 900, 2, 250);

    assert_eq!(policy.delay_for_attempt(first), Ok(250));
}

#[test]
fn multiplication_overflow_saturates_to_the_wait_bound() {
    let Some(bound) = AttemptBound::new(3) else {
        panic!("three is a valid attempt bound");
    };
    let Some(second) = Attempt::new(2) else {
        panic!("two is a valid attempt");
    };
    let policy = RetryPolicy::new(bound, u64::MAX / 2 + 1, 2, u64::MAX);

    assert_eq!(policy.delay_for_attempt(second), Ok(u64::MAX));
}

#[test]
fn zero_maximum_wait_keeps_every_delay_zero() {
    let Some(bound) = AttemptBound::new(3) else {
        panic!("three is a valid attempt bound");
    };
    let policy = RetryPolicy::new(bound, u64::MAX, u64::MAX, 0);
    let Some(first) = Attempt::new(1) else {
        panic!("one is a valid attempt");
    };
    let Some(third) = Attempt::new(3) else {
        panic!("three is a valid attempt");
    };

    assert_eq!(policy.delay_for_attempt(first), Ok(0));
    assert_eq!(policy.delay_for_attempt(third), Ok(0));
}

#[test]
fn cursor_reports_remaining_attempts_then_exhaustion() {
    let Some(bound) = AttemptBound::new(3) else {
        panic!("three is a valid attempt bound");
    };
    let policy = RetryPolicy::new(bound, 100, 2, 1_000);
    let first = policy.initial_cursor();

    assert_eq!(first.attempt, Attempt::FIRST);
    assert_eq!(first.remaining, 3);
    assert_eq!(first.delay_ms, 0);
    assert!(!first.exhausted);

    let second = policy.next_cursor(first).expect("first cursor advances");
    assert_eq!(second.attempt.get(), 2);
    assert_eq!(second.remaining, 2);
    assert_eq!(second.delay_ms, 100);

    let third = policy.next_cursor(second).expect("second cursor advances");
    assert_eq!(third.attempt.get(), 3);
    assert_eq!(third.remaining, 1);
    assert_eq!(third.delay_ms, 200);

    let exhausted = policy.next_cursor(third).expect("last cursor exhausts");
    assert_eq!(exhausted.remaining, 0);
    assert!(exhausted.exhausted);
}
