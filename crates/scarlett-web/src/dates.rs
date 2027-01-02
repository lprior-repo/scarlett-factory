use js_sys::{Array, Date, Intl::DateTimeFormat, Object, Reflect};
use wasm_bindgen::JsValue;

thread_local! {
    static MONTH_DAY: DateTimeFormat = formatter(false);
    static MONTH_DAY_YEAR: DateTimeFormat = formatter(true);
    static DECISION_TIME: DateTimeFormat = {
        let options = Object::new();
        let _ = Reflect::set(&options, &"dateStyle".into(), &"medium".into());
        let _ = Reflect::set(&options, &"timeStyle".into(), &"short".into());
        DateTimeFormat::new(&Array::new(), &options)
    };
}

fn formatter(include_year: bool) -> DateTimeFormat {
    let options = Object::new();
    for (key, value) in [("month", "short"), ("day", "numeric")] {
        let _ = Reflect::set(&options, &key.into(), &value.into());
    }
    if include_year {
        let _ = Reflect::set(&options, &"year".into(), &"numeric".into());
    }
    DateTimeFormat::new(&Array::new(), &options)
}

fn calendar_date(date: &Date, include_year: bool) -> String {
    let format = if include_year {
        &MONTH_DAY_YEAR
    } else {
        &MONTH_DAY
    };
    format.with(|format| format_date(format, date).unwrap_or_default())
}

fn format_date(format: &DateTimeFormat, date: &Date) -> Option<String> {
    format
        .format()
        .call1(&JsValue::UNDEFINED, date)
        .ok()
        .and_then(|text| text.as_string())
}

pub(super) fn decision_time(iso: &str) -> String {
    if cfg!(not(target_arch = "wasm32")) {
        return iso.into();
    }
    let date = Date::new(&JsValue::from_str(iso));
    DECISION_TIME
        .with(|format| format_date(format, &date))
        .unwrap_or_else(|| iso.into())
}

pub(super) fn queue_time(iso: &str, now: &Date) -> String {
    let timestamp = Date::parse(iso);
    if !timestamp.is_finite() {
        return String::new();
    }
    let elapsed = now.get_time() - timestamp;
    if elapsed < 0.0 {
        return format_update_time(timestamp, now, elapsed);
    }
    let minutes = (elapsed / 60_000.0).floor();
    if minutes < 1.0 {
        return "just now".into();
    }
    if minutes < 60.0 {
        return format!("{minutes:.0}m");
    }
    let hours = (elapsed / 3_600_000.0).floor();
    if hours < 24.0 {
        return format!("{hours:.0}h");
    }
    let then = Date::new(&JsValue::from_f64(timestamp));
    let offset_minutes = then.get_timezone_offset() - now.get_timezone_offset();
    let days = queue_day_count(elapsed, offset_minutes);
    if days < 7.0 {
        return format!("{days:.0}d");
    }
    calendar_date(&then, then.get_full_year() != now.get_full_year())
}

pub(super) fn updated_time(iso: &str, now: &Date) -> String {
    let timestamp = Date::parse(iso);
    if !timestamp.is_finite() {
        return String::new();
    }
    format_update_time(timestamp, now, now.get_time() - timestamp)
}

fn format_update_time(timestamp: f64, now: &Date, elapsed: f64) -> String {
    if let Some(relative) = relative_update_time(elapsed) {
        return relative;
    }
    let then = Date::new(&JsValue::from_f64(timestamp));
    calendar_date(&then, then.get_full_year() != now.get_full_year())
}

fn relative_update_time(elapsed: f64) -> Option<String> {
    let distance = elapsed.abs();
    if distance < 5_000.0 {
        return Some("just now".into());
    }
    for (limit, unit_size, unit) in [
        (60_000.0, 1_000.0, 's'),
        (3_600_000.0, 60_000.0, 'm'),
        (86_400_000.0, 3_600_000.0, 'h'),
        (604_800_000.0, 86_400_000.0, 'd'),
    ] {
        if distance < limit {
            let count = (distance / unit_size).floor();
            return Some(if elapsed > 0.0 {
                format!("{count:.0}{unit} ago")
            } else {
                format!("in {count:.0}{unit}")
            });
        }
    }
    None
}

fn queue_day_count(elapsed_ms: f64, offset_minutes: f64) -> f64 {
    // This display branch is reached only after at least 24 elapsed hours.
    ((elapsed_ms + offset_minutes * 60_000.0) / 86_400_000.0)
        .floor()
        .max(1.0)
}

#[cfg(test)]
mod tests {
    use super::{queue_day_count, relative_update_time};

    #[test]
    fn future_queue_age_uses_direction_while_tolerating_small_clock_skew() {
        assert_eq!(relative_update_time(-4_999.0).as_deref(), Some("just now"));
        assert_eq!(relative_update_time(-5_000.0).as_deref(), Some("in 5s"));
        assert_eq!(relative_update_time(-120_000.0).as_deref(), Some("in 2m"));
        assert_eq!(relative_update_time(120_000.0).as_deref(), Some("2m ago"));
        assert_eq!(relative_update_time(-604_800_000.0), None);
    }

    #[test]
    fn relative_update_time_exact_boundaries_and_non_finite() {
        let cases: &[(f64, Option<&str>)] = &[
            (0.0, Some("just now")),
            (-0.0, Some("just now")),
            (4_999.0, Some("just now")),
            (5_000.0, Some("5s ago")),
            (59_999.0, Some("59s ago")),
            (-59_999.0, Some("in 59s")),
            (60_000.0, Some("1m ago")),
            (-60_000.0, Some("in 1m")),
            (3_599_999.0, Some("59m ago")),
            (-3_599_999.0, Some("in 59m")),
            (3_600_000.0, Some("1h ago")),
            (-3_600_000.0, Some("in 1h")),
            (86_399_999.0, Some("23h ago")),
            (-86_399_999.0, Some("in 23h")),
            (86_400_000.0, Some("1d ago")),
            (-86_400_000.0, Some("in 1d")),
            (604_799_999.0, Some("6d ago")),
            (-604_799_999.0, Some("in 6d")),
            (604_800_000.0, None),
            (f64::NAN, None),
            (f64::INFINITY, None),
            (f64::NEG_INFINITY, None),
        ];
        for &(elapsed, expected) in cases {
            assert_eq!(
                relative_update_time(elapsed).as_deref(),
                expected,
                "elapsed={elapsed:?}"
            );
        }
    }

    #[test]
    fn queue_age_after_a_day_never_shows_zero_days() {
        let day = 86_400_000.0;
        let hour = 3_600_000.0;
        // America/Chicago: 2026-10-31 12:00 CDT to 2026-11-01 11:00 CST.
        // That is 24 elapsed hours, but only 23 local hours.
        assert_eq!(queue_day_count(day, -60.0), 1.0);
        assert_eq!(queue_day_count(day + hour, -60.0), 1.0);
        assert_eq!(queue_day_count(day, 60.0), 1.0);
        assert_eq!(queue_day_count(day * 2.0, 0.0), 2.0);
        assert_eq!(queue_day_count(day * 7.0, 0.0), 7.0);
        assert_eq!(queue_day_count(day * 7.0, -60.0), 6.0);
        assert_eq!(queue_day_count(day * 7.0 - hour, 60.0), 7.0);
    }
}
