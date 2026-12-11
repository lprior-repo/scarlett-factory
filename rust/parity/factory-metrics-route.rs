//! Native read of the Factory Overview in the disposable lab.

use chrono::Utc;
use factory_decisions::js_date::parse_js_date;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_hono_query;
use super::factory_metrics::{DAY_MS, MAX_WINDOW_DAYS, Window, utc_day_start};
use super::factory_metrics_storage::{MetricsStorageError, load_overview_inputs};
use super::factory_projects::is_uuid;

pub(super) enum Overview {
    NotFound,
    Native(Value),
}

pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    id: &str,
    query: Option<&str>,
) -> Result<Overview, MetricsStorageError> {
    if !is_uuid(id)
        || !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)",
        )
        .bind(org_id)
        .bind(id)
        .fetch_one(pool)
        .await?
    {
        return Ok(Overview::NotFound);
    }
    let window = resolve_window(query, Utc::now().timestamp_millis());
    let inputs = load_overview_inputs(pool, org_id, id).await?;
    let metrics = inputs.overview_metrics(window)?;
    Ok(Overview::Native(json!({ "metrics": metrics.to_json() })))
}

/// `parseMetricsRange` (metrics.js): an unparsable `from`/`to` is ignored, never an error.
fn resolve_window(query: Option<&str>, now_ms: i64) -> Window {
    let (mut from, mut to) = (None, None);
    for (key, value) in factory_hono_query::pairs(query) {
        match key.as_ref() {
            "from" if from.is_none() => from = Some(value),
            "to" if to.is_none() => to = Some(value),
            _ => {}
        }
    }
    let end_of_today = utc_day_start(now_ms) + DAY_MS;
    let end_ms = parse_range_param(to.as_deref(), true)
        .unwrap_or(end_of_today)
        .min(end_of_today);
    let last = utc_day_start(end_ms - 1);
    let start_ms = parse_range_param(from.as_deref(), false)
        .filter(|&time| time < end_ms)
        .unwrap_or(last - 29 * DAY_MS)
        .max(last - (MAX_WINDOW_DAYS - 1) * DAY_MS);
    Window { start_ms, end_ms }
}

/// `parseRangeParam` (metrics.js): only a date-only or zone-suffixed datetime is accepted, read
/// with `Date.parse`; a date-only `to` covers its whole day.
fn parse_range_param(value: Option<&str>, to_boundary: bool) -> Option<i64> {
    let value = value.filter(|value| !value.is_empty())?;
    let date_only = is_date_only(value);
    if !date_only && !has_zone_suffix(value) {
        return None;
    }
    let time = parse_js_date(value)?;
    Some(if to_boundary && date_only {
        time + DAY_MS
    } else {
        time
    })
}

/// `DATE_ONLY_RE`: `^\d{4}-\d{2}-\d{2}$` with ASCII digits.
fn is_date_only(value: &str) -> bool {
    value.len() == 10
        && value.bytes().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
}

/// `ZONED_DATETIME_RE`: `(?:[Zz]|[+-]\d{2}:?\d{2})$`, matched at the end of the string.
fn has_zone_suffix(value: &str) -> bool {
    let bytes = value.as_bytes();
    if matches!(bytes.last(), Some(b'Z' | b'z')) {
        return true;
    }
    [5, 6].into_iter().any(|length| {
        bytes.len().checked_sub(length).is_some_and(|start| {
            matches!(
                &bytes[start..],
                [b'+' | b'-', a, b, c, d] | [b'+' | b'-', a, b, b':', c, d]
                    if [a, b, c, d].into_iter().all(u8::is_ascii_digit)
            )
        })
    })
}
