//! Native `GET /web/factory/projects/:id/health/thresholds`.
//!
//! Preserve the JavaScript API's number parsing and JSON spelling.

use serde_json::value::RawValue;
use sqlx::PgPool;

use super::factory_projects::is_uuid;

/// `DEFAULT_QUEUE_HEALTH_CONFIG.thresholdsSeconds`: 4h, 24h, 72h.
const DEFAULT_BODY: &str = r#"{"thresholds":[14400,86400,259200]}"#;

// The project must exist in the caller's org. Its id is bound twice: as uuid for the existence
// check (the project lookup is uuid-typed, so an uppercase id resolves), and as text for the
// config lookup, which compares the raw string exactly as the JavaScript route does.
const THRESHOLDS_SQL: &str = "\
SELECT \
  EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid) AS project_exists, \
  (SELECT (s.config->'thresholdsSeconds')::text FROM queue_health_settings AS s \
     WHERE s.org_id = $1 AND s.factory_project_id = $3::text) AS thresholds";

/// `GET` for a project in `org_id`. `Ok(None)` is the route's 404 (invalid id or no such project in
/// the org); `Ok(Some)` is the JSON body text.
pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    id: &str,
) -> Result<Option<String>, sqlx::Error> {
    if !is_uuid(id) {
        return Ok(None);
    }
    let (exists, thresholds) = sqlx::query_as::<_, (bool, Option<String>)>(THRESHOLDS_SQL)
        .bind(org_id)
        .bind(id)
        .bind(id)
        .fetch_one(pool)
        .await?;
    if !exists {
        return Ok(None);
    }
    Ok(Some(
        thresholds
            .as_deref()
            .and_then(encode_thresholds)
            .unwrap_or_else(|| DEFAULT_BODY.to_owned()),
    ))
}

/// The server uses the default unless it sees a nonempty, strictly ascending
/// array of finite JS numbers. Decode numbers from their lexemes so that a
/// JSONB number outside the double range is invalid rather than a DB error.
fn encode_thresholds(raw: &str) -> Option<String> {
    let values: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
    if values.is_empty() {
        return None;
    }

    let mut body = String::from("{\"thresholds\":[");
    let mut previous = None;
    let mut buffer = ryu_js::Buffer::new();
    for value in values {
        let value = value.get().parse::<f64>().ok()?;
        if !value.is_finite() || previous.is_some_and(|previous| value <= previous) {
            return None;
        }
        if previous.is_some() {
            body.push(',');
        }
        body.push_str(buffer.format_finite(value));
        previous = Some(value);
    }
    body.push_str("]}");
    Some(body)
}
