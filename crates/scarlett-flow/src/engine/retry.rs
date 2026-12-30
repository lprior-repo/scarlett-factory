use super::{Outcome, Retry};

pub(super) fn eligible(retry: &Retry, outcome: &Outcome) -> bool {
    if !outcome.status.failed()
        || matches!(outcome.class.as_deref(), Some("uncertain" | "worker_lost" | "workspace_lost"))
    {
        return false;
    }
    let class_match = outcome.class.as_ref().is_some_and(|class| {
        !retry.classes.is_empty() && retry.classes.iter().any(|expected| expected == class)
    });
    let status_match = match outcome.status {
        super::Status::Failure => retry.on_failure,
        super::Status::TimedOut => retry.on_timeout,
        _ => false,
    };
    status_match || class_match
}

pub(super) fn delay(retry: &Retry, outcome: &Outcome, attempt: u32) -> Option<u64> {
    if !eligible(retry, outcome) || attempt == 0 || attempt >= retry.attempts {
        return None;
    }
    Some(bounded_delay(
        retry.initial_ms,
        u64::from(retry.factor),
        u64::from(attempt - 1),
        retry.max_ms,
    ))
}

fn bounded_delay(initial: u64, factor: u64, exponent: u64, cap: u64) -> u64 {
    if factor == 0 && exponent != 0 {
        return 0;
    }
    let mut result = initial.min(cap);
    if result == 0 || exponent == 0 {
        return result;
    }
    let mut base = factor.min(cap);
    let mut power = exponent;
    while power != 0 && result < cap {
        if power & 1 != 0 {
            result = bounded_mul(result, base, cap);
        }
        power >>= 1;
        if power != 0 {
            base = bounded_mul(base, base, cap);
        }
    }
    result
}

fn bounded_mul(left: u64, right: u64, cap: u64) -> u64 {
    if left == 0 || right == 0 {
        return 0;
    }
    if left > cap / right {
        cap
    } else {
        left * right
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Status;
    use serde_json::json;

    fn retry(attempts: u32, initial_ms: u64, factor: u32, max_ms: u64) -> Retry {
        Retry {
            attempts,
            initial_ms,
            factor,
            max_ms,
            classes: Vec::new(),
            accept_partial: false,
            on_failure: true,
            on_timeout: true,
            jitter: true,
        }
    }

    fn outcome(status: Status, class: Option<&str>) -> Outcome {
        let mut value = Outcome::new(status, json!(null));
        value.class = class.map(str::to_owned);
        value
    }

    #[test]
    fn lost_work_cannot_be_repeated_or_accepted_as_partial() {
        let mut policy = retry(4, 100, 2, 1_000);
        policy.accept_partial = true;
        for class in ["uncertain", "worker_lost", "workspace_lost"] {
            policy.classes.push(class.to_owned());
            let loss = outcome(Status::Failure, Some(class));
            assert!(!eligible(&policy, &loss));
            assert_eq!(delay(&policy, &loss, 1), None);
        }
    }

    #[test]
    fn retries_only_failed_statuses() {
        let policy = retry(4, 100, 2, 1_000);
        for status in [
            Status::Success,
            Status::PartialSuccess,
            Status::Skipped,
            Status::Cancelled,
        ] {
            assert_eq!(delay(&policy, &outcome(status, None), 1), None);
        }
        assert_eq!(
            delay(&policy, &outcome(Status::Failure, None), 1),
            Some(100)
        );
        assert_eq!(
            delay(&policy, &outcome(Status::TimedOut, None), 1),
            Some(100)
        );
    }

    #[test]
    fn classes_are_required_when_configured() {
        let mut policy = retry(3, 10, 2, 100);
        policy.on_failure = false;
        policy.on_timeout = false;
        policy.classes = vec!["exit_status:75".to_owned(), "network".to_owned()];
        assert_eq!(delay(&policy, &outcome(Status::Failure, None), 1), None);
        assert_eq!(
            delay(&policy, &outcome(Status::Failure, Some("other")), 1),
            None
        );
        assert_eq!(
            delay(&policy, &outcome(Status::Failure, Some("network")), 1),
            Some(10)
        );
    }

    #[test]
    fn timeout_only_and_failure_only_selectors_are_independent() {
        let mut policy = retry(3, 10, 2, 100);
        policy.on_failure = false;
        assert_eq!(delay(&policy, &outcome(Status::Failure, None), 1), None);
        assert_eq!(
            delay(&policy, &outcome(Status::TimedOut, None), 1),
            Some(10)
        );
        policy.on_failure = true;
        policy.on_timeout = false;
        assert_eq!(delay(&policy, &outcome(Status::Failure, None), 1), Some(10));
        assert_eq!(delay(&policy, &outcome(Status::TimedOut, None), 1), None);
    }

    #[test]
    fn class_matches_can_enable_disabled_status() {
        let mut policy = retry(3, 10, 2, 100);
        policy.on_failure = false;
        policy.on_timeout = false;
        policy.classes = vec!["network".to_owned()];
        assert_eq!(
            delay(&policy, &outcome(Status::Failure, Some("network")), 1),
            Some(10)
        );
        assert_eq!(
            delay(&policy, &outcome(Status::TimedOut, Some("network")), 1),
            Some(10)
        );
        assert_eq!(
            delay(&policy, &outcome(Status::Failure, Some("other")), 1),
            None
        );
    }

    #[test]
    fn nonfailed_statuses_never_retry_with_matching_class() {
        let mut policy = retry(3, 10, 2, 100);
        policy.classes = vec!["network".to_owned()];
        for status in [
            Status::Success,
            Status::PartialSuccess,
            Status::Skipped,
            Status::Cancelled,
        ] {
            assert_eq!(delay(&policy, &outcome(status, Some("network")), 1), None);
        }
    }

    #[test]
    fn class_eligibility_is_independent_of_attempt_count() {
        let mut policy = retry(3, 10, 2, 100);
        policy.on_failure = false;
        policy.on_timeout = false;
        policy.classes = vec!["network".to_owned()];
        let matching = outcome(Status::Failure, Some("network"));
        let missing = outcome(Status::Failure, Some("other"));
        assert!(eligible(&policy, &matching));
        assert!(!eligible(&policy, &missing));
        assert_eq!(delay(&policy, &matching, 0), None);
        assert_eq!(delay(&policy, &missing, 0), None);
        assert_eq!(delay(&policy, &matching, policy.attempts), None);
        assert_eq!(delay(&policy, &missing, policy.attempts), None);
    }

    #[test]
    fn attempts_allow_only_before_the_final_attempt() {
        let policy = retry(3, 100, 2, 1_000);
        assert_eq!(delay(&policy, &outcome(Status::Failure, None), 0), None);
        assert_eq!(
            delay(&policy, &outcome(Status::Failure, None), 1),
            Some(100)
        );
        assert_eq!(
            delay(&policy, &outcome(Status::Failure, None), 2),
            Some(200)
        );
        assert_eq!(delay(&policy, &outcome(Status::Failure, None), 3), None);
        assert_eq!(delay(&policy, &outcome(Status::Failure, None), 4), None);
    }

    #[test]
    fn zero_and_one_factors_are_constant_time_edges() {
        let zero = retry(u32::MAX, 123, 0, 456);
        let one = retry(u32::MAX, 123, 1, 456);
        assert_eq!(
            delay(&zero, &outcome(Status::Failure, None), u32::MAX - 1),
            Some(0)
        );
        assert_eq!(
            delay(&one, &outcome(Status::Failure, None), u32::MAX - 1),
            Some(123)
        );
    }

    #[test]
    fn multiplication_overflow_and_cap_are_bounded() {
        let policy = retry(u32::MAX, u64::MAX, 2, u64::MAX - 1);
        assert_eq!(
            delay(&policy, &outcome(Status::Failure, None), u32::MAX - 1),
            Some(u64::MAX - 1)
        );
        let policy = retry(u32::MAX, u64::MAX / 2 + 1, 2, u64::MAX);
        assert_eq!(
            delay(&policy, &outcome(Status::Failure, None), 2),
            Some(u64::MAX)
        );
    }
    #[test]
    fn zero_factor_respects_exponent_and_cap_boundary() {
        assert_eq!(bounded_delay(456, 0, 0, 456), 456);
        assert_eq!(bounded_delay(456, 0, 1, 456), 0);
        assert_eq!(bounded_delay(456, 0, 3, 456), 0);
    }
}

#[cfg(kani)]
mod kani_proofs {
    #[kani::proof]
    #[kani::unwind(4)]
    fn bounded_delay_matches_bounded_model() {
        let initial = kani::any::<u8>();
        let factor = kani::any::<u8>();
        let cap = kani::any::<u8>();
        let exponent = kani::any::<u8>();
        kani::assume(initial <= 3);
        kani::assume(factor <= 3);
        kani::assume(cap <= 3);
        kani::assume(exponent <= 3);
        kani::cover!(factor == 0 && exponent > 0 && initial >= cap);
        let initial = u64::from(initial);
        let factor = u64::from(factor);
        let cap = u64::from(cap);
        let exponent = u32::from(exponent);
        let mut power = 1_u128;
        let mut step = 0;
        while step < exponent {
            power *= u128::from(factor);
            step += 1;
        }
        let expected = (u128::from(initial) * power).min(u128::from(cap)) as u64;
        assert_eq!(
            super::bounded_delay(initial, factor, u64::from(exponent), cap),
            expected
        );
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn bounded_delay_near_u64_max_matches_u128_model() {
        let delta = kani::any::<u8>();
        let factor = kani::any::<u8>();
        let exponent = kani::any::<u8>();
        let cap = kani::any::<u64>();
        kani::assume(factor <= 3);
        kani::assume(exponent <= 4);
        let initial = u64::MAX - u64::from(delta);
        kani::cover!(cap == u64::MAX && factor >= 2 && exponent > 0);
        kani::cover!(factor == 0 && cap == 0 && exponent > 0);
        let mut power = 1_u128;
        let mut step = 0;
        while step < exponent {
            power *= u128::from(factor);
            step += 1;
        }
        let expected = (u128::from(initial) * power).min(u128::from(cap)) as u64;
        assert_eq!(
            super::bounded_delay(initial, u64::from(factor), u64::from(exponent), cap),
            expected
        );
    }
}
