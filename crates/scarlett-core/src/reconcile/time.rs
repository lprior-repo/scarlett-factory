pub const DAY_MS: i64 = 86_400_000;

pub fn iso_from_ms(ms: i64) -> String {
    let (year, month, day) = civil_from_days(ms.div_euclid(DAY_MS));
    let rem = ms.rem_euclid(DAY_MS);
    let hour = rem / 3_600_000;
    let minute = rem / 60_000 % 60;
    let second = rem / 1000 % 60;
    let milli = rem % 1000;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

pub fn parse_iso_ms(text: &str) -> Option<i64> {
    let body = text.strip_suffix('Z')?;
    let (date, time) = body.split_once('T')?;
    let mut date_parts = date.split('-');
    let year = parse_unsigned(date_parts.next()?)?;
    let month = parse_unsigned(date_parts.next()?)?;
    let day = parse_unsigned(date_parts.next()?)?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) {
        return None;
    }
    let max_day = match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=max_day).contains(&day) {
        return None;
    }
    let mut time_parts = time.split(':');
    let hour = parse_unsigned(time_parts.next()?)?;
    let minute = parse_unsigned(time_parts.next()?)?;
    let seconds = time_parts.next()?;
    if time_parts.next().is_some() || hour > 23 || minute > 59 {
        return None;
    }
    let (second_text, fraction) = match seconds.split_once('.') {
        Some(parts) => parts,
        None => (seconds, ""),
    };
    let second = parse_unsigned(second_text)?;
    if second > 59 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let milli = fraction
        .bytes()
        .take(3)
        .fold(0_i64, |value, digit| value * 10 + i64::from(digit - b'0'))
        * match fraction.len().min(3) {
            0 => 1000,
            1 => 100,
            2 => 10,
            _ => 1,
        };
    let days = days_from_civil(year, month, day)?;
    let millis = i128::from(days) * i128::from(DAY_MS)
        + i128::from(hour) * 3_600_000
        + i128::from(minute) * 60_000
        + i128::from(second) * 1000
        + i128::from(milli);
    match i64::try_from(millis) {
        Ok(millis) => Some(millis),
        Err(_) => None,
    }
}

fn parse_unsigned(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    match text.parse() {
        Ok(value) => Some(value),
        Err(_) => None,
    }
}

fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let year = i128::from(year);
    let month = i128::from(month);
    let day = i128::from(day);
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    match i64::try_from(era * 146_097 + doe - 719_468) {
        Ok(days) => Some(days),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{iso_from_ms, parse_iso_ms};

    #[test]
    fn rejects_negative_fields_and_impossible_calendar_dates() {
        for timestamp in [
            "2024--1-01T00:00:00Z",
            "2024-01--1T00:00:00Z",
            "2024-01-01T-1:00:00Z",
            "2024-01-01T00:-1:00Z",
            "2024-01-01T00:00:-1Z",
            "2023-02-29T00:00:00Z",
            "2024-04-31T00:00:00Z",
            "2024-13-01T00:00:00Z",
        ] {
            assert_eq!(parse_iso_ms(timestamp), None, "{timestamp}");
        }
        assert!(parse_iso_ms("2024-02-29T00:00:00Z").is_some());
    }

    #[test]
    fn rejects_timestamps_whose_millisecond_value_overflows() {
        for timestamp in [
            "999999999999999999999999-01-01T00:00:00Z",
            "9223372036854775807-01-01T00:00:00Z",
        ] {
            assert_eq!(parse_iso_ms(timestamp), None, "{timestamp}");
        }
    }

    #[test]
    fn parses_and_formats_negative_epoch_times_without_overflow() {
        let timestamp = "1969-12-31T23:59:59.999Z";
        assert_eq!(parse_iso_ms(timestamp), Some(-1));
        assert_eq!(iso_from_ms(-1), timestamp);
    }

    #[test]
    fn parses_the_maximum_i64_millisecond_value_without_overflow() {
        let millis = i64::MAX;
        assert_eq!(parse_iso_ms(&iso_from_ms(millis)), Some(millis));
    }
}
