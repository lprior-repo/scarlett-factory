//! Native read of the Factory Overview in the disposable lab.

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_metrics::{DAY_MS, MAX_WINDOW_DAYS, Window, utc_day_start};
use super::factory_metrics_storage::{MetricsStorageError, load_overview_inputs};
use super::factory_projects::is_uuid;

pub(super) enum Overview {
    NotFound,
    Native(Value),
    UseOriginal,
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
    let Some(window) = resolve_window(query, Utc::now().timestamp_millis()) else {
        return Ok(Overview::UseOriginal);
    };
    let inputs = load_overview_inputs(pool, org_id, id).await?;
    let metrics = inputs.overview_metrics(window)?;
    Ok(Overview::Native(json!({ "metrics": metrics.to_json() })))
}

fn resolve_window(query: Option<&str>, now_ms: i64) -> Option<Window> {
    let query = query.unwrap_or_default();
    // Match Hono's first occurrence. Let it handle malformed URL encoding.
    if query.as_bytes().iter().enumerate().any(|(i, byte)| {
        *byte == b'%'
            && !query
                .as_bytes()
                .get(i + 1..i + 3)
                .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
    }) {
        return None;
    }
    let (mut from, mut to) = (None, None);
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "from" if from.is_none() => from = Some(value),
            "to" if to.is_none() => to = Some(value),
            _ => {}
        }
    }
    let end_of_today = utc_day_start(now_ms) + DAY_MS;
    let end_ms = timestamp(to.as_deref(), true)?
        .unwrap_or(end_of_today)
        .min(end_of_today);
    let last = utc_day_start(end_ms - 1);
    let start_ms = timestamp(from.as_deref(), false)?
        .filter(|&time| time < end_ms)
        .unwrap_or(last - 29 * DAY_MS)
        .max(last - (MAX_WINDOW_DAYS - 1) * DAY_MS);
    Some(Window { start_ms, end_ms })
}

/// The original accepts Date.parse forms outside of ISO 8601. Delegate those
/// with a zone suffix when chrono cannot prove the same interpretation.
fn timestamp(raw: Option<&str>, inclusive_day: bool) -> Option<Option<i64>> {
    let Some(raw) = raw else {
        return Some(None);
    };
    if raw.contains('\u{fffd}') {
        return None;
    }
    let bytes = raw.as_bytes();
    let date_only = bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                *byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        });
    if date_only {
        let date = NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?;
        return Some(Some(
            date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis()
                + if inclusive_day { DAY_MS } else { 0 },
        ));
    }
    let zoned = raw.ends_with(['Z', 'z'])
        || [5, 6].into_iter().any(|length| {
            let Some(suffix) = bytes.get(bytes.len().saturating_sub(length)..) else {
                return false;
            };
            matches!(suffix, [b'+' | b'-', a, b, c, d] | [b'+' | b'-', a, b, b':', c, d]
            if [a, b, c, d].into_iter().all(u8::is_ascii_digit))
        });
    if !zoned {
        return Some(None);
    }
    let parsed = DateTime::parse_from_rfc3339(raw).ok()?;
    (parsed.timestamp_subsec_millis() < 1000).then(|| Some(parsed.timestamp_millis()))
}
