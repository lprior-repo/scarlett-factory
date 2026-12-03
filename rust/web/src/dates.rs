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
    // Full local days need not be 24 hours at a clock change.
    let offset = (then.get_timezone_offset() - now.get_timezone_offset()) * 60_000.0;
    let days = ((elapsed + offset) / 86_400_000.0).floor();
    if days < 7.0 {
        return format!("{days:.0}d");
    }
    calendar_date(&then, false)
}

pub(super) fn updated_time(iso: &str, now: &Date) -> String {
    let timestamp = Date::parse(iso);
    if !timestamp.is_finite() {
        return String::new();
    }
    let elapsed = now.get_time() - timestamp;
    let distance = elapsed.abs();
    if distance < 5_000.0 {
        return "just now".into();
    }
    for (limit, unit_size, unit) in [
        (60_000.0, 1_000.0, 's'),
        (3_600_000.0, 60_000.0, 'm'),
        (86_400_000.0, 3_600_000.0, 'h'),
        (604_800_000.0, 86_400_000.0, 'd'),
    ] {
        if distance < limit {
            let count = (distance / unit_size).floor();
            return if elapsed > 0.0 {
                format!("{count:.0}{unit} ago")
            } else {
                format!("in {count:.0}{unit}")
            };
        }
    }
    let then = Date::new(&JsValue::from_f64(timestamp));
    calendar_date(&then, then.get_full_year() != now.get_full_year())
}
