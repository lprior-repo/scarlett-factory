//! POSIX TZ footers (`EST5EDT,M3.2.0,M11.1.0`), the rules a zone keeps applying after its last tabulated transition.
//! Offsets are seconds east of UTC; the footer's own offsets are west-positive, as POSIX writes them.

use super::civil::{
    DAY_MS, civil_from_days, days_from_civil, first_day_of_month, is_leap, month_length,
};
use super::zone_footers::{ZONE_FOOTERS, ZONE_TRANSITIONS};

/// Local time of a rule's transition when the footer gives none: 02:00.
const DEFAULT_TRANSITION_SECONDS: i64 = 7200;
/// The largest hour count a POSIX footer may carry: the TZif extended-rule bound.
const MAX_POSIX_HOURS: i64 = 167;

/// A zone's standard offset and, when it observes daylight time, its daylight offset and transitions.
#[derive(Debug, PartialEq, Eq)]
pub struct PosixZone {
    standard: i64,
    daylight: Option<Daylight>,
}

#[derive(Debug, PartialEq, Eq)]
struct Daylight {
    offset: i64,
    start: Transition,
    end: Transition,
}

#[derive(Debug, PartialEq, Eq)]
struct Transition {
    date: DateRule,
    local_seconds: i64,
}

#[derive(Debug, PartialEq, Eq)]
enum DateRule {
    /// `Mm.w.d`: weekday `weekday` (0 = Sunday) of week `week` (5 = last) of month `month`.
    MonthWeekday { month: i64, week: i64, weekday: i64 },
    /// `Mm>dd.d`: weekday `weekday` (0 = Sunday) on or after day `day` of month `month`. Written by the footer generator
    /// for rules POSIX's week form cannot express.
    MonthDayOnOrAfter { month: i64, day: i64, weekday: i64 },
    /// `Jn`: day `n` of 1..=365, where February 29 is never counted.
    Julian { day: i64 },
    /// `n`: zero-based day 0..=365, where February 29 is counted.
    ZeroBased { day: i64 },
}

/// The footer for the zone `name`, generated from the ICU in Node by `fixtures/gen-zone-footers.mjs`.
pub fn footer(name: &str) -> Option<PosixZone> {
    ZONE_FOOTERS
        .binary_search_by_key(&name, |&(zone, _)| zone)
        .ok()
        .and_then(|index| PosixZone::parse(ZONE_FOOTERS[index].1))
}

/// The offset of a zone whose rules no footer expresses, at `ms` from 2038-01-01 through 2100-01-01: the last table
/// entry at or before `ms`. `None` for other zones, for instants before 2038, and from 2100 on, where the footer applies.
pub fn explicit_offset(name: &str, ms: i64) -> Option<i64> {
    if ms >= days_from_civil(2100, 1, 1) * DAY_MS {
        return None;
    }
    let index = ZONE_TRANSITIONS
        .binary_search_by_key(&name, |&(zone, _)| zone)
        .ok()?;
    let entries = ZONE_TRANSITIONS[index].1;
    let next = entries.partition_point(|&(at, _)| at <= ms);
    next.checked_sub(1).map(|last| entries[last].1)
}

impl PosixZone {
    /// Parses a footer; `None` when the text is not a POSIX TZ string this module evaluates.
    pub fn parse(footer: &str) -> Option<Self> {
        let mut cursor = Cursor::new(footer);
        cursor.name()?;
        let standard = -cursor.signed_time()?;
        if cursor.is_done() {
            return Some(Self {
                standard,
                daylight: None,
            });
        }
        cursor.name()?;
        let offset = if cursor.peek() == Some(b',') {
            standard + 3600
        } else {
            -cursor.signed_time()?
        };
        cursor.expect(b',')?;
        let start = cursor.transition()?;
        cursor.expect(b',')?;
        let end = cursor.transition()?;
        cursor.is_done().then_some(Self {
            standard,
            daylight: Some(Daylight { offset, start, end }),
        })
    }

    /// Offset from UTC in seconds at the instant `ms` (epoch milliseconds). The transitions are those of the instant's
    /// UTC year; no zone's transitions fall near a year boundary, so this matches the zone's rule in every year.
    pub fn offset_at(&self, ms: i64) -> i64 {
        let Some(daylight) = &self.daylight else {
            return self.standard;
        };
        let year = civil_from_days(ms.div_euclid(DAY_MS)).0;
        // The start transition is a local time on standard time, the end one on daylight time.
        let start = daylight.start.utc_ms(year, self.standard);
        let end = daylight.end.utc_ms(year, daylight.offset);
        let in_daylight = if start < end {
            start <= ms && ms < end
        } else {
            !(end <= ms && ms < start)
        };
        if in_daylight {
            daylight.offset
        } else {
            self.standard
        }
    }
}

impl Transition {
    /// Epoch milliseconds of this transition in `year`, whose local clock runs at `local_offset` seconds from UTC.
    fn utc_ms(&self, year: i64, local_offset: i64) -> i64 {
        let days = self.date.day_count(year);
        days * DAY_MS + (self.local_seconds - local_offset) * 1000
    }
}

impl DateRule {
    /// Day count since 1970-01-01 of this rule's date in `year`.
    fn day_count(&self, year: i64) -> i64 {
        let jan1 = days_from_civil(year, 1, 1);
        match *self {
            Self::MonthWeekday {
                month,
                week,
                weekday,
            } => {
                let first = first_day_of_month(year, month);
                // 1970-01-01 was a Thursday (4).
                let first_weekday = (first + 4).rem_euclid(7);
                let mut day = 1 + (weekday - first_weekday).rem_euclid(7) + 7 * (week - 1);
                let length = month_length(year, month);
                while day > length {
                    day -= 7;
                }
                first + day - 1
            }
            Self::MonthDayOnOrAfter {
                month,
                day,
                weekday,
            } => {
                let first = days_from_civil(year, month, day);
                first + (weekday - (first + 4).rem_euclid(7)).rem_euclid(7)
            }
            Self::Julian { day } => {
                let leap_day = i64::from(is_leap(year) && day >= 60);
                jan1 + day - 1 + leap_day
            }
            Self::ZeroBased { day } => jan1 + day,
        }
    }
}

/// Byte cursor over a footer.
struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            rest: text.as_bytes(),
        }
    }

    fn is_done(&self) -> bool {
        self.rest.is_empty()
    }

    fn peek(&self) -> Option<u8> {
        self.rest.first().copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.rest = &self.rest[1..];
        Some(byte)
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        (self.bump()? == byte).then_some(())
    }

    /// A zone abbreviation: alphabetic (at least three letters) or `<...>`-quoted.
    fn name(&mut self) -> Option<()> {
        if self.peek() == Some(b'<') {
            self.bump();
            while self.bump()? != b'>' {}
            return Some(());
        }
        let letters = self
            .rest
            .iter()
            .take_while(|byte| byte.is_ascii_alphabetic())
            .count();
        (letters >= 3).then(|| self.rest = &self.rest[letters..])
    }

    fn number(&mut self) -> Option<i64> {
        let digits = self
            .rest
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        let value = self.rest[..digits].iter().try_fold(0i64, |acc, &byte| {
            acc.checked_mul(10)?.checked_add(i64::from(byte - b'0'))
        })?;
        self.rest = &self.rest[digits..];
        Some(value)
    }

    /// `[+|-]hh[:mm[:ss]]` as seconds, the sign applied. Hours may exceed 24 in rules.
    fn signed_time(&mut self) -> Option<i64> {
        let sign = match self.peek() {
            Some(b'-') => {
                self.bump();
                -1
            }
            Some(b'+') => {
                self.bump();
                1
            }
            _ => 1,
        };
        let hours = self.number()?;
        if hours > MAX_POSIX_HOURS {
            return None;
        }
        let mut seconds = hours * 3600;
        if self.peek() == Some(b':') {
            self.bump();
            let minutes = self.number()?;
            if minutes > 59 {
                return None;
            }
            seconds += minutes * 60;
            if self.peek() == Some(b':') {
                self.bump();
                let secs = self.number()?;
                if secs > 59 {
                    return None;
                }
                seconds += secs;
            }
        }
        Some(sign * seconds)
    }

    fn transition(&mut self) -> Option<Transition> {
        let date = self.date()?;
        let local_seconds = if self.peek() == Some(b'/') {
            self.bump();
            self.signed_time()?
        } else {
            DEFAULT_TRANSITION_SECONDS
        };
        Some(Transition {
            date,
            local_seconds,
        })
    }

    fn date(&mut self) -> Option<DateRule> {
        match self.peek()? {
            b'M' => {
                self.bump();
                let month = self.number()?;
                if self.peek() == Some(b'>') {
                    self.bump();
                    let day = self.number()?;
                    self.expect(b'.')?;
                    let weekday = self.number()?;
                    return ((1..=12).contains(&month)
                        && (1..=31).contains(&day)
                        && (0..=6).contains(&weekday))
                    .then_some(DateRule::MonthDayOnOrAfter {
                        month,
                        day,
                        weekday,
                    });
                }
                self.expect(b'.')?;
                let week = self.number()?;
                self.expect(b'.')?;
                let weekday = self.number()?;
                ((1..=12).contains(&month) && (1..=5).contains(&week) && (0..=6).contains(&weekday))
                    .then_some(DateRule::MonthWeekday {
                        month,
                        week,
                        weekday,
                    })
            }
            b'J' => {
                self.bump();
                let day = self.number()?;
                (1..=365).contains(&day).then_some(DateRule::Julian { day })
            }
            _ => {
                let day = self.number()?;
                (day <= 365).then_some(DateRule::ZeroBased { day })
            }
        }
    }
}
