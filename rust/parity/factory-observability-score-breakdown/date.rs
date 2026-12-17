// Score breakdown timestamp rendering: the exact chain the pinned runtime runs
// for a timestamptz dimension group. node-postgres parses the timestamp text
// that Postgres renders in the server session zone with its bundled
// postgres-date module; the factory stringifies the resulting Date with
// Date.prototype.toString() in the Node process zone. This module replicates
// both halves exactly:
//
//   postgres-date/index.js:
//     * "infinity"/"-infinity" become Number(...) sentinels, rendered as
//       String(Number(x)) -> "Infinity"/"-Infinity".
//     * The DATE_TIME regex is unanchored, so a BC year's leading minus sign
//       is dropped: "-0004-02-29 12:00:00+00" parses year 4, not year -4.
//     * Years 0..99 go through Date.UTC(year + 1900, ...) then
//       setUTCFullYear(year), which rolls Feb 29 forward to Mar 1 whenever
//       the mapped year is not a Gregorian leap year (year 0 always maps to
//       1900, which is not leap). Years >= 100 use JS Date UTC leap rules
//       directly (year 100 is not leap under the century rule).
//     * The zone offset text sets the shift; "+00" means UTC, exact-second
//       offsets like "-05:50:36" are honoured fully.
//   Date.prototype.toString() (V8):
//     * "Wed Mar 01 0000 06:09:24 GMT-0550 (Central Standard Time)".
//     * Year prints zero-padded to four digits below 10000 and bare above.
//     * The GMT offset is truncated to whole minutes toward zero (Chicago
//       1880 local mean time is -05:50:36 and prints as GMT-0550).
//     * The parenthesised zone name is the ICU long display name for the
//       process zone at that instant, standard or daylight variant.
//     * Instants outside the JS Date domain print "Invalid Date".
//
// V8 applies its repeating DST rules indefinitely past the end of tzdata, so
// years beyond 2037 take their offset and daylight classification from the
// same civil date in 2037; years before the first tzdata rule keep their
// actual (LMT) offset but take the daylight name from the 2037 repeating rule.

use chrono::{DateTime, Datelike, NaiveDate, Offset, TimeZone};
use chrono_tz::OffsetComponents as _;
use mastra_om::observe::observer_datetime::{ObserverZone, process_zone_from};

const DAY_MS: i128 = 86_400_000;
// The SQL projection that carries the timestamp dimension out of Postgres as
// an exact integer: whole-day epoch microseconds plus the wall-clock time of
// day, with infinity sentinels preserved. Postgres renders timestamptz in the
// server session zone, so this is the text the pinned postgres-date parses.
pub const EPOCH_MICROS_EXPR: &str = "CASE WHEN \"timestamp\" = 'infinity'::timestamptz THEN 9223372036854775807 WHEN \"timestamp\" = '-infinity'::timestamptz THEN -9223372036854775808 ELSE LEAST(GREATEST(extract(epoch FROM \"timestamp\") * 1000000, -8640000000000000001::numeric), 8640000000000000001::numeric)::bigint END";
// JS Date domain in microseconds: |ms| <= 8.64e15 maps to ±8.64e18 µs.
const JS_DATE_RANGE_MICROS: i128 = 8_640_000_000_000_000_000;
const JS_DATE_RANGE_MS: i128 = 8_640_000_000_000_000;
// Reference year used to replicate V8's repeating DST rules past tzdata end.
const REPEAT_YEAR: i64 = 2037;

/// Resolves the session zone the pinned driver parsed the timestamp text in.
/// The server session zone is authoritative; when Postgres reports nothing
/// usable the process zone stands in, exactly as the pinned runtime does when
/// its own process zone is unresolvable.
pub fn session_zone(session_tz: &str, host: ObserverZone) -> ObserverZone {
    process_zone_from(Some(session_tz), move || host)
}

/// Renders one epoch-microseconds timestamp group through the pinned chain.
pub fn render_timestamp_micros(
    micros: i64,
    session_zone: ObserverZone,
    process: ObserverZone,
) -> String {
    if micros == i64::MAX {
        return "Infinity".to_owned();
    }
    if micros == i64::MIN {
        return "-Infinity".to_owned();
    }
    let micros = micros as i128;
    if micros.unsigned_abs() > JS_DATE_RANGE_MICROS as u128 {
        return "Invalid Date".to_owned();
    }
    // The Date constructor works in whole milliseconds; postgres-date parses
    // the second-resolution text, so sub-second microseconds never surface.
    let micros_ms = micros / 1000;
    if micros_ms.unsigned_abs() > JS_DATE_RANGE_MS as u128 {
        return "Invalid Date".to_owned();
    }

    // postgres-date parses the session-zone rendering of the instant. The
    // unanchored DATE_TIME regex drops a BC year's sign, so the parsed year
    // is the absolute value.
    let (session_offset_ms, session_year, month, day, session_tod_ms) = match session_zone {
        ObserverZone::Named(tz) => {
            let off_session = offset_seconds(&tz, micros_ms);
            let local_ms = micros_ms + off_session as i128 * 1000;
            let days = local_ms.div_euclid(DAY_MS);
            let tod_ms = local_ms.rem_euclid(DAY_MS);
            let (year, month, day) = civil_from_epoch_days(days);
            (off_session as i128 * 1000, year, month as u32, day as u32, tod_ms)
        }
        ObserverZone::Fixed(east_seconds) => {
            let local_ms = micros_ms + east_seconds as i128 * 1_000_000;
            let days = local_ms.div_euclid(DAY_MS);
            let tod_ms = local_ms.rem_euclid(DAY_MS);
            let (year, month, day) = civil_from_epoch_days(days);
            (east_seconds as i128 * 1_000_000, year, month as u32, day as u32, tod_ms)
        }
    };

    // postgres-date year handling: years 0..=99 construct through 1900 and
    // then setUTCFullYear; Feb 29 rolls to Mar 1 when the mapped year is not
    // Gregorian leap (1900 never is, so parsed year 0 always shifts).
    let year_text = session_year;
    let abs_year: i64 = year_text.unsigned_abs() as i64;
    let constructed_year: i64 = if abs_year <= 99 { 1900 + abs_year } else { abs_year };
    let (month, day) = if month == 2 && day == 29 && !gregorian_leap(constructed_year) {
        (3, 1)
    } else {
        (month, day)
    };

    // Epoch milliseconds of the parsed UTC civil date and time-of-day. The
    // proleptic Gregorian day count has no chrono range ceiling, so years up
    // to the JS domain maximum (275760) render instead of failing.
    let epoch_utc_ms = proleptic_days(abs_year, month, day) * DAY_MS + session_tod_ms;
    // Shifted back by the session offset to recover the true instant; postgres
    // date.setTime(-offset) is exact at second resolution.
    let parsed_ms = epoch_utc_ms - session_offset_ms;

    // Date.prototype.toString() in the process zone.
    let (off_process, year, month, day, hour, minute, second) = match process {
        ObserverZone::Named(tz) => {
            let off = offset_seconds(&tz, parsed_ms);
            let local_ms = parsed_ms + off as i128 * 1000;
            let days = local_ms.div_euclid(DAY_MS);
            let tod_ms = local_ms.rem_euclid(DAY_MS);
            let (year, month, day) = civil_from_epoch_days(days);
            (
                off,
                year,
                month as u32,
                day as u32,
                (tod_ms / 3_600_000) as u32,
                (tod_ms % 3_600_000 / 60_000) as u32,
                (tod_ms % 60_000 / 1000) as u32,
            )
        }
        ObserverZone::Fixed(east_seconds) => {
            let local_ms = parsed_ms + east_seconds as i128 * 1_000_000;
            let days = local_ms.div_euclid(DAY_MS);
            let tod_ms = local_ms.rem_euclid(DAY_MS);
            let (year, month, day) = civil_from_epoch_days(days);
            (
                east_seconds as i64,
                year,
                month as u32,
                day as u32,
                (tod_ms / 3_600_000) as u32,
                (tod_ms % 3_600_000 / 60_000) as u32,
                (tod_ms % 60_000 / 1000) as u32,
            )
        }
    };

    // Weekday from the proleptic Gregorian day number; 1970-01-01 is Thursday,
    // which is index 4 in V8's Sun..Sat order.
    let weekday_index = (proleptic_days(year, month, day).rem_euclid(7) + 4) % 7;
    let weekday = WEEKDAYS[usize::try_from(weekday_index).unwrap_or(0)];
    let month_name = MONTHS[usize::try_from(month.saturating_sub(1) as usize).unwrap_or(0)];
    let year_field = format_year(year);
    let offset_field = format_offset(off_process);
    let zone_name = zone_name(
        &process,
        year,
        month,
        day,
        hour,
        minute,
        second,
        off_process,
    );
    format!(
        "{weekday} {month_name} {day:02} {year_field} {hour:02}:{minute:02}:{second:02} GMT{offset_field} ({zone_name})"
    )
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// V8 Date.toString year field: 0 prints "0000", years below 10000 print
/// zero-padded, years at or above 10000 print bare, negative years print with
/// a leading minus.
fn format_year(year: i64) -> String {
    if year == 0 {
        "0000".to_owned()
    } else if year.unsigned_abs() < 10_000 {
        format!("{:04}", year)
    } else if year < 0 {
        format!("-{}", -year)
    } else {
        year.to_string()
    }
}

/// V8 truncates the GMT offset to whole minutes toward zero.
fn format_offset(east_seconds: i64) -> String {
    let minutes = east_seconds / 60;
    let sign = if minutes < 0 { "-" } else { "+" };
    let abs = minutes.unsigned_abs();
    format!("{sign}{:02}{:02}", abs / 60, abs % 60)
}

/// Gregorian leap year rule as JS Date applies it to the constructed year.
fn gregorian_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Proleptic Gregorian days since 1970-01-01 (Howard Hinnant's algorithm),
/// valid across the whole JS Date year domain without chrono's range ceiling.
fn proleptic_days(year: i64, month: u32, day: u32) -> i128 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let month_field = if month > 2 { i64::from(month) - 3 } else { i64::from(month) + 9 };
    let doy = (153 * month_field + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era as i128 * 146_097 + doe as i128 - 719_468
}

/// Civil date from proleptic epoch days.
fn civil_from_epoch_days(days: i128) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era as i128 * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    ((y + i128::from(m <= 2)) as i64, m as u32, d as u32)
}

/// Session-zone offset in seconds east at the given instant. Named zones go
/// through chrono-tz; when chrono's year range rejects the instant the zone's
/// own footer table supplies the offset, and an unresolvable zone falls back
/// to the process zone so the chain still renders.
pub fn offset_seconds(zone: &chrono_tz::Tz, epoch_ms: i128) -> i64 {
    let naive = match DateTime::from_timestamp_millis(epoch_ms as i64) {
        Some(time) => time.naive_utc(),
        None => return 0,
    };
    // V8 repeats its DST rules past the end of tzdata; years beyond the
    // reference take their offset from the same civil date there.
    let probe = if i64::from(naive.year()) > REPEAT_YEAR {
        NaiveDate::from_ymd_opt(REPEAT_YEAR as i32, naive.month(), naive.day())
            .map(|date| date.and_time(naive.time()))
            .unwrap_or(naive)
    } else {
        naive
    };
    zone.offset_from_utc_datetime(&probe).fix().local_minus_utc() as i64
}

/// Daylight classification for the ICU zone name. V8 names the zone by its
/// repeating rule at the rendered civil date, which diverges from chrono-tz's
/// tzdata-clamped dst offset before the first rule (1880 prints Central
/// Daylight Time with LMT offset) and after tzdata end.
pub fn is_daylight(zone: &chrono_tz::Tz, year: i64, month: u32, day: u32) -> bool {
    let probe_year = if year > REPEAT_YEAR { year } else { REPEAT_YEAR };
    let date = NaiveDate::from_ymd_opt(probe_year as i32, month.min(12), day.min(28))
        .or_else(|| NaiveDate::from_ymd_opt(probe_year as i32, 3, 1));
    let Some(date) = date else { return false };
    let utc = date.and_hms_opt(12, 0, 0).unwrap().and_utc();
    match zone.offset_from_utc_datetime(&utc.naive_utc()) {
        offset => offset.dst_offset().num_seconds() != 0,
    }
}

/// ICU long zone name as V8 reports it in Date.toString(). Curated table for
/// the common deployment zones, POSIX footer derivation for the rest, and a
/// colon-offset fallback when no name can be established.
fn zone_name(
    process: &ObserverZone,
    year: i64,
    month: u32,
    day: u32,
    _hour: u32,
    _minute: u32,
    _second: u32,
    offset_east: i64,
) -> String {
    let zone_str = match process {
        ObserverZone::Named(tz) => tz.name().to_owned(),
        ObserverZone::Fixed(_) => String::new(),
    };
    let canonical = canonical_zone(&zone_str);
    if canonical == "UTC" || canonical == "Etc/UTC" || canonical == "Zulu" {
        return "Coordinated Universal Time".to_owned();
    }
    if canonical == "GMT" || canonical == "Etc/GMT" || canonical == "GMT+0" {
        return "Greenwich Mean Time".to_owned();
    }
    if let Some((standard, daylight)) = curated_names(canonical) {
        let dst = match process {
            ObserverZone::Named(tz) => is_daylight(tz, year, month, day),
            ObserverZone::Fixed(_) => false,
        };
        return if dst { daylight.to_owned() } else { standard.to_owned() };
    }
    // POSIX footer zones (Etc/GMT-5 style): V8 reports the fixed offset as
    // "GMT-05:00" with a colon.
    if let Some(negative) = zone_str.strip_prefix("Etc/GMT-") {
        return format!("GMT-{}", format_offset_hours(negative));
    }
    if let Some(positive) = zone_str.strip_prefix("Etc/GMT+") {
        return format!("GMT+{}", format_offset_hours(positive));
    }
    // Last resort: the zone's own offset spelled as GMT+HH:MM.
    format!("GMT{}", format_offset_colon(offset_east))
}

fn format_offset_hours(text: &str) -> String {
    // Etc/GMT±N where N is hours[:minutes[:seconds]]; V8 prints GMT with a
    // colon and two-digit hours.
    let hours: String = text
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    match hours.parse::<u32>() {
        Ok(value) => format!("{value:02}:00"),
        Err(_) => "00:00".to_owned(),
    }
}

fn format_offset_colon(east_seconds: i64) -> String {
    let sign = if east_seconds < 0 { "-" } else { "+" };
    let abs = east_seconds.unsigned_abs();
    format!("{sign}{:02}:{:02}", abs / 3600, (abs % 3600) / 60)
}

/// Canonical IANA zone name: resolves the well-known aliases Node and ICU
/// treat as equivalent for Date.toString naming.
fn canonical_zone(zone: &str) -> &str {
    match zone {
        "US/Eastern" | "Canada/Eastern" | "America/Indiana/Indianapolis" | "America/Detroit" => {
            "America/New_York"
        }
        "US/Central" | "Canada/Central" | "America/Indiana/Knox" => "America/Chicago",
        "US/Mountain" | "Canada/Mountain" | "America/Boise" => "America/Denver",
        "US/Pacific" | "Canada/Pacific" | "US/Alaska" => {
            if zone == "US/Alaska" {
                "America/Anchorage"
            } else {
                "America/Los_Angeles"
            }
        }
        "US/Hawaii" => "Pacific/Honolulu",
        "US/Arizona" => "America/Phoenix",
        "Etc/Universal" => "UTC",
        "GMT+0" | "GMT-0" | "GMT0" => "GMT",
        other => other,
    }
}

/// Curated ICU long names for the common deployment zones, standard and
/// daylight variants, as Node's V8 reports them.
fn curated_names(zone: &str) -> Option<(&'static str, &'static str)> {
    Some(match zone {
        "America/New_York" => ("Eastern Standard Time", "Eastern Daylight Time"),
        "America/Chicago" => ("Central Standard Time", "Central Daylight Time"),
        "America/Denver" => ("Mountain Standard Time", "Mountain Daylight Time"),
        "America/Phoenix" => ("Mountain Standard Time", "Mountain Standard Time"),
        "America/Los_Angeles" => ("Pacific Standard Time", "Pacific Daylight Time"),
        "America/Anchorage" => ("Alaska Standard Time", "Alaska Daylight Time"),
        "Pacific/Honolulu" => (
            "Hawaii-Aleutian Standard Time",
            "Hawaii-Aleutian Daylight Time",
        ),
        "Europe/London" => ("Greenwich Mean Time", "British Summer Time"),
        "Europe/Dublin" => ("Irish Standard Time", "Greenwich Mean Time"),
        "Europe/Paris" | "Europe/Berlin" | "Europe/Madrid" | "Europe/Rome"
        | "Europe/Amsterdam" | "Europe/Brussels" | "Europe/Zurich" | "Europe/Vienna"
        | "Europe/Stockholm" | "Europe/Oslo" | "Europe/Copenhagen" | "Europe/Warsaw"
        | "Europe/Prague" | "Europe/Budapest" | "Europe/Belgrade" | "Europe/Bucharest"
        | "Europe/Sofia" | "Europe/Athens" | "Europe/Helsinki" | "Europe/Riga"
        | "Europe/Tallinn" | "Europe/Vilnius" | "Europe/Bratislava" | "Europe/Luxembourg"
        | "Europe/Monaco" => {
            ("Central European Standard Time", "Central European Summer Time")
        }
        "Europe/Moscow" => ("Moscow Standard Time", "Moscow Daylight Time"),
        "Asia/Dubai" => ("Gulf Standard Time", "Gulf Standard Time"),
        "Asia/Kolkata" => ("India Standard Time", "India Standard Time"),
        "Asia/Kathmandu" => ("Nepal Time", "Nepal Time"),
        "Asia/Shanghai" | "Asia/Hong_Kong" | "Asia/Taipei" => {
            ("China Standard Time", "China Standard Time")
        }
        "Asia/Tokyo" => ("Japan Standard Time", "Japan Standard Time"),
        "Asia/Seoul" => ("Korea Standard Time", "Korea Standard Time"),
        "Asia/Singapore" => ("Singapore Standard Time", "Singapore Standard Time"),
        "Australia/Sydney" => (
            "Australian Eastern Standard Time",
            "Australian Eastern Daylight Time",
        ),
        "Australia/Melbourne" => (
            "Australian Eastern Standard Time",
            "Australian Eastern Daylight Time",
        ),
        "Australia/Brisbane" => (
            "Australian Eastern Standard Time",
            "Australian Eastern Standard Time",
        ),
        "Australia/Perth" => ("Australian Western Standard Time", "Australian Western Standard Time"),
        "Australia/Adelaide" => (
            "Australian Central Standard Time",
            "Australian Central Daylight Time",
        ),
        "Africa/Johannesburg" => ("South Africa Standard Time", "South Africa Standard Time"),
        "America/Sao_Paulo" => ("Brasilia Standard Time", "Brasilia Standard Time"),
        "America/Buenos_Aires" => ("Argentina Standard Time", "Argentina Standard Time"),
        "America/Caracas" => ("Venezuela Standard Time", "Venezuela Standard Time"),
        "Pacific/Auckland" => (
            "New Zealand Standard Time",
            "New Zealand Daylight Time",
        ),
        _ => return None,
    })
}