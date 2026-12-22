use chrono::{DateTime, Local, TimeZone};
use scarlett_runtime::observation::observe::observer_datetime::{
    ObserverDateError, ObserverZone, format_js_date_string_in_zone,
};

#[derive(Debug, PartialEq, Eq)]
pub enum TimestampGroup {
    Null,
    Infinity,
    NegativeInfinity,
    InvalidDate,
    Instant(i64),
}

pub fn parse_timestamp_text(text: &str) -> TimestampGroup {
    if text == "infinity" {
        return TimestampGroup::Infinity;
    }
    if text == "-infinity" {
        return TimestampGroup::NegativeInfinity;
    }
    match parse_date_time(text) {
        Some(parsed) => {
            let adjusted = match parsed.bc {
                Some(true) => -(parsed.year - 1),
                _ => parsed.year,
            };
            let constructed = if adjusted >= 0 && adjusted < 100 {
                1900 + adjusted
            } else {
                adjusted
            };
            let (year, month, day) =
                normalized_date(adjusted, constructed, parsed.month, parsed.day);
            let wall_ms = days_from_civil(year, month, day) * 86_400_000 + parsed.time_of_day_ms();
            match parsed.offset_ms {
                Some(offset_ms) => TimestampGroup::Instant(wall_ms - offset_ms),
                None => local_instant(wall_ms),
            }
        }
        None => match parse_date_only(text) {
            Some((year, month, day, bc)) => {
                let adjusted = if bc { -(year - 1) } else { year };
                let constructed = if adjusted >= 0 && adjusted < 100 {
                    1900 + adjusted
                } else {
                    adjusted
                };
                let (year, month, day) = normalized_date(adjusted, constructed, month, day);
                let wall_ms = days_from_civil(year, month, day) * 86_400_000;
                local_instant(wall_ms)
            }
            None => TimestampGroup::Null,
        },
    }
}

pub fn render_group(
    group: &TimestampGroup,
    zone: ObserverZone,
) -> Result<Option<String>, ObserverDateError> {
    match group {
        TimestampGroup::Null => Ok(None),
        TimestampGroup::Infinity => Ok(Some("Infinity".to_owned())),
        TimestampGroup::NegativeInfinity => Ok(Some("-Infinity".to_owned())),
        TimestampGroup::InvalidDate => Ok(Some("Invalid Date".to_owned())),
        TimestampGroup::Instant(ms) => format_js_date_string_in_zone(*ms, zone).map(Some),
    }
}

struct ParsedDateTime {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    frac_ms: i64,
    bc: Option<bool>,
    offset_ms: Option<i64>,
}

impl ParsedDateTime {
    fn time_of_day_ms(&self) -> i64 {
        (self.hour * 3600 + self.minute * 60 + self.second) * 1000 + self.frac_ms
    }
}

fn parse_date_time(text: &str) -> Option<ParsedDateTime> {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() {
        if let Some(parsed) = match_at(bytes, start) {
            return Some(parsed);
        }
        start += 1;
    }
    None
}

fn match_at(bytes: &[u8], start: usize) -> Option<ParsedDateTime> {
    let mut pos = start;
    let year_start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    if pos == year_start {
        return None;
    }
    let year: i64 = std::str::from_utf8(bytes.get(year_start..pos)?)
        .ok()?
        .parse()
        .ok()?;
    if year > 300_000 {
        return None;
    }
    pos = expect_bytes(bytes, pos, b"-")?;
    let month = expect_pair(bytes, pos)?;
    pos += 2;
    pos = expect_bytes(bytes, pos, b"-")?;
    let day = expect_pair(bytes, pos)?;
    pos += 2;
    pos = expect_bytes(bytes, pos, b" ")?;
    let hour = expect_pair(bytes, pos)?;
    pos += 2;
    pos = expect_bytes(bytes, pos, b":")?;
    let minute = expect_pair(bytes, pos)?;
    pos += 2;
    pos = expect_bytes(bytes, pos, b":")?;
    let second = expect_pair(bytes, pos)?;
    pos += 2;
    let mut frac_ms = 0i64;
    if pos < bytes.len() && bytes[pos] == b'.' {
        let frac_start = pos + 1;
        let mut frac_end = frac_start;
        while frac_end < bytes.len() && bytes[frac_end].is_ascii_digit() {
            frac_end += 1;
        }
        if frac_end > frac_start {
            let frac_text = format!(
                ".{}",
                std::str::from_utf8(&bytes[frac_start..frac_end]).ok()?
            );
            let fraction: f64 = frac_text.parse().ok()?;
            frac_ms = (1000.0 * fraction).floor() as i64;
            pos = frac_end;
        }
    }
    let bc = if text_ends_with_bc(bytes) {
        Some(true)
    } else {
        None
    };
    let offset_ms = time_zone_offset(bytes.get(pos..)?);
    Some(ParsedDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        frac_ms,
        bc,
        offset_ms,
    })
}

fn text_ends_with_bc(bytes: &[u8]) -> bool {
    bytes.ends_with(b" BC")
}

fn expect_bytes(bytes: &[u8], pos: usize, expected: &[u8]) -> Option<usize> {
    if bytes.len() - pos < expected.len() {
        return None;
    }
    if &bytes[pos..pos + expected.len()] == expected {
        Some(pos + expected.len())
    } else {
        None
    }
}

fn expect_pair(bytes: &[u8], pos: usize) -> Option<i64> {
    if pos + 2 > bytes.len() || !bytes[pos].is_ascii_digit() || !bytes[pos + 1].is_ascii_digit() {
        return None;
    }
    Some((bytes[pos] - b'0') as i64 * 10 + (bytes[pos + 1] - b'0') as i64)
}

fn time_zone_offset(bytes: &[u8]) -> Option<i64> {
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'Z' {
            return Some(0);
        }
        if byte == b'+' || byte == b'-' {
            let sign = if byte == b'-' { -1i64 } else { 1i64 };
            let mut pos = index + 1;
            let hours = expect_pair(bytes, pos)?;
            pos += 2;
            let mut minutes = 0i64;
            let mut seconds = 0i64;
            if pos < bytes.len() && bytes[pos] == b':' {
                pos += 1;
                if let Ok(value) = expect_pair_at(bytes, pos) {
                    minutes = value;
                    pos += 2;
                }
                if pos < bytes.len() && bytes[pos] == b':' {
                    pos += 1;
                    if let Ok(value) = expect_pair_at(bytes, pos) {
                        seconds = value;
                    }
                }
            }
            let offset = hours * 3600 + minutes * 60 + seconds;
            return Some(offset * sign * 1000);
        }
        index += 1;
    }
    None
}

fn expect_pair_at(bytes: &[u8], pos: usize) -> Result<i64, ()> {
    if pos + 2 > bytes.len() || !bytes[pos].is_ascii_digit() || !bytes[pos + 1].is_ascii_digit() {
        return Err(());
    }
    Ok((bytes[pos] - b'0') as i64 * 10 + (bytes[pos + 1] - b'0') as i64)
}

fn parse_date_only(text: &str) -> Option<(i64, i64, i64, bool)> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let year_start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    if pos == year_start {
        return None;
    }
    let year: i64 = std::str::from_utf8(bytes.get(year_start..pos)?)
        .ok()?
        .parse()
        .ok()?;
    if year > 300_000 {
        return None;
    }
    pos = expect_bytes(bytes, pos, b"-")?;
    let month = expect_pair(bytes, pos)?;
    pos += 2;
    pos = expect_bytes(bytes, pos, b"-")?;
    let day = expect_pair(bytes, pos)?;
    pos += 2;
    let mut bc = false;
    if bytes.len() - pos == 3 && &bytes[pos..] == b" BC" {
        bc = true;
        pos += 3;
    }
    if pos != bytes.len() {
        return None;
    }
    Some((year, month, day, bc))
}

fn normalized_date(
    actual_year: i64,
    constructed_year: i64,
    month: i64,
    day: i64,
) -> (i64, i64, i64) {
    let mut year = constructed_year;
    let mut month = month - 1;
    while month < 0 {
        month += 12;
        year -= 1;
    }
    while month > 11 {
        month -= 12;
        year += 1;
    }
    let mut day = day;
    while day > days_in_month(year, month) {
        day -= days_in_month(year, month);
        month += 1;
        if month > 11 {
            month -= 12;
            year += 1;
        }
    }
    while day < 1 {
        if month == 0 {
            month = 11;
            year -= 1;
        } else {
            month -= 1;
        }
        day += days_in_month(year, month);
    }
    let year = if actual_year == constructed_year {
        year
    } else {
        actual_year
    };
    (year, month + 1, day)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        0 | 2 | 4 | 6 | 7 | 9 | 11 => 31,
        _ => 30,
    }
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y / 400 } else { (y - 399) / 400 };
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn local_instant(wall_ms: i64) -> TimestampGroup {
    let Ok(nanos) = u32::try_from(wall_ms.rem_euclid(1000) * 1_000_000) else {
        return TimestampGroup::InvalidDate;
    };
    let Some(utc) = DateTime::from_timestamp(wall_ms.div_euclid(1000), nanos) else {
        return TimestampGroup::InvalidDate;
    };
    match Local.from_local_datetime(&utc.naive_utc()).earliest() {
        Some(local) => {
            TimestampGroup::Instant(local.with_timezone(&chrono::Utc).timestamp_millis())
        }
        None => TimestampGroup::Instant(wall_ms),
    }
}
