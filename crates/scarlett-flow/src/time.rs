#![forbid(unsafe_code)]

use core::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeError {
    Overflow,
    Negative,
    NonFinite,
    Fractional,
}

impl fmt::Display for TimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow => f.write_str("logical time arithmetic overflow"),
            Self::Negative => f.write_str("duration cannot be negative"),
            Self::NonFinite => f.write_str("duration must be finite"),
            Self::Fractional => f.write_str("duration must be an integral millisecond"),
        }
    }
}

impl std::error::Error for TimeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct LogicalTime(u64);

impl LogicalTime {
    pub const EPOCH: Self = Self(0);

    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    pub const fn checked_add(self, duration: LogicalDuration) -> Result<Self, TimeError> {
        match self.0.checked_add(duration.as_millis()) {
            Some(value) => Ok(Self(value)),
            None => Err(TimeError::Overflow),
        }
    }

    pub const fn checked_sub(self, duration: LogicalDuration) -> Result<Self, TimeError> {
        match self.0.checked_sub(duration.as_millis()) {
            Some(value) => Ok(Self(value)),
            None => Err(TimeError::Overflow),
        }
    }

    pub const fn duration_since(self, earlier: Self) -> Result<LogicalDuration, TimeError> {
        match self.0.checked_sub(earlier.0) {
            Some(value) => Ok(LogicalDuration(value)),
            None => Err(TimeError::Overflow),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct LogicalDuration(u64);

impl LogicalDuration {
    pub const ZERO: Self = Self(0);
    pub const MILLIS_PER_SECOND: u64 = 1_000;

    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    pub const fn from_seconds(seconds: u64) -> Result<Self, TimeError> {
        match seconds.checked_mul(Self::MILLIS_PER_SECOND) {
            Some(value) => Ok(Self(value)),
            None => Err(TimeError::Overflow),
        }
    }

    pub fn from_seconds_f64(seconds: f64) -> Result<Self, TimeError> {
        if !seconds.is_finite() {
            return Err(TimeError::NonFinite);
        }
        if seconds < 0.0 {
            return Err(TimeError::Negative);
        }
        Self::from_millis_f64(seconds * 1_000.0)
    }

    pub fn from_millis_f64(millis: f64) -> Result<Self, TimeError> {
        if !millis.is_finite() {
            return Err(TimeError::NonFinite);
        }
        if millis < 0.0 {
            return Err(TimeError::Negative);
        }
        if millis.fract() != 0.0 {
            return Err(TimeError::Fractional);
        }
        if millis >= 18_446_744_073_709_551_616.0 {
            return Err(TimeError::Overflow);
        }
        Ok(Self(millis as u64))
    }

    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    pub const fn checked_add(self, other: Self) -> Result<Self, TimeError> {
        match self.0.checked_add(other.0) {
            Some(value) => Ok(Self(value)),
            None => Err(TimeError::Overflow),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogicalDeadline(LogicalTime);

impl LogicalDeadline {
    pub const fn at(time: LogicalTime) -> Self {
        Self(time)
    }

    pub const fn after(start: LogicalTime, delay: LogicalDuration) -> Result<Self, TimeError> {
        match start.checked_add(delay) {
            Ok(time) => Ok(Self(time)),
            Err(error) => Err(error),
        }
    }

    #[must_use]
    pub const fn as_time(self) -> LogicalTime {
        self.0
    }

    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0.as_millis()
    }

    #[must_use]
    pub const fn is_due(self, now: LogicalTime) -> bool {
        now.as_millis() >= self.as_millis()
    }

    pub const fn remaining(self, now: LogicalTime) -> Option<LogicalDuration> {
        if self.is_due(now) {
            None
        } else {
            match self.0.duration_since(now) {
                Ok(duration) => Some(duration),
                Err(_) => None,
            }
        }
    }

    pub const fn delay(self, now: LogicalTime) -> LogicalDuration {
        match self.remaining(now) {
            Some(duration) => duration,
            None => LogicalDuration::ZERO,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeterministicTimeSource {
    now: LogicalTime,
}

impl DeterministicTimeSource {
    #[must_use]
    pub const fn new(now: LogicalTime) -> Self {
        Self { now }
    }

    #[must_use]
    pub const fn now(&self) -> LogicalTime {
        self.now
    }

    pub const fn advance(&mut self, delay: LogicalDuration) -> Result<LogicalTime, TimeError> {
        match self.now.checked_add(delay) {
            Ok(now) => {
                self.now = now;
                Ok(now)
            }
            Err(error) => Err(error),
        }
    }
}

pub type Time = LogicalTime;
pub type Duration = LogicalDuration;
pub type Deadline = LogicalDeadline;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_seconds_and_deadlines_are_deterministic() {
        let start = LogicalTime::from_millis(4_000);
        let delay = LogicalDuration::from_seconds(3);
        assert_eq!(delay, Ok(LogicalDuration::from_millis(3_000)));
        let deadline = match delay {
            Ok(value) => LogicalDeadline::after(start, value),
            Err(error) => Err(error),
        };
        assert_eq!(deadline.map(|value| value.as_millis()), Ok(7_000));
    }

    #[test]
    fn deadline_delay_is_zero_after_expiry_and_exact_at_boundary() {
        let deadline = LogicalDeadline::at(LogicalTime::from_millis(10));
        assert_eq!(deadline.delay(LogicalTime::from_millis(9)).as_millis(), 1);
        assert_eq!(deadline.delay(LogicalTime::from_millis(10)).as_millis(), 0);
        assert!(deadline.is_due(LogicalTime::from_millis(10)));
    }

    #[test]
    fn overflow_and_invalid_number_are_rejected() {
        assert_eq!(
            LogicalDuration::from_seconds(u64::MAX),
            Err(TimeError::Overflow)
        );
        assert_eq!(
            LogicalDuration::from_seconds_f64(-1.0),
            Err(TimeError::Negative)
        );
        assert_eq!(
            LogicalDuration::from_seconds_f64(f64::NAN),
            Err(TimeError::NonFinite)
        );
        assert_eq!(
            LogicalDuration::from_millis_f64(1.5),
            Err(TimeError::Fractional)
        );
        let predecessor = f64::from_bits(0x43ef_ffff_ffff_ffff);
        assert_eq!(
            LogicalDuration::from_millis_f64(predecessor),
            Ok(LogicalDuration::from_millis(u64::MAX - 2_047))
        );
        assert_eq!(
            LogicalDuration::from_millis_f64(18_446_744_073_709_551_616.0),
            Err(TimeError::Overflow)
        );
        assert_eq!(
            LogicalTime::from_millis(u64::MAX).checked_add(LogicalDuration::from_millis(1)),
            Err(TimeError::Overflow)
        );
    }

    #[test]
    fn source_advances_only_by_supplied_values() {
        let mut source = DeterministicTimeSource::new(LogicalTime::EPOCH);
        assert_eq!(
            source.advance(LogicalDuration::from_millis(7)),
            Ok(LogicalTime::from_millis(7))
        );
        assert_eq!(source.now(), LogicalTime::from_millis(7));
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn add_never_wraps_successfully() {
        let time = kani::any::<u64>();
        let millis = kani::any::<u64>();
        if let Ok(result) =
            LogicalTime::from_millis(time).checked_add(LogicalDuration::from_millis(millis))
        {
            assert!(result.as_millis() >= time);
            assert_eq!(result.as_millis() - time, millis);
        }
    }

    #[kani::proof]
    fn deadline_remaining_and_delay_match_difference() {
        let now = kani::any::<u64>();
        let at = kani::any::<u64>();
        let deadline = LogicalDeadline::at(LogicalTime::from_millis(at));
        let expected_remaining = if now >= at { None } else { Some(at - now) };
        assert_eq!(deadline.is_due(LogicalTime::from_millis(now)), now >= at);
        assert_eq!(
            deadline
                .remaining(LogicalTime::from_millis(now))
                .map(LogicalDuration::as_millis),
            expected_remaining
        );
        assert_eq!(
            deadline.delay(LogicalTime::from_millis(now)).as_millis(),
            at.saturating_sub(now)
        );
    }

    #[kani::proof]
    fn checked_add_matches_u64_overflow() {
        let time = kani::any::<u64>();
        let millis = kani::any::<u64>();
        let expected = time.checked_add(millis).ok_or(TimeError::Overflow);
        let actual =
            LogicalTime::from_millis(time).checked_add(LogicalDuration::from_millis(millis));
        assert_eq!(actual.map(LogicalTime::as_millis), expected);
    }

    #[kani::proof]
    fn checked_sub_and_duration_since_match_u64_overflow() {
        let time = kani::any::<u64>();
        let other = kani::any::<u64>();
        let expected = time.checked_sub(other).ok_or(TimeError::Overflow);
        let actual =
            LogicalTime::from_millis(time).checked_sub(LogicalDuration::from_millis(other));
        assert_eq!(actual.map(LogicalTime::as_millis), expected);
        let elapsed =
            LogicalTime::from_millis(time).duration_since(LogicalTime::from_millis(other));
        assert_eq!(elapsed.map(LogicalDuration::as_millis), expected);
    }
}
