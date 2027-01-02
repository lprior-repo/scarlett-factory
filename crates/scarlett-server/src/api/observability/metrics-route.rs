use chrono::Utc;
use scarlett_runtime::js_date::parse_js_date;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_hono_query;
use super::factory_metrics::{DAY_MS, MAX_WINDOW_DAYS, Window, utc_day_start};
use super::metrics_storage::{MetricsStorageError, load_overview_inputs};
use super::projects::is_uuid;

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
            "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id = $2::uuid)",
        )
        .bind(org_id)
        .bind(id)
        .fetch_one(pool)
        .await?
    {
        return Ok(Overview::NotFound);
    }
    if factory_hono_query::pairs(query).into_iter().any(|(k, v)| k == "view" && v == "benchmarks") {
        let reports: Vec<sqlx::types::Json<scarlett_core::benchmark::Report>> = sqlx::query_scalar(
            "SELECT report FROM public.factory_benchmark_reports
             WHERE org_id=$1 AND project_id=$2 ORDER BY captured_at DESC, trial_id LIMIT 10",
        ).bind(org_id).bind(id).fetch_all(pool).await?;
        return Ok(Overview::Native(json!({ "benchmarks": reports })));
    }
    let window = resolve_window(query, Utc::now().timestamp_millis());
    let inputs = load_overview_inputs(pool, org_id, id).await?;
    let metrics = inputs.overview_metrics(window)?;
    Ok(Overview::Native(json!({ "metrics": metrics.to_json() })))
}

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
    let parsed_end = parse_range_param(to.as_deref(), true);
    let end_ms = match parsed_end {
        Some(end_ms) => end_ms,
        None => end_of_today,
    }
    .min(end_of_today);
    let last = utc_day_start(end_ms - 1);
    let parsed_start = parse_range_param(from.as_deref(), false).filter(|&time| time < end_ms);
    let start_ms = match parsed_start {
        Some(start_ms) => start_ms,
        None => last - 29 * DAY_MS,
    }
    .max(last - (MAX_WINDOW_DAYS - 1) * DAY_MS);
    Window { start_ms, end_ms }
}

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
