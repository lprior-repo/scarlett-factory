use scarlett_flow::primitives::retry::{Attempt, AttemptBound, RetryPolicy, RetryPolicyError};

#[test]
fn zero_attempt_values_are_rejected() -> Result<(), String> {
    assert_eq!(Attempt::new(0), None);
    assert_eq!(AttemptBound::new(0), None);
    Ok(())
}

#[test]
fn attempt_bounds_accept_one_and_reject_later_attempts() -> Result<(), String> {
    let Some(one) = AttemptBound::new(1) else {
        return Err("one is a valid attempt bound".to_owned());
    };
    let Some(first) = Attempt::new(1) else {
        return Err("one is a valid attempt".to_owned());
    };
    let Some(second) = Attempt::new(2) else {
        return Err("two is a valid attempt".to_owned());
    };
    let policy = RetryPolicy::new(one, 100, 2, 1_000);

    assert!(policy.allows(first));
    assert!(!policy.allows(second));
    assert_eq!(policy.delay_for_attempt(first), Ok(100));
    assert_eq!(
        policy.delay_for_attempt(second),
        Err(RetryPolicyError::AttemptExceeded)
    );
    Ok(())
}

#[test]
fn delay_grows_by_factor_and_is_capped_at_maximum() -> Result<(), String> {
    let Some(bound) = AttemptBound::new(5) else {
        return Err("five is a valid attempt bound".to_owned());
    };
    let policy = RetryPolicy::new(bound, 100, 2, 350);
    let Some(first) = Attempt::new(1) else {
        return Err("one is a valid attempt".to_owned());
    };
    let Some(second) = Attempt::new(2) else {
        return Err("two is a valid attempt".to_owned());
    };
    let Some(third) = Attempt::new(3) else {
        return Err("three is a valid attempt".to_owned());
    };
    let Some(fourth) = Attempt::new(4) else {
        return Err("four is a valid attempt".to_owned());
    };

    assert_eq!(policy.delay_ms(first), Ok(100));
    assert_eq!(policy.delay_ms(second), Ok(200));
    assert_eq!(policy.delay_ms(third), Ok(350));
    assert_eq!(policy.delay_ms(fourth), Ok(350));
    Ok(())
}

#[test]
fn initial_delay_is_limited_by_max_delay() -> Result<(), String> {
    let Some(bound) = AttemptBound::new(2) else {
        return Err("two is a valid attempt bound".to_owned());
    };
    let Some(first) = Attempt::new(1) else {
        return Err("one is a valid attempt".to_owned());
    };
    let policy = RetryPolicy::new(bound, 900, 2, 250);

    assert_eq!(policy.delay_for_attempt(first), Ok(250));
    Ok(())
}

#[test]
fn multiplication_overflow_saturates_to_the_wait_bound() -> Result<(), String> {
    let Some(bound) = AttemptBound::new(3) else {
        return Err("three is a valid attempt bound".to_owned());
    };
    let Some(second) = Attempt::new(2) else {
        return Err("two is a valid attempt".to_owned());
    };
    let policy = RetryPolicy::new(bound, u64::MAX / 2 + 1, 2, u64::MAX);

    assert_eq!(policy.delay_for_attempt(second), Ok(u64::MAX));
    Ok(())
}

#[test]
fn zero_maximum_wait_keeps_every_delay_zero() -> Result<(), String> {
    let Some(bound) = AttemptBound::new(3) else {
        return Err("three is a valid attempt bound".to_owned());
    };
    let policy = RetryPolicy::new(bound, u64::MAX, u64::MAX, 0);
    let Some(first) = Attempt::new(1) else {
        return Err("one is a valid attempt".to_owned());
    };
    let Some(third) = Attempt::new(3) else {
        return Err("three is a valid attempt".to_owned());
    };

    assert_eq!(policy.delay_for_attempt(first), Ok(0));
    assert_eq!(policy.delay_for_attempt(third), Ok(0));
    Ok(())
}

#[test]
fn cursor_reports_remaining_attempts_then_exhaustion() -> Result<(), String> {
    let Some(bound) = AttemptBound::new(3) else {
        return Err("three is a valid attempt bound".to_owned());
    };
    let policy = RetryPolicy::new(bound, 100, 2, 1_000);
    let first = policy.initial_cursor();

    assert_eq!(first.attempt, Attempt::FIRST);
    assert_eq!(first.remaining, 3);
    assert_eq!(first.delay_ms, 0);
    assert!(!first.exhausted);

    let second = policy
        .next_cursor(first)
        .map_err(|_| "first cursor advances".to_owned())?;
    assert_eq!(second.attempt.get(), 2);
    assert_eq!(second.remaining, 2);
    assert_eq!(second.delay_ms, 100);

    let third = policy
        .next_cursor(second)
        .map_err(|_| "second cursor advances".to_owned())?;
    assert_eq!(third.attempt.get(), 3);
    assert_eq!(third.remaining, 1);
    assert_eq!(third.delay_ms, 200);

    let exhausted = policy
        .next_cursor(third)
        .map_err(|_| "last cursor exhausts".to_owned())?;
    assert_eq!(exhausted.remaining, 0);
    assert!(exhausted.exhausted);
    Ok(())
}
