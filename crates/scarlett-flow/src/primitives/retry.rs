#![forbid(unsafe_code)]

use core::num::NonZeroU16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Attempt(NonZeroU16);

impl Attempt {
    pub const FIRST: Self = Self(NonZeroU16::MIN);

    pub const fn new(value: u16) -> Option<Self> {
        match NonZeroU16::new(value) {
            Some(non_zero) => Some(Self(non_zero)),
            None => None,
        }
    }

    pub const fn get(self) -> u16 {
        self.0.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AttemptBound(NonZeroU16);

impl AttemptBound {
    pub const fn new(value: u16) -> Option<Self> {
        match NonZeroU16::new(value) {
            Some(non_zero) => Some(Self(non_zero)),
            None => None,
        }
    }

    pub const fn get(self) -> u16 {
        self.0.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_attempts: AttemptBound,
    pub initial_ms: u64,
    pub factor: u64,
    pub max_delay_ms: u64,
}

impl RetryPolicy {
    pub const DEFAULT: Self = Self {
        max_attempts: AttemptBound(NonZeroU16::MIN),
        initial_ms: 1_000,
        factor: 2,
        max_delay_ms: 60_000,
    };

    pub const NEVER: Self = Self {
        max_attempts: AttemptBound(NonZeroU16::MIN),
        initial_ms: 0,
        factor: 1,
        max_delay_ms: 0,
    };

    pub const fn new(
        max_attempts: AttemptBound,
        initial_ms: u64,
        factor: u64,
        max_delay_ms: u64,
    ) -> Self {
        Self {
            max_attempts,
            initial_ms,
            factor,
            max_delay_ms,
        }
    }

    pub fn delay_for_attempt(self, attempt: Attempt) -> Result<u64, RetryPolicyError> {
        assert!(attempt.get() >= 1, "attempt number must be at least one");
        assert!(
            self.max_attempts.get() >= 1,
            "attempt bound must be at least one"
        );
        if attempt.get() > self.max_attempts.get() {
            return Err(RetryPolicyError::AttemptExceeded);
        }
        assert!(attempt.get() <= self.max_attempts.get());
        let initial = self.initial_ms.min(self.max_delay_ms);
        assert!(initial <= self.max_delay_ms);
        if attempt.get() == 1 || self.factor == 1 || initial == 0 || self.max_delay_ms == 0 {
            return Ok(initial);
        }
        if self.factor == 0 {
            return Ok(0);
        }
        let mut delay = initial;
        let last = attempt.get();
        for step in 1..last {
            let Some(next) = delay.checked_mul(self.factor) else {
                delay = self.max_delay_ms;
                break;
            };
            if next < self.max_delay_ms {
                delay = next;
            } else {
                delay = self.max_delay_ms;
                break;
            }
            assert!(step < last);
        }
        assert!(delay <= self.max_delay_ms);
        assert!(delay >= initial);
        Ok(delay)
    }

    pub fn delay_ms(self, attempt: Attempt) -> Result<u64, RetryPolicyError> {
        self.delay_for_attempt(attempt)
    }

    pub const fn allows(self, attempt: Attempt) -> bool {
        attempt.get() <= self.max_attempts.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryPolicyError {
    AttemptExceeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryCursor {
    pub attempt: Attempt,
    pub remaining: u16,
    pub delay_ms: u64,
    pub exhausted: bool,
}

impl RetryPolicy {
    pub const fn initial_cursor(self) -> RetryCursor {
        assert!(
            self.max_attempts.get() >= 1,
            "attempt bound must be at least one"
        );
        RetryCursor {
            attempt: Attempt::FIRST,
            remaining: self.max_attempts.get(),
            delay_ms: 0,
            exhausted: false,
        }
    }

    pub fn next_cursor(self, cursor: RetryCursor) -> Result<RetryCursor, RetryPolicyError> {
        assert!(
            cursor.attempt.get() >= 1,
            "cursor attempt must be at least one"
        );
        assert!(cursor.delay_ms <= self.max_delay_ms || cursor.delay_ms == 0);
        if cursor.exhausted || cursor.remaining <= 1 {
            assert!(
                cursor.remaining <= 1,
                "exhausted branch needs at most one attempt left"
            );
            return Ok(RetryCursor {
                remaining: 0,
                exhausted: true,
                ..cursor
            });
        }
        assert!(cursor.remaining >= 2);
        let next_number = match cursor.attempt.get().checked_add(1) {
            Some(sum) => sum,
            None => return Err(RetryPolicyError::AttemptExceeded),
        };
        assert!(next_number >= 2);
        let next_attempt = match Attempt::new(next_number) {
            Some(built) => built,
            None => return Err(RetryPolicyError::AttemptExceeded),
        };
        if next_attempt.get() > self.max_attempts.get() {
            return Err(RetryPolicyError::AttemptExceeded);
        }
        assert!(next_attempt.get() <= self.max_attempts.get());
        let stepped_delay = self.delay_for_attempt(cursor.attempt)?;
        let remaining = match cursor.remaining.checked_sub(1) {
            Some(left) => left,
            None => return Err(RetryPolicyError::AttemptExceeded),
        };
        assert!(remaining >= 1);
        Ok(RetryCursor {
            attempt: next_attempt,
            remaining,
            delay_ms: stepped_delay,
            exhausted: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        assert_eq!(RetryPolicy::DEFAULT.max_attempts.get(), 1);
        assert_eq!(
            RetryPolicy::DEFAULT.delay_for_attempt(Attempt::FIRST),
            Ok(1_000)
        );
        let Some(second) = Attempt::new(2) else {
            return;
        };
        assert_eq!(
            RetryPolicy::DEFAULT.delay_for_attempt(second),
            Err(RetryPolicyError::AttemptExceeded)
        );
    }

    #[test]
    fn caps_and_overflow() {
        let Some(bound) = AttemptBound::new(16) else {
            return;
        };
        let capped = RetryPolicy::new(bound, u64::MAX, 2, u64::MAX - 1);
        assert_eq!(capped.delay_for_attempt(Attempt::FIRST), Ok(u64::MAX - 1));
        let overflowing = RetryPolicy::new(bound, u64::MAX / 2 + 1, 2, u64::MAX);
        let Some(attempt) = Attempt::new(2) else {
            return;
        };
        assert_eq!(overflowing.delay_for_attempt(attempt), Ok(u64::MAX));
    }

    #[test]
    fn factor_zero_applies_after_first_attempt() {
        let Some(bound) = AttemptBound::new(u16::MAX) else {
            return;
        };
        let Some(attempt) = Attempt::new(u16::MAX) else {
            return;
        };
        let policy = RetryPolicy::new(bound, 123, 0, 456);
        assert_eq!(policy.delay_for_attempt(attempt), Ok(0));
    }

    #[test]
    fn unit_factor_and_zero_initial_are_constant_edges() {
        let Some(bound) = AttemptBound::new(u16::MAX) else {
            return;
        };
        let Some(attempt) = Attempt::new(u16::MAX) else {
            return;
        };
        let unit = RetryPolicy::new(bound, 123, 1, 456);
        assert_eq!(unit.delay_for_attempt(attempt), Ok(123));
        let zero = RetryPolicy::new(bound, 0, u64::MAX, 456);
        assert_eq!(zero.delay_for_attempt(attempt), Ok(0));
    }

    #[test]
    fn rejects_attempt_after_finite_bound() {
        let Some(bound) = AttemptBound::new(2) else {
            return;
        };
        let Some(attempt) = Attempt::new(3) else {
            return;
        };
        let policy = RetryPolicy::new(bound, 1, 2, 60);
        assert_eq!(
            policy.delay_for_attempt(attempt),
            Err(RetryPolicyError::AttemptExceeded)
        );
    }

    #[test]
    fn cursor_advances_and_exhausts() {
        let Some(bound) = AttemptBound::new(3) else {
            return;
        };
        let policy = RetryPolicy::new(bound, 1_000, 2, 60_000);
        let first = policy.initial_cursor();
        let Ok(second) = policy.next_cursor(first) else {
            return;
        };
        assert_eq!(second.attempt.get(), 2);
        assert_eq!(second.remaining, 2);
        let Ok(third) = policy.next_cursor(second) else {
            return;
        };
        assert_eq!(third.delay_ms, 2_000);
        let Ok(done) = policy.next_cursor(third) else {
            return;
        };
        assert!(done.exhausted);
        assert_eq!(done.remaining, 0);
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    #[kani::unwind(5)]
    fn delay_is_capped_for_bounded_attempts() {
        let initial_small: u8 = kani::any();
        let cap_small: u8 = kani::any();
        let factor_small: u8 = kani::any();
        let initial = u64::from(initial_small);
        let cap = u64::from(cap_small);
        let factor = u64::from(factor_small);
        let attempt_number: u8 = kani::any();
        kani::assume((1..=4).contains(&attempt_number));
        kani::assume(factor_small <= 4);
        let attempt = if attempt_number == 1 {
            Attempt::FIRST
        } else if attempt_number == 2 {
            match Attempt::new(2) {
                Some(value) => value,
                None => Attempt::FIRST,
            }
        } else if attempt_number == 3 {
            match Attempt::new(3) {
                Some(value) => value,
                None => Attempt::FIRST,
            }
        } else {
            match Attempt::new(4) {
                Some(value) => value,
                None => Attempt::FIRST,
            }
        };
        let bound = match NonZeroU16::new(4) {
            Some(value) => AttemptBound(value),
            None => AttemptBound(NonZeroU16::MIN),
        };
        let policy = RetryPolicy::new(bound, initial, factor, cap);
        let delay = match policy.delay_for_attempt(attempt) {
            Ok(value) => value,
            Err(RetryPolicyError::AttemptExceeded) => {
                assert!(false, "bounded attempt must be accepted");
                return;
            }
        };
        assert!(delay <= cap);
        if factor == 0 && attempt_number > 1 {
            assert_eq!(delay, 0);
        }
    }

    #[kani::proof]
    fn delay_overflow_stays_capped() {
        let bound = match NonZeroU16::new(4) {
            Some(value) => AttemptBound(value),
            None => AttemptBound(NonZeroU16::MIN),
        };
        let attempt = match NonZeroU16::new(4) {
            Some(value) => Attempt(value),
            None => Attempt(NonZeroU16::MIN),
        };
        let policy = RetryPolicy::new(bound, u64::MAX - 1, 2, u64::MAX);
        assert_eq!(policy.delay_for_attempt(attempt), Ok(u64::MAX));
    }
}
