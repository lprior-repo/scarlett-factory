#![forbid(unsafe_code)]

use core::num::NonZeroU16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Attempt(NonZeroU16);

impl Attempt {
    pub const FIRST: Self = Self(NonZeroU16::MIN);

    pub const fn new(value: u16) -> Option<Self> {
        match NonZeroU16::new(value) {
            Some(value) => Some(Self(value)),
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
            Some(value) => Some(Self(value)),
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
        if attempt.get() > self.max_attempts.get() {
            return Err(RetryPolicyError::AttemptExceeded);
        }
        let initial = self.initial_ms.min(self.max_delay_ms);
        if attempt.get() == 1 || self.factor == 1 || initial == 0 || self.max_delay_ms == 0 {
            return Ok(initial);
        }
        if self.factor == 0 {
            return Ok(0);
        }
        let mut delay = initial;
        let mut remaining = attempt.get() - 1;
        while remaining != 0 && delay < self.max_delay_ms {
            delay = match delay.checked_mul(self.factor) {
                Some(next) if next < self.max_delay_ms => next,
                _ => self.max_delay_ms,
            };
            remaining -= 1;
        }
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
        RetryCursor {
            attempt: Attempt::FIRST,
            remaining: self.max_attempts.get(),
            delay_ms: 0,
            exhausted: false,
        }
    }

    pub fn next_cursor(self, cursor: RetryCursor) -> Result<RetryCursor, RetryPolicyError> {
        if cursor.exhausted || cursor.remaining <= 1 {
            return Ok(RetryCursor {
                remaining: 0,
                exhausted: true,
                ..cursor
            });
        }
        let next_number = cursor.attempt.get().saturating_add(1);
        let Some(next_attempt) = Attempt::new(next_number) else {
            return Err(RetryPolicyError::AttemptExceeded);
        };
        if next_attempt.get() > self.max_attempts.get() {
            return Err(RetryPolicyError::AttemptExceeded);
        }
        Ok(RetryCursor {
            attempt: next_attempt,
            remaining: cursor.remaining - 1,
            delay_ms: self.delay_for_attempt(cursor.attempt)?,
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
        let policy = RetryPolicy::new(bound, u64::MAX, 2, u64::MAX - 1);
        assert_eq!(policy.delay_for_attempt(Attempt::FIRST), Ok(u64::MAX - 1));
        let policy = RetryPolicy::new(bound, u64::MAX / 2 + 1, 2, u64::MAX);
        let Some(attempt) = Attempt::new(2) else {
            return;
        };
        assert_eq!(policy.delay_for_attempt(attempt), Ok(u64::MAX));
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
        kani::assume(factor_small == 0 || factor_small > 0);
        let attempt = match attempt_number {
            1 => Attempt::FIRST,
            2 => match Attempt::new(2) {
                Some(value) => value,
                None => Attempt::FIRST,
            },
            3 => match Attempt::new(3) {
                Some(value) => value,
                None => Attempt::FIRST,
            },
            4 => match Attempt::new(4) {
                Some(value) => value,
                None => Attempt::FIRST,
            },
            _ => Attempt::FIRST,
        };
        let bound = AttemptBound(match NonZeroU16::new(4) {
            Some(value) => value,
            None => NonZeroU16::MIN,
        });
        let policy = RetryPolicy::new(bound, initial, factor, cap);
        let delay = match policy.delay_for_attempt(attempt) {
            Ok(value) => value,
            Err(_) => {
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
        let bound = AttemptBound(match NonZeroU16::new(4) {
            Some(value) => value,
            None => NonZeroU16::MIN,
        });
        let attempt = Attempt(match NonZeroU16::new(4) {
            Some(value) => value,
            None => NonZeroU16::MIN,
        });
        let policy = RetryPolicy::new(bound, u64::MAX - 1, 2, u64::MAX);
        assert_eq!(policy.delay_for_attempt(attempt), Ok(u64::MAX));
    }
}
