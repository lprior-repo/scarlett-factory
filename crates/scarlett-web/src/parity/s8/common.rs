use std::collections::BTreeMap;

use percent_encoding::percent_decode_str;
use wasm_bindgen::{JsCast, JsValue};

use super::api::encode;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueryParams(pub BTreeMap<String, String>);

impl QueryParams {
    pub fn parse(query: &str) -> Self {
        let mut values = BTreeMap::new();
        for pair in query.trim_start_matches('?').split('&') {
            if pair.is_empty() {
                continue;
            }
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            values.insert(decode(key), decode(value));
        }
        Self(values)
    }

    pub fn from_location(location: &str) -> Self {
        Self::parse(
            location
                .split_once('?')
                .map(|(_, query)| query)
                .unwrap_or(""),
        )
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    pub fn value(&self, key: &str) -> String {
        self.get(key).unwrap_or_default().to_owned()
    }

    pub fn update(&self, changes: &[(&str, Option<String>)]) -> String {
        let mut next = self.0.clone();
        for (key, value) in changes {
            match value.as_deref().filter(|value| !value.is_empty()) {
                Some(value) => {
                    next.insert((*key).to_owned(), value.to_owned());
                }
                None => {
                    next.remove(*key);
                }
            }
        }
        next.iter()
            .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
            .collect::<Vec<_>>()
            .join("&")
    }
}

fn decode(value: &str) -> String {
    percent_decode_str(&value.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned()
}

pub fn with_query(path: &str, query: &str) -> String {
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    }
}

pub fn format_timestamp(milliseconds: i64) -> String {
    if milliseconds <= 0 {
        return "—".to_owned();
    }
    js_sys::Date::new(&JsValue::from_f64(milliseconds as f64))
        .to_locale_string("en-US", &JsValue::UNDEFINED)
        .dyn_into::<js_sys::JsString>()
        .ok()
        .and_then(|date| date.as_string())
        .unwrap_or_else(|| milliseconds.to_string())
}

pub fn format_duration(milliseconds: Option<i64>) -> String {
    let Some(milliseconds) = milliseconds.filter(|milliseconds| *milliseconds >= 0) else {
        return "—".to_owned();
    };
    if milliseconds < 1_000 {
        return format!("{milliseconds}ms");
    }
    let seconds = milliseconds as f64 / 1_000.0;
    if seconds < 60.0 {
        return format!("{:.3}", seconds)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
            + "s";
    }
    let whole_seconds = milliseconds / 1_000;
    let minutes = whole_seconds / 60;
    if minutes < 60 {
        let remainder = whole_seconds % 60;
        return if remainder == 0 {
            format!("{minutes}m")
        } else {
            format!("{minutes}m {remainder}s")
        };
    }
    let hours = minutes / 60;
    if hours < 24 {
        let remainder = minutes % 60;
        return if remainder == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {remainder}m")
        };
    }
    let days = hours / 24;
    let remainder = hours % 24;
    if remainder == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {remainder}h")
    }
}

pub fn signed_duration(milliseconds: i64) -> String {
    if milliseconds == 0 {
        return format_duration(Some(0));
    }
    let sign = if milliseconds > 0 { "+" } else { "-" };
    format!(
        "{sign}{}",
        format_duration(milliseconds.unsigned_abs().try_into().ok())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_round_trip_preserves_filters_and_decodes_values() {
        let params = QueryParams::parse("search=Fix+Build&repo=acme%2Forders&page=2");
        assert_eq!(params.value("search"), "Fix Build");
        assert_eq!(params.value("repo"), "acme/orders");
        let query = params.update(&[("page", None), ("status", Some("running".into()))]);
        assert_eq!(
            query,
            "repo=acme%2Forders&search=Fix%20Build&status=running"
        );
    }

    #[test]
    fn schedule_duration_matches_upstream_units() {
        assert_eq!(format_duration(Some(1200)), "1.2s");
        assert_eq!(format_duration(Some(61_000)), "1m 1s");
        assert_eq!(format_duration(Some(-1)), "—");
        assert_eq!(signed_duration(45_000), "+45s");
        assert_eq!(signed_duration(-45_000), "-45s");
    }
}
