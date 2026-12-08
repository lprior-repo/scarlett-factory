//! V8's `DayComposer`, `TimeComposer` and `TimeZoneComposer` (`src/date/dateparser.cc`): the fields
//! a date string yields, and how each resolves into a date, a time of day and an offset.

pub(super) fn is_month(x: i64) -> bool {
    (1..=12).contains(&x)
}

pub(super) fn is_day(x: i64) -> bool {
    (1..=31).contains(&x)
}

pub(super) fn is_hour(x: i64) -> bool {
    (0..=23).contains(&x)
}

pub(super) fn is_minute(x: i64) -> bool {
    (0..=59).contains(&x)
}

pub(super) fn is_second(x: i64) -> bool {
    (0..=59).contains(&x)
}

/// Everything one parse reads: the date, the time of day and the zone.
#[derive(Default)]
pub(super) struct Fields {
    pub(super) day: Day,
    pub(super) time: Time,
    pub(super) zone: Zone,
}

/// Up to three date numbers, plus an optional named month.
#[derive(Default)]
pub(super) struct Day {
    comp: [i64; 3],
    len: usize,
    named_month: Option<i64>,
    iso: bool,
}

impl Day {
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(super) fn add(&mut self, n: i64) -> bool {
        if self.len == 3 {
            return false;
        }
        self.comp[self.len] = n;
        self.len += 1;
        true
    }

    pub(super) fn set_named_month(&mut self, month: i64) {
        self.named_month = Some(month);
    }

    pub(super) fn set_iso(&mut self) {
        self.iso = true;
    }

    /// `(year, month, day)`. Missing numbers are 1, so a year-less `Jan 5` reads as 2001. Two-digit
    /// years map to 2000-2049 and 1900-1999 unless the string was ISO.
    pub(super) fn write(mut self) -> Option<(i64, i64, i64)> {
        if self.len == 0 {
            return None;
        }
        while self.len < 3 {
            self.comp[self.len] = 1;
            self.len += 1;
        }
        let [c0, c1, c2] = self.comp;
        let (year, month, day) = match self.named_month {
            None if self.iso || !is_day(c0) => (c0, c1, c2),
            None => (c2, c0, c1),
            Some(month) if !is_day(c0) => (c0, month, c1),
            Some(month) => (c1, month, c0),
        };
        let year = match year {
            0..=49 if !self.iso => year + 2000,
            50..=99 if !self.iso => year + 1900,
            _ => year,
        };
        (is_month(month) && is_day(day)).then_some((year, month, day))
    }
}

/// Hour, minute, second and millisecond, plus an AM/PM hour offset.
#[derive(Default)]
pub(super) struct Time {
    comp: [i64; 4],
    len: usize,
    hour_offset: Option<i64>,
}

impl Time {
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether `n` is the field the time is waiting for next.
    pub(super) fn is_expecting(&self, n: i64) -> bool {
        match self.len {
            1 => is_minute(n),
            2 => is_second(n),
            3 => (0..=999).contains(&n),
            _ => false,
        }
    }

    pub(super) fn add(&mut self, n: i64) -> bool {
        if self.len == 4 {
            return false;
        }
        self.comp[self.len] = n;
        self.len += 1;
        true
    }

    /// Adds the last given field, zeroing any field not yet set.
    pub(super) fn add_final(&mut self, n: i64) -> bool {
        if !self.add(n) {
            return false;
        }
        while self.len < 4 {
            self.comp[self.len] = 0;
            self.len += 1;
        }
        true
    }

    pub(super) fn set_hour_offset(&mut self, offset: i64) {
        self.hour_offset = Some(offset);
    }

    /// `[hour, minute, second, millisecond]`; hour 24 is accepted only as the end of the day.
    pub(super) fn write(mut self) -> Option<[i64; 4]> {
        while self.len < 4 {
            self.comp[self.len] = 0;
            self.len += 1;
        }
        let [mut hour, minute, second, milli] = self.comp;
        if let Some(offset) = self.hour_offset {
            if !(0..=12).contains(&hour) {
                return None;
            }
            hour = hour % 12 + offset;
        }
        let in_range =
            is_hour(hour) && is_minute(minute) && is_second(second) && (0..=999).contains(&milli);
        let end_of_day = hour == 24 && minute == 0 && second == 0 && milli == 0;
        (in_range || end_of_day).then_some([hour, minute, second, milli])
    }
}

/// A sign, then an hour and a minute, each possibly still to come.
#[derive(Default)]
pub(super) struct Zone {
    sign: Option<i64>,
    hour: Option<i64>,
    minute: Option<i64>,
}

impl Zone {
    pub(super) fn is_empty(&self) -> bool {
        self.sign.is_none()
    }

    /// Whether the zone is `+00:00`-like, which makes a following sign an offset.
    pub(super) fn is_utc(&self) -> bool {
        self.hour == Some(0) && self.minute == Some(0)
    }

    /// Whether `n` is the minute of an hour already read.
    pub(super) fn is_expecting(&self, n: i64) -> bool {
        self.hour.is_some() && self.minute.is_none() && is_minute(n)
    }

    /// A zone name such as `GMT` or `EST`, given as its offset in hours.
    pub(super) fn set(&mut self, hours: i64) {
        self.sign = Some(if hours < 0 { -1 } else { 1 });
        self.hour = Some(hours.abs());
        self.minute = Some(0);
    }

    pub(super) fn set_sign(&mut self, sign: i64) {
        self.sign = Some(if sign < 0 { -1 } else { 1 });
    }

    pub(super) fn set_absolute_hour(&mut self, hour: i64) {
        self.hour = Some(hour);
    }

    pub(super) fn set_absolute_minute(&mut self, minute: Option<i64>) {
        self.minute = minute;
    }

    /// `Some(None)` is local time; `Some(Some(s))` an offset of `s` seconds east of UTC; `None` an
    /// offset beyond V8's range.
    pub(super) fn write(self) -> Option<Option<i64>> {
        let Some(sign) = self.sign else {
            return Some(None);
        };
        // V8 adds in unsigned 32-bit arithmetic, reads the sum as int32, and rejects a negative sum.
        let hours = (self.hour.unwrap_or(0) as u32).wrapping_mul(3600);
        let minutes = (self.minute.unwrap_or(0) as u32).wrapping_mul(60);
        let total = hours.wrapping_add(minutes) as i32;
        (total >= 0).then(|| Some(sign * i64::from(total)))
    }
}
