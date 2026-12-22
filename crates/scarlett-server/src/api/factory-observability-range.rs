//! Scarlett transports range filters as JSON-encoded query parameters.
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::postgres::types::PgRange;
use std::ops::Bound;

pub(super) type Range = PgRange<DateTime<Utc>>;

pub(super) fn parse(field: &str, raw: Option<&str>) -> Result<Option<Range>, Value> {
    let Some(raw) = raw else { return Ok(None) };
    let invalid = |suffix: &str| json!({"error":"Invalid query parameters","issues":[{"field":format!("{field}{suffix}"),"message":"Invalid date range"}]});
    let value = serde_json::from_str::<Value>(raw).map_err(|_| invalid(""))?;
    let fields = value.as_object().ok_or_else(|| invalid(""))?;
    let bound = |key: &str| -> Result<Bound<DateTime<Utc>>, Value> {
        let exclusive = match fields.get(&format!("{key}Exclusive")) {
            None => false,
            Some(flag) => flag
                .as_bool()
                .ok_or_else(|| invalid(&format!(".{key}Exclusive")))?,
        };
        let Some(stamp) = fields.get(key) else {
            return Ok(Bound::Unbounded);
        };
        let date = match stamp {
            Value::String(s) => DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|t| t.with_timezone(&Utc))
                .or_else(|| {
                    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                        .ok()?
                        .and_hms_opt(0, 0, 0)
                        .map(|t| t.and_utc())
                }),
            Value::Number(ms) => ms.as_i64().and_then(DateTime::from_timestamp_millis),
            _ => None,
        }
        .ok_or_else(|| invalid(&format!(".{key}")))?;
        Ok(if exclusive {
            Bound::Excluded(date)
        } else {
            Bound::Included(date)
        })
    };
    let start = bound("start")?;
    let end = bound("end")?;
    match (&start, &end) {
        (Bound::Unbounded, Bound::Unbounded) => Ok(None),
        (Bound::Included(a) | Bound::Excluded(a), Bound::Included(b) | Bound::Excluded(b))
            if a > b =>
        {
            Err(invalid(""))
        }
        _ => Ok(Some(PgRange { start, end })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn range_accepts_epoch_and_zoned_dates_with_exclusive_bounds() {
        let range = parse(
            "startedAt",
            Some(r#"{"start":0,"end":"1970-01-02T00:00:00+00:00","endExclusive":true}"#),
        )
        .unwrap()
        .unwrap();
        assert_eq!(range.start, Bound::Included(DateTime::UNIX_EPOCH));
        assert!(matches!(range.end,Bound::Excluded(t) if t.timestamp()==86400));
        assert!(parse("startedAt", Some("{}")).unwrap().is_none());
    }
    #[test]
    fn invalid_ranges_have_actionable_fields() {
        for (raw, suffix) in [
            (r#"{"start":"bad"}"#, ".start"),
            (r#"{"endExclusive":"true"}"#, ".endExclusive"),
            (r#"{"start":42,"end":1}"#, ""),
            ("broken", ""),
        ] {
            assert_eq!(
                parse("timestamp", Some(raw)).unwrap_err()["issues"][0]["field"],
                format!("timestamp{suffix}")
            );
        }
    }
}
