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
        assert!(Self(millis).as_millis() == millis);
        Self(millis)
    }

    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    pub const fn checked_add(self, duration: LogicalDuration) -> Result<Self, TimeError> {
        match self.0.checked_add(duration.as_millis()) {
            Some(value) => {
                assert!(value >= self.0);
                assert!(matches!(value.checked_sub(self.0), Some(v) if v == duration.as_millis()));
                Ok(Self(value))
            }
            None => {
                assert!(self.0 != 0);
                assert!(duration.as_millis() != 0);
                assert!(self.0.checked_add(duration.as_millis()).is_none());
                Err(TimeError::Overflow)
            }
        }
    }

    pub const fn checked_sub(self, duration: LogicalDuration) -> Result<Self, TimeError> {
        match self.0.checked_sub(duration.as_millis()) {
            Some(value) => {
                assert!(value <= self.0);
                assert!(matches!(value.checked_add(duration.as_millis()), Some(v) if v == self.0));
                Ok(Self(value))
            }
            None => {
                assert!(duration.as_millis() > self.0);
                assert!(self.0.checked_sub(duration.as_millis()).is_none());
                assert!(duration.as_millis() != 0);
                Err(TimeError::Overflow)
            }
        }
    }

    pub const fn duration_since(self, earlier: Self) -> Result<LogicalDuration, TimeError> {
        match self.0.checked_sub(earlier.0) {
            Some(value) => {
                assert!(value <= self.0);
                assert!(matches!(value.checked_add(earlier.0), Some(v) if v == self.0));
                Ok(LogicalDuration(value))
            }
            None => {
                assert!(earlier.0 > self.0);
                assert!(self.0.checked_sub(earlier.0).is_none());
                assert!(earlier.0 != 0);
                Err(TimeError::Overflow)
            }
        }
    }
}

const _: () = assert!(LogicalTime::EPOCH.as_millis() == 0);
const _: () = assert!(matches!(
    LogicalTime::EPOCH.checked_add(LogicalDuration::ZERO),
    Ok(time) if time.as_millis() == 0
));

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct LogicalDuration(u64);

impl LogicalDuration {
    pub const ZERO: Self = Self(0);
    pub const MILLIS_PER_SECOND: u64 = 1_000;

    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        assert!(Self(millis).as_millis() == millis);
        Self(millis)
    }

    pub const fn from_seconds(seconds: u64) -> Result<Self, TimeError> {
        match seconds.checked_mul(Self::MILLIS_PER_SECOND) {
            Some(value) => {
                assert!(value >= seconds);
                assert!(
                    matches!(value.checked_div(Self::MILLIS_PER_SECOND), Some(v) if v == seconds)
                );
                Ok(Self(value))
            }
            None => {
                assert!(seconds != 0);
                assert!(seconds.checked_mul(Self::MILLIS_PER_SECOND).is_none());
                assert!(Self::MILLIS_PER_SECOND != 0);
                Err(TimeError::Overflow)
            }
        }
    }

    pub fn from_seconds_f64(seconds: f64) -> Result<Self, TimeError> {
        if !seconds.is_finite() {
            return Err(TimeError::NonFinite);
        }
        if seconds < 0.0 {
            return Err(TimeError::Negative);
        }
        assert!(seconds.is_finite());
        assert!(seconds >= 0.0);
        let millis = seconds * 1_000.0;
        assert!(millis >= 0.0);
        assert!(millis.is_finite() || seconds >= 18_446_744_073_709_515.0);
        Self::from_millis_f64(millis)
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
        assert!(millis.is_finite());
        assert!(millis >= 0.0);
        assert!(millis.fract() == 0.0);
        assert!(millis < 18_446_744_073_709_551_616.0);
        match millis_f64_to_u64(millis) {
            Some(value) => {
                assert!(millis == 0.0 || value != 0);
                Ok(Self(value))
            }
            None => {
                assert!(millis.is_finite());
                assert!(millis >= 0.0);
                assert!(millis < 18_446_744_073_709_551_616.0);
                Err(TimeError::Overflow)
            }
        }
    }

    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    pub const fn checked_add(self, other: Self) -> Result<Self, TimeError> {
        match self.0.checked_add(other.0) {
            Some(value) => {
                assert!(value >= self.0);
                assert!(matches!(value.checked_sub(self.0), Some(v) if v == other.0));
                Ok(Self(value))
            }
            None => {
                assert!(self.0 != 0);
                assert!(other.0 != 0);
                assert!(self.0.checked_add(other.0).is_none());
                Err(TimeError::Overflow)
            }
        }
    }
}

fn millis_f64_to_u64(millis: f64) -> Option<u64> {
    assert!(millis.is_finite());
    assert!(millis >= 0.0);
    assert!(millis.fract() == 0.0);
    assert!(millis < 18_446_744_073_709_551_616.0);
    if millis == 0.0 {
        return Some(0);
    }
    assert!(millis >= 1.0);
    assert!(millis - 1.0 >= 0.0);
    let bits = millis.to_bits();
    assert!(bits.checked_shr(63) == Some(0));
    let exponent_and_sign = bits.checked_shr(52)?;
    assert!(exponent_and_sign <= 2_047);
    let exponent = exponent_and_sign & 0x7ff;
    assert!(exponent >= 1_023);
    assert!(exponent <= 1_086);
    assert!(exponent.checked_sub(1_023).is_some());
    let fraction = bits & 0x000f_ffff_ffff_ffff;
    assert!(fraction <= 0x000f_ffff_ffff_ffff);
    let implicit_bit = u64::checked_shl(1, 52)?;
    assert!(implicit_bit == 4_503_599_627_370_496);
    let significand = implicit_bit.checked_add(fraction)?;
    assert!(significand >= implicit_bit);
    assert!(significand.checked_sub(implicit_bit) == Some(fraction));
    let exponent_as_i64 = i64::try_from(exponent).ok()?;
    assert!(exponent_as_i64 >= 1_023);
    assert!(exponent_as_i64 <= 1_086);
    let effective_shift = exponent_as_i64.checked_sub(1_075)?;
    assert!(effective_shift >= -52);
    assert!(effective_shift <= 11);
    if effective_shift >= 0 {
        let shift = u32::try_from(effective_shift).ok()?;
        assert!(shift <= 11);
        assert!(significand.checked_shl(shift).is_some());
        let value = significand.checked_shl(shift)?;
        assert!(value >= significand);
        Some(value)
    } else {
        let shift = u32::try_from(effective_shift.checked_neg()?).ok()?;
        assert!(shift >= 1);
        assert!(shift <= 52);
        let value = significand.checked_shr(shift)?;
        assert!(value <= significand);
        Some(value)
    }
}

const _: () = assert!(LogicalDuration::ZERO.as_millis() == 0);
const _: () = assert!(LogicalDuration::MILLIS_PER_SECOND == 1_000);
const _: () = assert!(matches!(
    LogicalDuration::from_seconds(1),
    Ok(duration) if duration.as_millis() == 1_000
));

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogicalDeadline(LogicalTime);

impl LogicalDeadline {
    pub const fn at(time: LogicalTime) -> Self {
        Self(time)
    }

    pub const fn after(start: LogicalTime, delay: LogicalDuration) -> Result<Self, TimeError> {
        match start.checked_add(delay) {
            Ok(time) => {
                assert!(time.as_millis() >= start.as_millis());
                assert!(matches!(
                    time.as_millis().checked_sub(start.as_millis()),
                    Some(v) if v == delay.as_millis()
                ));
                Ok(Self(time))
            }
            Err(error) => {
                assert!(start.as_millis().checked_add(delay.as_millis()).is_none());
                assert!(delay.as_millis() != 0);
                assert!(matches!(error, TimeError::Overflow));
                Err(error)
            }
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
            assert!(now.as_millis() >= self.as_millis());
            assert!(now.as_millis().checked_sub(self.as_millis()).is_some());
            None
        } else {
            match self.0.duration_since(now) {
                Ok(duration) => {
                    assert!(duration.as_millis() > 0);
                    assert!(matches!(
                        now.as_millis().checked_add(duration.as_millis()),
                        Some(v) if v == self.as_millis()
                    ));
                    Some(duration)
                }
                Err(_) => {
                    assert!(now.as_millis() < self.as_millis());
                    assert!(self.as_millis().checked_sub(now.as_millis()).is_some());
                    None
                }
            }
        }
    }

    pub const fn delay(self, now: LogicalTime) -> LogicalDuration {
        match self.remaining(now) {
            Some(duration) => {
                assert!(duration.as_millis() > 0);
                assert!(matches!(
                    now.as_millis().checked_add(duration.as_millis()),
                    Some(v) if v == self.as_millis()
                ));
                duration
            }
            None => {
                assert!(now.as_millis() >= self.as_millis());
                assert!(LogicalDuration::ZERO.as_millis() == 0);
                LogicalDuration::ZERO
            }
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
                assert!(now.as_millis() >= self.now.as_millis());
                assert!(matches!(
                    now.as_millis().checked_sub(self.now.as_millis()),
                    Some(v) if v == delay.as_millis()
                ));
                self.now = now;
                assert!(self.now.as_millis() == now.as_millis());
                assert!(self.now.as_millis() >= LogicalTime::EPOCH.as_millis());
                Ok(now)
            }
            Err(error) => {
                assert!(
                    self.now
                        .as_millis()
                        .checked_add(delay.as_millis())
                        .is_none()
                );
                assert!(delay.as_millis() != 0);
                assert!(matches!(error, TimeError::Overflow));
                Err(error)
            }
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
            Ok(LogicalDuration::from_millis(18446744073709549568))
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
        match LogicalTime::from_millis(time).checked_add(LogicalDuration::from_millis(millis)) {
            Ok(result) => {
                assert!(result.as_millis() >= time);
                assert!(result.as_millis().checked_sub(time) == Some(millis));
                assert!(result.as_millis().checked_add(0) == Some(result.as_millis()));
            }
            Err(error) => {
                assert!(time.checked_add(millis).is_none());
                assert!(time != 0);
                assert!(millis != 0);
                assert!(matches!(error, TimeError::Overflow));
            }
        }
    }

    #[kani::proof]
    fn deadline_remaining_and_delay_match_difference() {
        let now = kani::any::<u64>();
        let at = kani::any::<u64>();
        let deadline = LogicalDeadline::at(LogicalTime::from_millis(at));
        assert!(deadline.is_due(LogicalTime::from_millis(now)) == (now >= at));
        assert!(now >= at || at.checked_sub(now).is_some());
        assert!(now < at || now.checked_sub(at).is_some());
        match deadline.remaining(LogicalTime::from_millis(now)) {
            Some(duration) => {
                assert!(at > now);
                assert!(at.checked_sub(now) == Some(duration.as_millis()));
                assert!(duration.as_millis().checked_add(now) == Some(at));
                assert!(
                    deadline.delay(LogicalTime::from_millis(now)).as_millis()
                        == duration.as_millis()
                );
            }
            None => {
                assert!(now >= at);
                assert!(now.checked_sub(at).is_some());
                assert!(deadline.delay(LogicalTime::from_millis(now)).as_millis() == 0);
            }
        }
    }

    #[kani::proof]
    fn checked_add_matches_u64_overflow() {
        let time = kani::any::<u64>();
        let millis = kani::any::<u64>();
        let expected = time.checked_add(millis).ok_or(TimeError::Overflow);
        let actual =
            LogicalTime::from_millis(time).checked_add(LogicalDuration::from_millis(millis));
        assert!(actual.map(LogicalTime::as_millis) == expected);
        assert!(actual.is_ok() == time.checked_add(millis).is_some());
        assert!(actual.is_err() == time.checked_add(millis).is_none());
    }

    #[kani::proof]
    fn checked_sub_and_duration_since_match_u64_overflow() {
        let time = kani::any::<u64>();
        let other = kani::any::<u64>();
        let expected = time.checked_sub(other).ok_or(TimeError::Overflow);
        let actual =
            LogicalTime::from_millis(time).checked_sub(LogicalDuration::from_millis(other));
        assert!(actual.map(LogicalTime::as_millis) == expected);
        assert!(actual.is_ok() == time.checked_sub(other).is_some());
        assert!(actual.is_err() == time.checked_sub(other).is_none());
        let elapsed =
            LogicalTime::from_millis(time).duration_since(LogicalTime::from_millis(other));
        assert!(elapsed.map(LogicalDuration::as_millis) == expected);
        assert!(elapsed.is_ok() == time.checked_sub(other).is_some());
        assert!(elapsed.is_err() == time.checked_sub(other).is_none());
    }
}
