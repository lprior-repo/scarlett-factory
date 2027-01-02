use std::borrow::Cow;

use chrono::{TimeZone, Utc};
use serde_json::Value;

use scarlett_core::contracts::workflow_mapping_template::{TemplateContext, resolve_template};
use scarlett_core::contracts::workflow_recovery::{timer_duration_from_ms, timer_duration_until};

pub(super) fn wake_at(
    entry: &Value,
    started_at_ms: i64,
    now_ms: i64,
) -> Result<Option<i64>, String> {
    let elapsed_ms = now_ms.saturating_sub(started_at_ms).max(0) as f64;
    match entry.get("type").and_then(Value::as_str) {
        Some("sleep") => {
            let duration = entry
                .get("duration")
                .and_then(Value::as_f64)
                .ok_or_else(|| "Sleep duration is not a number".to_owned())?;
            timer_duration_from_ms(duration).map_err(|error| error.to_string())?;
            let remaining = (duration - elapsed_ms).max(0.0);
            if remaining == 0.0 {
                return Ok(None);
            }
            let delay = remaining.ceil().min(i64::MAX as f64) as i64;
            Ok(Some(now_ms.saturating_add(delay)))
        }
        Some("parallel") => {
            let children = entry
                .get("steps")
                .and_then(Value::as_array)
                .ok_or_else(|| "Parallel steps must be an array".to_owned())?;
            let mut wake = None;
            for child in children {
                if let Some(child_wake) = wake_at(child, started_at_ms, now_ms)? {
                    wake = Some(wake.map_or(child_wake, |current: i64| current.max(child_wake)));
                }
            }
            Ok(wake)
        }
        Some("sleepUntil") => {
            let date = entry
                .get("date")
                .and_then(Value::as_str)
                .ok_or_else(|| "sleepUntil requires an ISO date".to_owned())?;
            let at = chrono::DateTime::parse_from_rfc3339(date)
                .map_err(|_| "sleepUntil requires an ISO date".to_owned())?
                .with_timezone(&Utc);
            let wake = at.timestamp_millis().saturating_add(i64::from(at.timestamp_subsec_nanos() % 1_000_000 != 0));
            if wake <= now_ms {
                Ok(None)
            } else {
                Ok(Some(wake))
            }
        }
        Some("mapping") | None | Some(_) => Ok(None),
    }
}

pub(super) fn anchored_entry(
    entry: &Value,
    started_at_ms: i64,
    now_ms: i64,
) -> Result<Cow<'_, Value>, String> {
    let elapsed_ms = now_ms.saturating_sub(started_at_ms).max(0) as f64;
    anchor(entry, elapsed_ms, now_ms)
}

pub(super) fn fixed_timer<'a>(
    entry: &'a Value,
    recorded: Option<&str>,
    input: &Value,
    execution: &super::Execution,
) -> (Cow<'a, Value>, Option<String>) {
    let template = entry
        .get("date")
        .and_then(Value::as_str)
        .filter(|_| entry.get("type").and_then(Value::as_str) == Some("sleepUntil"))
        .filter(|date| date.contains("${"));
    let Some(template) = template else {
        return (Cow::Borrowed(entry), None);
    };
    let date = match recorded {
        Some(date) => date.to_owned(),
        None => match resolve_date(template, input, execution) {
            Some(date) => date,
            None => return (Cow::Borrowed(entry), None),
        },
    };
    let Some(object) = entry.as_object() else {
        return (Cow::Borrowed(entry), None);
    };
    if chrono::DateTime::parse_from_rfc3339(&date).is_err() {
        return (Cow::Borrowed(entry), None);
    }
    let mut object = object.clone();
    object.insert("date".to_owned(), Value::String(date.clone()));
    (Cow::Owned(Value::Object(object)), Some(date))
}

fn resolve_date(template: &str, input: &Value, execution: &super::Execution) -> Option<String> {
    let empty = serde_json::Map::new();
    let request_context = execution.request_context.as_object().unwrap_or(&empty);
    resolve_template(
        template,
        TemplateContext {
            input_data: Some(input),
            init_data: Some(&execution.init_data),
            state: Some(&execution.state),
            request_context,
        },
        &execution.step_results,
    )
    .ok()
}

fn anchor(entry: &Value, elapsed_ms: f64, now_ms: i64) -> Result<Cow<'_, Value>, String> {
    let kind = entry.get("type").and_then(Value::as_str);
    match kind {
        Some("sleep") => {
            let duration = entry
                .get("duration")
                .and_then(Value::as_f64)
                .ok_or_else(|| "Sleep duration is not a number".to_owned())?;
            timer_duration_from_ms(duration).map_err(|error| error.to_string())?;
            let remaining = (duration - elapsed_ms).max(0.0);
            if remaining == duration {
                return Ok(Cow::Borrowed(entry));
            }
            let number = serde_json::Number::from_f64(remaining)
                .ok_or_else(|| "Sleep duration is not a finite number".to_owned())?;
            let mut object = entry
                .as_object()
                .ok_or_else(|| "Sleep entry must be an object".to_owned())?
                .clone();
            object.insert("duration".to_owned(), Value::Number(number));
            Ok(Cow::Owned(Value::Object(object)))
        }
        Some("parallel") => {
            let children = entry
                .get("steps")
                .and_then(Value::as_array)
                .ok_or_else(|| "Parallel steps must be an array".to_owned())?;
            let mut anchored = Vec::with_capacity(children.len());
            let mut changed = false;
            for child in children {
                let value = anchor(child, elapsed_ms, now_ms)?;
                changed |= matches!(value, Cow::Owned(_));
                anchored.push(value);
            }
            if !changed {
                return Ok(Cow::Borrowed(entry));
            }
            let mut object = entry
                .as_object()
                .ok_or_else(|| "Parallel entry must be an object".to_owned())?
                .clone();
            object.insert(
                "steps".to_owned(),
                Value::Array(anchored.into_iter().map(Cow::into_owned).collect()),
            );
            Ok(Cow::Owned(Value::Object(object)))
        }
        Some("sleepUntil") => {
            let date = entry
                .get("date")
                .and_then(Value::as_str)
                .ok_or_else(|| "sleepUntil requires an ISO date".to_owned())?;
            let now = Utc
                .timestamp_millis_opt(now_ms)
                .single()
                .ok_or_else(|| "Current time is outside the supported range".to_owned())?;
            timer_duration_until(date, now).map_err(|error| error.to_string())?;
            Ok(Cow::Borrowed(entry))
        }
        Some("mapping") | None | Some(_) => Ok(Cow::Borrowed(entry)),
    }
}

#[cfg(test)]
mod tests {
    use super::anchored_entry;
    use serde_json::json;

    #[test]
    fn wake_at_reports_only_unfinished_timers() {
        let now = 1_000;
        assert_eq!(
            super::wake_at(&json!({"type":"sleep","duration":5000.0}), 0, now).unwrap(),
            Some(5_000)
        );
        assert_eq!(
            super::wake_at(&json!({"type":"sleep","duration":500.0}), 0, now).unwrap(),
            None
        );
        assert_eq!(
            super::wake_at(
                &json!({"type":"parallel","steps":[
                    {"type":"mapping"},
                    {"type":"sleep","duration":9000.0}
                ]}),
                0,
                now
            )
            .unwrap(),
            Some(9_000)
        );
        assert_eq!(
            super::wake_at(&json!({"type":"mapping"}), 0, now).unwrap(),
            None
        );
    }
    #[test]
    fn absolute_wake_never_precedes_a_fractional_millisecond_deadline() {
        let entry = json!({"type":"sleepUntil", "date":"1970-01-01T00:00:01.000001Z"});
        assert_eq!(super::wake_at(&entry, 0, 1_000).unwrap(), Some(1_001));
        assert_eq!(super::wake_at(&entry, 0, 1_001).unwrap(), None);
    }

    #[test]
    fn expired_and_partial_relative_sleeps_are_reanchored() {
        let entry = json!({"type":"sleep", "id":"s", "duration":1000.5});
        assert_eq!(anchored_entry(&entry, 100, 1_200).unwrap()["duration"], 0.0);
        assert_eq!(anchored_entry(&entry, 100, 600).unwrap()["duration"], 500.5);
    }

    #[test]
    fn parallel_reanchors_only_relative_children() {
        let entry = json!({"type":"parallel", "steps":[
            {"type":"sleep", "duration":1000},
            {"type":"sleepUntil", "date":"2030-01-01T00:00:00Z"},
            {"type":"mapping", "mapConfig":"x"}
        ]});
        let anchored = anchored_entry(&entry, 100, 350).unwrap();
        assert_eq!(anchored["steps"][0]["duration"], 750.0);
        assert_eq!(anchored["steps"][1]["date"], "2030-01-01T00:00:00Z");
        assert_eq!(anchored["steps"][2]["mapConfig"], "x");
    }

    #[test]
    fn rollback_and_extreme_clocks_do_not_increase_elapsed_time() {
        let entry = json!({"type":"sleep", "duration":1000});
        assert_eq!(
            anchored_entry(&entry, 1000, 999).unwrap()["duration"],
            1000.0
        );
        assert_eq!(
            anchored_entry(&entry, i64::MAX, i64::MIN).unwrap()["duration"],
            1000.0
        );
    }

    #[test]
    fn invalid_relative_durations_are_rejected() {
        for duration in [json!(-1), json!(f64::INFINITY), json!(f64::NAN)] {
            let entry = json!({"type":"sleep", "duration":duration});
            assert!(anchored_entry(&entry, 0, 0).is_err());
        }
    }
}
