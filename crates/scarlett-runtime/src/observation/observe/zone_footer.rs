use super::civil::{
    DAY_MS, civil_from_days, days_from_civil, first_day_of_month, is_leap, month_length,
};
use super::zone_footers::{ZONE_FOOTERS, ZONE_TRANSITIONS};

const DEFAULT_TRANSITION_SECONDS: i64 = 7200;
const MAX_POSIX_HOURS: i64 = 167;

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
    MonthWeekday { month: i64, week: i64, weekday: i64 },
    MonthDayOnOrAfter { month: i64, day: i64, weekday: i64 },
    Julian { day: i64 },
    ZeroBased { day: i64 },
}

pub fn footer(name: &str) -> Option<PosixZone> {
    let index = match ZONE_FOOTERS.binary_search_by_key(&name, |&(zone, _)| zone) {
        Ok(index) => index,
        Err(_) => return None,
    };
    let (_, footer) = ZONE_FOOTERS.get(index)?;
    PosixZone::parse(footer)
}

pub fn explicit_offset(name: &str, ms: i64) -> Option<i64> {
    if ms >= days_from_civil(2100, 1, 1) * DAY_MS {
        return None;
    }
    let index = match ZONE_TRANSITIONS.binary_search_by_key(&name, |&(zone, _)| zone) {
        Ok(index) => index,
        Err(_) => return None,
    };
    let (_, entries) = ZONE_TRANSITIONS.get(index)?;
    let next = entries.partition_point(|&(at, _)| at <= ms);
    let last = next.checked_sub(1)?;
    entries.get(last).map(|entry| entry.1)
}

impl PosixZone {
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
        cursor.consume(b',')?;
        let start = cursor.transition()?;
        cursor.consume(b',')?;
        let end = cursor.transition()?;
        cursor.is_done().then_some(Self {
            standard,
            daylight: Some(Daylight { offset, start, end }),
        })
    }

    pub fn offset_at(&self, ms: i64) -> i64 {
        let Some(daylight) = &self.daylight else {
            return self.standard;
        };
        let year = civil_from_days(ms.div_euclid(DAY_MS)).0;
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
    fn utc_ms(&self, year: i64, local_offset: i64) -> i64 {
        let days = self.date.day_count(year);
        days * DAY_MS + (self.local_seconds - local_offset) * 1000
    }
}

impl DateRule {
    fn day_count(&self, year: i64) -> i64 {
        let jan1 = days_from_civil(year, 1, 1);
        match *self {
            Self::MonthWeekday {
                month,
                week,
                weekday,
            } => {
                let first = first_day_of_month(year, month);
                let first_weekday = (first + 4).rem_euclid(7);
                let initial = 1 + (weekday - first_weekday).rem_euclid(7) + 7 * (week - 1);
                let length = month_length(year, month);
                let weeks_back = initial.saturating_sub(length).div_euclid(7)
                    + i64::from(initial.saturating_sub(length).rem_euclid(7) > 0);
                first + initial - 7 * weeks_back - 1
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
        self.rest = self.rest.get(1..)?;
        Some(byte)
    }

    fn consume(&mut self, byte: u8) -> Option<()> {
        (self.bump()? == byte).then_some(())
    }

    fn name(&mut self) -> Option<()> {
        if self.peek() == Some(b'<') {
            self.bump();
            let end = self.rest.iter().position(|byte| *byte == b'>')?;
            self.rest = self.rest.get(end + 1..)?;
            return Some(());
        }
        let letters = self
            .rest
            .iter()
            .take_while(|byte| byte.is_ascii_alphabetic())
            .count();
        if letters < 3 {
            return None;
        }
        self.rest = self.rest.get(letters..)?;
        Some(())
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
        let value = self
            .rest
            .get(..digits)?
            .iter()
            .try_fold(0i64, |acc, &byte| {
                acc.checked_mul(10)?.checked_add(i64::from(byte - b'0'))
            })?;
        self.rest = self.rest.get(digits..)?;
        Some(value)
    }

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
                    self.consume(b'.')?;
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
                self.consume(b'.')?;
                let week = self.number()?;
                self.consume(b'.')?;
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
